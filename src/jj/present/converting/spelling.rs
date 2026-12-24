//! jj's working copy where the disk does not tell the names of a tree apart as
//! git does. jj takes a name the disk spells otherwise for a deletion, and
//! skips a file it is to write where another stands, though the same move
//! takes that one away.

use super::{lock, Below, LockedCopy};
use crate::jj::engine::tree_value;
use crate::jj::present::index;
use crate::jj::present::names::{occupied, Names};
use crate::jj::OrFailed;
use crate::vcs::VcsError;
use futures::StreamExt as _;
use gix::index::entry::Stage;
use jj_lib::backend::TreeValue;
use jj_lib::commit::Commit;
use jj_lib::matchers::EverythingMatcher;
use jj_lib::merge::Merge;
use jj_lib::merged_tree::MergedTree;
use jj_lib::merged_tree_builder::MergedTreeBuilder;
use jj_lib::repo_path::RepoPathBuf;
use jj_lib::working_copy::{CheckoutError, CheckoutStats};
use pollster::FutureExt as _;
use std::collections::BTreeSet;
use std::path::Path;

const WHAT: &str = "write the files";

fn in_jj(path: &str) -> Result<RepoPathBuf, VcsError> {
    RepoPathBuf::from_internal_string(path).or_failed("name a file to jj")
}

fn without<'p>(
    tree: &MergedTree,
    paths: impl IntoIterator<Item = &'p String>,
) -> Result<MergedTree, VcsError> {
    let mut builder = MergedTreeBuilder::new(tree.clone());
    for path in paths {
        builder.set_or_remove(in_jj(path)?, None);
    }
    builder.write_tree().block_on().or_failed("write a tree")
}

/// The files, not nested repositories, of `to` that `from` has nothing of.
fn gained(from: &MergedTree, to: &MergedTree) -> Result<Vec<String>, VcsError> {
    let mut found = Vec::new();
    let mut moved = from.diff(to, &EverythingMatcher);
    while let Some(entry) = moved.next().block_on() {
        let values = entry.values.or_failed("compare two trees")?;
        let mut sides = values.after.iter().flatten();
        let nested = sides.any(|side| matches!(side, TreeValue::GitSubmodule(_)));
        if values.before.is_absent() && values.after.is_present() && !nested {
            found.push(entry.path.as_internal_file_string().to_owned());
        }
    }
    Ok(found)
}

fn paths_of(tree: &MergedTree) -> Result<Vec<String>, VcsError> {
    let mut found = Vec::new();
    let mut entries = tree.entries();
    while let Some((path, value)) = entries.next().block_on() {
        value.or_failed("read a tree")?;
        found.push(path.as_internal_file_string().to_owned());
    }
    Ok(found)
}

/// Remove `dir` as far as it holds nothing but directories.
fn remove_empty(dir: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            remove_empty(&entry.path());
        }
    }
    let _ = std::fs::remove_dir(dir);
}

fn not_written(e: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> CheckoutError {
    CheckoutError::Other {
        message: WHAT.to_owned(),
        err: e.into(),
    }
}

fn both(first: &CheckoutStats, second: &CheckoutStats) -> CheckoutStats {
    CheckoutStats {
        updated_files: first.updated_files + second.updated_files,
        added_files: first.added_files + second.added_files,
        removed_files: first.removed_files + second.removed_files,
        skipped_files: first.skipped_files + second.skipped_files,
    }
}

/// Which of the tree's paths have no file of their own, and which of the rest
/// may hold the text of one of those.
#[derive(Default)]
struct Shared {
    shadowed: BTreeSet<String>,
    unsure: BTreeSet<String>,
}

impl LockedCopy {
    /// `found`, a snapshot's tree, with each path the index names that jj
    /// missed only for how the disk spells it. One that is another path's file
    /// here stays as it was.
    pub(super) fn read_respelled(&self, found: MergedTree) -> Result<MergedTree, VcsError> {
        let top = &self.below.dir;
        let was = self.below.in_real(&self.at);
        let mut shadowed = lock(&self.below.shadowed);
        shadowed.clear();
        let mut missed = gained(&found, &was)?;
        missed.retain(|path| occupied(top, path));
        if missed.is_empty() {
            return Ok(found);
        }
        let git = self.below.git()?;
        let index = index::open(&git)?;
        let named: BTreeSet<String> = index
            .entries()
            .iter()
            .map(|entry| entry.path(&index).to_string())
            .collect();
        let names = Names::new(top, &named);
        let mut files = index::Files::of(&git, &index)?;
        let mut kept = Vec::new();
        for path in missed.into_iter().filter(|path| named.contains(path)) {
            let Some(owner) = names.owner(&path) else {
                continue;
            };
            let at = in_jj(&path)?;
            let before = was.path_value(&at).block_on().or_failed("read a tree")?;
            let merged = index.entry_by_path_and_stage(path.as_str().into(), Stage::Unconflicted);
            let value = match owner == path && merged.is_some() {
                true => match files.stored(&path)? {
                    Some(file) => tree_value(&file),
                    None => continue,
                },
                false => None,
            };
            kept.push((at, value.map_or(before, Merge::normal)));
            if owner != path {
                shadowed.insert(path);
            }
        }
        // A tree takes a conflict only among as many sides as it has, and
        // `found` has fewer where it missed the last one.
        let in_conflict = kept.iter().any(|(_, value)| !value.is_resolved());
        let mut read = MergedTreeBuilder::new(if in_conflict {
            was.clone()
        } else {
            found.clone()
        });
        if in_conflict {
            let mut moved = was.diff(&found, &EverythingMatcher);
            while let Some(entry) = moved.next().block_on() {
                let after = entry.values.or_failed("compare two trees")?.after;
                read.set_or_remove_merge(entry.path, after)
                    .or_failed("snapshot the files")?;
            }
        }
        for (at, value) in kept {
            read.set_or_remove_merge(at, value)
                .or_failed("snapshot the files")?;
        }
        read.write_tree().block_on().or_failed("snapshot the files")
    }

    /// Bring the files to `to`: what the move takes away goes before what it
    /// adds, and of paths that are one file here, one is written.
    pub(super) async fn write_files(
        &mut self,
        to: &Commit,
    ) -> Result<CheckoutStats, CheckoutError> {
        let below = self.below.clone();
        let top = &below.dir;
        let tree = to.tree();
        let had_no_file = std::mem::take(&mut *lock(&below.shadowed));
        let from = without(&self.at, &had_no_file).map_err(not_written)?;
        if !had_no_file.is_empty() {
            self.stand_on(&from).await?;
        }
        let gained = gained(&from, &tree).map_err(not_written)?;
        let mut waits = gained.clone();
        waits.retain(|path| occupied(top, path));
        let mut stats = match waits.is_empty() {
            true => self.inner.check_out(to).await?,
            false => {
                let rest = without(&tree, &waits).map_err(not_written)?;
                let first = self.inner.check_out(&below.holding(&rest)).await?;
                below.parted()?;
                below.make_way(&waits, &rest, &tree).map_err(not_written)?;
                below.parted()?;
                both(&first, &self.inner.check_out(to).await?)
            }
        };
        if stats.skipped_files == 0 {
            return Ok(stats);
        }
        let shared = below.shared(&gained, &tree).map_err(not_written)?;
        if !shared.unsure.is_empty() {
            let written = without(&tree, &shared.shadowed).map_err(not_written)?;
            let rest = without(&written, &shared.unsure).map_err(not_written)?;
            self.stand_on(&written).await?;
            below.parted()?;
            self.inner.check_out(&below.holding(&rest)).await?;
            below.parted()?;
            let again = self.inner.check_out(&below.holding(&written)).await?;
            stats.skipped_files += again.skipped_files;
            self.stand_on(&tree).await?;
        }
        for path in shared.shadowed.difference(&had_no_file) {
            eprintln!(
                "warning: {}: {path} is not written: on this disk it is the file of another path \
                 of the same commit",
                top.display()
            );
        }
        let accounted = shared.shadowed.len() as u32;
        stats.skipped_files = stats.skipped_files.saturating_sub(accounted);
        *lock(&below.shadowed) = shared.shadowed;
        Ok(stats)
    }

    async fn stand_on(&mut self, tree: &MergedTree) -> Result<(), CheckoutError> {
        self.inner
            .reset(&self.below.holding(tree))
            .await
            .map_err(not_written)
    }
}

impl Below {
    /// Between two of the moves one write of the files comes to.
    fn parted(&self) -> Result<(), CheckoutError> {
        crate::jj::write::step("store-files-parted", &self.dir).map_err(not_written)
    }

    /// Remove what stands where `to` has the files `waits` and is no loss: a
    /// file that holds the same, and empty directories. The files now stand as
    /// `rest` has them.
    fn make_way(
        &self,
        waits: &[String],
        rest: &MergedTree,
        to: &MergedTree,
    ) -> Result<(), VcsError> {
        let git = self.git()?;
        let index = index::open(&git)?;
        let stay = paths_of(rest)?;
        let names = Names::new(&self.dir, &stay);
        let mut files = index::Files::of(&git, &index)?;
        for path in waits {
            let strangers = names.strangers(path);
            let wanted = to
                .path_value(&in_jj(path)?)
                .block_on()
                .or_failed("read a tree")?;
            let is_the_same = files
                .stored(path)?
                .and_then(|file| tree_value(&file))
                .is_some_and(|stands| Merge::normal(stands) == wanted);
            if !strangers.is_empty() && !is_the_same {
                continue;
            }
            for file in &strangers {
                std::fs::remove_file(self.dir.join(file)).or_failed(WHAT)?;
            }
            let at = self.dir.join(path);
            if at.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
                remove_empty(&at);
            }
        }
        Ok(())
    }

    /// How the paths of `tree` share the files that stand, looked for at those
    /// just `gained`.
    fn shared(&self, gained: &[String], tree: &MergedTree) -> Result<Shared, VcsError> {
        let paths = paths_of(tree)?;
        let names = Names::new(&self.dir, &paths);
        let mut shared = Shared::default();
        for path in gained {
            let Some(owner) = names.owner(path) else {
                continue;
            };
            let sharing = names.sharing(path);
            let others = sharing.iter().copied().chain([path.as_str()]);
            shared
                .shadowed
                .extend(others.filter(|other| *other != owner).map(str::to_owned));
            if sharing.len() > 1 && gained.iter().any(|gained| gained == owner) {
                shared.unsure.insert(owner.to_owned());
            }
        }
        Ok(shared)
    }
}
