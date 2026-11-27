//! A checkout's files placed by a [`Placer`], then verified against what the
//! checkout records, each placed path that does not hold it kept first and
//! written again.

use super::linked::{branch_of, head_of, source_of};
use super::{executable_bit_matches, nul_terminated, whole_state, GitVcs, IndexEntry};
use crate::vcs::{Placed, Placer, Placing, TrackedFile, TrackedFileKind, VcsError};
use std::collections::BTreeSet;
use std::path::Path;

/// The pause points of a placement run inside a create's bracket.
pub(super) struct Points {
    pub(super) placing: &'static str,
    pub(super) filled: &'static str,
    pub(super) verified: &'static str,
}

pub(super) const CREATE: Points = Points {
    placing: "create-placing",
    filled: "create-filled",
    verified: "create-verified",
};

impl GitVcs {
    pub(super) fn tracked_in(workspace: &Path) -> Result<Vec<TrackedFile>, VcsError> {
        Self::describe(workspace, &Self::index_entries(workspace)?)
    }

    /// Of `paths`, the files in `workspace` holding exactly the bytes and the
    /// executable bit a checkout writes for them, right now: each candidate
    /// hashed unfiltered and compared with the index's blob, since a view's
    /// edits compare after normalizing line endings.
    pub(super) fn holding(
        workspace: &Path,
        paths: &[String],
    ) -> Result<Vec<TrackedFile>, VcsError> {
        let asked: BTreeSet<&str> = paths.iter().map(String::as_str).collect();
        let entries: Vec<IndexEntry> = Self::index_entries(workspace)?
            .into_iter()
            .filter(|e| asked.contains(e.path.as_str()))
            .collect();
        let candidates: Vec<(String, TrackedFile)> = entries
            .iter()
            .zip(Self::describe(workspace, &entries)?)
            .filter(|(_, file)| match &file.kind {
                TrackedFileKind::File {
                    executable,
                    identity: Some(_),
                } => std::fs::symlink_metadata(workspace.join(&file.path)).is_ok_and(|meta| {
                    meta.file_type().is_file() && executable_bit_matches(&meta, *executable)
                }),
                _ => false,
            })
            .map(|(entry, file)| (entry.blob.clone(), file))
            .collect();
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let paths: Vec<&str> = candidates.iter().map(|(_, f)| f.path.as_str()).collect();
        let hashes = Self::unfiltered_hashes(workspace, &paths)?;
        Ok(candidates
            .into_iter()
            .zip(hashes)
            .filter(|((blob, _), hash)| blob == hash)
            .map(|((_, file), _)| file)
            .collect())
    }

    /// Write every tracked file `workspace` records that is missing, leave
    /// every present one as it is, and run the hook the VCS's own checkout
    /// runs. Only the missing paths are named: `checkout-index -a` exits 1 for
    /// every file already present, so its status cannot tell a placed file
    /// from a failed write.
    pub(super) fn write_missing(workspace: &Path) -> Result<(), VcsError> {
        let missing: Vec<String> = Self::index_entries(workspace)?
            .into_iter()
            .map(|e| e.path)
            .filter(|p| std::fs::symlink_metadata(workspace.join(p)).is_err())
            .collect();
        if !missing.is_empty() {
            Self::run_with_stdin(
                ["checkout-index", "-u", "-z", "--stdin"],
                workspace,
                &nul_terminated(missing.iter().map(String::as_str)),
            )?;
        }
        Self::run(["update-index", "-q", "--refresh"], workspace)?;
        Self::run_post_checkout_hook(workspace)
    }

    /// Write `paths` in `workspace` again from what it records, replacing
    /// what is there.
    pub(super) fn write_again(workspace: &Path, paths: &[String]) -> Result<(), VcsError> {
        if paths.is_empty() {
            return Ok(());
        }
        Self::run_with_stdin(
            ["checkout-index", "-f", "-u", "-z", "--stdin"],
            workspace,
            &nul_terminated(paths.iter().map(String::as_str)),
        )
        .map(|_| ())
    }

    /// Have `placer` place what it can of the files `dir` records (of `only`,
    /// where given, those holding the record), write the rest where `placing`
    /// is into an empty checkout, then verify every placed path: each that
    /// does not hold the record is kept first, in one backup, and written
    /// again.
    pub(super) fn populate(
        dir: &Path,
        placer: &mut dyn Placer,
        placing: Placing,
        only: Option<&[String]>,
        points: Option<&Points>,
    ) -> Result<Placed, VcsError> {
        let pause = |point: fn(&Points) -> &'static str| {
            if let Some(points) = points {
                crate::test_pause::point(point(points));
            }
        };
        let tracked = Self::tracked_in(dir)?;
        let offered: Vec<&TrackedFile> = match only {
            None => tracked.iter().collect(),
            Some(only) => {
                let only: BTreeSet<&str> = only.iter().map(String::as_str).collect();
                tracked
                    .iter()
                    .filter(|f| only.contains(f.path.as_str()))
                    .collect()
            }
        };
        let shareable: Vec<String> = offered
            .iter()
            .filter(|f| f.identity().is_some())
            .map(|f| f.path.clone())
            .collect();
        let wanted: Vec<&TrackedFile> = match placing {
            Placing::IntoEmpty => offered
                .iter()
                .copied()
                .filter(|f| f.identity().is_some())
                .collect(),
            Placing::OverIntact if shareable.is_empty() => Vec::new(),
            Placing::OverIntact => {
                let intact: BTreeSet<String> = Self::holding(dir, &shareable)?
                    .into_iter()
                    .map(|f| f.path)
                    .collect();
                offered
                    .iter()
                    .copied()
                    .filter(|f| intact.contains(&f.path))
                    .collect()
            }
        };
        placer.plan(dir, &wanted, placing, &|at, paths| Self::holding(at, paths));
        let mut placed: Vec<String> = Vec::new();
        for file in &wanted {
            if placer.place(dir, &file.path, placing) {
                placed.push(file.path.clone());
                if placed.len() == 1 {
                    pause(|p| p.placing);
                }
            }
        }
        if placing == Placing::IntoEmpty {
            Self::write_missing(dir)?;
        }
        pause(|p| p.filled);
        let holding: BTreeSet<String> = match placed.is_empty() {
            true => BTreeSet::new(),
            false => Self::holding(dir, &placed)?
                .into_iter()
                .map(|f| f.path)
                .collect(),
        };
        let (kept, mismatched): (Vec<String>, Vec<String>) =
            placed.into_iter().partition(|path| holding.contains(path));
        let backup = match mismatched.is_empty() {
            true => None,
            false => {
                let (backup, _) = whole_state::keep_whole_state_now(
                    dir,
                    &source_of(branch_of(dir).as_ref()),
                    None,
                    head_of(dir).as_ref(),
                    &[],
                )?;
                Self::write_again(dir, &mismatched)?;
                Some(backup)
            }
        };
        pause(|p| p.verified);
        Ok(Placed {
            written: offered.len() - kept.len(),
            kept,
            backup,
        })
    }
}
