//! Copies of a commit onto a checkout, as `git cherry-pick` makes them.

use super::records::{commit_id, failed};
use super::{git_command, GitVcs};
use crate::vcs::{CommitId, VcsError};
use std::path::Path;

impl GitVcs {
    pub(super) fn cherry_pick_head(checkout: &Path) -> Result<Option<CommitId>, VcsError> {
        let args = ["rev-parse", "-q", "--verify", "CHERRY_PICK_HEAD^{commit}"];
        let output = git_command()
            .args(args)
            .current_dir(checkout)
            .output()
            .map_err(|e| VcsError::io(format!("failed to spawn git {args:?}"), e))?;
        if !output.status.success() {
            return Ok(None);
        }
        commit_id(&String::from_utf8_lossy(&output.stdout), &args, checkout).map(Some)
    }

    pub(super) fn commit_message_without(
        repo: &Path,
        commit: &CommitId,
        keys: &[&str],
    ) -> Result<String, VcsError> {
        let message = Self::run(["log", "-1", "--format=%B", commit.as_str(), "--"], repo)?;
        let kept: Vec<&str> = message
            .lines()
            .filter(|line| {
                !keys.iter().any(|key| {
                    line.strip_prefix(key)
                        .is_some_and(|rest| rest.starts_with(':'))
                })
            })
            .collect();
        Ok(kept.join("\n").trim_end().to_owned())
    }

    pub(super) fn index_matches_head(checkout: &Path) -> Result<bool, VcsError> {
        let args = ["diff-index", "--cached", "--quiet", "HEAD", "--"];
        let output = git_command()
            .args(args)
            .current_dir(checkout)
            .output()
            .map_err(|e| VcsError::io(format!("failed to spawn git {args:?}"), e))?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(failed(
                &args,
                checkout,
                String::from_utf8_lossy(&output.stderr).into_owned(),
            )),
        }
    }
}
