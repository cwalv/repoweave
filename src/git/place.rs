//! A checkout's files placed by a [`Placer`], then verified against what the
//! checkout records, each placed path that does not hold it kept first and
//! written again.

use super::linked::{branch_of, head_of, source_of};
use super::{executable_bit_matches, nul_terminated, whole_state, GitVcs, IndexEntry};
use crate::vcs::{Placed, Placer, Placing, TrackedFile, TrackedFileKind, VcsError};
use std::collections::BTreeSet;
use std::path::Path;

/// What a checkout's index recorded when a placement began, with each entry
/// described, so one read serves every step of the placement.
struct Recorded {
    entries: Vec<IndexEntry>,
    tracked: Vec<TrackedFile>,
}

/// Whether a placement runs inside a create's bracket, passing its pause
/// points.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Within {
    Create,
    Checkout,
}

impl GitVcs {
    pub(super) fn tracked_in(workspace: &Path) -> Result<Vec<TrackedFile>, VcsError> {
        Self::describe(workspace, &Self::index_entries(workspace)?)
    }

    fn recorded_in(workspace: &Path) -> Result<Recorded, VcsError> {
        let entries = Self::index_entries(workspace)?;
        let tracked = Self::describe(workspace, &entries)?;
        Ok(Recorded { entries, tracked })
    }

    /// Of `paths`, the files in `workspace` holding exactly the bytes and the
    /// executable bit a checkout writes for them, right now: each candidate
    /// hashed unfiltered and compared with the index's blob, since a view's
    /// edits compare after normalizing line endings.
    #[cfg(test)]
    pub(super) fn holding(
        workspace: &Path,
        paths: &[String],
    ) -> Result<Vec<TrackedFile>, VcsError> {
        Self::holding_of(workspace, &Self::recorded_in(workspace)?, paths)
    }

    fn holding_of(
        workspace: &Path,
        recorded: &Recorded,
        paths: &[String],
    ) -> Result<Vec<TrackedFile>, VcsError> {
        let asked: BTreeSet<&str> = paths.iter().map(String::as_str).collect();
        let candidates: Vec<(String, TrackedFile)> = recorded
            .entries
            .iter()
            .zip(&recorded.tracked)
            .filter(|(entry, _)| asked.contains(entry.path.as_str()))
            .map(|(entry, file)| (entry, file.clone()))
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

    /// Of `wanted`, the files in `workspace` holding exactly the bytes and
    /// the executable bit a checkout writes for them: each file hashed
    /// unfiltered and compared with the blob its identity was minted from.
    /// `wanted` carries an identity only where a checkout writes the blob
    /// verbatim, so the comparison needs nothing from `workspace`'s own index.
    pub(super) fn holding_wanted(
        workspace: &Path,
        wanted: &[&TrackedFile],
    ) -> Result<Vec<TrackedFile>, VcsError> {
        let candidates: Vec<(&str, &TrackedFile)> = wanted
            .iter()
            .filter_map(|file| match &file.kind {
                TrackedFileKind::File {
                    executable,
                    identity: Some(identity),
                } => std::fs::symlink_metadata(workspace.join(&file.path))
                    .is_ok_and(|meta| {
                        meta.file_type().is_file() && executable_bit_matches(&meta, *executable)
                    })
                    .then(|| (identity.minted().split(' ').next().unwrap_or(""), *file)),
                _ => None,
            })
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
            .map(|((_, file), _)| file.clone())
            .collect())
    }

    /// Write every tracked file `workspace` records that is missing, leave
    /// every present one as it is, and run the hook the VCS's own checkout
    /// runs. Only the missing paths are named: `checkout-index -a` exits 1 for
    /// every file already present, so its status cannot tell a placed file
    /// from a failed write.
    #[cfg(test)]
    pub(super) fn write_missing(workspace: &Path) -> Result<(), VcsError> {
        Self::write_missing_of(workspace, &Self::recorded_in(workspace)?)
    }

    fn write_missing_of(workspace: &Path, recorded: &Recorded) -> Result<(), VcsError> {
        let missing: Vec<String> = recorded
            .entries
            .iter()
            .map(|e| e.path.clone())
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
    /// does not hold the record is kept first, in one restore point, and written
    /// again.
    pub(super) fn populate(
        dir: &Path,
        placer: &mut dyn Placer,
        placing: Placing,
        only: Option<&[String]>,
        within: Within,
    ) -> Result<Placed, VcsError> {
        let in_create = within == Within::Create;
        let recorded = Self::recorded_in(dir)?;
        let tracked = &recorded.tracked;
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
                let intact: BTreeSet<String> = Self::holding_of(dir, &recorded, &shareable)?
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
        placer.plan(dir, &wanted, placing, &|at, wanted| {
            Self::holding_wanted(at, wanted)
        });
        let mut placed: Vec<String> = Vec::new();
        for file in &wanted {
            if placer.place(dir, &file.path, placing) {
                placed.push(file.path.clone());
                if placed.len() == 1 && in_create {
                    crate::test_pause::point("create-placing");
                }
            }
        }
        if placing == Placing::IntoEmpty {
            Self::write_missing_of(dir, &recorded)?;
        }
        if in_create {
            crate::test_pause::point("create-filled");
        }
        let holding: BTreeSet<String> = match placed.is_empty() {
            true => BTreeSet::new(),
            false => Self::holding_of(dir, &recorded, &placed)?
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
        if in_create {
            crate::test_pause::point("create-verified");
        }
        Ok(Placed {
            written: offered.len() - kept.len(),
            kept,
            backup,
        })
    }
}
