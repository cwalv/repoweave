//! What stands at a root and is no repository, a folder or a single file, read as a whole. A repository in it is told as one that goes by
//! itself is, so that a git at work there changes nothing.

use super::{
    clone_files, digest, line_of, listed_in, metadata_of, once_git_is_through, plain, read_failed,
    store_path_in, walk, whole_checkout::checkout_files, Files, Part, Tells,
};
use crate::git::nested::{repositories_in, Place};
use crate::git::untouched::is_a_store;
use crate::git::{git_dir_link, GitDirLink, VcsError};
use crate::path_spelling::CanonicalPath;
use crate::vcs::{AllInIt, AtPlace, CloneSeen, HeldBy, Outputs, StoreSeen};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::Path;

pub(super) fn at(at: &Path, held_by: HeldBy) -> Result<AtPlace, VcsError> {
    let stays = |why: &str| Ok(AtPlace::Stays(why.to_owned()));
    let Some(meta) = metadata_of(at)? else {
        return Ok(AtPlace::Nothing);
    };
    if meta.is_symlink() {
        return stays("it's a link, which goes as a file");
    }
    if meta.is_dir() && (metadata_of(&store_path_in(at))?.is_some() || is_a_store(at)) {
        return stays("it's a repository, and no mere folder");
    }
    let Some(seen) = StoreSeen::at_root(at).map_err(read_failed(at))? else {
        return stays("nothing here tells it from another");
    };
    Ok(match files_in(at, held_by)? {
        Err(why) => AtPlace::Stays(why),
        Ok(files) => AtPlace::Clone(CloneSeen {
            store: seen,
            holds: Some(AllInIt {
                files,
                index: None,
                outputs: BTreeSet::new(),
            }),
            linked: Vec::new(),
            missing: Vec::new(),
        }),
    })
}

/// What tells the folder or the file at `root` from any other state of it that matters.
pub(super) fn files_in(root: &Path, held_by: HeldBy) -> Result<Files, VcsError> {
    let mut all = Sha256::new();
    let meta = root.symlink_metadata().map_err(read_failed(root))?;
    if !meta.is_dir() {
        if held_by == HeldBy::AnythingInIt {
            line_of(&mut all, root, Path::new(""), &meta)?;
        }
        return Ok(Ok(format!("{:x}", all.finalize())));
    }
    let mut inside = BTreeSet::new();
    for place in repositories_in(root, false)? {
        let (Place::Git(within) | Place::Jj(within)) = &place;
        let at = root.join(within);
        // It was read with the one around it.
        if at.ancestors().skip(1).any(|above| inside.contains(above)) {
            continue;
        }
        match whole(&at)? {
            Ok(files) => {
                let name = within.as_os_str().as_encoded_bytes();
                all.update((name.len() as u64).to_le_bytes());
                all.update(name);
                all.update(files);
            }
            Err(why) => return Ok(Err(why)),
        }
        inside.insert(at);
    }
    let rest = part_of(root, &|at| match (inside.contains(at), held_by) {
        (true, _) => Tells::Nothing,
        (false, HeldBy::AnythingInIt) => Tells::All,
        (false, HeldBy::Repositories) => Tells::Repositories,
    })?;
    Ok(rest.map(|rest| {
        all.update(rest);
        format!("{:x}", all.finalize())
    }))
}

/// All that is in the repository whose files are at `at`.
fn whole(at: &Path) -> Result<Files, VcsError> {
    let none = BTreeSet::new();
    let link = git_dir_link(at);
    let record = link.as_ref().map(|link| plain(&at.join(link.git_dir())));
    let files = match (link, record) {
        (Some(GitDirLink::Owned(_)), _) => {
            clone_files(at, &none, Outputs::PassedOver, &BTreeSet::new())
        }
        (Some(GitDirLink::Linked(_)), Some(record)) if record.is_dir() => {
            checkout_files(at, &record, &none, Outputs::PassedOver)
        }
        // Bare, or jj's: there is no index, and nobody only asks how its files stand.
        _ => return part_of(at, &|_| Tells::All),
    }?;
    match files {
        Ok(files) => Ok(Ok(files + &digest(&listed_in(at, None)?))),
        Err(why) => Ok(Err(why)),
    }
}

fn part_of(root: &Path, told: &dyn Fn(&Path) -> Tells) -> Result<Files, VcsError> {
    let part = Part {
        root,
        store: &store_path_in(root),
        own: CanonicalPath::of(root),
        told,
    };
    once_git_is_through(|| walk(&mut Sha256::new(), &part))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::git_command_in_test;
    use std::path::PathBuf;

    fn git(at: &Path, args: &[&str]) {
        let mut git = git_command_in_test();
        let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
        let out = git.args(who).args(args).current_dir(at).output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {said}");
    }

    /// With a file, a clone, a checkout of a clone beside it, and a bare repository.
    fn made() -> (tempfile::TempDir, PathBuf) {
        let dir = crate::tempdir().unwrap();
        let at = dir.path().join("scratch");
        std::fs::create_dir_all(at.join("deep/clone")).unwrap();
        std::fs::write(at.join("deep/own"), "own").unwrap();
        let beside = dir.path().join("beside");
        std::fs::create_dir(&beside).unwrap();
        for clone in [&at.join("deep/clone"), &beside] {
            git(clone, &["init", "-q"]);
            std::fs::write(clone.join("f"), "f").unwrap();
            git(clone, &["add", "f"]);
            git(clone, &["commit", "-q", "-m", "f"]);
        }
        let to = at.join("linked");
        git(&beside, &["worktree", "add", "-q", to.to_str().unwrap()]);
        git(&at, &["init", "-q", "--bare", "bare"]);
        (dir, at)
    }

    fn holds(at: &Path, held_by: HeldBy) -> AllInIt {
        match super::at(at, held_by).unwrap() {
            AtPlace::Clone(seen) => seen.holds.unwrap(),
            other => panic!("{other:?}"),
        }
    }

    fn still_holds(at: &Path, was: &AllInIt, held_by: HeldBy) -> bool {
        files_in(at, held_by).unwrap().as_ref() == Ok(&was.files)
    }

    type Deed = fn(&Path);

    fn write(at: &Path, name: &str) {
        std::fs::write(at.join(name), "theirs").unwrap();
    }

    #[test]
    fn a_folder_as_it_stands_is_told_by_all_in_it_and_a_declared_one_by_its_repositories() {
        let deeds: [(&str, bool, Deed); 9] = [
            ("a file is written", false, |at| write(at, "deep/own")),
            ("a file comes", false, |at| write(at, "deep/new")),
            ("a file goes", false, |at| {
                std::fs::remove_file(at.join("deep/own")).unwrap();
            }),
            ("a file in the clone", true, |at| write(at, "deep/clone/f")),
            ("a commit in the clone", true, |at| {
                let empty = ["commit", "-q", "--allow-empty", "-m", "theirs"];
                git(&at.join("deep/clone"), &empty);
            }),
            ("only the index of the checkout lists another", true, |at| {
                git(&at.join("linked"), &["update-index", "--chmod=+x", "f"]);
            }),
            ("a ref in the bare one", true, |at| {
                let head = ["symbolic-ref", "HEAD", "refs/heads/theirs-now"];
                git(&at.join("bare"), &head);
            }),
            ("a clone comes", true, |at| git(at, &["init", "-q", "new"])),
            ("the clone goes", true, |at| {
                std::fs::remove_dir_all(at.join("deep/clone")).unwrap();
            }),
        ];
        for (what, is_of_a_repository, deed) in deeds {
            let (_dir, at) = made();
            let held = [HeldBy::AnythingInIt, HeldBy::Repositories];
            let were = held.map(|held_by| holds(&at, held_by));
            for (was, held_by) in were.iter().zip(held) {
                assert!(still_holds(&at, was, held_by), "{what}, {held_by:?}");
            }
            deed(&at);
            assert!(!still_holds(&at, &were[0], HeldBy::AnythingInIt), "{what}");
            let still = still_holds(&at, &were[1], HeldBy::Repositories);
            assert_eq!(still, !is_of_a_repository, "{what}");
        }
    }

    #[test]
    fn a_git_that_only_writes_its_index_anew_in_a_repository_there_changes_nothing() {
        let (_dir, at) = made();
        for held_by in [HeldBy::AnythingInIt, HeldBy::Repositories] {
            let was = holds(&at, held_by);
            for (n, repository) in ["deep/clone", "linked"].into_iter().enumerate() {
                let form = if n == 0 { "4" } else { "2" };
                for form in [form, "4", "2"] {
                    let anew = ["update-index", "--index-version", form];
                    git(&at.join(repository), &anew);
                }
            }
            assert!(still_holds(&at, &was, held_by), "{held_by:?}");
        }
    }

    #[test]
    fn what_is_no_mere_folder_is_refused_by_name() {
        let (_dir, at) = made();
        let why = |name: &str| match super::at(&at.join(name), HeldBy::Repositories).unwrap() {
            AtPlace::Stays(why) => why,
            other => panic!("{name}: {other:?}"),
        };
        for repository in ["deep/clone", "linked", "bare"] {
            assert!(
                why(repository).contains("it's a repository"),
                "{repository}"
            );
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("deep", at.join("link")).unwrap();
            assert!(why("link").contains("it's a link"));
        }
        let none = super::at(&at.join("none"), HeldBy::AnythingInIt).unwrap();
        assert_eq!(none, AtPlace::Nothing);
    }

    /// Whoever isn't its owner is stood in for by another number of a user.
    #[cfg(all(unix, feature = "test-pause"))]
    #[test]
    fn a_folder_that_another_user_keeps_closed_is_refused_by_name() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, at) = made();
        let closed = at.join("deep/closed");
        std::fs::create_dir(&closed).unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o555)).unwrap();
        for held_by in [HeldBy::AnythingInIt, HeldBy::Repositories] {
            assert!(files_in(&at, held_by).unwrap().is_ok(), "{held_by:?}");
        }
        std::env::set_var("RWV_TEST_EUID", "4294967294");
        for held_by in [HeldBy::AnythingInIt, HeldBy::Repositories] {
            let why = files_in(&at, held_by).unwrap().unwrap_err();
            let named = format!("{} belongs to another user", closed.display());
            assert!(why.contains(&named), "{held_by:?}: {why}");
        }
    }
}
