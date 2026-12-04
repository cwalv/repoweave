use super::{git_dir_link, GitDirLink, GitVcs};
use crate::path_spelling::{printed_path, CanonicalPath};
use crate::vcs::VcsError;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// Where git says a directory's repository lives.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Topology {
    /// The checkout's root; `None` where `dir` holds no `.git` entry (a bare
    /// store, or the inside of a git directory).
    pub(super) top: Option<PathBuf>,
    pub(super) git_dir: PathBuf,
    pub(super) common_dir: PathBuf,
}

struct Known {
    link: Option<GitDirLink>,
    topology: Arc<Topology>,
}

fn known() -> &'static Mutex<HashMap<CanonicalPath, Known>> {
    static KNOWN: OnceLock<Mutex<HashMap<CanonicalPath, Known>>> = OnceLock::new();
    KNOWN.get_or_init(Default::default)
}

/// What git answers for `dir`, asked once per directory in this process.
///
/// An answer stands while the directory's `.git` entry reads as it did and the
/// git directories it named still exist; anything else asks again.
pub(super) fn of(dir: &Path) -> Result<Arc<Topology>, VcsError> {
    let key = CanonicalPath::of(dir);
    let link = git_dir_link(dir);
    if let Some(held) = known()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
        .filter(|held| held.link == link && stands(&held.topology))
    {
        return Ok(held.topology.clone());
    }
    let topology = Arc::new(probe(dir, link.is_some())?);
    known()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(
            key,
            Known {
                link,
                topology: topology.clone(),
            },
        );
    Ok(topology)
}

/// Every answer held is dropped: an operation that repairs or removes
/// checkouts' registrations has changed what git would say.
pub(super) fn forget_all() {
    known()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

/// The answer held for `dir` is dropped: a checkout made or removed there
/// has changed what git would say of that directory and of no other.
pub(super) fn forget(dir: &Path) {
    known()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&CanonicalPath::of(dir));
}

fn stands(topology: &Topology) -> bool {
    topology.git_dir.is_dir() && topology.common_dir.is_dir()
}

fn probe(dir: &Path, has_entry: bool) -> Result<Topology, VcsError> {
    let mut args = vec!["rev-parse", "--path-format=absolute"];
    if has_entry {
        args.push("--show-toplevel");
    }
    args.extend(["--git-dir", "--git-common-dir"]);
    let answer = GitVcs::run_trimmed(args, dir)?;
    let expected = 2 + usize::from(has_entry);
    let answers: Vec<String> = match answer.lines().count() == expected {
        true => answer.lines().map(str::to_owned).collect(),
        false => {
            // A newline inside a path splits git's one answer; each is asked alone.
            let ask = |flag: &str| {
                GitVcs::run_trimmed(["rev-parse", "--path-format=absolute", flag], dir)
            };
            let mut each = Vec::new();
            if has_entry {
                each.push(ask("--show-toplevel")?);
            }
            each.push(ask("--git-dir")?);
            each.push(ask("--git-common-dir")?);
            each
        }
    };
    let mut answers = answers.iter();
    let top = has_entry.then(|| answers.next()).flatten();
    let (Some(git_dir), Some(common_dir)) = (answers.next(), answers.next()) else {
        return Err(VcsError::unreadable(
            dir.to_path_buf(),
            format!("git answered {answer:?}"),
        ));
    };
    Ok(Topology {
        top: top.map(printed_path),
        git_dir: printed_path(git_dir),
        common_dir: printed_path(common_dir),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn an_answer_is_asked_again_once_the_git_entry_reads_differently() {
        let tmp = crate::tempdir().unwrap();
        let main = tmp.path().join("main");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "--initial-branch=main"]);
        git(
            &main,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "i",
            ],
        );
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        for (dir, branch) in [(&a, "a"), (&b, "b")] {
            git(
                &main,
                &["worktree", "add", "-q", "-b", branch, dir.to_str().unwrap()],
            );
        }
        let first = of(&a).unwrap();
        assert!(first.git_dir.ends_with("worktrees/a"));

        std::fs::copy(b.join(".git"), a.join(".git")).unwrap();
        let second = of(&a).unwrap();
        assert!(second.git_dir.ends_with("worktrees/b"));
    }
}
