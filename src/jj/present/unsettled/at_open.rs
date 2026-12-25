//! What stands in a checkout where jj holds a file in conflict, and is
//! somebody's. Git may have no file there, and so say nothing of one that
//! stands, while jj has it down as its own and takes it away with the commit.

use super::{entry_at, files_of, is_a_side, trees_of, READ};
use crate::jj::engine::{self, tree_value};
use crate::jj::present::names::Names;
use crate::jj::present::{head, index, modes, status};
use crate::jj::{failed, oid, OrFailed};
use crate::vcs::{CommitId, Edit, EditKind, Held, HeldWhy, VcsError};
use gix::index::entry::Mode;
use jj_lib::backend::{FileId, MergedTreeValue, MergedTreeValueExt as _, TreeId, TreeValue};
use jj_lib::conflict_labels::ConflictLabels;
use jj_lib::conflicts::{
    choose_materialized_conflict_marker_len, materialize_merge_result_to_bytes, parse_conflict,
    resolve_file_executable, ConflictMarkerStyle, ConflictMaterializeOptions,
};
use jj_lib::files::{merge_hunks, MergeResult};
use jj_lib::merge::Merge;
use jj_lib::object_id::ObjectId as _;
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::Path;

/// What is somebody's at a file in conflict, or at a folder over or under one.
#[derive(Debug, Default)]
pub(in crate::jj) struct AtOpen {
    /// Edits by git's account.
    edits: BTreeSet<String>,
    /// What git does not track, ignored or not.
    strangers: BTreeSet<String>,
}

/// The commit the files of the checkout of `git` were last brought to, which
/// its branch may have left since, or `else_at` where nothing tells.
pub(super) fn files_at(git: &gix::Repository, else_at: Option<&CommitId>) -> Option<CommitId> {
    let recorded = head::last_brought_to(git.git_dir());
    let recorded = recorded.filter(|at| git.has_object(oid(at)));
    recorded.or_else(|| else_at.cloned())
}

fn is_any_open(git: &gix::Repository, commits: &[&CommitId]) -> Result<bool, VcsError> {
    for at in commits {
        if engine::is_conflicted(git, oid(at))? {
            return Ok(true);
        }
    }
    Ok(false)
}

impl AtOpen {
    /// What stands in the checkout of `git` where the commit its files are of,
    /// `from` or `to` is in conflict, and a move to `to` would not leave.
    /// Nothing, where jj holds the same files in all.
    pub(in crate::jj) fn between(
        git: &gix::Repository,
        from: Option<&CommitId>,
        to: Option<&CommitId>,
    ) -> Result<Self, VcsError> {
        let stands_on = files_at(git, from);
        let ends: BTreeSet<&CommitId> = stands_on.iter().chain(from).chain(to).collect();
        let ends: Vec<&CommitId> = ends.into_iter().collect();
        if let (Some((first, others)), Some(_)) = (ends.split_first(), to) {
            let trees = trees_of(git, first)?;
            let mut are_same = others.is_empty() || !trees.is_empty();
            for other in others {
                are_same = are_same && trees_of(git, other)? == trees;
            }
            if are_same {
                return Ok(Self::default());
            }
        }
        Self::of(git, stands_on.as_ref(), &ends)
    }

    /// The same for the files in conflict in `commits`, where the files of the
    /// checkout are of `stands_on`.
    pub(in crate::jj) fn of(
        git: &gix::Repository,
        stands_on: Option<&CommitId>,
        commits: &[&CommitId],
    ) -> Result<Self, VcsError> {
        let mut found = Self::default();
        if !is_any_open(git, commits)? {
            return Ok(found);
        }
        let state = index::open(git)?;
        let entries = state.entries().iter();
        let tracked: BTreeSet<String> = entries.map(|e| e.path(&state).to_string()).collect();
        let Some(here) = Here::of(git, &state, &tracked, commits)? else {
            return Ok(found);
        };
        for (path, standing) in &here.standing {
            let loose = standing.iter().filter(|_| !here.jjs.contains(path));
            for file in loose.filter(|file| here.names.owner(file).is_none()) {
                let spelled = here.names.spelled(file).unwrap_or_else(|| file.clone());
                found.strangers.insert(spelled);
            }
        }
        for edit in status::edits(git, stands_on, false)? {
            let is_met = edit.is_tracked() && here.meets(&edit.path);
            if is_met && !here.is_jjs(&edit) {
                found.edits.insert(edit.path);
            }
        }
        Ok(found)
    }

    pub(in crate::jj) fn is_empty(&self) -> bool {
        self.edits.is_empty() && self.strangers.is_empty()
    }

    pub(in crate::jj) fn paths(self) -> BTreeSet<String> {
        self.edits.into_iter().chain(self.strangers).collect()
    }

    pub(in crate::jj) fn strangers(self) -> BTreeSet<String> {
        self.strangers
    }

    pub(in crate::jj) fn held(self) -> Vec<Held> {
        let held = |paths: BTreeSet<String>, why: HeldWhy| {
            let held = move |path| Held { path, why };
            paths.into_iter().map(held)
        };
        let edits = held(self.edits, HeldWhy::EditedAndMoved);
        edits
            .chain(held(self.strangers, HeldWhy::InTheWay))
            .collect()
    }
}

/// `edits`, less what jj made of the files where it brought them to the commit
/// the checkout stands on, in conflict: the text it writes there, and the
/// files git has there that it does not write.
pub(in crate::jj) fn but_jjs_own(
    git: &gix::Repository,
    on: Option<&CommitId>,
    mut edits: Vec<Edit>,
) -> Result<Vec<Edit>, VcsError> {
    let Some(at) = files_at(git, on).filter(|_| !edits.is_empty()) else {
        return Ok(edits);
    };
    if !is_any_open(git, &[&at])? {
        return Ok(edits);
    }
    let state = index::open(git)?;
    if let Some(here) = Here::of(git, &state, &BTreeSet::new(), &[&at])? {
        let is_a_side_gone = |edit: &Edit| {
            edit.kind == EditKind::Removed && !edit.next_commit && is_a_side(&edit.path)
        };
        edits.retain(|edit| !is_a_side_gone(edit) && !here.is_jjs(edit));
    }
    Ok(edits)
}

/// A checkout as the disk has it at the files in conflict in some commits.
struct Here<'g> {
    names: Names<'g>,
    /// What stands at each file in conflict.
    standing: BTreeMap<String, Vec<String>>,
    /// Those at which jj's own text for the conflict stands.
    jjs: BTreeSet<String>,
    folds: bool,
}

impl<'g> Here<'g> {
    /// `None` where none of `commits` is in conflict.
    fn of(
        git: &'g gix::Repository,
        state: &gix::index::File,
        tracked: &'g BTreeSet<String>,
        commits: &[&CommitId],
    ) -> Result<Option<Self>, VcsError> {
        let top = git.workdir().expect("a checkout has files");
        let mut files = index::Files::of(git, state)?;
        let (mut standing, mut jjs) = (BTreeMap::new(), BTreeSet::new());
        for at in commits {
            for path in files_of(git, at)? {
                let stands = match standing.get(&path) {
                    Some(stands) => stands,
                    None => {
                        let stands = standing_at(top, &path)?;
                        standing.entry(path.clone()).or_insert(stands)
                    }
                };
                if stands.contains(&path) && is_as_written(git, &mut files, at, &path)? {
                    jjs.insert(path);
                }
            }
        }
        let folds = git.config_snapshot().boolean("core.ignoreCase") == Some(true);
        let names = Names::new(top, tracked);
        Ok((!standing.is_empty()).then_some(Self {
            names,
            standing,
            jjs,
            folds,
        }))
    }

    fn meets(&self, path: &str) -> bool {
        let mut open = self.standing.keys();
        open.any(|open| self.names.meet(path, open, self.folds))
    }

    /// Whether `edit` is what jj's own text at a file in conflict comes to for
    /// git: that text, or a folder gone for it.
    fn is_jjs(&self, edit: &Edit) -> bool {
        let spelled = |path: &str| self.names.spelled(path);
        let is_there = |open: &String| match edit.kind {
            EditKind::Changed | EditKind::Untracked => spelled(open) == spelled(&edit.path),
            EditKind::Removed => {
                let within = edit.path.strip_prefix(open.as_str());
                within.is_some_and(|within| within.starts_with('/'))
            }
            _ => false,
        };
        !edit.next_commit && self.jjs.iter().any(is_there)
    }
}

/// What stands at `path` of the checkout at `top`: the first thing over it that
/// is no folder, or the file, or each in a folder there, an empty one and a
/// repository as one. What cannot be looked at is an error that names it.
fn standing_at(top: &Path, path: &str) -> Result<Vec<String>, VcsError> {
    let over = path.match_indices('/').map(|(at, _)| &path[..at]);
    for at in over.chain([path]) {
        match top.join(at).symlink_metadata() {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(vec![at.to_owned()]),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(unread(top, at, e)),
        }
    }
    let mut found = Vec::new();
    let mut folders = vec![path.to_owned()];
    while let Some(folder) = folders.pop() {
        if top.join(&folder).join(".git").symlink_metadata().is_ok() {
            found.push(folder);
            continue;
        }
        let listed = std::fs::read_dir(top.join(&folder)).map_err(|e| unread(top, &folder, e))?;
        for entry in listed {
            let entry = entry.map_err(|e| unread(top, &folder, e))?;
            let at = format!("{folder}/{}", entry.file_name().to_string_lossy());
            match entry.file_type().map_err(|e| unread(top, &at, e))?.is_dir() {
                true => folders.push(at),
                false => found.push(at),
            }
        }
    }
    if found.is_empty() {
        found.push(path.to_owned());
    }
    Ok(found)
}

fn unread(top: &Path, path: &str, e: std::io::Error) -> VcsError {
    let what = format!("look at what stands at {}", top.join(path).display());
    VcsError::io(what, e)
}

/// Whether the file at `path` is what jj writes there for `at`, which holds it
/// in conflict: jj reads the conflict back from it, or it is jj's text to the
/// byte.
fn is_as_written(
    git: &gix::Repository,
    files: &mut index::Files<'_>,
    at: &CommitId,
    path: &str,
) -> Result<bool, VcsError> {
    let top = git.workdir().expect("a checkout has files");
    let stands = top.join(path).symlink_metadata();
    if !stands.is_ok_and(|meta| meta.is_file()) {
        return Ok(false);
    }
    let Some((mode, stands)) = files.stored(path)? else {
        return Ok(false);
    };
    let stands = index::text(git, stands)?;
    let value = value_at(git, at, path)?;
    let labels = labels_of(git, at, value.as_slice().len())?;
    let Some(ids) = value.to_file_id_merge() else {
        return Ok(value.describe(&labels).as_bytes() == stands);
    };
    let modes = value.to_executable_merge();
    let is_executable = modes.and_then(|modes| resolve_file_executable(&modes)) == Some(true);
    if !modes::are_ignored(git) && is_executable != (mode == Mode::FILE_EXECUTABLE) {
        return Ok(false);
    }
    let (labels, ids) = labels.simplify_with(&ids);
    let text = |id: &Option<FileId>| match id {
        Some(id) => index::text(git, gix::ObjectId::from_bytes_or_panic(id.as_bytes())),
        None => Ok(Vec::new()),
    };
    let sides = ids.iter().map(text).collect::<Result<Vec<_>, _>>()?;
    let sides = Merge::from_vec(sides);
    let merge = engine::settings(git)?.merge_options().or_failed(READ)?;
    let marker_len = choose_materialized_conflict_marker_len(&sides);
    let read = parse_conflict(&stands, sides.num_sides(), marker_len);
    if let (Some(read), MergeResult::Conflict(held)) = (read, merge_hunks(&sides, &merge)) {
        if read == held {
            return Ok(true);
        }
    }
    let mut styles = [
        ConflictMarkerStyle::Git,
        ConflictMarkerStyle::Diff,
        ConflictMarkerStyle::DiffExperimental,
        ConflictMarkerStyle::Snapshot,
    ]
    .into_iter();
    Ok(styles.any(|marker_style| {
        let how = ConflictMaterializeOptions {
            marker_style,
            marker_len: None,
            merge: merge.clone(),
        };
        materialize_merge_result_to_bytes(&sides, &labels, &how) == stands
    }))
}

fn value_at(git: &gix::Repository, at: &CommitId, path: &str) -> Result<MergedTreeValue, VcsError> {
    let value = |tree: gix::ObjectId| match entry_at(git, tree, path)? {
        None => Ok(None),
        Some((mode, id)) if mode.is_tree() => {
            Ok(Some(TreeValue::Tree(TreeId::from_bytes(id.as_bytes()))))
        }
        Some((mode, id)) => {
            let value = tree_value(&(Mode::from(mode), id));
            let value = value.ok_or_else(|| failed(READ, format!("{path} is of no kind jj has")));
            value.map(Some)
        }
    };
    let values = trees_of(git, at)?.into_iter().map(value);
    Ok(Merge::from_vec(
        values.collect::<Result<Vec<_>, VcsError>>()?,
    ))
}

/// What jj calls each of the `terms` trees of `at`.
fn labels_of(
    git: &gix::Repository,
    at: &CommitId,
    terms: usize,
) -> Result<ConflictLabels, VcsError> {
    let read = git.find_commit(oid(at)).or_failed(READ)?;
    let read = read.decode().or_failed(READ)?;
    let labels = read.extra_headers().find("jj:conflict-labels");
    let labels = labels.map(|labels| labels.to_string()).unwrap_or_default();
    let labels: Vec<String> = labels.split_terminator('\n').map(str::to_owned).collect();
    Ok(match labels.len() == terms {
        true => ConflictLabels::from_vec(labels),
        false => ConflictLabels::unlabeled(),
    })
}
