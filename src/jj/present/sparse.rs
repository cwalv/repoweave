//! The paths a checkout holds no file for: those git's sparse set leaves out,
//! and a submodule's pointer both sides moved. jj hears of them as its own
//! sparse patterns, so that it neither writes one nor reads it as deleted.

use super::index::{self, Entries, Stages};
use crate::jj::{by_git, failed, pending, OrFailed};
use crate::vcs::VcsError;
use gix::bstr::ByteSlice as _;
use gix::index::entry::{Flags, Mode, Stage};
use jj_lib::commit::Commit;
use jj_lib::matchers::{Matcher as _, PrefixMatcher};
use jj_lib::repo_path::{RepoPath, RepoPathBuf};
use jj_lib::working_copy::LockedWorkingCopy;
use pollster::FutureExt as _;
use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

const HOLD: &str = "hold jj to the files git holds";

/// Whether anything stands at `path` of the checkout at `top` itself.
pub(in crate::jj) fn stands(top: &Path, path: &str) -> bool {
    index::cut_off_by(top, path).is_none() && top.join(path).symlink_metadata().is_ok()
}

fn has_rules(repo: &gix::Repository) -> bool {
    let rules = repo.git_dir().join("info").join("sparse-checkout");
    repo.config_snapshot().boolean("core.sparseCheckout") == Some(true) && rules.is_file()
}

/// The paths git writes no file for: those `index` marks skip-worktree, and
/// those of `gains` it does not hold that the sparse rules leave out.
pub(in crate::jj) fn outside<'a>(
    repo: &gix::Repository,
    index: &gix::index::File,
    gains: impl IntoIterator<Item = &'a String>,
) -> Result<BTreeSet<String>, VcsError> {
    outside_once(repo, index, gains, &BTreeSet::new())
}

/// [`outside`], once the files at `cleared` are gone.
fn outside_once<'a>(
    repo: &gix::Repository,
    index: &gix::index::File,
    gains: impl IntoIterator<Item = &'a String>,
    cleared: &BTreeSet<String>,
) -> Result<BTreeSet<String>, VcsError> {
    let mut outside = index::skipped(index);
    if has_rules(repo) {
        let top = repo.workdir().expect("a checkout has files");
        let new: Vec<&str> = gains
            .into_iter()
            .map(String::as_str)
            .filter(|path| {
                let held = index.entry_by_path_and_stage((*path).into(), Stage::Unconflicted);
                held.is_none() && (cleared.contains(*path) || !stands(top, path))
            })
            .collect();
        outside.extend(by_git::left_out_by_sparse_rules(top, &new)?);
    }
    Ok(outside)
}

/// The files of `unresolved` paths the sparse rules leave out: git writes such
/// a file for as long as its conflict lasts.
pub(in crate::jj) fn standing_left_out<'a>(
    repo: &gix::Repository,
    unresolved: impl Iterator<Item = &'a String>,
) -> Result<BTreeSet<String>, VcsError> {
    if !has_rules(repo) {
        return Ok(BTreeSet::new());
    }
    let top = repo.workdir().expect("a checkout has files");
    let is_file = |path: &str| {
        let meta = top.join(path).symlink_metadata();
        meta.is_ok_and(|meta| !meta.is_dir()) && stands(top, path)
    };
    let written: Vec<&str> = unresolved
        .map(String::as_str)
        .filter(|path| is_file(path))
        .collect();
    by_git::left_out_by_sparse_rules(top, &written)
}

/// Mark skip-worktree what the sparse rules leave out and no file stands for.
/// A `jj` command writes the index without that mark, and git then reads
/// each such path as deleted.
pub(in crate::jj) fn mark_left_out(repo: &gix::Repository) -> Result<(), VcsError> {
    if !has_rules(repo) || !mark_in(repo, &mut index::open(repo)?)? {
        return Ok(());
    }
    let hold = pending::enter(repo)?;
    let Some(_lock) = hold.lock(&repo.index_path())? else {
        return Ok(());
    };
    let mut index = index::open(repo)?;
    match mark_in(repo, &mut index)? {
        true => index::write(repo, &mut index),
        false => Ok(()),
    }
}

/// [`mark_left_out`] in `index` alone; whether it marked any path.
pub(super) fn mark_in(
    repo: &gix::Repository,
    index: &mut gix::index::File,
) -> Result<bool, VcsError> {
    if !has_rules(repo) {
        return Ok(false);
    }
    let top = repo.workdir().expect("a checkout has files");
    let absent: Vec<String> = index
        .entries()
        .iter()
        .filter(|e| e.stage() == Stage::Unconflicted && !e.flags.contains(Flags::SKIP_WORKTREE))
        .map(|e| e.path(index).to_string())
        .filter(|path| !stands(top, path))
        .collect();
    let absent: Vec<&str> = absent.iter().map(String::as_str).collect();
    let left_out = by_git::left_out_by_sparse_rules(top, &absent)?;
    for (entry, path) in index.entries_mut_with_paths() {
        if path.to_str().is_ok_and(|path| left_out.contains(path)) {
            entry.flags |= Flags::SKIP_WORKTREE | Flags::EXTENDED;
        }
    }
    Ok(!left_out.is_empty())
}

/// Whether a side of the conflict is a submodule's commit.
pub(in crate::jj) fn is_pointer(stages: &Stages) -> bool {
    let mut sides = stages.iter().flatten();
    sides.any(|(mode, _)| *mode == Mode::COMMIT)
}

/// The paths of a checkout, by whether it is to hold a file for each.
pub(in crate::jj) struct FileSet {
    /// Left empty where nothing is `outside`.
    inside: BTreeSet<String>,
    outside: BTreeSet<String>,
}

impl FileSet {
    /// Of the checkout `index` is of once it has `gains` and is left with
    /// `conflicts`, the files at `cleared` gone. git writes an unresolved file
    /// wherever it lies, and leaves a submodule's directory as it stands.
    pub(in crate::jj) fn of<G: Borrow<Entries>>(
        repo: &gix::Repository,
        index: &gix::index::File,
        gains: impl FnOnce() -> Result<G, VcsError>,
        conflicts: &BTreeMap<String, Stages>,
        cleared: &BTreeSet<String>,
    ) -> Result<Self, VcsError> {
        let leaves_out = has_rules(repo)
            || conflicts.values().any(is_pointer)
            || !index::skipped(index).is_empty();
        if !leaves_out {
            return Ok(Self {
                inside: BTreeSet::new(),
                outside: BTreeSet::new(),
            });
        }
        let gains = gains()?;
        let gains: &Entries = gains.borrow();
        let gained = || gains.keys().chain(conflicts.keys());
        let mut outside = outside_once(repo, index, gained(), cleared)?;
        for (path, stages) in conflicts {
            match is_pointer(stages) {
                true => outside.insert(path.clone()),
                false => outside.remove(path),
            };
        }
        let mut inside = BTreeSet::new();
        if !outside.is_empty() {
            let held = index.entries().iter().map(|e| e.path(index).to_string());
            inside.extend(held.chain(gained().cloned()));
            inside.retain(|path| !outside.contains(path));
        }
        Ok(Self { inside, outside })
    }

    pub(in crate::jj) fn outside(&self) -> &BTreeSet<String> {
        &self.outside
    }

    fn told_by(&self, patterns: &[RepoPathBuf]) -> bool {
        if self.outside.is_empty() {
            return patterns.iter().any(|pattern| pattern.is_root());
        }
        let told = PrefixMatcher::new(patterns);
        let holds = |path: &String| {
            RepoPath::from_internal_string(path.as_str()).is_ok_and(|path| told.matches(path))
        };
        self.inside.iter().all(holds) && !self.outside.iter().any(holds)
    }

    /// The shortest prefixes that take in every path inside and none outside.
    fn patterns(&self) -> Vec<RepoPathBuf> {
        if self.outside.is_empty() {
            return vec![RepoPathBuf::root()];
        }
        let path = |path: &String| RepoPathBuf::from_internal_string(path.as_str()).ok();
        let outside: Vec<RepoPathBuf> = self.outside.iter().filter_map(path).collect();
        let divided: HashSet<&RepoPath> = outside.iter().flat_map(|p| p.ancestors()).collect();
        let shortest = |path: RepoPathBuf| {
            path.ancestors()
                .take_while(|above| !divided.contains(above))
                .last()
                .unwrap_or(&path)
                .to_owned()
        };
        let patterns: BTreeSet<RepoPathBuf> =
            self.inside.iter().filter_map(path).map(shortest).collect();
        patterns.into_iter().collect()
    }

    /// Have jj hold files for this set alone, on the tree of `on`; whether
    /// it held others.
    pub(in crate::jj) fn hold(
        &self,
        files: &mut dyn LockedWorkingCopy,
        on: &Commit,
    ) -> Result<bool, VcsError> {
        if self.told_by(files.sparse_patterns().or_failed(HOLD)?) {
            return Ok(false);
        }
        // jj writes and deletes files as its patterns change, edited ones too,
        // but only those of the tree it holds: here, none.
        let empty = on.store().root_commit().block_on();
        files.recover(&empty).block_on().or_failed(HOLD)?;
        let written = files
            .set_sparse_patterns(self.patterns())
            .block_on()
            .or_failed(HOLD)?;
        if written.added_files + written.removed_files + written.skipped_files > 0 {
            return Err(failed(HOLD, "jj wrote files of an empty tree"));
        }
        files.reset(on).block_on().or_failed(HOLD)?;
        Ok(true)
    }
}
