//! The note each write to a store leaves while it runs. A jj operation is
//! atomic; the files, the index, refs and HEAD beside it are written one after
//! another, by this process and not by a git that outlives it.
//!
//! Until its files, index and records are all written, a write that fails or is
//! killed is put back from what it set aside. From then on the note is marked,
//! and only refs, HEAD and jj's operation are left: a kill there is finished by
//! whoever next opens the store, and a failure is still put back.
//!
//! What a write replaces is set aside whole before the note is written, so a
//! file set aside that is not there is one that was lost.

use super::change::{CheckoutChange, Edits, Stop, StoreChange};
use super::engine::Session;
use super::hold::{self, Hold, Made};
use super::present::head::{self, RefMove};
use super::present::{index, stops};
use super::{gix_at, oid, recording, records, OrFailed};
use crate::git::shared::restore_backup::checkouts;
use crate::state_file::{StateFile, StatePath};
use crate::vcs::{
    CommitId, Interrupted, On, Operation, RecordKey, RestorePointMark, StepFailed, StoreId,
    VcsError,
};
use gix::index::entry::Mode;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// In a checkout's git directory: what a write is replacing there.
const ASIDE: &str = "rwv-store-old";
/// In a store: the writes given up because they could be neither finished nor
/// put back, each in a directory by its number.
const GIVEN_UP: &str = "rwv-store-given-up";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Note {
    pub(super) change: StoreChange,
    /// The log entry it is part of, and its verb.
    pub(super) by: Option<String>,
    /// The operation's text, and the reflogs' where that is another.
    pub(super) what: String,
    pub(super) log: Option<String>,
    /// All is written but refs, HEAD and jj's operation.
    pub(super) marked: bool,
    pub(super) checkouts: Vec<Was>,
    /// The key's record as it was.
    record: Option<(PathBuf, Option<String>)>,
}

/// One checkout as it was, with what goes where.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Was {
    pub(super) dir: PathBuf,
    git_dir: PathBuf,
    /// By HEAD's log, the commit its files were last brought to.
    brought: Option<CommitId>,
    had_index: bool,
    files: Vec<FileWas>,
    /// jj's commit of the new files, where jj is told of any.
    pub(super) after: Option<CommitId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileWas {
    pub(super) path: String,
    pub(super) had: bool,
    pub(super) goes: Goes,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Goes {
    Away,
    /// To a file of this mode and git id.
    To(u32, String),
    /// To a conflict's text, which no id names.
    Conflict,
}

impl Goes {
    pub(super) fn to(entry: Option<(Mode, gix::ObjectId)>) -> Self {
        entry.map_or(Self::Away, |(mode, id)| {
            Self::To(mode.bits(), id.to_hex().to_string())
        })
    }
}

/// A checkout to be written, before anything of it is.
pub(super) struct Writes {
    pub(super) dir: PathBuf,
    pub(super) git_dir: PathBuf,
    pub(super) files: Vec<FileWas>,
    pub(super) after: Option<CommitId>,
}

/// The names in a checkout's git directory that a write may change beside the
/// index and HEAD.
fn private_names() -> impl Iterator<Item = &'static str> {
    stops::NAMES.into_iter().chain([
        "ORIG_HEAD",
        StateFile::JjIntegration.file_name(),
        StateFile::CheckoutRecord.file_name(),
    ])
}

/// A write under way: noted, with what it replaces set aside. Ended by
/// [`Writing::end`] or taken back by [`Writing::put_back`]; left alone it stands
/// for the next open, as after a kill.
#[must_use]
pub(super) struct Writing<'h> {
    hold: &'h Hold,
    pub(super) note: Note,
    /// How many changes of the store the log's entry held before it.
    logged: usize,
}

fn note_in(common_dir: &Path) -> StatePath {
    StateFile::StoreNote.in_dir(common_dir)
}

fn write_note(common_dir: &Path, note: &Note) -> Result<(), VcsError> {
    let bytes = serde_json::to_vec(note).expect("a note serializes");
    note_in(common_dir)
        .publish(&bytes)
        .or_failed("write a change down")
}

fn read_note(common_dir: &Path) -> Result<Option<Note>, VcsError> {
    let at = note_in(common_dir);
    let what = format!("read {at}, which an unfinished write left");
    match at.read() {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).or_failed(&what),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).or_failed(&what),
    }
}

impl<'h> Writing<'h> {
    pub(super) fn begin(
        hold: &'h Hold,
        change: StoreChange,
        (what, log): (&str, Option<&str>),
        checkouts: Vec<Writes>,
        key: Option<&RecordKey>,
    ) -> Result<Self, VcsError> {
        let common_dir = hold.common_dir();
        if note_in(common_dir).exists() {
            return Err(super::failed(
                format!("write to {}", common_dir.display()),
                "another write to it is not done",
            ));
        }
        let record = key
            .and_then(|key| records::record_file(common_dir, key))
            .map(|at| {
                let text = std::fs::read_to_string(&at).ok();
                (at, text)
            });
        let note = Note {
            change,
            by: crate::oplog::running::label(),
            what: what.to_owned(),
            log: log.map(str::to_owned),
            marked: checkouts.is_empty(),
            checkouts: checkouts
                .into_iter()
                .map(|w| Was {
                    brought: head::last_brought_to(&w.git_dir),
                    had_index: w.git_dir.join("index").exists(),
                    dir: w.dir,
                    git_dir: w.git_dir,
                    files: w.files,
                    after: w.after,
                })
                .collect(),
            record,
        };
        let aside = note.checkouts.iter().try_for_each(Was::set_aside);
        aside.inspect_err(|_| note.drop_aside())?;
        let logged = recording::so_far(common_dir)?;
        recording::change(common_dir, &note.change)?;
        if let Err(e) = write_note(common_dir, &note) {
            note.drop_aside();
            recording::take_back(common_dir, logged)?;
            return Err(e);
        }
        Ok(Self { hold, note, logged })
    }

    pub(super) fn common_dir(&self) -> &Path {
        self.hold.common_dir()
    }

    pub(super) fn move_refs(&self) -> Result<(), VcsError> {
        head::move_refs(self.hold, &self.note.change.refs, self.note.said())
    }

    /// Say that all but refs, HEAD and jj's operation is written.
    pub(super) fn mark(&mut self) -> Result<(), VcsError> {
        self.note.marked = true;
        write_note(self.hold.common_dir(), &self.note)
    }

    pub(super) fn end(self) {
        end(self.hold.common_dir(), &self.note);
    }

    pub(super) fn put_back(mut self) -> Result<(), VcsError> {
        put_back(self.hold, &mut self.note)?;
        recording::take_back(self.hold.common_dir(), self.logged)
    }
}

fn end(common_dir: &Path, note: &Note) {
    let _ = note_in(common_dir).remove();
    note.drop_aside();
}

fn remove_tree(at: &Path) -> Result<(), VcsError> {
    match std::fs::remove_dir_all(at) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).or_failed(&format!("remove {}", at.display()))
        }
        _ => Ok(()),
    }
}

/// A second name for the file at `from`, or a copy where the two places cannot
/// share one.
fn link(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.symlink_metadata()?.is_symlink() {
        let kind = crate::symlink::LinkTarget::on_disk(from);
        let target = std::fs::read_link(from)?;
        return crate::symlink::create(&target, to, kind).map_err(std::io::Error::other);
    }
    std::fs::hard_link(from, to).or_else(|_| std::fs::copy(from, to).map(drop))
}

fn copy_all(from: &Path, to: &Path) -> std::io::Result<()> {
    if !from.is_dir() {
        return std::fs::copy(from, to).map(drop);
    }
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        copy_all(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(())
}

fn remove_any(at: &Path) -> std::io::Result<()> {
    match at.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(at),
        Ok(_) => std::fs::remove_file(at),
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    let (Ok(x), Ok(y)) = (a.symlink_metadata(), b.symlink_metadata()) else {
        return false;
    };
    if x.is_symlink() || y.is_symlink() {
        return std::fs::read_link(a).ok() == std::fs::read_link(b).ok() && x.is_symlink();
    }
    if let (Ok(Some(x)), Ok(Some(y))) = (
        crate::liveness::identity_at(a),
        crate::liveness::identity_at(b),
    ) {
        if x == y {
            return true;
        }
    }
    x.len() == y.len() && std::fs::read(a).ok() == std::fs::read(b).ok()
}

impl Was {
    fn aside(&self) -> PathBuf {
        self.git_dir.join(ASIDE)
    }

    fn old(&self, n: usize) -> PathBuf {
        self.aside().join(format!("f{n}"))
    }

    fn set_aside(&self) -> Result<(), VcsError> {
        let aside = self.aside();
        let private = aside.join("private");
        remove_tree(&aside)?;
        std::fs::create_dir_all(&private).or_failed("set the old files aside")?;
        for (n, file) in self.files.iter().enumerate().filter(|(_, f)| f.had) {
            let at = self.dir.join(&file.path);
            link(&at, &self.old(n)).or_failed(&format!("set {} aside", at.display()))?;
        }
        if self.had_index {
            link(&self.git_dir.join("index"), &aside.join("index"))
                .or_failed("set the index aside")?;
        }
        for name in private_names().chain(["HEAD"]) {
            let from = self.git_dir.join(name);
            if from.exists() {
                copy_all(&from, &private.join(name)).or_failed("set the old state aside")?;
            }
        }
        Ok(())
    }

    fn is_gone(&self) -> bool {
        !self.git_dir.exists() || !self.dir.exists()
    }

    /// Whether git was used here since a write that was killed, which leaves the
    /// checkout to whoever used it. Git uses no index that is locked.
    /// Nor is one that is gone there to be written.
    fn moved_on(&self, lock: &Option<Made>, change: &CheckoutChange) -> bool {
        match lock {
            None => true,
            Some(lock) => !lock.stood() && self.was_brought_elsewhere(change),
        }
    }

    /// [`Was::moved_on`], asked with no lock taken.
    fn is_used_since(&self, change: &CheckoutChange) -> bool {
        !self.is_gone()
            && !self.git_dir.join("index.lock").exists()
            && self.was_brought_elsewhere(change)
    }

    fn was_brought_elsewhere(&self, change: &CheckoutChange) -> bool {
        let brought = head::last_brought_to(&self.git_dir);
        let by_the_write = brought.as_ref() == change.to.at.as_ref()
            || brought.is_some() && brought.as_ref() == change.to.files();
        brought != self.brought && !by_the_write
    }

    /// Refuse where a file set aside does not open.
    fn aside_reads(&self) -> Result<(), VcsError> {
        let files = self.files.iter().enumerate().filter(|(_, f)| f.had);
        let index = self.aside().join("index");
        files
            .map(|(n, file)| (self.old(n), format!("{} as it was", file.path)))
            .chain(
                self.had_index
                    .then(|| (index, "the index as it was".to_owned())),
            )
            .chain([(
                self.aside().join("private/HEAD"),
                "HEAD as it was".to_owned(),
            )])
            .try_for_each(|(at, what)| {
                let opened = match at.symlink_metadata() {
                    Ok(meta) if meta.is_symlink() => Ok(()),
                    _ => std::fs::File::open(&at).map(drop),
                };
                opened.or_failed(&format!("read {what} in {}", at.display()))
            })
    }

    /// Whether the file at `file`'s path is what the write put there, whole or
    /// in part, and not something of the user's.
    fn is_ours(
        &self,
        git: &gix::Repository,
        files: &mut index::Files<'_>,
        file: &FileWas,
        any: bool,
    ) -> Result<bool, VcsError> {
        let at = self.dir.join(&file.path);
        if index::cut_off_by(&self.dir, &file.path).is_some() {
            return Ok(false);
        }
        let Ok(meta) = at.symlink_metadata() else {
            return Ok(true);
        };
        if meta.is_dir() {
            return Ok(false);
        }
        let Goes::To(_, id) = &file.goes else {
            return Ok(any && file.goes == Goes::Conflict);
        };
        if any {
            return Ok(true);
        }
        let id = gix::ObjectId::from_hex(id.as_bytes()).or_failed("read a note")?;
        // A file no filter takes back is known by what it was written from.
        let stored = files.entry(&file.path).ok().flatten();
        if stored.is_some_and(|e| e.1 == id) {
            return Ok(true);
        }
        if meta.is_symlink() {
            return Ok(false);
        }
        let held = std::fs::read(&at).or_failed(&format!("read {}", at.display()))?;
        if index::blob_id(&held)? == id {
            return Ok(true);
        }
        let whole = index::text(git, id)?;
        let starts = |with: &[u8]| with.starts_with(&held);
        Ok(starts(&whole) || files.written(&file.path, &whole).is_ok_and(|w| starts(&w)))
    }

    /// The files the write brought that hold something of the user's now and
    /// that the index has no entry of: where an ignore rule matches one, it is
    /// among no edits.
    fn edited_and_unlisted(&self) -> Result<Vec<String>, VcsError> {
        let git = gix_at(&self.dir)?;
        let state = index::open(&git)?;
        let mut files = index::Files::of(&git, &state)?;
        let mut found = Vec::new();
        for file in self.files.iter().filter(|f| f.goes != Goes::Away) {
            let at = self.dir.join(&file.path);
            let stands = at.symlink_metadata().is_ok_and(|meta| !meta.is_dir())
                && index::cut_off_by(&self.dir, &file.path).is_none();
            let listed = state.entry_index_by_path(file.path.as_str().into()).is_ok();
            if stands && !listed && !self.is_ours(&git, &mut files, file, false)? {
                found.push(file.path.clone());
            }
        }
        Ok(found)
    }

    /// Put each file back that still holds what the write left; one changed
    /// since is the user's.
    fn put_files_back(&self, any: bool) -> Result<(), VcsError> {
        let git = gix_at(&self.dir)?;
        let state = index::open(&git)?;
        let mut files = index::Files::of(&git, &state)?;
        // What is new goes first: it may stand where an old file's directory was.
        for file in self.files.iter().filter(|f| !f.had) {
            let at = self.dir.join(&file.path);
            if at.symlink_metadata().is_ok() && self.is_ours(&git, &mut files, file, any)? {
                remove_any(&at).or_failed(&format!("put {} back", at.display()))?;
                remove_empty_above(&self.dir, &file.path);
            }
        }
        for (n, file) in self.files.iter().enumerate().filter(|(_, f)| f.had) {
            let (at, old) = (self.dir.join(&file.path), self.old(n));
            if same_file(&at, &old) || !self.is_ours(&git, &mut files, file, any)? {
                continue;
            }
            let what = format!("put {} back", at.display());
            remove_any(&at).or_failed(&what)?;
            if let Some(above) = at.parent() {
                std::fs::create_dir_all(above).or_failed(&what)?;
            }
            link(&old, &at).or_failed(&what)?;
        }
        Ok(())
    }

    fn put_state_back(&self) -> Result<(), VcsError> {
        let aside = self.aside();
        let private = aside.join("private");
        let head_was = std::fs::read(private.join("HEAD")).or_failed("put HEAD back")?;
        if std::fs::read(self.git_dir.join("HEAD")).ok().as_ref() != Some(&head_was) {
            head::write_head(&gix_at(&self.dir)?, &head_was)?;
        }
        for name in private_names() {
            let (at, old) = (self.git_dir.join(name), private.join(name));
            let what = format!("put {name} back");
            remove_any(&at).or_failed(&what)?;
            if old.exists() {
                copy_all(&old, &at).or_failed(&what)?;
            }
        }
        let (at, old) = (self.git_dir.join("index"), aside.join("index"));
        match self.had_index {
            true if !same_file(&at, &old) => {
                let staged = self.git_dir.join("rwv-index");
                let _ = std::fs::remove_file(&staged);
                link(&old, &staged)
                    .and_then(|()| std::fs::rename(&staged, &at))
                    .or_failed("put the index back")
            }
            false if at.exists() => std::fs::remove_file(&at).or_failed("put the index back"),
            _ => Ok(()),
        }
    }

    fn log_back(&self) -> Result<(), VcsError> {
        let now = head::last_brought_to(&self.git_dir);
        match now == self.brought {
            true => Ok(()),
            false => head::log_head(
                &gix_at(&self.dir)?,
                now.as_ref(),
                self.brought.as_ref(),
                "rwv: put back a write that was not finished",
            ),
        }
    }
}

pub(super) fn remove_empty_above(top: &Path, path: &str) {
    let mut above = Path::new(path).parent();
    while let Some(within) = above.filter(|p| !p.as_os_str().is_empty()) {
        if std::fs::remove_dir(top.join(within)).is_err() {
            break;
        }
        above = within.parent();
    }
}

fn put_back(hold: &Hold, note: &mut Note) -> Result<(), VcsError> {
    let common_dir = hold.common_dir();
    if note.marked {
        note.marked = false;
        // Where not even this can be written, what is put back still counts.
        let _ = write_note(common_dir, note);
    }
    let git = gix_at(common_dir)?;
    let mut back = Vec::new();
    for m in note.change.refs.iter().filter(|m| m.from != m.to) {
        if head::tip(&git, &m.name)? == m.to {
            back.push(RefMove {
                name: m.name.clone(),
                from: m.to.clone(),
                to: m.from.clone(),
            });
        }
    }
    let locks = lock_indexes(hold, note)?;
    let checkouts: Vec<_> = note
        .checkouts()
        .zip(&locks)
        .filter(|((was, change), lock)| !was.moved_on(lock, change))
        .map(|(checkout, _)| checkout)
        .collect();
    for (was, _) in &checkouts {
        was.aside_reads()?;
    }
    for (was, change) in &checkouts {
        was.put_files_back(change.stop == Stop::Begins)?;
        was.put_state_back()?;
    }
    head::move_refs(hold, &back, "rwv: put back a write that was not finished")?;
    for (was, _) in &checkouts {
        was.log_back()?;
    }
    if let Some((at, text)) = &note.record {
        match text {
            Some(text) => {
                crate::durable_file::replace(at, text.as_bytes()).or_failed("put a record back")?
            }
            None => remove_any(at).or_failed("put a record back")?,
        }
    }
    end(common_dir, note);
    Ok(())
}

/// The index lock of each checkout the note names; `None` for one that is gone.
fn lock_indexes(hold: &Hold, note: &Note) -> Result<Vec<Option<Made>>, VcsError> {
    note.checkouts
        .iter()
        .map(|was| {
            if was.is_gone() {
                return Ok(None);
            }
            let index = was.git_dir.join("index");
            hold.lock(&index)?.map(Some).ok_or_else(|| {
                super::failed(
                    format!("settle an unfinished write to {}", was.dir.display()),
                    format!("{}.lock is held", index.display()),
                )
            })
        })
        .collect()
}

/// Move refs alone, of which jj is told nothing: under a note of their own, or
/// as part of the write whose note stands.
pub(super) fn write_refs(
    hold: &Hold,
    moves: &[RefMove],
    message: &str,
) -> Result<(), super::change::NotWritten> {
    if note_in(hold.common_dir()).exists() {
        recording::change(hold.common_dir(), &StoreChange::of_refs(moves, &[]))?;
        return head::move_refs(hold, moves, message).map_err(Into::into);
    }
    let change = StoreChange::of_refs(moves, &[]);
    let writing = Writing::begin(hold, change, (message, None), Vec::new(), None)?;
    match head::move_refs(hold, moves, message) {
        Ok(()) => {
            writing.end();
            Ok(())
        }
        Err(e) => Err(super::write::taken_back(writing, e)),
    }
}

/// This thread's hold on the store, with what a killed call left of a write
/// settled first where the hold is a new one.
pub(super) fn enter(repo: &gix::Repository) -> Result<Hold, VcsError> {
    if let Some(hold) = Hold::standing(repo) {
        return Ok(hold);
    }
    let hold = Hold::take(repo)?;
    settle(&hold)?;
    Ok(hold)
}

/// A write a kill left in the store: what it was, whether it is finished or put
/// back, and where that leaves each checkout it was in.
pub(super) struct Left {
    note: Note,
    finishes: bool,
    /// Why it can be neither, where it cannot.
    stuck: Option<String>,
}

/// What [`recover`] has to settle in the store at `common_dir`, for a verb that
/// settles nothing.
pub(super) fn left(common_dir: &Path) -> Result<Option<Left>, VcsError> {
    let read = read_note(common_dir);
    if hold::is_held(common_dir) {
        return Ok(None);
    }
    let Some(note) = read.map_err(|e| stuck(common_dir, None, &e))? else {
        return Ok(None);
    };
    let finishes = finishes(common_dir, &note);
    let stuck = match &finishes {
        Ok(finishes) => note.can_be_settled(common_dir, *finishes).err(),
        Err(_) => None,
    };
    let stuck = stuck.as_ref().or(finishes.as_ref().err());
    Ok(Some(Left {
        stuck: stuck.map(|e| format!("{e:#}")),
        finishes: finishes.unwrap_or(false),
        note,
    }))
}

impl Left {
    pub(super) fn operation(&self) -> Operation {
        super::checkout::unfinished::operation_of(&self.note.what).unwrap_or(Operation::BringUp)
    }

    /// The refs it was to move.
    pub(super) fn refs(&self) -> impl Iterator<Item = &str> {
        self.note.change.refs.iter().map(|m| m.name.as_str())
    }

    /// The write as cut short in the checkout whose git directory is `git_dir`,
    /// and where settling it leaves that; `None` where it had no part there. One
    /// that moved refs alone is told of in the checkout the store lives in.
    pub(super) fn in_checkout(
        &self,
        common_dir: &Path,
        git_dir: &Path,
    ) -> Option<(Interrupted, Option<On>)> {
        let there = self
            .note
            .checkouts()
            .find(|(was, _)| same_place(&was.git_dir, git_dir));
        let of_refs_alone = self.note.checkouts.is_empty() && same_place(common_dir, git_dir);
        if there.is_none() && !of_refs_alone {
            return None;
        }
        let ends = there.and_then(|(_, change)| match self.finishes {
            true => change.to.on(),
            false => change.from.on(),
        });
        let since = note_in(common_dir).symlink_metadata();
        let cut_short = Interrupted {
            operation: self.operation(),
            key: None,
            since: since.and_then(|meta| meta.modified()).ok(),
            progress: None,
            failed: self.stuck.clone().map(|vcs_said| StepFailed {
                paths: Vec::new(),
                vcs_said,
            }),
            restoring: super::checkout::unfinished::restoring(&self.note.what),
            put_back: !self.finishes,
        };
        Some((cut_short, ends))
    }
}

fn same_place(a: &Path, b: &Path) -> bool {
    let at = crate::path_spelling::CanonicalPath::of;
    at(a) == at(b)
}

/// Finish, or put back, what a killed call left half written in the store. A
/// write some process has under way is left to it.
pub(super) fn recover(repo: &gix::Repository) -> Result<(), VcsError> {
    let left = hold::names_something(repo.common_dir());
    if !left && !note_in(repo.common_dir()).exists() {
        return Ok(());
    }
    match Hold::try_take(repo)? {
        Some(hold) => settle(&hold),
        None => Ok(()),
    }
}

fn settle(hold: &Hold) -> Result<(), VcsError> {
    let common_dir = hold.common_dir();
    if let Some(read) = read_note(common_dir).transpose() {
        if let Ok(note) = &read {
            // A checkout git is at work in is waited for, not given up.
            drop(lock_indexes(hold, note)?);
        }
        let kept = next_given_up(common_dir);
        let (note, settled) = match read {
            Err(e) => (None, Err(e)),
            Ok(note) if kept.exists() => {
                let why = super::failed("give the write up", "that was cut short too");
                (Some(note), Err(why))
            }
            Ok(mut note) => {
                let settled = note.settle(hold);
                (Some(note), settled)
            }
        };
        let shown = format!("rwv: {}", shown(common_dir, note.as_ref()));
        match settled {
            Ok(settled) => eprintln!("{shown}; {settled}"),
            Err(e) if kept.exists() || crate::engine::gives_up_what_is_stuck() => {
                move_aside(common_dir, note.as_ref(), &kept)?;
                eprintln!(
                    "{shown}, and can be neither finished nor put back ({e:#}). It is given up: \
                     each file, index, HEAD and branch stands as it is now, part of that write \
                     in it. The write's note and all it had set aside, each file as it was \
                     before, are kept in {}; delete that directory once you need none of it",
                    kept.display()
                );
                let moved = note_in(common_dir).move_into(&kept);
                moved.or_failed("give the write up")?;
            }
            Err(e) => return Err(stuck(common_dir, note.as_ref(), &e)),
        }
    }
    hold.settled();
    Ok(())
}

/// Where the write of `note` was cut short: in its checkouts, or in the store's
/// own where it is of refs alone or does not read.
fn places(common_dir: &Path, note: Option<&Note>) -> Vec<PathBuf> {
    let of_note = note.map(|note| note.checkouts.iter().map(|was| was.dir.clone()));
    let mut all: Vec<_> = of_note.into_iter().flatten().collect();
    if all.is_empty() {
        all.extend(
            checkouts(common_dir)
                .into_iter()
                .map(|(dir, _)| dir)
                .take(1),
        );
    }
    all
}

fn listed(dirs: &[PathBuf]) -> String {
    let all: Vec<String> = dirs.iter().map(|dir| dir.display().to_string()).collect();
    all.join(", ")
}

fn shown(common_dir: &Path, note: Option<&Note>) -> String {
    let what = note.map(|note| format!(" ({})", note.what.trim_start_matches("rwv: ")));
    format!(
        "{}: an rwv write{} was cut short there",
        listed(&places(common_dir, note)),
        what.unwrap_or_default()
    )
}

/// The refusal of whoever meets a write that can be neither finished nor put
/// back, for `why`.
fn stuck(common_dir: &Path, note: Option<&Note>, why: &VcsError) -> VcsError {
    let at = places(common_dir, note).remove(0);
    super::failed(
        shown(common_dir, note),
        format!(
            "it can be neither finished nor put back: {why:#}. Until it is, rwv writes nothing \
             to that repository; `{}` gives it up, leaving each file and branch as it stands \
             and keeping what the write had set aside",
            crate::workspace::rwv_line_for(&at, "doctor --fix --abandon-interrupted")
        ),
    )
}

/// What became of a write a kill cut short.
struct Settled {
    finished: bool,
    /// The checkouts used since, which are left to whoever used them.
    left: Vec<PathBuf>,
    left_all: bool,
}

impl std::fmt::Display for Settled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.left_all && !self.finished {
            return f.write_str("it was used since, and is left as it is");
        }
        f.write_str(match self.finished {
            true => "it is finished now",
            false => "what it wrote is put back as it was before",
        })?;
        match self.left.is_empty() {
            true => Ok(()),
            false => write!(
                f,
                ", but {} was used since and is left as it is",
                listed(&self.left)
            ),
        }
    }
}

/// Where the next write given up goes: the first directory with no note in it,
/// which stands already where a kill cut short giving one up.
fn next_given_up(common_dir: &Path) -> PathBuf {
    let all = common_dir.join(GIVEN_UP);
    let at = |n: u32| all.join(n.to_string());
    let taken = |n: &u32| StateFile::StoreNote.in_dir(&at(*n)).exists();
    at((1..).find(|n| !taken(n)).expect("a number is free"))
}

/// Move all that was set aside to `kept`, each file to its own name: that of the
/// checkout the store lives in to the top, a linked one's below `worktrees`.
fn move_aside(common_dir: &Path, note: Option<&Note>, kept: &Path) -> Result<(), VcsError> {
    const WHAT: &str = "keep what the write had set aside";
    let moved = |from: &Path, to: &Path| -> Result<(), VcsError> {
        if from.symlink_metadata().is_err() {
            return Ok(());
        }
        let above = to.parent().expect("it is below the store");
        std::fs::create_dir_all(above).or_failed(WHAT)?;
        std::fs::rename(from, to).or_failed(WHAT)
    };
    let place = |git_dir: &Path| match git_dir.file_name() {
        Some(name) if !same_place(git_dir, common_dir) => kept.join("worktrees").join(name),
        _ => kept.to_path_buf(),
    };
    std::fs::create_dir_all(kept).or_failed(WHAT)?;
    for was in note.into_iter().flat_map(|note| &note.checkouts) {
        let files = place(&was.git_dir).join("files");
        for (n, file) in was.files.iter().enumerate().filter(|(_, f)| f.had) {
            moved(&was.old(n), &files.join(&file.path))?;
        }
    }
    let all = checkouts(common_dir).into_iter();
    all.map(|(_, git_dir)| moved(&git_dir.join(ASIDE), &place(&git_dir).join("git")))
        .collect()
}

/// Whether settling `note` does the rest of it, rather than put it back.
fn finishes(common_dir: &Path, note: &Note) -> Result<bool, VcsError> {
    Ok(note.marked && !elsewhere(common_dir, note)?)
}

/// Whether what the note's refs were to move from has moved, before any of
/// them did.
fn elsewhere(common_dir: &Path, note: &Note) -> Result<bool, VcsError> {
    let git = gix_at(common_dir)?;
    let mut strayed = false;
    for m in note.change.refs.iter().filter(|m| m.from != m.to) {
        let tip = head::tip(&git, &m.name)?;
        if tip == m.to {
            return Ok(false);
        }
        strayed |= tip != m.from;
    }
    Ok(strayed)
}

/// The files of a stop hold text no commit does, which may be edited since.
fn keep_what_a_stop_left(hold: &Hold, note: &Note) -> Result<(), VcsError> {
    let locks = lock_indexes(hold, note)?;
    for ((was, change), lock) in note.checkouts().zip(&locks) {
        if change.stop != Stop::Begins || was.moved_on(lock, change) {
            continue;
        }
        let store = StoreId::of(hold.common_dir())?;
        let mark = Some(RestorePointMark::AbortedWorkingCopy);
        let seen = super::checkout::read(&was.dir)?;
        let unlisted = was.edited_and_unlisted()?;
        records::keep_files(&store, &was.dir, &seen, mark, &unlisted)?;
    }
    Ok(())
}

/// Do the rest of a marked note.
fn finish(hold: &Hold, note: &Note) -> Result<(), VcsError> {
    let locks = lock_indexes(hold, note)?;
    let git = gix_at(hold.common_dir())?;
    let mut left = Vec::new();
    for m in &note.change.refs {
        if head::tip(&git, &m.name)? == m.from {
            left.push(m.clone());
        }
    }
    head::move_refs(hold, &left, note.said())?;
    for ((was, change), lock) in note.checkouts().zip(&locks) {
        let stands_already = was.after.is_none() && change.edits != Edits::Stay;
        if !stands_already && !was.moved_on(lock, change) {
            super::write::stand(change, note.log.as_deref(), &note.what)?;
        }
    }
    Session::finish(hold, note)?;
    end(hold.common_dir(), note);
    Ok(())
}

impl Note {
    /// Finish the write or put it back.
    fn settle(&mut self, hold: &Hold) -> Result<Settled, VcsError> {
        let finished = finishes(hold.common_dir(), self)?;
        self.can_be_settled(hold.common_dir(), finished)?;
        let used = self
            .checkouts()
            .filter(|(was, change)| was.is_used_since(change));
        let left: Vec<PathBuf> = used.map(|(was, _)| was.dir.clone()).collect();
        let left_all = !left.is_empty() && left.len() == self.checkouts.len();
        if finished {
            finish(hold, self)?;
        } else {
            keep_what_a_stop_left(hold, self)?;
            put_back(hold, self)?;
        }
        Ok(Settled {
            finished,
            left,
            left_all,
        })
    }

    fn drop_aside(&self) {
        for was in &self.checkouts {
            let _ = remove_tree(&was.aside());
        }
    }

    fn checkouts(&self) -> impl Iterator<Item = (&Was, &CheckoutChange)> {
        self.checkouts.iter().zip(&self.change.checkouts)
    }

    /// Refuse, before anything is written, where what settling it needs does
    /// not read.
    fn can_be_settled(&self, common_dir: &Path, finishes: bool) -> Result<(), VcsError> {
        let mut checkouts = self
            .checkouts()
            .filter(|(was, change)| !was.is_gone() && !was.is_used_since(change));
        if !finishes {
            return checkouts.try_for_each(|(was, _)| was.aside_reads());
        }
        let git = gix_at(common_dir)?;
        let refs = self.change.refs.iter().filter_map(|m| m.to.as_ref());
        let mut all = refs.chain(checkouts.filter_map(|(_, change)| change.to.at.as_ref()));
        all.try_for_each(|id| {
            let found = git.find_object(oid(id)).map(drop);
            found.or_failed(&format!("read commit {id}"))
        })
    }

    pub(super) fn said(&self) -> &str {
        self.log.as_deref().unwrap_or(&self.what)
    }

    /// Whether jj has any part in it.
    pub(super) fn concerns_jj(&self) -> bool {
        let branch = |m: &RefMove| m.name.starts_with(head::HEADS);
        self.checkouts.iter().any(|was| was.after.is_some())
            || self.change.refs.iter().any(branch)
            || self.change.checkouts.iter().any(|c| c.from != c.to)
    }
}

const MAKING: &str = "rwv-jj-making";

/// Held while a checkout's `.jj` is made, which jj-lib does file by file.
pub(super) struct Making(PathBuf);

impl Making {
    pub(super) fn begin(git_dir: &Path) -> Result<Self, VcsError> {
        let mark = git_dir.join(MAKING);
        std::fs::write(&mark, "").or_failed("write a change down")?;
        crate::test_pause::point_in("store-making", git_dir);
        Ok(Self(mark))
    }
}

impl Drop for Making {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Whether the `.jj` of the checkout whose git directory is `git_dir` is being
/// made, or was left half made: to a verb that only reads it is not there yet.
/// Asked once the `.jj` is seen, since the mark goes when that is whole.
pub(super) fn is_half_made(git_dir: &Path) -> bool {
    git_dir.join(MAKING).exists()
}

/// Remove the `.jj` a killed call left half made in `checkout`. The hold says
/// that no other call is making it.
pub(super) fn unmake_half_made(_: &Hold, checkout: &Path, git_dir: &Path) -> Result<(), VcsError> {
    if !is_half_made(git_dir) {
        return Ok(());
    }
    let mark = git_dir.join(MAKING);
    remove_tree(&checkout.join(".jj"))?;
    std::fs::remove_file(&mark).or_failed("remove a half-made .jj")
}
