//! The verb this process runs, and the log entry it writes. What changes a
//! thing says so here before it does; the first to do so opens the entry, so a
//! verb refused before it wrote leaves none. A verb inside a verb is a call in
//! this process and finds the outer one's entry.

use super::entry::{Bytes, Ends, Entry, OpenEntry, Seen, Who};
use super::{Change, Log, New, Writing};
use crate::op_state::{self, OwnerRecord};
use crate::path_spelling::CanonicalPath;
use crate::refusal::RefusalKind;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// How a verb stands to an entry its workspace's operation has open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Goes {
    Fresh,
    /// It goes on with it.
    On,
    TakesBack,
}

pub(crate) struct Verb {
    pub(crate) primary: PathBuf,
    /// The one it was typed in.
    pub(crate) workspace: PathBuf,
    pub(crate) name: &'static str,
    pub(crate) goes: Goes,
    /// The tips its plan is made from, asked for at its first change.
    pub(crate) tips: Box<dyn Fn() -> Vec<Seen> + Send>,
}

/// A verb that is not undone.
pub(crate) struct NotUndone {
    pub(crate) name: String,
    pub(crate) why: &'static str,
    /// The primary and the workspace it was typed in, asked for at its first
    /// change. There is none before the verb has made its weave.
    pub(crate) at: Box<dyn Fn() -> Option<(PathBuf, PathBuf)> + Send>,
}

impl NotUndone {
    /// Whether there was a log to say it in.
    fn say(&self) -> anyhow::Result<bool> {
        let Some((primary, workspace)) = (self.at)() else {
            return Ok(false);
        };
        let workspace = spelled(&workspace);
        let new = New {
            verb: self.name.clone(),
            args: args_typed(),
            who: Who::this_process(&workspace),
            workspaces: vec![workspace],
            takes_back: None,
            seen: Vec::new(),
        };
        Log::in_primary(&primary).add_not_undone(new, self.why)?;
        Ok(true)
    }
}

fn args_typed() -> Vec<String> {
    let args = std::env::args_os().skip(1);
    args.map(|arg| arg.to_string_lossy().into_owned()).collect()
}

struct Own {
    verb: Verb,
    /// The workspace its operation is recorded in, or would be.
    owner: PathBuf,
    /// The one workspace it writes in, where that is not the one it was typed
    /// in.
    elsewhere: Option<PathBuf>,
    writing: Option<Writing>,
    /// The checkouts it left stopped.
    stopped: BTreeSet<String>,
    /// The workspaces found in no other verb's entry.
    found_free: Vec<String>,
}

enum Running {
    Nothing,
    Reads(&'static str),
    /// It writes, and no entry holds what.
    Unlogged,
    /// As [`Running::Unlogged`], and before its first change an entry is to say
    /// that it ran and is not undone.
    NotUndone(NotUndone),
    Writes(Box<Own>),
    /// What a killed verb left is taken back, in an entry written beforehand.
    Settles {
        primary: PathBuf,
        label: String,
    },
}

static RUNNING: Mutex<Running> = Mutex::new(Running::Nothing);

fn running() -> MutexGuard<'static, Running> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn reads(verb: &'static str) {
    *running() = Running::Reads(verb);
}

pub(crate) fn unlogged() {
    *running() = Running::Unlogged;
}

pub(crate) fn not_undone(verb: NotUndone) {
    *running() = Running::NotUndone(verb);
}

/// Have the log say that the running verb is not undone, where that is so and
/// is not said yet. A verb whose first change is recorded nowhere calls it
/// before that.
pub(crate) fn changes_something() -> anyhow::Result<()> {
    let verb = match &mut *running() {
        now @ Running::NotUndone(_) => std::mem::replace(now, Running::Unlogged),
        _ => return Ok(()),
    };
    if let Running::NotUndone(verb) = verb {
        if !verb.say()? {
            *running() = Running::NotUndone(verb);
        }
    }
    Ok(())
}

pub(crate) fn writes(verb: Verb) {
    let owner = match op_state::resolve_to_owner(&verb.workspace) {
        Ok(Some(op)) => op.owner_workspace.as_path().to_path_buf(),
        _ => verb.workspace.clone(),
    };
    *running() = Running::Writes(Box::new(Own {
        verb,
        owner,
        elsewhere: None,
        writing: None,
        stopped: BTreeSet::new(),
        found_free: Vec::new(),
    }));
}

/// Have the running verb hold `workspace` and not the one it was typed in, where
/// others may write meanwhile.
pub(crate) fn writes_only_in(workspace: &Path) {
    if let Running::Writes(own) = &mut *running() {
        own.elsewhere = Some(workspace.to_path_buf());
    }
}

/// Refuse where another verb's entry holds a workspace of the running one. An
/// operation asks once it has leased them and before it moves anything.
pub(crate) fn refuse_beside() -> anyhow::Result<()> {
    match &mut *running() {
        Running::Writes(own) => own.refuse_beside(),
        _ => Ok(()),
    }
}

/// Have the entry hold no workspace the operation has given up. Called
/// between giving up its lease and letting another landing take it.
pub(crate) fn let_go() -> anyhow::Result<()> {
    match &mut *running() {
        Running::Writes(own) => own.let_go(),
        _ => Ok(()),
    }
}

/// Run `settle`, whose changes are in `entry` already.
pub(crate) fn settling<T>(primary: &Path, entry: &Entry, settle: impl FnOnce() -> T) -> T {
    *running() = Running::Settles {
        primary: primary.to_path_buf(),
        label: label_of(entry),
    };
    let settled = settle();
    *running() = Running::Nothing;
    settled
}

fn label_of(entry: &Entry) -> String {
    format!("{} rwv {}", entry.head.id, entry.verb)
}

/// The entry and the verb, as a person is to read them beside a change.
pub(crate) fn label() -> Option<String> {
    match &*running() {
        Running::Writes(own) => own.writing.as_ref().map(|w| label_of(w.entry())),
        Running::Settles { label, .. } => Some(label.clone()),
        Running::Nothing | Running::Reads(_) | Running::Unlogged | Running::NotUndone(_) => None,
    }
}

/// The primary whose log is written, where one is.
pub(crate) fn primary() -> Option<PathBuf> {
    match &*running() {
        Running::Writes(own) => Some(own.verb.primary.clone()),
        Running::Settles { primary, .. } => Some(primary.clone()),
        Running::Nothing | Running::Reads(_) | Running::Unlogged | Running::NotUndone(_) => None,
    }
}

/// The entry as it stands, where the verb has one.
pub(crate) fn entry() -> Option<Entry> {
    match &*running() {
        Running::Writes(own) => own.writing.as_ref().map(|w| w.entry().clone()),
        _ => None,
    }
}

/// Add `changes` to the running verb's entry, before the first of them is
/// made. The entry is returned as it is then.
pub(crate) fn record(changes: Vec<Change>) -> anyhow::Result<Option<Entry>> {
    if changes.is_empty() {
        return Ok(None);
    }
    changes_something()?;
    let whose = match &mut *running() {
        Running::Writes(own) => {
            let writing = own.open()?;
            writing.record(changes)?;
            let entry = writing.entry().clone();
            at_a_change(&entry, 0);
            return Ok(Some(entry));
        }
        Running::Settles { .. } | Running::Unlogged | Running::NotUndone(_) => return Ok(None),
        Running::Reads(verb) => format!("`rwv {verb}` only reads"),
        // A test calls the engine below any verb.
        Running::Nothing if !crate::engine::is_chosen() => return Ok(None),
        Running::Nothing => "no verb runs".to_owned(),
    };
    match cfg!(feature = "test-pause") {
        true => Err(crate::untokened!(
            InternalInvariant,
            "{whose}, and no log entry holds {changes:?}"
        )),
        false => Ok(None),
    }
}

/// Add `text`, of `repo`, to the running verb's entry, where it has one.
pub(crate) fn note(repo: &str, text: &str) -> anyhow::Result<()> {
    if let Running::Writes(own) = &mut *running() {
        if let Some(writing) = &mut own.writing {
            writing.add_note(repo, text)?;
        }
    }
    Ok(())
}

/// Where a test holds the verb before the last change `entry` says, or
/// `beyond` it: its number among all of them narrows the point.
fn at_a_change(entry: &Entry, beyond: usize) {
    let number = entry.changes().len() + beyond;
    crate::test_pause::point_in("log-at-a-change", Path::new(&number.to_string()));
}

/// Record that `write` is to leave `new` at `file`, or nothing, and do it.
pub(crate) fn file(
    file: &Path,
    new: Option<&[u8]>,
    write: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    if matches!(&*running(), Running::Nothing | Running::Unlogged) {
        return write();
    }
    let old = std::fs::read(file).ok();
    if old.as_deref() == new {
        return write();
    }
    let change = Change::File {
        path: file.to_string_lossy().into_owned(),
        old: old.clone().map(Bytes),
        new: new.map(|new| Bytes(new.to_vec())),
    };
    record(vec![change.clone()])?;
    let written = write();
    if written.is_err() && std::fs::read(file).ok() == old {
        record(vec![change.inverted()])?;
    }
    written
}

/// Note that the checkout at `dir` is left at a stop, or no longer is.
pub(crate) fn stop(dir: &Path, stopped: bool) {
    if let Running::Writes(own) = &mut *running() {
        let dir = dir.display().to_string();
        match stopped {
            true => own.stopped.insert(dir),
            false => own.stopped.remove(&dir),
        };
    }
}

/// End what the verb wrote, which returned with `failed` where it failed. Its
/// entry is returned where there is one.
pub(crate) fn returned(failed: Option<&anyhow::Error>) -> anyhow::Result<Option<Entry>> {
    match std::mem::replace(&mut *running(), Running::Nothing) {
        Running::Writes(own) => own.end(failed),
        _ => Ok(None),
    }
}

/// The entry open in `workspace`, where its operation has one.
fn open_in(log: &Log, workspace: &str) -> anyhow::Result<Option<Entry>> {
    Ok(log.open_entries()?.into_iter().find_map(|open| match open {
        OpenEntry::Entry(entry) if entry.head.workspaces.iter().any(|w| w == workspace) => {
            Some(*entry)
        }
        _ => None,
    }))
}

/// End the entry of the operation recorded in `owner`, which nothing can go on
/// with or put back, and have it say `why`. One whose verb runs stays open.
pub(crate) fn end_lost(log: &Log, owner: &Path, why: &str) -> anyhow::Result<Option<Entry>> {
    let owner = spelled(owner);
    let of_it = |open: OpenEntry| match open {
        OpenEntry::Entry(entry) if entry.head.workspaces[0] == owner => Some(*entry),
        _ => None,
    };
    let Some(entry) = log.open_entries()?.into_iter().find_map(of_it) else {
        return Ok(None);
    };
    if log.runs(&entry.head.id) != crate::liveness::Runs::No {
        return Ok(None);
    }
    let mut writing = log.resume(&entry.head.id)?;
    writing.go_on()?;
    writing.end_round(Ends::NotUndone {
        why: why.to_owned(),
    })?;
    Ok(Some(writing.entry().clone()))
}

pub(crate) fn spelled(workspace: &Path) -> String {
    CanonicalPath::of(workspace).as_path().display().to_string()
}

pub(crate) fn has_op(owner: &Path) -> bool {
    OwnerRecord::path_in(owner).exists()
}

impl Own {
    /// The workspaces held for the verb: the one its operation is recorded in
    /// first, and each that leases.
    fn workspaces(&mut self) -> Vec<String> {
        if let Some(elsewhere) = &self.elsewhere {
            return vec![spelled(elsewhere)];
        }
        let op = op_state::resolve_to_owner(&self.owner);
        let Ok(Some(op)) = op else {
            return vec![spelled(&self.owner)];
        };
        // An abort typed in a target that was let go leases it only as it runs.
        self.owner = op.owner_workspace.as_path().to_path_buf();
        let mut held = vec![spelled(&self.owner)];
        let in_place = op
            .record
            .take_in
            .iter()
            .flat_map(|t| t.in_place_workspaces());
        let target = op.record.header().target;
        let others = target.map(|t| t.as_path().to_path_buf());
        for other in others.into_iter().chain(in_place) {
            let lease = op_state::read_lease(&other).ok().flatten();
            let other = spelled(&other);
            if lease.is_some_and(|l| l.owner == op.owner_workspace) && !held.contains(&other) {
                held.push(other);
            }
        }
        held
    }

    fn open(&mut self) -> anyhow::Result<&mut Writing> {
        let workspaces = self.workspaces();
        let writing = match self.writing.take() {
            Some(writing) => writing,
            None => self.begin(workspaces.clone())?,
        };
        let writing = self.writing.insert(writing);
        writing.stand_in(workspaces)?;
        Ok(writing)
    }

    /// The entry the operation has open, where this run has not taken it up.
    fn left(&self, log: &Log) -> anyhow::Result<Option<Entry>> {
        match (self.verb.goes, &self.writing) {
            (Goes::Fresh, _) | (_, Some(_)) => Ok(None),
            _ => open_in(log, &spelled(&self.owner)),
        }
    }

    fn refuse_beside(&mut self) -> anyhow::Result<()> {
        let held = self.workspaces();
        if held.iter().all(|w| self.found_free.contains(w)) {
            return Ok(());
        }
        let log = Log::in_primary(&self.verb.primary);
        let left = self.left(&log)?;
        let own = self.writing.as_ref().map(Writing::entry).or(left.as_ref());
        log.refuse_beside(&held, &[own.map(|entry| entry.head.id.as_str())])?;
        self.found_free = held;
        Ok(())
    }

    fn let_go(&mut self) -> anyhow::Result<()> {
        if self.writing.is_none() {
            let held = self.workspaces();
            let left = self.left(&Log::in_primary(&self.verb.primary))?;
            if left.is_none_or(|entry| entry.head.workspaces == held) {
                return Ok(());
            }
        }
        self.open()?;
        crate::test_pause::point("log-let-go");
        Ok(())
    }

    /// Take up the entry the operation has open, or begin one.
    fn begin(&self, workspaces: Vec<String>) -> anyhow::Result<Writing> {
        let log = Log::in_primary(&self.verb.primary);
        let open = match self.verb.goes {
            Goes::Fresh => None,
            Goes::On | Goes::TakesBack => open_in(&log, &workspaces[0])?,
        };
        let takes_back = match open {
            Some(open) => {
                let id = &open.head.id;
                let goes_on = match self.verb.goes {
                    Goes::TakesBack => open.head.takes_back.is_some(),
                    _ => true,
                };
                if goes_on {
                    let wanted = match (self.verb.goes, &open.head.takes_back) {
                        (Goes::On, Some(target)) => target,
                        _ => id,
                    };
                    let mut writing = log.resume(wanted)?;
                    writing.go_on()?;
                    return Ok(writing);
                }
                Some(id.clone())
            }
            None => None,
        };
        let ran_in = match self.elsewhere {
            Some(_) => &self.verb.workspace,
            None => &self.owner,
        };
        let new = New {
            verb: self.verb.name.to_owned(),
            args: args_typed(),
            who: Who::this_process(&spelled(ran_in)),
            workspaces,
            takes_back,
            seen: (self.verb.tips)(),
        };
        log.begin(new, &|_| true)
    }

    fn end(mut self, failed: Option<&anyhow::Error>) -> anyhow::Result<Option<Entry>> {
        let held = self.workspaces();
        let stands = self.elsewhere.is_none() && has_op(&self.owner);
        if self.writing.is_none() {
            let log = Log::in_primary(&self.verb.primary);
            let ended_it =
                self.verb.goes != Goes::Fresh && !stands && open_in(&log, &held[0])?.is_some();
            if !ended_it {
                return Ok(None);
            }
            self.writing = Some(self.begin(held.clone())?);
        }
        let Some(mut writing) = self.writing else {
            return Ok(None);
        };
        at_a_change(writing.entry(), 1);
        if !stands {
            writing.end_round(Ends::Whole)?;
        } else if self.verb.goes != Goes::TakesBack {
            let mut waits_on: Vec<String> = self.stopped.into_iter().collect();
            if waits_on.is_empty() {
                waits_on.extend(failed.map(|e| format!("{e:#}")));
            }
            writing.stand_in(held)?;
            writing.end_round(Ends::AtAStop { waits_on })?;
        }
        Ok(Some(writing.entry().clone()))
    }
}

/// What to say where a killed verb's changes cannot be taken back.
pub(crate) fn not_settled(entry: &Entry, why: impl std::fmt::Display) -> anyhow::Error {
    crate::refusal::refusal(
        RefusalKind::UnfinishedVerb,
        format!(
            "`rwv {}` was killed part way in {} (log entry {}), and what it did cannot be taken \
             back: {why}",
            entry.verb, entry.who.workspace, entry.head.id
        ),
    )
}

#[cfg(all(test, feature = "test-pause"))]
mod tests {
    use super::*;

    #[test]
    fn a_verb_that_only_reads_is_told_of_a_change_it_makes() {
        let tmp = crate::tempdir().unwrap();
        let at = tmp.path().join("state");
        reads("status");
        let write = || Ok(std::fs::write(&at, "new")?);
        let said = file(&at, Some(b"new"), write).unwrap_err().to_string();
        assert!(said.contains("`rwv status` only reads"), "{said}");
        assert!(!at.exists());
    }
}
