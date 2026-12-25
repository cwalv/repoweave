//! The one path a change takes into a store. Its locks are held from before
//! the first look at what the change names until its last step: files, index,
//! records, refs, HEAD, and jj's operation, in that order. Files go before
//! refs, as in git's own fast-forward, so that no moment shows a branch at a
//! commit whose reverse stands staged on it.

use super::change::{CheckoutChange, Edits, Holding, NotWritten, Stand, Stop, StoreChange, What};
use super::checkout::whole::{self, Beside};
use super::engine::{self, index_entries, jj_id, load, rwv_id, workspace_name, JjId, Session};
use super::hold::{Hold, Made};
use super::pending::{FileWas, Goes, Note, Writes, Writing};
use super::present::converting::Repairs;
use super::present::head::{self, RefMove};
use super::present::merges;
use super::present::names::Names;
use super::present::sparse::{self, FileSet};
use super::present::unsettled::AtOpen;
use super::present::{blobs, converting, index, stops, unsettled};
use super::records::{self, Stored};
use super::{checkout, failed, gix_at, integrate, other_versions, pending, waiting, OrFailed};
use crate::git::shared::restore_backup::{differing, Rec, State};
use crate::vcs::{CommitId, Held, RecordKey, VcsError, Why};
use gix::index::entry::Mode;
use jj_lib::backend::MergedTreeValue;
use jj_lib::backend::{TreeId, TreeValue};
use jj_lib::commit::Commit;
use jj_lib::conflicts::{
    choose_materialized_conflict_marker_len, materialize_merge_result_to_bytes,
    materialize_tree_value, ConflictMarkerStyle, ConflictMaterializeOptions, MaterializedTreeValue,
};
use jj_lib::git;
use jj_lib::matchers::EverythingMatcher;
use jj_lib::merged_tree::MergedTree;
use jj_lib::object_id::ObjectId as _;
use jj_lib::op_store::RefTarget;
use jj_lib::ref_name::{WorkspaceName, WorkspaceNameBuf};
use jj_lib::repo::{ReadonlyRepo, Repo};
use jj_lib::repo_path::RepoPathBuf;
use jj_lib::transaction::Transaction;
use jj_lib::view::View;
use jj_lib::workspace::LockedWorkspace;
use pollster::FutureExt as _;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a lock of git's or jj's, or a file held open, is tried for.
const PATIENCE: Duration = Duration::from_millis(1500);
const BETWEEN_TRIES: Duration = Duration::from_millis(50);

pub(super) type Recording<'a> = Box<dyn FnOnce(&Session) -> Result<(), VcsError> + 'a>;

/// What a change is called, and what is recorded of it.
pub(super) struct Said<'a> {
    /// The operation's text.
    pub(super) what: &'a str,
    /// The reflogs' entry; without one a branch's says `what`, and HEAD's what
    /// git's own checkout does.
    pub(super) log: Option<String>,
    pub(super) key: Option<&'a RecordKey>,
    pub(super) outcome: Option<Stored>,
    /// Writes the state of a stop, once the files are written.
    pub(super) then: Option<Recording<'a>>,
    /// Places files where none stands, before the rest are written.
    pub(super) fill: Option<checkout::Fill<'a>>,
}

impl<'a> Said<'a> {
    pub(super) fn of(what: &'a str) -> Self {
        Self {
            what,
            log: None,
            key: None,
            outcome: None,
            then: None,
            fill: None,
        }
    }
}

/// A step of the write to `dir`, where a test holds, kills or fails it.
pub(super) fn step(name: &str, dir: &Path) -> Result<(), VcsError> {
    crate::test_pause::point_in(name, dir);
    #[cfg(test)]
    super::write_tests::at_step(name)?;
    Ok(())
}

/// Which of `moved` the files of `to` could not be written for: something else
/// stands there, or where a folder over it would be.
pub(super) fn named_in_the_way(
    git: &gix::Repository,
    to: &MergedTree,
    moved: &[String],
) -> Result<String, VcsError> {
    let top = git.workdir().expect("a checkout has files");
    let state = index::open(git)?;
    let mut disk = index::Files::of(git, &state)?;
    let mut held = BTreeSet::new();
    for path in moved {
        if let Some(above) = index::cut_off_by(top, path) {
            held.insert(above.to_owned());
            continue;
        }
        let Ok(stands) = top.join(path).symlink_metadata() else {
            continue;
        };
        let at = jj_lib::repo_path::RepoPathBuf::from_internal_string(path.as_str())
            .or_failed("read a path")?;
        let goes = git_entry(&to.path_value(&at).block_on().or_failed("read a tree")?);
        let is_it = match goes {
            Some(Some(goes)) if stands.is_file() || stands.is_symlink() => {
                disk.entry(path)? == Some(goes)
            }
            Some(Some((mode, _))) => mode == Mode::COMMIT,
            Some(None) => true,
            None => false,
        };
        if !is_it {
            held.insert(path.clone());
        }
    }
    let held: Vec<String> = held.into_iter().collect();
    Ok(match held.is_empty() {
        true => "something stood in the way and is gone; run this again".to_owned(),
        false => format!("{} in the way", held.join(", ")),
    })
}

/// What `failed` comes to once `writing` is put back.
pub(super) fn taken_back(writing: Writing<'_>, failed: VcsError) -> NotWritten {
    match writing.put_back() {
        Ok(()) if failed.why() == Some(&crate::vcs::Why::Moved) => {
            let dir = match &failed {
                VcsError::Refused { repo, .. } => repo.clone(),
                _ => PathBuf::new(),
            };
            NotWritten::moved(&dir, What::Ref)
        }
        Ok(()) => NotWritten::PutBack(failed),
        Err(left) => NotWritten::NotPutBack {
            failed,
            left: Box::new(left),
        },
    }
}

/// Try the `index.lock` of the checkout at `dir`.
pub(super) fn lock_index(hold: &Hold, dir: &Path) -> Result<Made, NotWritten> {
    let git = gix_at(dir)?;
    hold.lock(&git.index_path())?.ok_or_else(|| {
        NotWritten::Held(Holding::Git {
            dir: dir.to_path_buf(),
        })
    })
}

/// Run `attempt` until what holds it off has passed or patience has, every lock
/// let go between two tries.
pub(super) fn patiently<T>(
    hold: &Hold,
    mut attempt: impl FnMut() -> Result<T, NotWritten>,
) -> Result<T, NotWritten> {
    let started = Instant::now();
    loop {
        match attempt() {
            Err(NotWritten::Held(by)) if by.passes() && started.elapsed() < PATIENCE => {
                hold.step_aside(BETWEEN_TRIES)?;
            }
            other => return other,
        }
    }
}

/// jj's lock on the files of the checkout at `dir`, if a `jj` command does not
/// hold it.
pub(super) fn try_jj_files(dir: &Path) -> Result<Option<jj_lib::lock::FileLock>, NotWritten> {
    let state = dir.join(".jj").join("working_copy");
    if !state.is_dir() {
        return Ok(None);
    }
    match jj_lib::lock::FileLock::try_lock(state.join("working_copy.lock"))
        .or_failed("lock jj's working copy")?
    {
        Some(lock) => Ok(Some(lock)),
        None => Err(NotWritten::Held(Holding::Jj {
            dir: dir.to_path_buf(),
        })),
    }
}

/// Why the file at `path`, or the place for one, cannot be written.
#[cfg(unix)]
fn unreplaceable(top: &Path, path: &str) -> Option<String> {
    use nix::unistd::{access, AccessFlags};
    let at = top.join(path);
    let above = at.ancestors().skip(1).find(|dir| dir.is_dir())?;
    if let Err(e) = access(above, AccessFlags::W_OK | AccessFlags::X_OK) {
        return Some(format!("{} cannot be written to: {e:#}", above.display()));
    }
    immutable(&at)
}

#[cfg(target_os = "macos")]
fn immutable(at: &Path) -> Option<String> {
    use std::os::darwin::fs::MetadataExt as _;
    const USER_IMMUTABLE: u32 = 0x2;
    const SYSTEM_IMMUTABLE: u32 = 0x2_0000;
    let flags = at.symlink_metadata().ok()?.st_flags();
    (flags & (USER_IMMUTABLE | SYSTEM_IMMUTABLE) != 0).then(|| "it is locked".to_owned())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn immutable(_: &Path) -> Option<String> {
    None
}

/// Another program may keep the file open without sharing its deletion, which
/// replacing it needs.
#[cfg(windows)]
fn unreplaceable(top: &Path, path: &str) -> Option<String> {
    use std::os::windows::fs::OpenOptionsExt as _;
    const DELETE: u32 = 0x0001_0000;
    const SHARE_ALL: u32 = 0x7;
    let at = top.join(path);
    if !at.symlink_metadata().ok()?.is_file() {
        return None;
    }
    std::fs::OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(SHARE_ALL)
        .open(&at)
        .err()
        .map(|e| format!("{e:#}"))
}

#[cfg(not(any(unix, windows)))]
fn unreplaceable(_: &Path, _: &str) -> Option<String> {
    None
}

pub(super) fn refuse_unreplaceable<'p>(
    dir: &Path,
    paths: impl IntoIterator<Item = &'p String>,
) -> Result<(), NotWritten> {
    for path in paths {
        if let Some(why) = unreplaceable(dir, path) {
            let at = dir.join(path);
            return Err(NotWritten::Held(Holding::File { at, why }));
        }
    }
    Ok(())
}

/// A checkout of a change: its files as jj has them, and what they become.
struct Planned<'c> {
    change: &'c CheckoutChange,
    git: gix::Repository,
    name: WorkspaceNameBuf,
    before: Option<Commit>,
    /// `None` where jj's commit of the files stays.
    after: Option<Commit>,
    files: Vec<FileWas>,
    /// What the index comes to hold, and each path unmerged in it.
    goal: index::Goal,
    unmerged: BTreeMap<String, index::Stages>,
    /// Of `files`, those that go though no tree holds them.
    clears: Vec<String>,
    /// The paths git tracks beside those that move that have no file of their
    /// own on this disk.
    fileless: BTreeSet<String>,
    /// Of `files`, those that do not move and are written where a path that
    /// shares them does.
    lent: BTreeSet<String>,
    set: Option<FileSet>,
    /// All the checkout holds and is to hold, where the change says both.
    whole: Option<(State, State)>,
}

/// The file or link a jj tree holds, as git names it; `None` for a conflict.
fn git_entry(value: &MergedTreeValue) -> Option<index::Version> {
    let value = value.as_resolved()?;
    Some(value.as_ref().and_then(engine::index_entry))
}

pub(super) fn paths_between(
    from: &MergedTree,
    to: &MergedTree,
) -> Result<Vec<(String, MergedTreeValue, MergedTreeValue)>, VcsError> {
    use futures::StreamExt as _;
    let mut found = Vec::new();
    let mut paths = from.diff(to, &EverythingMatcher);
    while let Some(entry) = paths.next().block_on() {
        let values = entry.values.or_failed("compare two trees")?;
        let path = entry.path.as_internal_file_string().to_owned();
        found.push((path, values.before, values.after));
    }
    Ok(found)
}

/// The files edited since `from` that `onto` changes too.
fn edited_and_moved(
    dir: &Path,
    now: &MergedTree,
    from: &MergedTree,
    onto: &MergedTree,
) -> NotWritten {
    let paths = |to: &MergedTree| -> Result<Vec<String>, VcsError> {
        let between = paths_between(from, to)?;
        Ok(between.into_iter().map(|(path, ..)| path).collect())
    };
    let (edited, moved) = match (paths(now), paths(onto)) {
        (Ok(edited), Ok(moved)) => (edited, moved),
        (Err(e), _) | (_, Err(e)) => return e.into(),
    };
    NotWritten::Held(Holding::Edits {
        dir: dir.to_path_buf(),
        held: edited
            .into_iter()
            .filter(|path| moved.contains(path))
            .map(|path| Held {
                path,
                why: crate::vcs::HeldWhy::EditedAndMoved,
            })
            .collect(),
    })
}

/// The edits at `paths` hold a conflict nobody has resolved.
pub(super) fn unresolved(dir: &Path, paths: Vec<String>) -> NotWritten {
    held_edits(dir, paths, crate::vcs::HeldWhy::Unresolved)
}

/// Refuse where a file of `files`, those of the stopped checkout `dir`, stands
/// otherwise than it is staged: a write of what is staged would replace it.
fn refuse_other_than_staged(
    git: &gix::Repository,
    dir: &Path,
    files: &MergedTree,
) -> Result<(), VcsError> {
    let state = index::open(git)?;
    let (mut stands, open) = engine::split(git, files)?;
    let mut disk = index::Files::of(git, &state)?;
    for path in open.into_keys() {
        index::set(&mut stands, &path, disk.stored(&path)?);
    }
    let others = index::differing(&stands, &index::staged(&state));
    if others.is_empty() {
        return Ok(());
    }
    let others: Vec<_> = others
        .iter()
        .map(|path| unsettled::pathspec(path))
        .collect();
    let (others, typed) = (others.join(" "), crate::workspace::quoted(dir));
    let why = format!(
        "not as staged: {others}. The commit takes what is staged, and that would be written over \
         what stands there. Save a file again as it was staged, or put what stands there into the \
         commit: `git -C {typed} add -- {others}`. To keep it out: `git -C {typed} stash push \
         --keep-index -- {others}`, and `git -C {typed} stash pop` at the end. Then go on again"
    );
    Err(failed(format!("go on in {}", dir.display()), why))
}

fn held_edits(dir: &Path, paths: Vec<String>, why: crate::vcs::HeldWhy) -> NotWritten {
    NotWritten::Held(Holding::Edits {
        dir: dir.to_path_buf(),
        held: paths.into_iter().map(|path| Held { path, why }).collect(),
    })
}

/// `merged` as a checkout's files can hold it, and each path in conflict there.
/// Where one's versions are no two texts git leaves one of them, and jj would
/// write a description in its place.
fn as_files(
    session: &Session,
    dir: &Path,
    merged: MergedTree,
) -> Result<(MergedTree, BTreeMap<String, index::Stages>), NotWritten> {
    let git = &session.git;
    let stages = engine::split(git, &merged)?.1;
    let mut whole = index::Changes::new();
    let mut no_place = Vec::new();
    for (path, stages @ [_, ours, theirs]) in &stages {
        for term in merged.tree_ids() {
            let term = gix::ObjectId::from_bytes_or_panic(term.as_bytes());
            if index::is_directory(git, term, path)? {
                no_place.push(path.clone());
                break;
            }
        }
        if merges::kind(git, stages)? != "contents" {
            whole.insert(path.clone(), ours.or(*theirs));
        }
    }
    if !no_place.is_empty() {
        let why = crate::vcs::HeldWhy::EditedAndMoved;
        return Err(held_edits(dir, no_place, why));
    }
    let labels = merged.labels().clone();
    let files = integrate::with_paths(session, merged, labels, &whole, &BTreeMap::new())?;
    Ok((files, stages))
}

/// The files that a move from `from`, in conflict, to `goal` finds and only git
/// reads there: the sides of the conflict, and what git shows in a folder where
/// jj holds a file in conflict. Jj has none of them to take away. One that is
/// not as `from` has it stays.
fn gits_sides(
    git: &gix::Repository,
    state: &gix::index::File,
    from: Option<&CommitId>,
    goal: &index::Goal,
) -> Result<Vec<String>, VcsError> {
    let Some(from) = from.filter(|_| git.workdir().is_some()) else {
        return Ok(Vec::new());
    };
    if !engine::is_conflicted(git, super::oid(from))? {
        return Ok(Vec::new());
    }
    let onto = goal.files(git)?;
    let shown = index::entries_of(git, from)?;
    let names = Names::new(git.workdir().expect("a checkout has files"), shown.keys());
    let open = unsettled::files_of(git, from)?.into_iter();
    let folders: Vec<String> = open
        .filter_map(|path| Some(format!("{}/", names.spelled(&path)?)))
        .collect();
    let is_in_open = |path: &str| folders.iter().any(|folder| path.starts_with(folder));
    let mut files = index::Files::of(git, state)?;
    let mut left = Vec::new();
    for (path, entry) in &shown {
        if names.is_shadowed(path) {
            continue;
        }
        let is_a_side = unsettled::is_a_side(path) && !onto.contains_key(path);
        if (is_a_side || is_in_open(path)) && files.entry(path)?.as_ref() == Some(entry) {
            left.push(path.clone());
        }
    }
    Ok(left)
}

/// The file jj writes for a conflict at `path` of `tree`, stored.
fn conflict_as_written(
    git: &gix::Repository,
    tree: &MergedTree,
    path: &str,
    value: MergedTreeValue,
) -> Result<(Mode, gix::ObjectId), VcsError> {
    const WHAT: &str = "show a conflict";
    let at = RepoPathBuf::from_internal_string(path).or_failed(WHAT)?;
    let shown = materialize_tree_value(tree.store(), &at, value, tree.labels());
    let (text, executable) = match shown.block_on().or_failed(WHAT)? {
        MaterializedTreeValue::FileConflict(file) => {
            let marker_len = choose_materialized_conflict_marker_len(&file.contents);
            let options = ConflictMaterializeOptions {
                marker_style: ConflictMarkerStyle::Git,
                marker_len: Some(marker_len),
                merge: tree.store().merge_options().clone(),
            };
            let text = materialize_merge_result_to_bytes(&file.contents, &file.labels, &options);
            (Vec::from(text), file.executable == Some(true))
        }
        _ => return Err(failed(WHAT, format!("{path} holds no two texts"))),
    };
    let id = git.write_blob(&text).or_failed(WHAT)?.detach();
    let mode = if executable {
        Mode::FILE_EXECUTABLE
    } else {
        Mode::FILE
    };
    Ok((mode, id))
}

fn a_file_stands(dir: &Path, path: &str) -> bool {
    let meta = dir.join(path).symlink_metadata();
    index::cut_off_by(dir, path).is_none() && meta.is_ok_and(|meta| !meta.is_dir())
}

fn is_submodule(value: &MergedTreeValue) -> bool {
    matches!(value.as_resolved(), Some(Some(TreeValue::GitSubmodule(_))))
}

impl Session {
    /// Make `change`, or leave the store as it was and say why.
    pub(super) fn write(
        &mut self,
        change: &StoreChange,
        mut said: Said<'_>,
    ) -> Result<(), NotWritten> {
        let hold = self.hold()?;
        step("store-planned", self.dir())?;
        let mut first = true;
        patiently(&hold, || {
            if !std::mem::take(&mut first) {
                self.catch_up()?;
            }
            self.try_write(&hold, change, &mut said)
        })
    }

    fn try_write(
        &mut self,
        hold: &Hold,
        change: &StoreChange,
        said: &mut Said<'_>,
    ) -> Result<(), NotWritten> {
        self.reload()?;
        let mut in_order: Vec<&Path> = change.checkouts.iter().map(|c| c.dir.as_path()).collect();
        in_order.sort();
        let _indexes = in_order
            .iter()
            .map(|dir| lock_index(hold, dir))
            .collect::<Result<Vec<_>, _>>()?;
        for c in &change.checkouts {
            stands(c)?;
        }
        let git = gix_at(hold.common_dir())?;
        for m in &change.refs {
            if head::tip(&git, &m.name)? != m.from {
                return Err(NotWritten::moved(hold.common_dir(), What::Ref));
            }
        }
        for c in &change.checkouts {
            drop(try_jj_files(&c.dir)?);
        }
        let mut workspaces = Vec::new();
        for c in change.checkouts.iter().filter(|c| c.opens()) {
            workspaces.push(load(&engine::settings(&gix_at(&c.dir)?)?, &c.dir)?);
        }
        let mut locked = Vec::new();
        for ws in &mut workspaces {
            let store = ws.repo_loader().store().clone();
            let held = ws
                .start_working_copy_mutation()
                .block_on()
                .or_failed("lock jj's working copy")?;
            locked.push((store, held));
        }
        let planned = change
            .checkouts
            .iter()
            .map(|c| self.planned(c))
            .collect::<Result<Vec<_>, _>>()?;
        let afters: Vec<_> = planned.iter().map(Planned::after).collect();
        let tx = self.view_of(&self.repo.clone(), change, &afters)?;
        step("store-read", self.dir())?;
        for p in &planned {
            p.refuse_what_moved()?;
        }
        if let Some(resolved) = &self.resolved {
            if change.checkouts.iter().any(|c| c.dir == self.dir())
                && index::staged(&index::open(&self.git)?) != *resolved
            {
                return Err(NotWritten::moved(self.dir(), What::Staged));
            }
        }
        let at = change
            .checkouts
            .first()
            .map_or_else(|| hold.common_dir().to_path_buf(), |c| c.dir.clone());
        let opened = planned.iter().filter(|p| p.change.opens());
        for (p, (store, ws)) in opened.zip(&mut locked) {
            p.prepare(store, ws)?;
        }
        step("store-checked", &at)?;
        let writes = planned.iter().map(Planned::writes).collect();
        let what = (said.what, said.log.as_deref());
        let mut told = change.clone();
        for (c, p) in told.checkouts.iter_mut().zip(&planned) {
            if let (Edits::Along, Some(takes)) = (c.edits, &c.takes) {
                c.leaves = Some(p.leaves(takes)?);
            }
        }
        let mut writing = Writing::begin(hold, told, what, writes, None, said.key)?;
        let done = self.steps(&mut writing, &planned, locked, tx, said);
        match done {
            Ok(()) => writing.end(),
            Err(Unfinished::Before(e)) => return Err(taken_back(writing, e)),
            Err(Unfinished::After(e)) => {
                return Err(NotWritten::NotPutBack {
                    failed: failed(
                        "finish a write",
                        "all but jj's record of the files is written",
                    ),
                    left: Box::new(e),
                })
            }
        }
        self.git = gix_at(self.dir())?;
        self.ws = load(&engine::settings(&self.git)?, self.dir())?;
        Ok(())
    }

    fn steps(
        &mut self,
        writing: &mut Writing<'_>,
        planned: &[Planned<'_>],
        mut locked: Vec<(Arc<jj_lib::store::Store>, LockedWorkspace<'_>)>,
        tx: Transaction,
        said: &mut Said<'_>,
    ) -> Result<(), Unfinished> {
        let at = planned.first().map_or_else(
            || writing.common_dir().to_path_buf(),
            |p| p.change.dir.clone(),
        );
        step("store-noted", &at)?;
        let opened: Vec<_> = planned.iter().filter(|p| p.change.opens()).collect();
        for (p, (store, ws)) in opened.iter().zip(&mut locked) {
            p.write_files(store, ws, said.fill.as_mut())?;
        }
        step("store-files", &at)?;
        let read = said.fill.as_ref().map(checkout::Fill::read);
        let read = read.unwrap_or_default();
        for p in planned {
            p.write_index(&read)?;
        }
        step("store-index", &at)?;
        for p in planned.iter().filter(|p| p.change.stop == Stop::Ends) {
            stops::clear(p.git.git_dir())?;
            integrate::forget_state(p.git.git_dir());
            waiting::forget(p.git.git_dir())?;
        }
        if let Some(then) = said.then.take() {
            then(self)?;
        }
        if let (Some(key), Some(outcome)) = (said.key, &said.outcome) {
            records::write_stored(writing.common_dir(), key, outcome)?;
        }
        step("store-recorded", &at)?;
        writing.mark()?;
        step("store-marked", &at)?;
        writing.move_refs()?;
        step("store-refs", &at)?;
        for p in planned {
            stand(p.change, said.log.as_deref(), said.what)?;
        }
        step("store-head", &at)?;
        let change = &writing.note.change;
        let afters: Vec<_> = planned.iter().map(Planned::after).collect();
        self.repo = self.publish(tx, &writing.note, |s, repo| {
            s.view_of(repo, change, &afters)
        })?;
        step("store-published", &at).map_err(Unfinished::After)?;
        for ((store, mut ws), p) in locked.into_iter().zip(opened) {
            let after = p.after.as_ref().expect("an opened checkout has new files");
            let settled = match p.change.edits {
                Edits::Stay => store
                    .get_commit(after.id())
                    .or_failed("record the files")
                    .and_then(|after| {
                        let files = ws.locked_wc();
                        files.reset(&after).block_on().or_failed("record the files")
                    }),
                _ => Ok(()),
            };
            settled
                .and_then(|()| {
                    let op = self.repo.op_id().clone();
                    ws.finish(op).block_on().or_failed("record the files")
                })
                .map_err(Unfinished::After)?;
        }
        Ok(())
    }

    /// Bring jj's view of git's refs up to date after the store was let go of.
    pub(super) fn catch_up(&mut self) -> Result<(), VcsError> {
        self.reload()?;
        self.import_refs()
    }

    /// Stand on the operation others published since.
    pub(super) fn reload(&mut self) -> Result<(), VcsError> {
        self.repo = self.latest(&self.repo)?;
        Ok(())
    }

    /// The store of `repo` at jj's latest operation.
    fn latest(&self, repo: &ReadonlyRepo) -> Result<Arc<ReadonlyRepo>, VcsError> {
        let home = engine::home_of(&self.git)?;
        other_versions::load_at_head(repo.loader(), None, &home)
    }

    fn planned<'c>(&self, change: &'c CheckoutChange) -> Result<Planned<'c>, NotWritten> {
        let git = gix_at(&change.dir)?;
        let name = workspace_name(&git);
        let mut planned = Planned {
            change,
            name,
            before: None,
            after: None,
            files: Vec::new(),
            goal: index::Goal::of_files(index::Entries::new()),
            unmerged: BTreeMap::new(),
            clears: change.clears.clone(),
            fileless: BTreeSet::new(),
            lent: BTreeSet::new(),
            set: None,
            whole: match (change.edits, &change.takes, &change.leaves) {
                (Edits::Whole, Some(from), Some(to)) => {
                    Some((whole::read(&git, from)?.state, whole::read(&git, to)?.state))
                }
                _ => None,
            },
            git,
        };
        if !change.opens() {
            return Ok(planned);
        }
        let before = self.files_of(&planned.name)?;
        let (after, unmerged) = self.after(&planned, &before)?;
        planned.unmerged = unmerged;
        if change.edits != Edits::Stay {
            self.fill(&mut planned, &after)?;
            let mut moved = paths_between(&before.tree(), &after.tree())?;
            moved.retain(|(_, was, goes)| !is_submodule(was) && !is_submodule(goes));
            let mut tracked = index::paths(&index::open(&planned.git)?);
            // One in conflict is jj's, and git's index may not have it.
            if let Some(from) = change.from.files() {
                tracked.extend(unsettled::files_of(&planned.git, from)?);
            }
            let names = Names::new(&change.dir, &tracked);
            planned.fileless = names.fileless(moved.iter().map(|(path, ..)| path));
            let moves: BTreeSet<&str> = moved.iter().map(|(path, ..)| path.as_str()).collect();
            for (path, _, goes) in &moved {
                let goes = match git_entry(goes) {
                    Some(entry) => Goes::to(entry),
                    None if change.edits == Edits::Along => {
                        let (tree, goes) = (after.tree(), goes.clone());
                        let shown = conflict_as_written(&planned.git, &tree, path, goes)?;
                        Goes::to(Some(shown))
                    }
                    None => Goes::Conflict,
                };
                let mut file = FileWas {
                    had: a_file_stands(&change.dir, path),
                    goes,
                    path: path.clone(),
                };
                let owner = names.owner(path).filter(|owner| file.had && owner != path);
                file.had &= owner.is_none();
                if let Some(owner) = owner.filter(|owner| !moves.contains(owner)) {
                    let goes = std::mem::replace(&mut file.goes, Goes::Away);
                    if planned.lent.insert(owner.to_owned()) {
                        planned.files.push(FileWas {
                            path: owner.to_owned(),
                            had: true,
                            goes,
                        });
                    }
                }
                planned.files.push(file);
            }
        }
        for path in planned.clears.clone() {
            planned.also(path, true, Goes::Away);
        }
        if let Some(shown) = &change.shows {
            for (path, file) in shown.left()? {
                if file.is_none_or(|(mode, _)| mode != Mode::COMMIT) {
                    let stands = a_file_stands(&change.dir, &path);
                    planned.also(path, stands, Goes::to(file));
                }
            }
        }
        planned.before = Some(before);
        planned.after = Some(after);
        Ok(planned)
    }

    /// What git's index comes to hold of `planned`, whose files become those of
    /// `after`, and the files its sparse rules have written for that.
    fn fill(&self, planned: &mut Planned<'_>, after: &Commit) -> Result<(), VcsError> {
        let (change, git) = (planned.change, &planned.git);
        let to = (&planned.whole, &change.shows, &change.to.files);
        (planned.goal, planned.unmerged) = match to {
            (Some((_, to)), ..) => (
                index::Goal::of_files(whole::staged(to)?),
                whole::unmerged(to)?,
            ),
            _ if change.edits == Edits::Along => {
                let unmerged = std::mem::take(&mut planned.unmerged);
                let mut entries = engine::split(git, &after.tree())?.0;
                entries.retain(|path, _| !unmerged.contains_key(path));
                (index::Goal::of_files(entries), unmerged)
            }
            (_, Some(shown), _) => (index::Goal::of_tree(shown.tree()?), shown.stages()?),
            (_, None, Some(files)) => {
                let tree = self.commit(files)?.tree();
                match engine::tree_id(&tree) {
                    Some(tree) => (index::Goal::of_tree(tree), BTreeMap::new()),
                    None => {
                        let (merged, unmerged) = engine::split(git, &tree)?;
                        (index::Goal::of_files(merged), unmerged)
                    }
                }
            }
            (_, None, None) => {
                let tree = blobs::tree_or_empty(git, change.to.at.as_ref())?;
                (index::Goal::of_tree(tree), BTreeMap::new())
            }
        };
        let state = index::open(git)?;
        let mut conflicts = planned.unmerged.clone();
        let mut cleared = BTreeSet::new();
        if change.edits == Edits::Dropped {
            let unresolved = index::unmerged(&state);
            cleared = sparse::standing_left_out(git, unresolved.keys())?;
            let pointers = unresolved.into_iter();
            conflicts.extend(pointers.filter(|(_, stages)| sparse::is_pointer(stages)));
        }
        let gains = || planned.goal.files(git);
        planned.set = Some(FileSet::of(git, &state, gains, &conflicts, &cleared)?);
        if matches!(change.edits, Edits::Carried | Edits::Along) {
            cleared.extend(gits_sides(git, &state, change.from.files(), &planned.goal)?);
        }
        planned.clears.extend(cleared);
        Ok(())
    }

    /// jj's commit of the files of the checkout called `name`.
    fn files_of(&self, name: &WorkspaceName) -> Result<Commit, VcsError> {
        let id = self
            .repo
            .view()
            .get_wc_commit_id(name)
            .ok_or_else(|| failed("read jj's working copy", "the workspace has none"))?;
        self.commit_by(self.repo.as_ref(), id)
    }

    /// The commit of the files `planned` leaves, seen by nothing yet, and each
    /// path where the edits it takes along are in conflict.
    fn after(
        &self,
        planned: &Planned<'_>,
        before: &Commit,
    ) -> Result<(Commit, BTreeMap<String, index::Stages>), NotWritten> {
        let mut unmerged = BTreeMap::new();
        let change = planned.change;
        let root = || self.repo.store().root_commit().block_on();
        let commit = |at: Option<&CommitId>| at.map_or_else(|| Ok(root()), |at| self.commit(at));
        let new_head = commit(change.to.at.as_ref())?;
        let onto = commit(change.to.files())?;
        let was_stopped = stops::kind(planned.git.git_dir()).is_some();
        let (tree, goes_along) = match change.edits {
            Edits::Stay | Edits::Converted => (before.tree(), true),
            Edits::Dropped => (onto.tree(), false),
            Edits::Whole => {
                let (_, to) = planned
                    .whole
                    .as_ref()
                    .ok_or_else(|| failed("write a checkout's state", "the change keeps none"))?;
                let (held, conflicts) = engine::split(&planned.git, &before.tree())?;
                let held = held.into_keys().chain(conflicts.into_keys()).collect();
                let on = index_entries(&planned.git, change.to.files())?;
                let tree = whole::tracked_tree(&planned.git, to, &on, &held)?;
                let store = self.repo.store().clone();
                let tree = MergedTree::resolved(store, TreeId::from_bytes(tree.as_bytes()));
                let edited = tree.tree_ids() != onto.tree_ids();
                (tree, edited || !before.description().is_empty())
            }
            Edits::Carried | Edits::Along => {
                // Where a merge stops, what is in conflict is its own.
                if !was_stopped && change.stop != Stop::Begins {
                    let ends = (change.from.files(), change.to.files());
                    unsettled::refuse_somebodys(&planned.git, ends.0, ends.1)?;
                }
                let from = commit(change.from.files())?.tree();
                let (files, onto) = (before.tree(), onto.tree());
                let unresolved_here = engine::unresolved(&files, &from)?;
                let state = index::open(&planned.git)?;
                let is_as_committed =
                    files.tree_ids() == from.tree_ids() && index::unmerged(&state).is_empty();
                let carried = if is_as_committed {
                    onto.clone()
                } else if !unresolved_here.is_empty() && !was_stopped {
                    if from.tree_ids() != onto.tree_ids() {
                        return Err(unresolved(&change.dir, unresolved_here));
                    }
                    files
                } else if !unresolved_here.is_empty() && !onto.has_conflict() {
                    refuse_other_than_staged(&planned.git, &change.dir, &files)?;
                    onto.clone()
                } else {
                    let is_along = change.edits == Edits::Along;
                    let brought = match is_along {
                        true => engine::along(&files, &from, &onto)?,
                        false => engine::carry(&files, &from, &onto)?,
                    };
                    match brought {
                        engine::Along::Made(merged) if is_along => {
                            let (files, conflicts) = as_files(self, &change.dir, merged)?;
                            unmerged = conflicts;
                            files
                        }
                        engine::Along::Made(files) => files,
                        engine::Along::Meet(edits) => {
                            let ends = (change.from.files(), change.to.files());
                            let dir = &change.dir;
                            return Err(
                                unsettled::edits_refused(&self.git, dir, ends, &edits).into()
                            );
                        }
                        engine::Along::Clash(_) => {
                            return Err(edited_and_moved(&change.dir, &files, &from, &onto))
                        }
                    }
                };
                let edited = carried.tree_ids() != onto.tree_ids();
                let described = !before.description().is_empty() && !was_stopped;
                (carried, edited || described)
            }
        };
        if !goes_along && change.to.files.is_some() && onto.id() != new_head.id() {
            return Ok((onto, unmerged));
        }
        let mut tx = self.transaction();
        let repo = tx.repo_mut();
        let mut made = repo.new_commit(vec![onto.id().clone()], tree).detach();
        if goes_along {
            if self.moves_whole(planned, before) {
                made.set_change_id(before.change_id().clone());
                made.set_predecessors(vec![before.id().clone()]);
            }
            if !was_stopped {
                made.set_description(before.description());
            }
        }
        let made = made.write_hidden().block_on();
        Ok((made.or_failed("carry the edits")?, unmerged))
    }

    /// Whether nothing but this checkout stands on `before`, which a bookmark,
    /// another checkout or a commit on it of a jj user's would.
    fn moves_whole(&self, planned: &Planned<'_>, before: &Commit) -> bool {
        lone(self.repo.view(), &planned.name, before.id())
    }

    /// `change` made in jj's view on top of `repo`, not yet published.
    fn view_of(
        &self,
        repo: &Arc<ReadonlyRepo>,
        change: &StoreChange,
        afters: &[(WorkspaceNameBuf, &CheckoutChange, Option<JjId>)],
    ) -> Result<Transaction, VcsError> {
        const WHAT: &str = "settle jj's view";
        let mut tx = repo.start_transaction();
        let names: Vec<_> = afters.iter().map(|(name, ..)| name.clone()).collect();
        let named = names.first().cloned().unwrap_or_else(|| self.name());
        tx.set_workspace_name(&named);
        let view = tx.repo_mut();
        for m in &change.refs {
            self.tell_jj(view, m)?;
        }
        for (name, c, after) in afters {
            // HEAD told alone, where jj has yet to take in what its checkout
            // committed, would read as jj having moved the checkout.
            let Some(after) = after else { continue };
            let known = view.view().get_wc_commit_id(name).cloned();
            if let Some(before) = known.filter(|before| before != after) {
                if lone(view.view(), name, &before) {
                    let before = self.commit_by(view, &before)?;
                    view.record_abandoned_commit(&before);
                }
            }
            let after = self.commit_by(view, after)?;
            view.add_head(&after).block_on().or_failed(WHAT)?;
            view.set_wc_commit(name.clone(), after.id().clone())
                .or_failed(WHAT)?;
            let at = c.to.at.as_ref().map(jj_id);
            view.set_git_head_target(name, at.map_or(RefTarget::absent(), RefTarget::normal));
        }
        view.rebase_descendants().block_on().or_failed(WHAT)?;
        for left in &change.hides {
            engine::hide(view, &jj_id(left));
        }
        for listed in &change.lists {
            let listed = self.commit_by(view, &jj_id(listed))?;
            view.add_head(&listed).block_on().or_failed(WHAT)?;
        }
        // A head hidden takes the branches below it out of jj's sight.
        let branches: Vec<_> = view
            .view()
            .local_bookmarks()
            .map(|(name, target)| (name.to_owned(), target.clone()))
            .collect();
        for (name, target) in branches {
            view.set_local_bookmark_target(&name, target);
        }
        view.rebase_descendants().block_on().or_failed(WHAT)?;
        let is_named = |branch: &str| {
            let of = |m: &RefMove| m.name.strip_prefix(head::HEADS) == Some(branch);
            change.refs.iter().any(of)
        };
        let told = git::export_some_refs(view, |kind, symbol| {
            kind == git::GitRefKind::Bookmark && is_named(symbol.name.as_str())
        })
        .or_failed(WHAT)?;
        if let Some((symbol, why)) = told.failed_bookmarks.first() {
            return Err(failed(
                WHAT,
                format!(
                    "branch {} is not jj's to move: {why}",
                    symbol.name.as_symbol()
                ),
            ));
        }
        refuse_strays(repo.view(), view.view(), &is_named, &names)?;
        Ok(tx)
    }

    /// Publish `tx` as what `note` says it is. Where another operation came in
    /// since it was built, `again` builds it on that one: git's side is held,
    /// so nothing that one did to it is lost.
    fn publish(
        &self,
        mut tx: Transaction,
        note: &Note,
        again: impl Fn(&Self, &Arc<ReadonlyRepo>) -> Result<Transaction, VcsError>,
    ) -> Result<Arc<ReadonlyRepo>, VcsError> {
        const WHAT: &str = "commit jj's operation";
        let heads = self.repo.op_heads_store().clone();
        loop {
            let base = tx.base_repo().clone();
            {
                let _lock = heads.lock().block_on().or_failed(WHAT)?;
                let stands = heads.get_op_heads().block_on().or_failed(WHAT)?;
                if stands == [base.op_id().clone()] {
                    if !tx.repo().has_changes() {
                        return Ok(base);
                    }
                    engine::label(&mut tx, note.by.clone());
                    let made = tx.write(&note.what).block_on().or_failed(WHAT)?;
                    let made = made.leave_unpublished();
                    heads
                        .update_op_heads(&[base.op_id().clone()], made.op_id())
                        .block_on()
                        .or_failed(WHAT)?;
                    return Ok(made);
                }
            }
            tx = again(self, &self.latest(&base)?)?;
        }
    }

    /// Write as git does what a `jj` command wrote as git stores it, a write
    /// like any other; `false` where rwv wrote the files last.
    pub(super) fn heal(&mut self) -> Result<bool, VcsError> {
        if !converting::left_by_another(&self.ws)? {
            return Ok(false);
        }
        let hold = self.hold()?;
        let mut first = true;
        patiently(&hold, || {
            if !std::mem::take(&mut first) {
                self.catch_up()?;
                self.ws = load(&engine::settings(&self.git)?, self.dir())?;
            }
            self.try_heal(&hold)
        })?;
        converting::read_again(&mut self.ws)?;
        Ok(true)
    }

    fn try_heal(&self, hold: &Hold) -> Result<(), NotWritten> {
        let repairs = converting::repairs(&self.ws, self.dir())?;
        self.put_in_place(hold, &repairs, engine::HEAL)
    }

    /// Have `repairs` stand in place of the files they are of.
    pub(super) fn replace(&self, repairs: &Repairs, what: &str) -> Result<(), NotWritten> {
        let hold = self.hold()?;
        patiently(&hold, || self.put_in_place(&hold, repairs, what))
    }

    fn put_in_place(&self, hold: &Hold, repairs: &Repairs, what: &str) -> Result<(), NotWritten> {
        let dir = self.dir();
        if repairs.files.is_empty() {
            return Ok(());
        }
        let _index = lock_index(hold, dir)?;
        let written = repairs.files.iter().filter(|repair| repair.writes());
        let files: Vec<FileWas> = written
            .map(|repair| FileWas {
                path: repair.path.clone(),
                had: true,
                goes: Goes::to(Some((repair.mode, repair.id))),
            })
            .collect();
        refuse_unreplaceable(dir, files.iter().map(|file| &file.path))?;
        let stands = Stand::of(&head::on(&self.git)?);
        let change = StoreChange {
            checkouts: vec![CheckoutChange {
                dir: dir.to_path_buf(),
                from: stands.clone(),
                to: stands,
                edits: Edits::Converted,
                stop: Stop::Stays,
                clears: Vec::new(),
                shows: None,
                takes: None,
                leaves: None,
            }],
            unlogged: true,
            ..StoreChange::default()
        };
        let writes = Writes {
            dir: dir.to_path_buf(),
            git_dir: self.git.git_dir().to_path_buf(),
            files,
            after: None,
        };
        let writing = Writing::begin(hold, change, (what, None), vec![writes], None, None)?;
        match repairs.make(|name| step(name, dir)) {
            Ok(()) => {
                writing.end();
                Ok(())
            }
            Err(e) => Err(taken_back(writing, e)),
        }
    }

    /// Record in jj what a kill left git holding.
    pub(super) fn finish(hold: &Hold, note: &Note) -> Result<(), VcsError> {
        if !note.concerns_jj() || !has_jj(hold) {
            return Ok(());
        }
        let home = hold.home().expect("a store of jj's has a checkout");
        let session = Self::of_store(home)?;
        let mut afters = Vec::new();
        let there = |was: &&(&super::pending::Was, &CheckoutChange)| was.0.dir.exists();
        let checkouts: Vec<_> = note.checkouts.iter().zip(&note.change.checkouts).collect();
        for (was, c) in checkouts.iter().filter(there) {
            if was.after.is_none() && c.edits != Edits::Stay {
                continue;
            }
            let name = workspace_name(&gix_at(&was.dir)?);
            afters.push((name, *c, was.after.as_ref().map(jj_id)));
        }
        let tx = session.view_of(&session.repo, &note.change, &afters)?;
        let repo = session.publish(tx, note, |s, repo| s.view_of(repo, &note.change, &afters))?;
        for (was, _) in checkouts.iter().filter(there) {
            let Some(after) = &was.after else { continue };
            let mut ws = load(&engine::settings(&gix_at(&was.dir)?)?, &was.dir)?;
            let after = ws
                .repo_loader()
                .store()
                .get_commit(&jj_id(after))
                .or_failed("record the files")?;
            let mut locked = ws
                .start_working_copy_mutation()
                .block_on()
                .or_failed("lock jj's working copy")?;
            let files = locked.locked_wc();
            files
                .reset(&after)
                .block_on()
                .or_failed("record the files")?;
            engine::hold_what_git_holds(&gix_at(&was.dir)?, files, &after)?;
            locked
                .finish(repo.op_id().clone())
                .block_on()
                .or_failed("record the files")?;
        }
        Ok(())
    }
}

fn has_jj(hold: &Hold) -> bool {
    hold.home()
        .is_some_and(|home| home.join(".jj").join("repo").is_dir())
}

/// How far a write that failed had come.
enum Unfinished {
    Before(VcsError),
    /// jj's operation is published, which nothing takes back.
    After(VcsError),
}

impl From<VcsError> for Unfinished {
    fn from(e: VcsError) -> Self {
        Self::Before(e)
    }
}

/// Whether the checkout called `name` alone holds `commit`.
fn lone(view: &View, name: &WorkspaceName, commit: &JjId) -> bool {
    let bookmarked = view
        .local_bookmarks()
        .any(|(_, target)| target.present_adds().any(|id| id == commit));
    let elsewhere = view
        .wc_commit_ids()
        .iter()
        .any(|(other, id)| other != name && id == commit);
    !bookmarked && !elsewhere && view.heads().contains(commit)
}

/// Whether jj moved a branch or a checkout that the change does not name.
fn refuse_strays(
    now: &View,
    then: &View,
    is_named: &impl Fn(&str) -> bool,
    own: &[WorkspaceNameBuf],
) -> Result<(), VcsError> {
    let others = |view: &View| {
        let branches: Vec<_> = view
            .local_bookmarks()
            .filter(|(name, _)| !is_named(name.as_str()))
            .map(|(name, target)| (name.to_owned(), target.clone()))
            .collect();
        let mut checkouts = view.wc_commit_ids().clone();
        checkouts.retain(|name, _| !own.contains(name));
        (branches, checkouts)
    };
    match others(now) == others(then) {
        true => Ok(()),
        false => Err(failed(
            "settle jj's view",
            "it would move a branch or a checkout the change does not name",
        )),
    }
}

/// Refuse where the checkout does not stand as `c` says it did.
fn stands(c: &CheckoutChange) -> Result<(), NotWritten> {
    let now = Stand::of(&head::on(&gix_at(&c.dir)?)?);
    match (&now.branch, &now.at) == (&c.from.branch, &c.from.at) {
        true => Ok(()),
        false => Err(NotWritten::moved(&c.dir, What::Head)),
    }
}

/// Point HEAD where `c` goes, its branch already there, and log it.
pub(super) fn stand(c: &CheckoutChange, log: Option<&str>, what: &str) -> Result<(), VcsError> {
    let git = gix_at(&c.dir)?;
    let Some(to) = c.to.on() else {
        return Ok(());
    };
    let now = head::on(&git)?;
    let in_place = to.branch().is_some() && to.branch() == now.branch();
    if !in_place && now != to {
        let was = c.from.on().unwrap_or(now);
        return head::attach(&git, &was, &to, log);
    }
    if head::last_brought_to(git.git_dir()).as_ref() == to.commit() {
        return Ok(());
    }
    let was = c.from.files().or(c.from.at.as_ref());
    head::log_head(&git, was, to.commit(), log.unwrap_or(what))
}

impl CheckoutChange {
    /// Whether jj's own record of the files changes, and not HEAD's alone.
    fn opens(&self) -> bool {
        self.edits != Edits::Stay || self.from.at != self.to.at
    }
}

impl Planned<'_> {
    fn after(&self) -> (WorkspaceNameBuf, &CheckoutChange, Option<JjId>) {
        let after = self.after.as_ref().map(|after| after.id().clone());
        (self.name.clone(), self.change, after)
    }

    fn writes(&self) -> Writes {
        Writes {
            dir: self.change.dir.clone(),
            git_dir: self.git.git_dir().to_path_buf(),
            files: self.files.clone(),
            after: self.after.as_ref().map(|after| rwv_id(after.id())),
        }
    }

    /// Refuse what is somebody's at a file in conflict and came there since the
    /// change was made: a change that drops the edits holds what it keeps.
    fn refuse_what_came_to_a_conflict(
        &self,
        disk: &mut index::Files<'_>,
    ) -> Result<(), NotWritten> {
        let (change, git) = (self.change, &self.git);
        if change.edits == Edits::Converted || change.stop == Stop::Begins {
            return Ok(());
        }
        let (from, to) = (change.from.files(), change.to.files());
        if change.edits != Edits::Dropped {
            return match stops::kind(git.git_dir()) {
                Some(_) => Ok(()),
                None => Ok(unsettled::refuse_somebodys(git, from, to)?),
            };
        }
        let mut loose = AtOpen::between(git, from, to)?.strangers();
        if let Some(takes) = change.takes.as_ref().filter(|_| !loose.is_empty()) {
            let kept = index_entries(git, Some(takes))?;
            let mut stands = BTreeSet::new();
            for path in loose {
                if disk.entry(&path)?.as_ref() != kept.get(&path) {
                    stands.insert(path);
                }
            }
            loose = stands;
        }
        match loose.is_empty() {
            true => Ok(()),
            false => Err(unsettled::edits_refused(git, &change.dir, (from, to), &loose).into()),
        }
    }

    /// Whether everything about to be written stands as it was read, is
    /// nobody's work, and can be replaced.
    fn refuse_what_moved(&self) -> Result<(), NotWritten> {
        let (change, git) = (self.change, &self.git);
        let Some(before) = self.before.as_ref().filter(|_| change.edits != Edits::Stay) else {
            return Ok(());
        };
        let state = index::open(git)?;
        let mut disk = index::Files::of(git, &state)?;
        self.refuse_what_came_to_a_conflict(&mut disk)?;
        let untracked = match change.edits {
            Edits::Carried | Edits::Along | Edits::Whole => self.in_the_way(&state)?,
            _ => Vec::new(),
        };
        if !untracked.is_empty() {
            let dir = change.dir.clone();
            let held = untracked;
            return Err(NotWritten::Held(Holding::Edits { dir, held }));
        }
        if let Some((from, to)) = &self.whole {
            let now = whole::now(git)?;
            let mut paths = differing(&from.recs, &to.recs);
            paths.extend(self.files.iter().map(|file| file.path.clone()));
            let stands = |path: &String| {
                now.files.get(path) == from.files.get(path)
                    && now.recs.get(path) == from.recs.get(path)
            };
            if let Some(path) = paths.into_iter().find(|path| !stands(path)) {
                return Err(NotWritten::moved(&change.dir, What::File(path)));
            }
        }
        let tree = before.tree();
        for file in &self.files {
            if self.fileless.contains(&file.path) || self.lent.contains(&file.path) {
                continue;
            }
            let path = jj_lib::repo_path::RepoPathBuf::from_internal_string(file.path.as_str())
                .or_failed("read a path")?;
            let was = tree.path_value(&path).block_on().or_failed("read a tree")?;
            let Some(Some((mode, id))) = git_entry(&was) else {
                continue;
            };
            let raw = || -> Result<bool, VcsError> {
                if mode == Mode::SYMLINK {
                    return Ok(false);
                }
                let at = change.dir.join(&file.path);
                let held = std::fs::read(&at).or_failed(&format!("read {}", at.display()))?;
                Ok(index::blob_id(&held)? == id)
            };
            let same = match disk.entry(&file.path)? {
                Some(now) => now == (mode, id) || now.0 == mode && file.had && raw()?,
                None => false,
            };
            if !same {
                return Err(NotWritten::moved(
                    &change.dir,
                    What::File(file.path.clone()),
                ));
            }
        }
        if change.edits == Edits::Carried && change.to.files.is_none() && change.stop == Stop::Stays
        {
            self.refuse_staged(&state, &mut disk)?;
        }
        refuse_unreplaceable(&change.dir, self.files.iter().map(|file| &file.path))
    }

    /// An entry staged where the change writes one of its own is somebody's.
    fn refuse_staged(
        &self,
        state: &gix::index::File,
        disk: &mut index::Files<'_>,
    ) -> Result<(), NotWritten> {
        let (from, to) = (self.change.from.files(), self.change.to.files());
        let staged = index::staged(state);
        for (path, was, goes) in blobs::changes_between(&self.git, from, to)? {
            let entry = staged.get(&path).copied();
            if entry != was && entry != goes && entry != disk.entry(&path)? {
                return Err(NotWritten::moved(&self.change.dir, What::File(path)));
            }
        }
        Ok(())
    }

    /// The files the change adds that something git does not track stands in
    /// place of.
    fn in_the_way(&self, state: &gix::index::File) -> Result<Vec<Held>, VcsError> {
        let from = self.change.from.files();
        if let Some(tree) = self.goal.tree() {
            let from = from
                .map(|from| blobs::tree_of(&self.git, from))
                .transpose()?;
            let mut written = blobs::added(&self.git, from, tree)?;
            written.extend(self.unmerged.keys().cloned());
            if !engine::any_stands(&self.git, written) {
                return Ok(Vec::new());
            }
        }
        let mut onto = self.goal.files(&self.git)?.clone();
        // No file that stands there holds what a stop leaves.
        let written = (Mode::FILE, self.git.object_hash().null());
        onto.extend(self.unmerged.keys().map(|path| (path.clone(), written)));
        if let Some(set) = &self.set {
            onto.retain(|path, _| !set.outside().contains(path));
        }
        if let Some((from, _)) = &self.whole {
            onto.retain(|path, _| !from.files.contains_key(path));
        }
        engine::in_the_way(&self.git, state, &index_entries(&self.git, from)?, &onto)
    }

    fn also(&mut self, path: String, had: bool, goes: Goes) {
        if !self.files.iter().any(|file| file.path == path) {
            self.files.push(FileWas { path, had, goes });
        }
    }

    /// The index's files that are to be written where none stands.
    fn gains(&self) -> Result<index::Entries, VcsError> {
        let held = self.goal.files(&self.git)?;
        let new = self.files.iter().filter(|file| !file.had);
        Ok(new
            .filter_map(|file| held.get_key_value(&file.path))
            .filter(|(path, (mode, _))| {
                let left_out = |set: &FileSet| set.outside().contains(*path);
                *mode != Mode::COMMIT && !self.set.as_ref().is_some_and(left_out)
            })
            .map(|(path, entry)| (path.clone(), *entry))
            .collect())
    }

    /// Have jj's open working copy hold the files git would, and convert what
    /// it is to write. Neither shows in the checkout: jj keeps its own state in
    /// memory until the write is done.
    fn prepare(
        &self,
        store: &Arc<jj_lib::store::Store>,
        ws: &mut LockedWorkspace<'_>,
    ) -> Result<(), VcsError> {
        const WHAT: &str = "write the files";
        let (Some(before), Some(after), Some(set)) = (&self.before, &self.after, &self.set) else {
            return Ok(());
        };
        let before = store.get_commit(before.id()).or_failed(WHAT)?;
        let after = store.get_commit(after.id()).or_failed(WHAT)?;
        let files = ws.locked_wc();
        if files.old_tree().tree_ids_and_labels() != before.tree().tree_ids_and_labels() {
            files.reset(&before).block_on().or_failed(WHAT)?;
        }
        if set.hold(files, &before)? {
            // Whatever jj has no record of, its command reads again, unconverted.
            let staged = index::staged(&index::open(&self.git)?);
            let tree = engine::snapshot_tracked(&self.git, files, &staged)?;
            if tree.tree_ids_and_labels() != before.tree().tree_ids_and_labels() {
                files.reset(&before).block_on().or_failed(WHAT)?;
            }
        }
        converting::prepare(files, &before.tree(), &after.tree(), self.fileless.clone())
    }

    fn write_files(
        &self,
        store: &Arc<jj_lib::store::Store>,
        ws: &mut LockedWorkspace<'_>,
        mut fill: Option<&mut checkout::Fill<'_>>,
    ) -> Result<(), VcsError> {
        const WHAT: &str = "write the files";
        let (Some(before), Some(after)) = (&self.before, &self.after) else {
            return Ok(());
        };
        if self.change.edits == Edits::Stay {
            return Ok(());
        }
        for path in &self.clears {
            if let Some(above) = index::cut_off_by(&self.change.dir, path) {
                return Err(failed(WHAT, format!("{path} is reached through {above}")));
            }
            let at = self.change.dir.join(path);
            std::fs::remove_file(&at)
                .map_err(|e| VcsError::io(format!("failed to clear {}", at.display()), e))?;
            pending::remove_empty_above(&self.change.dir, path);
        }
        let after = store.get_commit(after.id()).or_failed(WHAT)?;
        let files = ws.locked_wc();
        if let Some(fill) = &mut fill {
            let before = store.get_commit(before.id()).or_failed(WHAT)?;
            fill.place(&self.git, self.gains()?, (&before, &after), files)?;
            step("store-files-placed", &self.change.dir)?;
        }
        let stood = match &self.change.shows {
            Some(shown) => checkout::left_standing(&self.git, &self.change.dir, shown)?,
            None => BTreeMap::new(),
        };
        let stats = files.check_out(&after).block_on().or_failed(WHAT)?;
        if stats.skipped_files > 0 {
            let state = index::open(&self.git)?;
            let held = self.in_the_way(&state)?;
            return Err(match held.is_empty() {
                true => {
                    let moved: Vec<String> = self.files.iter().map(|f| f.path.clone()).collect();
                    failed(WHAT, named_in_the_way(&self.git, &after.tree(), &moved)?)
                }
                false => VcsError::refused(&self.change.dir, Why::EditsHeld(held)),
            });
        }
        if let Some(fill) = fill {
            fill.count(&self.change.dir, files)?;
        }
        match &self.change.shows {
            Some(shown) => checkout::leave(&self.git, &self.change.dir, shown, &stood),
            None => Ok(()),
        }
    }

    /// What the index comes to hold of each path whose commit's version or file
    /// changes. A file in no commit stays staged, as it is now.
    fn versions(&self) -> Result<Vec<(String, index::Versions)>, VcsError> {
        let from = index_entries(&self.git, self.change.from.files())?;
        let to = index_entries(&self.git, self.change.to.at.as_ref())?;
        let held = self.goal.files(&self.git)?;
        let written = self.files.iter().map(|file| file.path.clone());
        let written = written.filter(|path| !self.lent.contains(path));
        let mut paths: BTreeSet<String> = index::differing(&from, &to).into_iter().collect();
        paths.extend(written.chain(self.unmerged.keys().cloned()));
        let of = |path: &String| match self.unmerged.get(path) {
            Some(stages) => index::Versions::Unmerged(*stages),
            None => match to.get(path).or_else(|| held.get(path)) {
                Some(entry) => index::Versions::Merged(*entry),
                None => index::Versions::None,
            },
        };
        Ok(paths
            .into_iter()
            .map(|path| (path.clone(), of(&path)))
            .collect())
    }

    /// The commit all the checkout comes to hold is kept as, which held all
    /// that `takes` keeps.
    fn leaves(&self, takes: &CommitId) -> Result<CommitId, VcsError> {
        let mut state = whole::read(&self.git, takes)?.state;
        for file in &self.files {
            match &file.goes {
                _ if self.lent.contains(&file.path) => continue,
                Goes::To(mode, id) => {
                    let blob = (format!("{mode:06o}"), id.clone());
                    state.files.insert(file.path.clone(), blob)
                }
                Goes::Away | Goes::Conflict => state.files.remove(&file.path),
            };
        }
        // No file is written for a submodule: it reads as its entry does.
        let pointer = format!("{:06o}", Mode::COMMIT.bits());
        for (path, versions) in self.versions()? {
            let rec = whole::rec(versions);
            if state.files.get(&path).is_some_and(|file| file.0 == pointer) {
                state.files.remove(&path);
            }
            match &rec {
                Some(Rec::Entry(entry)) if entry.0 == pointer => {
                    state.files.insert(path.clone(), entry.clone());
                }
                _ => {}
            }
            match rec {
                Some(rec) => state.recs.insert(path, rec),
                None => state.recs.remove(&path),
            };
        }
        whole::commit(&self.git, self.change.to.files(), &state, Beside::Nothing)
    }

    fn write_index(&self, read: &index::Read) -> Result<(), VcsError> {
        let (change, git) = (self.change, &self.git);
        match (change.edits, &change.to.files) {
            (Edits::Stay | Edits::Converted, _) => Ok(()),
            (Edits::Along, _) => index::put_versions(git, &self.versions()?),
            (Edits::Whole, _) => {
                let (from, to) = self.whole.as_ref().expect("it was planned from both");
                let versions = differing(&from.recs, &to.recs)
                    .into_iter()
                    .map(|path| Ok((path.clone(), whole::versions(to.recs.get(&path))?)))
                    .collect::<Result<Vec<_>, VcsError>>()?;
                index::put_versions(git, &versions)
            }
            (Edits::Carried, None) => {
                let from = change.from.files();
                let from = from.map(|from| blobs::tree_of(git, from)).transpose()?;
                let whole = self.goal.tree();
                let to = whole.ok_or_else(|| {
                    failed("write the index", "the commit's own files are in conflict")
                })?;
                index::bring(git, from, to)
            }
            (Edits::Dropped, None) | (_, Some(_)) => {
                index::reset_unmerged(git, &self.goal, &self.unmerged, read)
            }
        }
    }
}
