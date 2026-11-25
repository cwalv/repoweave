//! Merges, as git computes them: as trees by `merge-tree --write-tree`, and in
//! a checkout stopped before its commit where a conflict is the operator's.

use super::records::{commit_id, failed, FALLBACK_IDENTITY};
use super::{
    derived_content_git_args, git_command, local_branch, lock_driver_held_args, merge_keeps,
    nul_terminated_fields, GitVcs, Kept,
};
use crate::vcs::{CommitId, DerivedContentPolicy, Merged, RawRefName, RefMerge, TreeId, VcsError};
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
        Ok(Merged {
            tree: TreeId::from_object_name(&tree),
            conflicts,
        })
    }

    pub(super) fn begin_checkout_merge(
        checkout: &Path,
        other: &CommitId,
        derived: DerivedContentPolicy,
    ) -> Result<Vec<String>, VcsError> {
        let args = [
            "merge",
            "--no-commit",
            "--no-ff",
            "--no-edit",
            other.as_str(),
        ];
        let head = Self::head_commit(checkout)?;
        let held = match merge_keeps(checkout, &derived, &head, other)? {
            None => lock_driver_held_args().to_vec(),
            kept => derived_content_git_args(kept),
        };
        let output = git_command()
            .args(held)
            .args(args)
            .current_dir(checkout)
            .output()
            .map_err(|e| VcsError::io(format!("failed to spawn git {args:?}"), e))?;
        if output.status.success() {
            return Ok(Vec::new());
        }
        let unmerged = Self::unmerged(checkout)?;
        if !unmerged.is_empty() {
            return Ok(unmerged);
        }
        let replayed = Self::resolved_by_a_recorded_resolution(checkout)?;
        if replayed.is_empty() || Self::merge_head(checkout)?.is_none() {
            return Err(failed(
                &args,
                checkout,
                String::from_utf8_lossy(&output.stderr).into_owned(),
            ));
        }
        Ok(replayed)
    }

    /// The paths a stopped merge conflicted in that git's own record of
    /// earlier resolutions (`rerere.autoupdate`) resolved and staged, so none
    /// is left unmerged.
    fn resolved_by_a_recorded_resolution(checkout: &Path) -> Result<Vec<String>, VcsError> {
        let mut paths: Vec<String> = Self::run(["ls-files", "--resolve-undo", "-z"], checkout)?
            .split('\0')
            .filter_map(|record| record.split_once('\t').map(|(_, path)| path.to_owned()))
            .collect();
        paths.dedup();
        Ok(paths)
    }

    pub(super) fn unmerged(checkout: &Path) -> Result<Vec<String>, VcsError> {
        Ok(nul_terminated_fields(&Self::run(
            ["diff", "--name-only", "--diff-filter=U", "-z"],
            checkout,
        )?))
    }

    /// `(mode, blob, stage)` of each index entry `path` holds at a stage
    /// above zero.
    pub(super) fn stage_entries(
        checkout: &Path,
        path: &str,
    ) -> Result<Vec<(String, String, String)>, VcsError> {
        let listed = Self::run(["ls-files", "-u", "-z", "--", path], checkout)?;
        Ok(nul_terminated_fields(&listed)
            .iter()
            .filter_map(|record| {
                let (meta, _) = record.split_once('\t')?;
                let mut fields = meta.split_whitespace().map(str::to_owned);
                Some((fields.next()?, fields.next()?, fields.next()?))
            })
            .collect())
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

    fn commit_tree_of(
        repo: &Path,
        tree: &str,
        first: &CommitId,
        second: &CommitId,
        message: &str,
    ) -> Result<CommitId, VcsError> {
        let args = [
            "commit-tree",
            tree,
            "-p",
            first.as_str(),
            "-p",
            second.as_str(),
            "-m",
            message,
        ];
        let fallback: &[(&str, &str)] = if Self::has_identity(repo)? {
            &[]
        } else {
            &FALLBACK_IDENTITY
        };
        let written = Self::run_bytes_in(&args, repo, &[], fallback)?;
        commit_id(&String::from_utf8_lossy(&written), &args, repo)
    }

    pub(super) fn commit_staged_merge(
        checkout: &Path,
        first: &CommitId,
        second: &CommitId,
        message: &str,
    ) -> Result<CommitId, VcsError> {
        let tree = Self::run_trimmed(["write-tree"], checkout)?;
        let commit = Self::commit_tree_of(checkout, &tree, first, second, message)?;
        Self::run(["update-ref", "HEAD", commit.as_str()], checkout)?;
        Self::run(["merge", "--quit"], checkout)?;
        Ok(commit)
    }

    pub(super) fn merge_commit_as_refs(
        &self,
        repo: &Path,
        first: &CommitId,
        second: &CommitId,
        message: &str,
        derived: DerivedContentPolicy,
    ) -> Result<RefMerge, VcsError> {
        let (ours, theirs) = match derived.resolution() {
            crate::vcs::DerivedContentResolution::KeepIncoming { incoming }
                if incoming == first =>
            {
                (second, first)
            }
            _ => (first, second),
        };
        let kept = merge_keeps(repo, &derived, ours, theirs)?;
        let merged = Self::merge_tree_resolving(repo, ours, theirs, kept)?;
        if !merged.conflicts.is_empty() {
            return Ok(RefMerge::Conflicted {
                paths: merged.conflicts,
            });
        }
        Ok(RefMerge::Merged(Self::commit_tree_of(
            repo,
            merged.tree.as_str(),
            first,
            second,
            message,
        )?))
    }

    pub(super) fn update_branch_ref(
        repo: &Path,
        branch: &RawRefName,
        expected: &CommitId,
        to: &CommitId,
    ) -> Result<(), VcsError> {
        Self::run(
            [
                "update-ref",
                &local_branch(branch.as_str()),
                to.as_str(),
                expected.as_str(),
            ],
            repo,
        )
        .map(|_| ())
    }
}
