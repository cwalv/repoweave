//! The note each write to a store leaves while it runs. A jj operation is
//! atomic; the files, the index, refs and HEAD beside it are written one after
//! another, by this process and not by a git that outlives it.
//!
//! Until its files, index and records are all written, a write that fails or is
//! killed is put back from what it set aside. From then on the note is marked,
//! and only refs, HEAD and jj's operation are left: a kill there is finished by
//! whoever next opens the store, and a failure is still put back.

use super::change::{Edits, Stop, StoreChange};
use super::engine::Session;
use super::hold::{self, Hold, Made};
use super::present::head::{self, RefMove};
use super::present::{index, stops};
use super::{gix_at, recording, records, OrFailed};
use crate::state_file::{StateFile, StatePath};
use crate::vcs::{CommitId, RecordKey, RestorePointMark, StoreId, VcsError};
use gix::index::entry::Mode;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// In a checkout's git directory: what a write is replacing there.
const ASIDE: &str = "rwv-store-old";
const COPIED: &str = "copied";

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
        let logged = recording::so_far(common_dir)?;
        recording::change(common_dir, &change)?;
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
        let noted = note
            .checkouts
            .iter()
            .try_for_each(|was| remove_tree(&was.git_dir.join(ASIDE)))
            .and_then(|()| write_note(common_dir, &note));
        if let Err(e) = noted {
            recording::take_back(common_dir, logged)?;
            return Err(e);
        }
        let writing = Self { hold, note, logged };
        for was in &writing.note.checkouts {
            if let Err(e) = was.set_aside() {
                return Err(match writing.put_back() {
                    Ok(()) => e,
                    Err(left) => super::change::NotWritten::NotPutBack { failed: e, left }.into(),
                });
            }
        }
        Ok(writing)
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
    for was in &note.checkouts {
        let _ = remove_tree(&was.git_dir.join(ASIDE));
    }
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
        std::fs::write(aside.join(COPIED), "").or_failed("set the old state aside")
    }

    /// Whether git was used here since a write that was killed, which leaves the
    /// checkout to whoever used it. Git uses no index that is locked.
    /// Nor is one that is gone there to be written.
    fn moved_on(&self, lock: &Option<Made>, to: Option<&CommitId>) -> bool {
        match lock {
            None => return true,
            Some(lock) if lock.stood() => return false,
            Some(_) => {}
        }
        let brought = head::last_brought_to(&self.git_dir);
        brought != self.brought && brought.as_ref() != to
    }

    /// Whether the file at `file`'s path is what the write put there, whole or
    /// in part, and not something of the user's.
    fn is_ours(
        &self,
        git: &gix::Repository,
        files: &mut index::Files<'_>,
        state: &gix::index::File,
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
        if files.entry(state, &file.path)?.is_some_and(|e| e.1 == id) {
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
        let starts = |with: &[u8]| held.len() < with.len() && with[..held.len()] == held[..];
        Ok(starts(&whole) || starts(&with_crlf(&whole)))
    }

    /// Put each file back that still holds what the write left; one changed
    /// since is the user's.
    fn put_files_back(&self, any: bool) -> Result<(), VcsError> {
        let git = gix_at(&self.dir)?;
        let state = index::open(&git)?;
        let mut files = index::Files::of(&git)?;
        // What is new goes first: it may stand where an old file's directory was.
        for file in self.files.iter().filter(|f| !f.had) {
            let at = self.dir.join(&file.path);
            if at.symlink_metadata().is_ok() && self.is_ours(&git, &mut files, &state, file, any)? {
                remove_any(&at).or_failed(&format!("put {} back", at.display()))?;
                remove_empty_above(&self.dir, &file.path);
            }
        }
        for (n, file) in self.files.iter().enumerate().filter(|(_, f)| f.had) {
            let (at, old) = (self.dir.join(&file.path), self.old(n));
            let untouched = old.symlink_metadata().is_err() || same_file(&at, &old);
            if untouched || !self.is_ours(&git, &mut files, &state, file, any)? {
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

    fn put_state_back(&self, common_dir: &Path) -> Result<(), VcsError> {
        let aside = self.aside();
        if !aside.join(COPIED).exists() {
            return Ok(());
        }
        let private = aside.join("private");
        let head_was = std::fs::read(private.join("HEAD")).or_failed("put HEAD back")?;
        if std::fs::read(self.git_dir.join("HEAD")).ok().as_ref() != Some(&head_was) {
            head::write_head(&self.git_dir, common_dir, &head_was)?;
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

fn with_crlf(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for (n, byte) in text.iter().enumerate() {
        if *byte == b'\n' && (n == 0 || text[n - 1] != b'\r') {
            out.push(b'\r');
        }
        out.push(*byte);
    }
    out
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
        .checkouts
        .iter()
        .zip(&note.change.checkouts)
        .zip(&locks)
        .filter(|((was, change), lock)| !was.moved_on(lock, change.to.at.as_ref()))
        .map(|(checkout, _)| checkout)
        .collect();
    for (was, change) in &checkouts {
        was.put_files_back(change.stop == Stop::Begins)?;
        was.put_state_back(common_dir)?;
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
            if !was.git_dir.exists() || !was.dir.exists() {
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
pub(super) fn enter(common_dir: &Path) -> Result<Hold, VcsError> {
    if hold::stands_here(common_dir) {
        return Hold::of(common_dir);
    }
    let hold = Hold::take(common_dir)?;
    settle(&hold)?;
    Ok(hold)
}

/// Finish, or put back, what a killed call left half written in the store. A
/// write some process has under way is left to it.
pub(super) fn recover(common_dir: &Path) -> Result<(), VcsError> {
    let left = hold::names_something(common_dir);
    if !left && !note_in(common_dir).exists() {
        return Ok(());
    }
    match Hold::try_take(common_dir)? {
        Some(hold) => settle(&hold),
        None => Ok(()),
    }
}

fn settle(hold: &Hold) -> Result<(), VcsError> {
    if let Some(mut note) = read_note(hold.common_dir())? {
        let finishes = note.marked && !elsewhere(hold.common_dir(), &note)?;
        match finishes {
            true => finish(hold, &note)?,
            false => {
                keep_what_a_stop_left(hold, &note)?;
                put_back(hold, &mut note)?;
            }
        }
    }
    hold.settled();
    Ok(())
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
    let checkouts = note.checkouts.iter().zip(&note.change.checkouts);
    for ((was, change), lock) in checkouts.zip(&locks) {
        if change.stop != Stop::Begins || was.moved_on(lock, change.to.at.as_ref()) {
            continue;
        }
        let store = StoreId::of(hold.common_dir())?;
        let mark = Some(RestorePointMark::AbortedWorkingCopy);
        let seen = super::checkout::read(&was.dir)?;
        records::keep_files(&store, &was.dir, &seen, mark, &[])?;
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
    let checkouts = note.checkouts.iter().zip(&note.change.checkouts);
    for ((was, change), lock) in checkouts.zip(&locks) {
        let stands_already = was.after.is_none() && change.edits != Edits::Stay;
        if !stands_already && !was.moved_on(lock, change.to.at.as_ref()) {
            super::write::stand(change, note.log.as_deref(), &note.what)?;
        }
    }
    Session::finish(hold, note)?;
    end(hold.common_dir(), note);
    Ok(())
}

impl Note {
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

pub(super) const MAKING: &str = "rwv-jj-making";

/// Held while a checkout's `.jj` is made, which jj-lib does file by file.
pub(super) struct Making(PathBuf);

impl Making {
    pub(super) fn begin(git_dir: &Path) -> Result<Self, VcsError> {
        let mark = git_dir.join(MAKING);
        std::fs::write(&mark, "").or_failed("write a change down")?;
        Ok(Self(mark))
    }
}

impl Drop for Making {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Remove the `.jj` a killed call left half made in `checkout`. The hold says
/// that no other call is making it.
pub(super) fn unmake_half_made(_: &Hold, checkout: &Path, git_dir: &Path) -> Result<(), VcsError> {
    let mark = git_dir.join(MAKING);
    if !mark.exists() {
        return Ok(());
    }
    remove_tree(&checkout.join(".jj"))?;
    std::fs::remove_file(&mark).or_failed("remove a half-made .jj")
}
