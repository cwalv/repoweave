//! What stands at a root and is no repository, a folder or a single file, read as a
//! whole. A repository in it is told as one that goes by itself is, so that a git at
//! work there changes nothing.

use super::{
    clone_files, digest, line_of, metadata_of, once_git_is_through, read_failed, store_path_in,
    walk, whole_checkout::checkout_files, Files, Others, Part, Telling, Tells, Told,
};
use crate::git::checkouts::listed_of;
use crate::git::untouched::is_a_store;
use crate::git::VcsError;
use crate::path_spelling::CanonicalPath;
use crate::vcs::{AllInIt, AtPlace, CloneSeen, Goes, HeldBy, Outputs, StoreSeen};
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
    Ok(match files_in(Goes::in_place(at), held_by)? {
        Err(why) => AtPlace::Stays(why),
        Ok(told) => AtPlace::Clone(Box::new(CloneSeen {
            store: seen,
            holds: Some(AllInIt {
                files: told.files,
                inside: told.inside,
                index: None,
                outputs: BTreeSet::new(),
            }),
            linked: Vec::new(),
            missing: Vec::new(),
            on: None,
        })),
    })
}

/// What tells the folder or the file that goes from any other state of it that matters.
pub(super) fn files_in(goes: Goes<'_>, held_by: HeldBy) -> Result<Files, VcsError> {
    let root = goes.lies;
    let meta = root.symlink_metadata().map_err(read_failed(root))?;
    if !meta.is_dir() {
        let mut telling = Telling::default();
        if held_by == HeldBy::AnythingInIt {
            line_of(&mut telling.files, root, Path::new(""), &meta)?;
        }
        return Ok(Ok(telling.told()));
    }
    let tells = match held_by {
        HeldBy::AnythingInIt => Tells::All,
        HeldBy::Repositories => Tells::Repositories,
    };
    part_of(root, tells, goes)
}

/// All that is in the repository whose files are at `at`, which goes with all that is
/// in the folder that `goes`.
pub(super) fn whole(at: &Path, goes: Goes<'_>) -> Result<Result<String, String>, VcsError> {
    let none = BTreeSet::new();
    let others = Others::Told(goes);
    let own = store_path_in(at);
    let record = goes.led(at).filter(|record| is_elsewhere(record, goes));
    let (files, own) = match record {
        _ if own.is_dir() => {
            let files = clone_files(at, &none, Outputs::PassedOver, &BTreeSet::new(), others)?;
            (files, own)
        }
        Some(record) => {
            let files = checkout_files(at, &record, &none, Outputs::PassedOver, others)?;
            (files, record)
        }
        // Bare, or jj's: there is no index, and nobody only asks how its files stand.
        None => {
            let files = part_of(at, Tells::All, goes)?;
            return Ok(files.map(|told| in_one(&told)));
        }
    };
    Ok(match files {
        Ok(told) => Ok(in_one(&told) + &digest(&listed_of(&own, at)?)),
        Err(why) => Err(why),
    })
}

/// One that goes along leads nowhere once it lies aside.
fn is_elsewhere(record: &Path, goes: Goes<'_>) -> bool {
    record.is_dir() && !CanonicalPath::of(goes.lies).contains(&CanonicalPath::of(record))
}

fn in_one(told: &Told) -> String {
    let mut all = Sha256::new();
    all.update(&told.files);
    for (at, holds) in &told.inside {
        all.update((at.as_bytes().len() as u64).to_le_bytes());
        all.update(at.as_bytes());
        all.update(holds);
    }
    format!("{:x}", all.finalize())
}

fn part_of(root: &Path, tells: Tells, goes: Goes<'_>) -> Result<Files, VcsError> {
    let store = store_path_in(root);
    let part = Part {
        root,
        store: Some(&store),
        own: CanonicalPath::of(root),
        told: &|_| tells,
        others: Others::Told(goes),
    };
    once_git_is_through(|| walk(&mut Telling::default(), &part))
}

#[cfg(test)]
mod tests {
    use super::super::compared;
    use super::*;
    use crate::git::git_command_in_test;
    use crate::vcs::Still;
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
        compared(
            &files_in(Goes::in_place(at), held_by).unwrap(),
            was,
            Outputs::Searched,
        ) == Still::AsItWas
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

    /// As a commit does of a text that is there, and as a look does that has the store for
    /// its alternate.
    #[test]
    fn an_object_that_git_writes_again_changes_nothing_and_a_new_one_beside_it_does() {
        /// What the id of the text "there" begins with.
        const THERE: &str = "c7";
        for store in ["deep/clone/.git", "bare", "jjs/.jj/repo/store/git"] {
            for packed in [false, true] {
                let (dir, at) = made();
                git(&at, &["init", "-q", "--bare", "jjs/.jj/repo/store/git"]);
                let store = at.join(store);
                let writes = |text: &str| {
                    let file = dir.path().join("text");
                    std::fs::write(&file, text).unwrap();
                    git(&store, &["hash-object", "-w", file.to_str().unwrap()]);
                };
                writes("there");
                if packed {
                    git(&store, &["repack", "-a", "-d", "-k", "-q"]);
                }
                let was = holds(&at, HeldBy::Repositories);
                std::thread::sleep(std::time::Duration::from_millis(20));
                writes("there");
                let what = format!("{}, packed: {packed}", store.display());
                assert!(still_holds(&at, &was, HeldBy::Repositories), "{what}");
                let (folder, called) = match packed {
                    true => ("pack", format!("pack-{}.pack", "1".repeat(40))),
                    false => (THERE, "1".repeat(38)),
                };
                std::fs::write(store.join("objects").join(folder).join(called), "new").unwrap();
                assert!(!still_holds(&at, &was, HeldBy::Repositories), "{what}");
            }
        }
    }

    /// As git writes that of a submodule, and that of a checkout where it's told to.
    #[test]
    fn a_checkout_whose_link_is_relative_is_told_the_same_once_it_lies_aside() {
        let (dir, at) = made();
        let link = "gitdir: ../../beside/.git/worktrees/linked\n";
        std::fs::write(at.join("linked/.git"), link).unwrap();
        let was = holds(&at, HeldBy::Repositories);
        let lies = dir.path().join("aside/old/scratch");
        std::fs::create_dir_all(lies.parent().unwrap()).unwrap();
        std::fs::rename(&at, &lies).unwrap();
        let still = || {
            let (lies, stood) = (&*lies, &*at);
            let files = files_in(Goes { lies, stood }, HeldBy::Repositories);
            compared(&files.unwrap(), &was, Outputs::Searched)
        };
        assert_eq!(still(), Still::AsItWas);
        let record = dir.path().join("beside/.git/worktrees/linked");
        let of_record = format!("--git-dir={}", record.display());
        let lists = ["update-index", "--chmod=+x", "f"];
        let lists = [&[&*of_record, "--work-tree=."], &lists[..]].concat();
        git(&lies.join("linked"), &lists);
        assert_eq!(still(), Still::Changed(Some("linked".into())));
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
            assert!(
                files_in(Goes::in_place(&at), held_by).unwrap().is_ok(),
                "{held_by:?}"
            );
        }
        std::env::set_var("RWV_TEST_EUID", "4294967294");
        for held_by in [HeldBy::AnythingInIt, HeldBy::Repositories] {
            let why = files_in(Goes::in_place(&at), held_by).unwrap().unwrap_err();
            let named = format!("{} belongs to another user", closed.display());
            assert!(why.contains(&named), "{held_by:?}: {why}");
        }
    }
}
