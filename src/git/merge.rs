//! Merges, as git computes them: as trees by `merge-tree --write-tree`, and in
//! a checkout stopped before its commit where a conflict is the operator's.

use super::records::{commit_id, failed};
use super::{
    derived_content_git_args, git_command, local_branch, lock_driver_held_args, GitVcs, Kept,
    RESTORED,
};
use crate::vcs::{CommitId, Merged, RawRefName, TreeId, VcsError};
use std::path::Path;

impl GitVcs {
    /// `merge-tree` of `theirs` into `ours`, with `kept` in force for the
    /// paths `ours` declares derived.
    pub(super) fn merge_tree_resolving(
        repo: &Path,
        ours: &CommitId,
        theirs: &CommitId,
        kept: Option<Kept>,
    ) -> Result<Merged, VcsError> {
        let mut args = vec!["merge-tree", "--write-tree", "--name-only", "-z"];
        args.extend([ours.as_str(), theirs.as_str()]);
        let (held, attributes_from) = match kept {
            Some(_) => (
                derived_content_git_args(kept),
                Some(format!("--attr-source={}", ours.as_str())),
            ),
            None => (lock_driver_held_args().to_vec(), None),
        };
        let output = git_command()
            .args(attributes_from)
            .args(held)
            .args(&args)
            .current_dir(repo)
            .output()
            .map_err(|e| VcsError::io(format!("failed to spawn git {args:?}"), e))?;
        let conflicted = match output.status.code() {
            Some(0) => false,
            Some(1) => true,
            _ => {
                return Err(failed(
                    &args,
                    repo,
                    String::from_utf8_lossy(&output.stderr).into_owned(),
                ))
            }
        };
        let mut fields = output
            .stdout
            .split(|byte| *byte == 0)
            .map(|field| String::from_utf8_lossy(field).into_owned());
        let tree = fields
            .next()
            .filter(|tree| !tree.is_empty())
            .ok_or_else(|| failed(&args, repo, "merge-tree printed no tree".to_owned()))?;
        let mut conflicts: Vec<String> = if conflicted {
            fields.take_while(|field| !field.is_empty()).collect()
        } else {
            Vec::new()
        };
        conflicts.dedup();
        let mut merged = Merged {
            tree: TreeId::from_object_name(&tree),
            conflicts,
            vcs_said: String::new(),
        };
        merged.vcs_said = String::from_utf8_lossy(&output.stderr).into_owned();
        Ok(merged)
    }

    pub(super) fn merge_head(checkout: &Path) -> Result<Option<CommitId>, VcsError> {
        let args = ["rev-parse", "-q", "--verify", "MERGE_HEAD"];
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

    pub(super) fn staged(checkout: &Path, path: &str) -> Result<Option<String>, VcsError> {
        let listed = Self::run_trimmed(["ls-files", "--stage", "--", path], checkout)?;
        if !listed
            .lines()
            .any(|line| line.split_whitespace().nth(2) == Some("0"))
        {
            return Ok(None);
        }
        Self::run(["show", &format!(":0:{path}")], checkout).map(Some)
    }

    /// The conflict-marker lines the index adds to HEAD, as `diff --check`'s
    /// own detection reports them: the path and the line.
    pub(super) fn staged_marker_lines(checkout: &Path) -> Result<Vec<(String, u32)>, VcsError> {
        let args = ["diff", "--cached", "--check"];
        let output = git_command()
            .args(args)
            .current_dir(checkout)
            .output()
            .map_err(|e| VcsError::io(format!("failed to spawn git {args:?}"), e))?;
        if !output.status.success() && output.status.code() != Some(2) {
            return Err(failed(
                &args,
                checkout,
                String::from_utf8_lossy(&output.stderr).into_owned(),
            ));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Ok(text
            .lines()
            .filter_map(|line| {
                let located = line.strip_suffix(": leftover conflict marker")?;
                let (path, number) = located.rsplit_once(':')?;
                Some((path.to_owned(), number.parse().ok()?))
            })
            .collect())
    }

    /// Abort's move back of a branch no checkout is on.
    pub(super) fn update_branch_ref(
        repo: &Path,
        branch: &RawRefName,
        expected: &CommitId,
        to: &CommitId,
    ) -> Result<(), VcsError> {
        Self::run(
            [
                "update-ref",
                "-m",
                RESTORED,
                &local_branch(branch.as_str()),
                to.as_str(),
                expected.as_str(),
            ],
            repo,
        )
        .map(|_| ())
    }
}
