//! A checkout's sparse set, which jj's working copy knows nothing of: the
//! files a move would write for paths git marks skip-worktree are taken back.

use super::index;
use crate::jj::OrFailed;
use crate::vcs::VcsError;
use std::path::Path;

/// The skip-worktree paths no file stands for.
pub(in crate::jj) fn absent(repo: &gix::Repository) -> Result<Vec<String>, VcsError> {
    let top = repo.workdir().expect("a checkout has files");
    let state = index::open(repo)?;
    Ok(index::skipped(&state)
        .into_iter()
        .filter(|path| top.join(path).symlink_metadata().is_err())
        .collect())
}

/// Remove what a move wrote at `absent` paths, and the directories left empty.
pub(in crate::jj) fn take_back(top: &Path, absent: &[String]) -> Result<(), VcsError> {
    for path in absent {
        let at = top.join(path);
        if at.symlink_metadata().is_err() {
            continue;
        }
        std::fs::remove_file(&at).or_failed("leave a path outside the sparse set unwritten")?;
        let mut dir = at.parent();
        while let Some(d) = dir.filter(|d| *d != top) {
            if std::fs::remove_dir(d).is_err() {
                break;
            }
            dir = d.parent();
        }
    }
    Ok(())
}
