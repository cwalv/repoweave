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

fn stands(topology: &Topology) -> bool {
    topology.git_dir.is_dir() && topology.common_dir.is_dir()
}

fn probe(dir: &Path, has_entry: bool) -> Result<Topology, VcsError> {
    let mut args = vec![
        "rev-parse",
        "--path-format=absolute",
        "--absolute-git-dir",
        "--git-common-dir",
    ];
    if has_entry {
        args.push("--show-toplevel");
    }
    let answer = GitVcs::run_trimmed(args, dir)?;
    let mut lines = answer.lines();
    let (Some(git_dir), Some(common_dir), top) = (lines.next(), lines.next(), lines.next()) else {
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
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("repo");
        std::fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        let first = of(&dir).unwrap();
        assert_eq!(
            first.git_dir,
            CanonicalPath::of(&dir.join(".git")).as_path()
        );

        std::fs::remove_dir_all(dir.join(".git")).unwrap();
        let separate = tmp.path().join("separate");
        git(
            &dir,
            &[
                "init",
                "-q",
                &format!("--separate-git-dir={}", separate.display()),
            ],
        );
        let second = of(&dir).unwrap();
        assert_eq!(second.git_dir, CanonicalPath::of(&separate).as_path());
    }
}
