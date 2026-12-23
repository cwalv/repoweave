//! jj's working copy where the disk does not tell the names of a tree apart as
//! git does. jj takes a name the disk spells otherwise for a deletion, and
//! skips a file it is to write where another stands, though the same move
//! takes that one away.

use super::{Below, LockedCopy};
use crate::jj::present::index;
use crate::jj::present::names::{occupied, Names};
use crate::jj::OrFailed;
use crate::vcs::VcsError;
use futures::StreamExt as _;
use jj_lib::backend::{CopyId, FileId, SymlinkId, TreeValue};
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
        let nested = matches!(values.after.as_normal(), Some(TreeValue::GitSubmodule(_)));
        if values.before.is_absent() && values.after.is_present() && !nested {
            found.push(entry.path.as_internal_file_string().to_owned());
        }
    }
    Ok(found)
}

fn value_of((mode, id): (gix::index::entry::Mode, gix::ObjectId)) -> Option<TreeValue> {
    use gix::index::entry::Mode;
    match mode {
        Mode::FILE | Mode::FILE_EXECUTABLE => Some(TreeValue::File {
            id: FileId::from_bytes(id.as_bytes()),
            executable: mode == Mode::FILE_EXECUTABLE,
            copy_id: CopyId::placeholder(),
        }),
        Mode::SYMLINK => Some(TreeValue::Symlink(SymlinkId::from_bytes(id.as_bytes()))),
        _ => None,
    }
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

impl LockedCopy {
    /// `found`, a snapshot's tree, with each path the index names that jj
    /// missed only for how the disk spells it.
    pub(super) fn read_respelled(&self, found: MergedTree) -> Result<MergedTree, VcsError> {
        let top = &self.below.dir;
        let was = self.below.in_real(&self.at);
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
        let mut read = MergedTreeBuilder::new(found);
        for path in missed.into_iter().filter(|path| named.contains(path)) {
            if names.owner(&path) != Some(path.as_str()) {
                continue;
            }
            let at = in_jj(&path)?;
            let before = was.path_value(&at).block_on().or_failed("read a tree")?;
            let value = match before.is_resolved() {
                true => index::stored(&git, &index, &path)?.and_then(value_of),
                false => None,
            };
            read.set_or_remove_merge(at, value.map_or(before, Merge::normal))
                .or_failed("snapshot the files")?;
        }
        read.write_tree().block_on().or_failed("snapshot the files")
    }

    /// Bring the files to `to`: what the move takes away goes before what it
    /// adds.
    pub(super) async fn write_files(
        &mut self,
        to: &Commit,
    ) -> Result<CheckoutStats, CheckoutError> {
        let below = self.below.clone();
        let top = &below.dir;
        let tree = to.tree();
        let mut waits = gained(&self.at, &tree).map_err(not_written)?;
        waits.retain(|path| occupied(top, path));
        if waits.is_empty() {
            return self.inner.check_out(to).await;
        }
        let rest = without(&tree, &waits).map_err(not_written)?;
        let first = self.inner.check_out(&below.holding(&rest)).await?;
        below.make_way(&waits, &rest, &tree).map_err(not_written)?;
        Ok(both(&first, &self.inner.check_out(to).await?))
    }
}

impl Below {
    /// Remove what stands where `to` has the files `waits` and gives way as
    /// it does for git: a file that holds the same, and empty directories. The
    /// files now stand as `rest` has them.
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
        for path in waits {
            let strangers = names.strangers(path);
            let wanted = to
                .path_value(&in_jj(path)?)
                .block_on()
                .or_failed("read a tree")?;
            let is_the_same = index::stored(&git, &index, path)?
                .and_then(value_of)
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
}
