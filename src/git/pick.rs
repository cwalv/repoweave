//! Copies of a commit onto a checkout, as `git cherry-pick` makes them.

use super::records::{commit_id, failed};
use super::{git_command, GitVcs};
use crate::vcs::{CommitId, VcsError};
use std::path::Path;

impl GitVcs {
    /// Where git's sequence last left the checkout, and the commit it is to
    /// pick next, or stopped at.
    pub(super) fn sequence_left(
        checkout: &Path,
        private_dir: &Path,
    ) -> Result<(Option<CommitId>, Option<CommitId>), VcsError> {
        let read = |name| std::fs::read_to_string(private_dir.join("sequencer").join(name));
        let left_at = read("abort-safety").ok();
        let todo = read("todo").unwrap_or_default();
        let next = todo.lines().find_map(|line| {
            let mut words = line.split_whitespace();
            words.next().filter(|word| matches!(*word, "pick" | "p"))?;
            words.next()
        });
        let next = next.map(|named| {
            let args = ["rev-parse", "--verify", &format!("{named}^{{commit}}")];
            commit_id(&Self::run_trimmed(args, checkout)?, &args, checkout)
        });
        Ok((
            left_at.and_then(|id| CommitId::parse(id.trim()).ok()),
            next.transpose()?,
        ))
    }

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
