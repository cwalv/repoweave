//! Which branches the checkouts of a store hold.

use super::clone_at::{head_written, HeadWritten};
use super::{
    branches_a_rebase_takes_along, bytes_of, entries_of, recorded_dir, same_location, text_of,
    work_tree_set, VcsError,
};
use crate::git::GitVcs;
use crate::vcs::{BranchesHeld, CommitId, RawRefName, Registered};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// A checkout of a store, with what git lists of it: `None` for a store that
/// has no files of its own.
pub(super) struct Standing<'r> {
    pub(super) dir: PathBuf,
    pub(super) private_dir: PathBuf,
    pub(super) listed: Result<Option<&'r Registered>, String>,
}

pub(super) fn held(store: &Path) -> Result<BranchesHeld, VcsError> {
    let handle = crate::git::handle::open_store(store)?;
    match held_by_the_files(handle.shared_dir())? {
        Some(held) => Ok(held),
        None => held_by_git(store, handle.shared_dir()),
    }
}

fn held_by_git(store: &Path, common_dir: &Path) -> Result<BranchesHeld, VcsError> {
    let registered = GitVcs::registered(&GitVcs::work_dir_for_store(store))?;
    let checkouts = standing_in(common_dir, &registered)?.into_iter();
    let held = |one: &Standing<'_>| {
        let mut branches = one.branches()?;
        branches.extend(bisects_in(&one.private_dir)?);
        Ok(branches)
    };
    Ok(checkouts.map(|one| (one.dir.clone(), held(&one))).collect())
}

/// [`held`] where the files say it all: `None` where git has to be asked for any part.
fn held_by_the_files(common_dir: &Path) -> Result<Option<BranchesHeld>, VcsError> {
    let Some(home) = home_of(common_dir)? else {
        return Ok(None);
    };
    let mut checkouts = vec![(home, common_dir.to_path_buf())];
    for entry in entries_of(&common_dir.join("worktrees"))? {
        let private_dir = entry.path();
        match recorded_dir(&private_dir) {
            Ok(dir) if crate::writer::is_aside(&dir) => {}
            Ok(dir) => checkouts.push((dir, private_dir)),
            Err(_) => return Ok(None),
        }
    }
    let mut held = BranchesHeld::new();
    for (dir, private_dir) in checkouts {
        let on = match head_written(&private_dir, common_dir) {
            Ok(Some(HeadWritten::On(branch, _))) => Some(branch),
            Ok(Some(HeadWritten::Lone(_))) => None,
            Ok(None) | Err(_) => return Ok(None),
        };
        let branches = with_the_stopped(on, &private_dir).and_then(|mut branches| {
            branches.extend(bisects_in(&private_dir)?);
            Ok(branches)
        });
        held.push((dir, branches));
    }
    Ok(Some(held))
}

/// The folder of the store's own files, where it's the one around the store and its
/// settings name no other.
fn home_of(common_dir: &Path) -> Result<Option<PathBuf>, VcsError> {
    let around = common_dir.parent();
    let is_around = |home: &&Path| {
        common_dir.file_name() == Some(OsStr::new(".git")) && !crate::writer::is_aside(home)
    };
    let around = around.filter(is_around);
    let settings = bytes_of(&common_dir.join("config"))?;
    let (Some(around), Some(settings)) = (around, settings) else {
        return Ok(None);
    };
    let settings = String::from_utf8_lossy(&settings).to_ascii_lowercase();
    let mut lines = settings.lines().map(str::trim);
    let tells_more = lines.any(|line| {
        let is_bare = line.contains("bare") && line != "bare = false";
        is_bare || line.contains("worktree") || line.contains("include")
    });
    Ok((!tells_more).then(|| around.to_path_buf()))
}

/// The store's own checkout first, then each it keeps a record of.
pub(super) fn standing_in<'r>(
    common_dir: &Path,
    registered: &'r [Registered],
) -> Result<Vec<Standing<'r>>, VcsError> {
    let home = registered.iter().find(|checkout| checkout.home);
    let mut standing = vec![Standing {
        dir: match (work_tree_set(common_dir)?, home) {
            (Some(set), _) => set,
            (None, Some(home)) => home.dir.clone(),
            (None, None) => common_dir.to_path_buf(),
        },
        private_dir: common_dir.to_path_buf(),
        listed: Ok(home),
    }];
    for entry in entries_of(&common_dir.join("worktrees"))? {
        let private_dir = entry.path();
        let recorded = recorded_dir(&private_dir);
        if recorded.as_deref().is_ok_and(crate::writer::is_aside) {
            continue;
        }
        let linked = || registered.iter().filter(|checkout| !checkout.home);
        let dir = recorded.as_ref().map_err(|e| format!("{e:#}"));
        let listed = dir.and_then(|dir| {
            // A link in one's place may lead to another.
            linked()
                .find(|checkout| checkout.dir == *dir)
                .or_else(|| linked().find(|checkout| same_location(&checkout.dir, dir)))
                .ok_or("git doesn't list it".to_owned())
        });
        standing.push(Standing {
            listed: listed.map(Some),
            dir: recorded.unwrap_or_else(|_| private_dir.clone()),
            private_dir,
        });
    }
    Ok(standing)
}

impl Standing<'_> {
    /// The branch it's on, and those that what is stopped in it moves. What
    /// can't be read may be on any.
    pub(super) fn branches(&self) -> Result<Vec<RawRefName>, String> {
        let on = match self.listed.clone()? {
            Some(listed) if listed.holds.is_none() && listed.at.is_none() => {
                let head = self.private_dir.join("HEAD");
                return Err(format!("{} names no branch and no commit", head.display()));
            }
            listed => listed.and_then(|listed| listed.holds.clone()),
        };
        with_the_stopped(on, &self.private_dir)
    }
}

/// The branch it's `on`, and those that what is stopped in it moves.
fn with_the_stopped(on: Option<RawRefName>, private_dir: &Path) -> Result<Vec<RawRefName>, String> {
    let stopped = moved_in_the_end(private_dir).map_err(|e| format!("{e:#}"))?;
    let mut branches: Vec<_> = on.into_iter().chain(stopped).collect();
    branches.sort();
    branches.dedup();
    Ok(branches)
}

/// The branch that a bisect there goes back to.
pub(super) fn bisects_in(private_dir: &Path) -> Result<Option<RawRefName>, String> {
    let began = text_of(&private_dir.join("BISECT_START"));
    let began = began.map_err(|e| format!("{e:#}"))?;
    // One begun on no branch names a commit.
    let began = began.as_deref().map(str::trim);
    let on_branch = began.filter(|began| CommitId::parse(began).is_err());
    Ok(on_branch.map(RawRefName::new))
}

fn moved_in_the_end(private_dir: &Path) -> Result<Vec<RawRefName>, VcsError> {
    let mut branches = branches_a_rebase_takes_along(private_dir)?;
    for rebase in ["rebase-merge/head-name", "rebase-apply/head-name"] {
        let name = text_of(&private_dir.join(rebase))?.unwrap_or_default();
        let branch = name.trim().strip_prefix(crate::git::LOCAL_BRANCH_NAMESPACE);
        branches.extend(branch.map(RawRefName::new));
    }
    Ok(branches)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vcs::CheckoutHolds;
    use crate::writer::on_disk::sample::{git, Weave};
    use std::collections::BTreeSet;

    /// Of each checkout by its folder's name, the store's own under its clone's.
    fn held_in(store: &Path) -> Vec<(String, Result<Vec<String>, String>)> {
        let held = held(store).unwrap();
        let seen = crate::git::handle::open_store(store).unwrap().view();
        let all = super::super::store_holds(store, seen.unwrap()).unwrap();
        let all = all.checkouts;
        let merged = |one: CheckoutHolds| {
            let on = one.branches.and_then(|mut on| {
                on.extend(one.bisects?);
                Ok(on)
            });
            (one.dir, on)
        };
        let all: BranchesHeld = all.into_iter().map(merged).collect();
        assert_eq!(held, all, "one answer, asked in two ways");
        let common_dir = crate::git::handle::open_store(store).unwrap();
        let by_git = held_by_git(store, common_dir.shared_dir()).unwrap();
        assert_eq!(held, by_git, "one answer, whoever gives it");
        if held.iter().all(|(_, on)| on.is_ok()) {
            let known = held.iter().flat_map(|(_, on)| on.clone().unwrap());
            let known: BTreeSet<_> = known.map(|branch| branch.to_string()).collect();
            assert_eq!(known, git_moves_none_of(store));
        }
        let name = |dir: PathBuf| dir.file_name().unwrap().to_str().unwrap().to_owned();
        let names = |on: Vec<RawRefName>| on.iter().map(ToString::to_string).collect();
        let mut held: Vec<_> = held
            .into_iter()
            .map(|(dir, on)| (name(dir), on.map(names)))
            .collect();
        held.sort();
        held
    }

    /// The branches that git itself says a checkout of `store` has in use.
    fn git_moves_none_of(store: &Path) -> BTreeSet<String> {
        let list = ["for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads"];
        let listed = git(store, &list);
        let is_in_use = |branch: &&str| {
            let to_itself = ["branch", "-f", branch, &format!("refs/heads/{branch}")];
            let mut git = crate::git::git_command_in_test();
            let out = git.args(to_itself).current_dir(store).output().unwrap();
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(
                out.status.success() || said.contains(" worktree "),
                "{said}"
            );
            !out.status.success()
        };
        let in_use = listed.lines().filter(is_in_use);
        in_use.map(ToOwned::to_owned).collect()
    }

    fn the_files_say_it(store: &Path) -> bool {
        held_by_the_files(store).unwrap().is_some()
    }

    fn on(name: &str, branches: &[&str]) -> (String, Result<Vec<String>, String>) {
        let branches = branches.iter().map(|&branch| branch.to_owned()).collect();
        (name.to_owned(), Ok(branches))
    }

    fn stops(dir: &Path, args: &[&str]) {
        let mut git = crate::git::git_command_in_test();
        git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        let out = git.args(args).current_dir(dir).output().unwrap();
        assert!(!out.status.success(), "{out:?}");
    }

    #[test]
    fn a_branch_is_held_by_whatever_is_on_it_or_stopped_in_it_or_missing() {
        for storage in crate::git::ref_storages() {
            let dir = crate::tempdir().unwrap();
            let weave = Weave::make(&dir.path().join("weave"), storage);
            let (c, store) = (weave.dir.join("c"), weave.store("c").0);
            let dotted = ("dotted", "v1.2/of.it");
            let all = ["rebases", "bisects", "missing", "nowhere"].map(|name| (name, name));
            for (name, branch) in all.into_iter().chain([dotted]) {
                let to = format!("../{name}");
                git(
                    &c,
                    &["worktree", "add", "-q", "-b", branch, &to, "refs/x/three"],
                );
            }
            let at = |name: &str| weave.dir.join(name);
            git(&at("rebases"), &["reset", "-q", "--hard", "refs/x/two"]);
            std::fs::write(at("rebases").join("f"), "otherwise").unwrap();
            git(&at("rebases"), &["commit", "-qam", "otherwise"]);
            git(&at("rebases"), &["branch", "along", "HEAD"]);
            stops(&at("rebases"), &["rebase", "--update-refs", "refs/x/three"]);
            git(&at("bisects"), &["bisect", "start", "HEAD", "refs/x/one"]);
            std::fs::remove_dir_all(at("missing")).unwrap();
            git(&at("nowhere"), &["checkout", "-q", "--detach"]);
            let expected = [
                on("bisects", &["bisects"]),
                on("c", &["main"]),
                on("dotted", &["v1.2/of.it"]),
                on("missing", &["missing"]),
                on("nowhere", &[]),
                on("rebases", &["along", "rebases"]),
            ];
            assert_eq!(held_in(&store), expected);
            assert_eq!(the_files_say_it(&store), storage.is_empty());
        }
    }

    /// What git says of the HEAD kept in `own`, `None` where it refuses.
    fn told_by_git(own: &Path) -> Option<(Option<String>, Option<String>)> {
        let asks = |args: &[&str]| {
            let mut git = crate::git::git_command_in_test();
            // What is broken here it would otherwise look for in the folders around it.
            git.env("GIT_CEILING_DIRECTORIES", own.parent().unwrap());
            let out = git.args(args).current_dir(own).output().unwrap();
            let printed = String::from_utf8(out.stdout).unwrap().trim().to_owned();
            match out.status.code() {
                Some(0) => Ok(Some(printed)),
                Some(1) => Ok(None),
                _ => Err(()),
            }
        };
        let branch = asks(&["symbolic-ref", "-q", "HEAD"]).ok()?;
        let branch = match &branch {
            Some(full) => Some(full.strip_prefix("refs/heads/")?.to_owned()),
            None => None,
        };
        let commit = asks(&["rev-parse", "--verify", "-q", "HEAD"]).ok()?;
        Some((branch, commit))
    }

    #[test]
    fn a_head_is_told_from_its_files_as_git_tells_it() {
        for storage in crate::git::ref_storages() {
            let dir = crate::tempdir().unwrap();
            let weave = Weave::make(&dir.path().join("weave"), storage);
            let (c, store) = (weave.dir.join("c"), weave.store("c").0);
            git(&c, &["worktree", "add", "-q", "-b", "linked", "../linked"]);
            let linked = (weave.dir.join("linked"), store.join("worktrees/linked"));
            let is_as_git_has_it = |what: &str, by_files: bool| {
                for (at, own) in [(&c, &store), (&linked.0, &linked.1)] {
                    let (branch, commit) = told_by_git(own).unwrap_or_else(|| panic!("{what}"));
                    let (on, head) = super::super::clone_at::head_of(own, &store).unwrap();
                    assert_eq!(on.map(|on| on.to_string()), branch, "{what}: {own:?}");
                    assert_eq!(head.map(|at| at.to_string()), commit, "{what}: {own:?}");
                    let by_files = by_files && storage.is_empty();
                    let written = head_written(own, &store).unwrap();
                    let says = match written {
                        Some(HeadWritten::Lone(_) | HeadWritten::On(_, Some(_))) => true,
                        Some(HeadWritten::On(_, None)) | None => false,
                    };
                    assert_eq!(says, by_files, "{what}: {own:?}");
                    let state = super::super::checkout_state(at, None).unwrap().0;
                    assert_eq!(state.on.map(|on| on.to_string()), branch, "{what}");
                }
            };
            is_as_git_has_it("in files of their own", true);
            git(&c, &["pack-refs", "--all"]);
            is_as_git_has_it("packed", true);
            for at in [&c, &linked.0] {
                git(at, &["commit", "-q", "--allow-empty", "-m", "since"]);
            }
            is_as_git_has_it("packed, and moved since", true);
            for at in [&c, &linked.0] {
                git(at, &["checkout", "-q", "--detach"]);
            }
            is_as_git_has_it("on no branch", true);
            git(
                &c,
                &["symbolic-ref", "refs/heads/second", "refs/heads/main"],
            );
            git(
                &c,
                &["symbolic-ref", "refs/heads/first", "refs/heads/second"],
            );
            for at in [&c, &linked.0] {
                git(at, &["symbolic-ref", "HEAD", "refs/heads/first"]);
            }
            is_as_git_has_it("another name of another name", false);
            for (at, born) in [(&c, "no-commit"), (&linked.0, "none-either")] {
                let to = format!("refs/heads/{born}");
                git(at, &["symbolic-ref", "HEAD", &to]);
            }
            is_as_git_has_it("a branch without a commit", false);
        }
    }

    #[test]
    fn a_head_that_git_refuses_is_refused() {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        let (c, store) = (weave.dir.join("c"), weave.store("c").0);
        git(&c, &["worktree", "add", "-q", "-b", "linked", "../linked"]);
        std::fs::write(store.join("refs/heads/broken"), "nothing\n").unwrap();
        std::fs::write(store.join("refs/heads/empty"), "").unwrap();
        for own in [store.clone(), store.join("worktrees/linked")] {
            let stood = std::fs::read_to_string(own.join("HEAD")).unwrap();
            for says in [
                "",
                "\n",
                "garbage\n",
                "ref: refs/heads/\n",
                "ref: refs/heads/a..b\n",
                "ref: refs/heads/main and more\n",
                "ref: refs/heads/broken\n",
                "ref: refs/heads/empty\n",
                "ref: refs/other/of-none\n",
            ] {
                std::fs::write(own.join("HEAD"), says).unwrap();
                assert_eq!(told_by_git(&own), None, "{says:?}");
                let told = super::super::clone_at::head_of(&own, &store);
                assert!(told.is_err(), "{says:?}: {told:?}");
            }
            let folder = match own == store {
                true => c.clone(),
                false => weave.dir.join("linked"),
            };
            for broken in ["broken", "empty"] {
                let says = format!("ref: refs/heads/{broken}\n");
                std::fs::write(own.join("HEAD"), says).unwrap();
                let told = crate::vcs::WholeCheckouts::branch_on(&GitVcs, &folder);
                assert!(told.is_err(), "{broken}: {told:?}");
            }
            std::fs::write(own.join("HEAD"), stood).unwrap();
            super::super::clone_at::head_of(&own, &store).unwrap();
        }
    }

    #[test]
    fn a_checkout_whose_branch_cannot_be_read_is_never_on_none() {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        let (c, store) = (weave.dir.join("c"), weave.store("c").0);
        git(&c, &["worktree", "add", "-q", "-b", "linked", "../linked"]);
        let private_dir = store.join("worktrees/linked");
        let of_linked = || held_in(&store).pop().unwrap();
        assert_eq!(of_linked(), on("linked", &["linked"]));

        for (file, says) in [("HEAD", "nonsense\n"), ("gitdir", "")] {
            let file = private_dir.join(file);
            let said = std::fs::read_to_string(&file).unwrap();
            std::fs::write(&file, says).unwrap();
            assert!(!the_files_say_it(&store), "{}", file.display());
            let read = held(&store);
            let free = |held: &BranchesHeld| held.iter().all(|(_, on)| on.is_ok());
            assert!(!read.as_ref().is_ok_and(free), "{read:?}");
            std::fs::write(&file, said).unwrap();
        }
        let gitdir = std::fs::read_to_string(private_dir.join("gitdir")).unwrap();
        std::fs::write(private_dir.join("gitdir"), "/no-such-disk/linked/.git\n").unwrap();
        assert_eq!(of_linked(), on("linked", &["linked"]));
        std::fs::write(private_dir.join("gitdir"), gitdir).unwrap();

        for unread in ["rebase-merge/head-name", "BISECT_START"] {
            let at = private_dir.join(unread);
            std::fs::create_dir_all(&at).unwrap();
            assert!(of_linked().1.is_err(), "{unread}");
            std::fs::remove_dir_all(private_dir.join(unread.split('/').next().unwrap())).unwrap();
        }
        assert_eq!(of_linked(), on("linked", &["linked"]));
    }

    #[test]
    fn a_store_without_files_beside_it_names_where_its_checkouts_are() {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        git(&weave.dir, &["clone", "-q", "--bare", "a", "bare.git"]);
        let bare = weave.dir.join("bare.git");
        git(&bare, &["worktree", "add", "-q", "../linked", "moves"]);
        assert_eq!(
            held_in(&bare),
            [on("bare.git", &[]), on("linked", &["moves"])]
        );

        let c = weave.dir.join("c");
        git(&c, &["worktree", "add", "-q", "--detach", "../lone"]);
        let store = weave.store("c").0;
        assert_eq!(held_in(&store), [on("c", &["main"]), on("lone", &[])]);
        git(&c, &["config", "core.bare", "true"]);
        assert_eq!(held_in(&store), [on(".git", &[]), on("lone", &[])]);
        assert!(!the_files_say_it(&store));
        git(&store, &["config", "core.bare", "false"]);
        git(&c, &["worktree", "remove", "../lone"]);
        std::fs::write(weave.dir.join("more"), "[core]\n\tbare = true\n").unwrap();
        git(&store, &["config", "include.path", "../../more"]);
        assert_eq!(held_in(&store), [on(".git", &[])]);
        assert!(!the_files_say_it(&store));
        git(&store, &["config", "--unset", "include.path"]);
        std::fs::create_dir(weave.dir.join("files")).unwrap();
        git(&store, &["config", "core.worktree", "../../files"]);
        assert_eq!(held_in(&store), [on("files", &["main"])]);
        assert!(!the_files_say_it(&store));
    }

    #[cfg(unix)]
    #[test]
    fn a_head_that_is_a_link_is_gits_to_read() {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        let store = weave.store("c").0;
        assert!(the_files_say_it(&store));
        let main = git(&store, &["rev-parse", "main"]);
        std::fs::write(store.join("refs/heads/main"), main + "\n").unwrap();
        std::fs::remove_file(store.join("HEAD")).unwrap();
        std::os::unix::fs::symlink("refs/heads/main", store.join("HEAD")).unwrap();
        assert!(!the_files_say_it(&store));
        assert_eq!(held_in(&store), [on("c", &["main"])]);
    }
}
