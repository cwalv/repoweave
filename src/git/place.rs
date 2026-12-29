//! A checkout's files placed by a [`Placer`], then verified against what the
//! checkout records, each placed path that does not hold it kept first and
//! written again.

use super::linked::{branch_of, head_of, source_of};
use super::{executable_bit_matches, nul_terminated, whole_state, GitVcs, IndexEntry};
use crate::vcs::{Placed, Placer, Placing, ShareableFile, TrackedFile, VcsError};
use std::collections::BTreeSet;
use std::path::Path;

/// Whether a placement runs inside a create's bracket, passing its pause
/// points.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Within {
    Create,
    Checkout,
}

impl GitVcs {
    pub(super) fn tracked_in(workspace: &Path) -> Result<Vec<TrackedFile>, VcsError> {
        Ok(Self::listed(&Self::index_entries(workspace)?))
    }

    #[cfg(test)]
    pub(super) fn shareable_in(workspace: &Path) -> Result<Vec<ShareableFile>, VcsError> {
        let entries = Self::index_entries(workspace)?;
        Self::shareable(workspace, &entries.iter().collect::<Vec<_>>())
    }

    /// Of `paths`, the files in `workspace` holding exactly the bytes and the
    /// executable bit a checkout writes for them, right now.
    #[cfg(test)]
    pub(super) fn holding(
        workspace: &Path,
        paths: &[String],
    ) -> Result<Vec<ShareableFile>, VcsError> {
        let asked: BTreeSet<&str> = paths.iter().map(String::as_str).collect();
        let entries = Self::index_entries(workspace)?;
        let offered: Vec<&IndexEntry> = entries
            .iter()
            .filter(|e| asked.contains(e.path.as_str()))
            .collect();
        let shareable = Self::shareable(workspace, &offered)?;
        Self::holding_wanted(workspace, &shareable.iter().collect::<Vec<_>>())
    }

    /// Of `wanted`, the files in `workspace` holding exactly the bytes and
    /// the executable bit a checkout writes for them: each file hashed
    /// unfiltered and compared with the blob its identity was minted from,
    /// since a view's edits compare after normalizing line endings. That blob
    /// is one a checkout writes verbatim, so the comparison needs nothing from
    /// `workspace`'s own index.
    pub(super) fn holding_wanted(
        workspace: &Path,
        wanted: &[&ShareableFile],
    ) -> Result<Vec<ShareableFile>, VcsError> {
        let candidates: Vec<(&str, &ShareableFile)> = wanted
            .iter()
            .filter(|file| {
                std::fs::symlink_metadata(workspace.join(&file.path)).is_ok_and(|meta| {
                    meta.file_type().is_file() && executable_bit_matches(&meta, file.executable)
                })
            })
            .map(|file| {
                (
                    file.identity.minted().split(' ').next().unwrap_or(""),
                    *file,
                )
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

    /// [`write_missing_of`](Self::write_missing_of) all that `workspace` records, and
    /// then the hook that the VCS's own checkout runs.
    #[cfg(test)]
    pub(super) fn write_missing(workspace: &Path) -> Result<(), VcsError> {
        Self::write_missing_of(workspace, &Self::index_entries(workspace)?)?;
        Self::run_post_checkout_hook(workspace)
    }

    /// Write every tracked file `workspace` records that is missing, and leave
    /// every present one as it is. Only the missing paths are named:
    /// `checkout-index -a` exits 1 for every file already present, so its status
    /// cannot tell a placed file from a failed write.
    fn write_missing_of(workspace: &Path, entries: &[IndexEntry]) -> Result<(), VcsError> {
        let missing: Vec<String> = entries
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
        Self::run(["update-index", "-q", "--refresh"], workspace).map(drop)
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
        let entries = Self::index_entries(dir)?;
        let offered: Vec<&IndexEntry> = match only {
            None => entries.iter().collect(),
            Some(only) => {
                let only: BTreeSet<&str> = only.iter().map(String::as_str).collect();
                entries
                    .iter()
                    .filter(|e| only.contains(e.path.as_str()))
                    .collect()
            }
        };
        let shareable = Self::shareable(dir, &offered)?;
        let shareable: Vec<&ShareableFile> = shareable.iter().collect();
        let wanted: Vec<&ShareableFile> = match placing {
            Placing::IntoEmpty => shareable.clone(),
            Placing::OverIntact => {
                let intact: BTreeSet<String> = Self::holding_wanted(dir, &shareable)?
                    .into_iter()
                    .map(|f| f.path)
                    .collect();
                shareable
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
            Self::write_missing_of(dir, &entries)?;
        }
        if in_create {
            Self::run_post_checkout_hook(dir)?;
            crate::test_pause::point("create-filled");
        }
        let placed_paths: BTreeSet<&str> = placed.iter().map(String::as_str).collect();
        let placed_files: Vec<&ShareableFile> = wanted
            .iter()
            .copied()
            .filter(|f| placed_paths.contains(f.path.as_str()))
            .collect();
        let holding: BTreeSet<String> = Self::holding_wanted(dir, &placed_files)?
            .into_iter()
            .map(|f| f.path)
            .collect();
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
