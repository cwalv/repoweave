//! What a killed write left half done. A jj operation is atomic, and the git
//! side of a move is not part of it: refs, HEAD, the files and the index are
//! written one after another, by this process and not by a git that outlives
//! it. So each move is written down before it starts, and whoever next opens
//! the checkout finishes it.

use super::checkout::unfinished::WholeWrite;
use super::engine::{Session, Settle};
use super::present::head::{self, RefMove};
use super::present::{index, stops};
use super::records::{self, Stored};
use super::{gix_at, integrate, OrFailed};
use crate::vcs::{
    CommitId, Interrupted, On, Operation, RawRefName, RecordKey, RestorePointMark, StoreId,
    VcsError,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const FILE: &str = "rwv-jj-writing";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Writing {
    pid: u32,
    /// Where the checkout stood, and where it is going; `None` for a move of
    /// refs alone.
    checkout: Option<(Stand, Stand)>,
    moves: Vec<RefMove>,
    /// The conflict the checkout is to stop on is recorded only once all of it
    /// is written, so a stop cut short is put back.
    stops: bool,
    /// What the write's key records once it is done.
    record: Option<(RecordKey, Stored)>,
    /// A write of the checkout's whole state, which none of the rest is of.
    #[serde(default)]
    whole: Option<WholeWrite>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stand {
    branch: Option<RawRefName>,
    at: Option<CommitId>,
}

impl Stand {
    fn of(on: &On) -> Self {
        Self {
            branch: on.branch().cloned(),
            at: on.commit().cloned(),
        }
    }

    fn on(&self) -> Option<On> {
        Some(match (&self.branch, &self.at) {
            (Some(name), tip) => On::Branch {
                name: name.clone(),
                tip: tip.clone(),
            },
            (None, Some(at)) => On::Detached { at: at.clone() },
            (None, None) => return None,
        })
    }
}

fn file_in(git_dir: &Path) -> PathBuf {
    git_dir.join(FILE)
}

/// Write down a move about to start. [`end`] once it, and all that records
/// it, is written.
pub(super) fn begin(
    git_dir: &Path,
    checkout: Option<(&On, &On)>,
    moves: &[RefMove],
    stops: bool,
    record: Option<(RecordKey, Stored)>,
) -> Result<(), VcsError> {
    let writing = Writing {
        pid: std::process::id(),
        checkout: checkout.map(|(was, to)| (Stand::of(was), Stand::of(to))),
        moves: moves.to_vec(),
        stops,
        record,
        whole: None,
    };
    write_down(git_dir, &writing)
}

/// [`begin`], for a write of the checkout's whole state.
pub(super) fn begin_whole(git_dir: &Path, whole: &WholeWrite) -> Result<(), VcsError> {
    write_down(
        git_dir,
        &Writing {
            pid: std::process::id(),
            checkout: None,
            moves: Vec::new(),
            stops: false,
            record: None,
            whole: Some(whole.clone()),
        },
    )
}

fn write_down(git_dir: &Path, writing: &Writing) -> Result<(), VcsError> {
    let bytes = serde_json::to_vec(writing).expect("a move serializes");
    crate::durable_file::replace(&file_in(git_dir), &bytes).or_failed("write a move down")
}

pub(super) fn whole_standing(git_dir: &Path) -> Option<WholeWrite> {
    let bytes = std::fs::read(file_in(git_dir)).ok()?;
    serde_json::from_slice::<Writing>(&bytes).ok()?.whole
}

pub(super) fn end(git_dir: &Path) {
    let _ = std::fs::remove_file(file_in(git_dir));
}

#[cfg(unix)]
fn runs(pid: u32) -> bool {
    pid == std::process::id()
        || (pid != 0
            && nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None).is_ok())
}

#[cfg(not(unix))]
fn runs(pid: u32) -> bool {
    pid == std::process::id()
}

/// What [`recover`] has to finish or put back in the checkout whose git
/// directory is `git_dir`, and where that leaves it.
pub(super) fn left(git_dir: &Path) -> Option<(Interrupted, Option<On>)> {
    let file = file_in(git_dir);
    let writing: Writing = serde_json::from_slice(&std::fs::read(&file).ok()?).ok()?;
    if runs(writing.pid) {
        return None;
    }
    let ends_on = writing.checkout.as_ref().and_then(|(was, to)| {
        match writing.stops {
            true => was,
            false => to,
        }
        .on()
    });
    let cut_short = Interrupted {
        operation: match writing.whole {
            Some(_) => Operation::Restore,
            None => Operation::BringUp,
        },
        key: writing.record.map(|(key, _)| key),
        since: file.metadata().and_then(|meta| meta.modified()).ok(),
        progress: None,
        failed: None,
        restoring: None,
    };
    Some((cut_short, ends_on))
}

/// Finish, or put back, what a killed call left half written in the checkout
/// or store whose git directory is `git_dir`.
pub(super) fn recover(dir: &Path, git_dir: &Path, common_dir: &Path) -> Result<(), VcsError> {
    hand_out_revert(common_dir)?;
    let Ok(bytes) = std::fs::read(file_in(git_dir)) else {
        return Ok(());
    };
    let Ok(writing) = serde_json::from_slice::<Writing>(&bytes) else {
        end(git_dir);
        return Ok(());
    };
    if runs(writing.pid) {
        return Ok(());
    }
    drop_locks(&writing, git_dir, common_dir);
    if let Some(whole) = &writing.whole {
        whole.finish(&integrate::At {
            dir,
            private_dir: git_dir,
            common_dir,
        })?;
        end(git_dir);
        return Ok(());
    }
    match &writing.checkout {
        None => {}
        Some((was, to)) => {
            let (from, onto) = match writing.stops {
                true => (to, was),
                false => (was, to),
            };
            if !finish(dir, &writing, from, onto)? {
                end(git_dir);
                return Ok(());
            }
        }
    }
    if let Some((key, stored)) = writing.record.as_ref().filter(|_| !writing.stops) {
        records::write_stored(common_dir, key, stored)?;
        stops::clear(git_dir)?;
        integrate::forget_state(git_dir);
    }
    end(git_dir);
    Ok(())
}

const REVERTING: &str = "rwv-jj-reverting";

/// A revert's move of every branch and checkout it brings. One file, so that
/// a kill leaves either all of the revert to finish or none of it begun.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reverting {
    pid: u32,
    moves: Vec<RefMove>,
    checkouts: Vec<(PathBuf, Writing)>,
}

/// One checkout a revert brings: its git directory, where its files stand and
/// where they go, and the move of the branch it is on.
pub(super) struct Bringing<'a> {
    pub(super) git_dir: &'a Path,
    pub(super) was: &'a On,
    pub(super) to: &'a On,
    pub(super) moved: Option<&'a RefMove>,
}

/// Write a revert down whole. [`end_revert`] once every checkout is brought.
pub(super) fn begin_revert(
    common_dir: &Path,
    moves: &[RefMove],
    checkouts: &[Bringing<'_>],
) -> Result<(), VcsError> {
    let pid = std::process::id();
    let reverting = Reverting {
        pid,
        moves: moves.to_vec(),
        checkouts: checkouts
            .iter()
            .map(|c| {
                let writing = Writing {
                    pid,
                    checkout: Some((Stand::of(c.was), Stand::of(c.to))),
                    moves: c.moved.into_iter().cloned().collect(),
                    stops: false,
                    record: None,
                    whole: None,
                };
                (c.git_dir.to_path_buf(), writing)
            })
            .collect(),
    };
    let bytes = serde_json::to_vec(&reverting).expect("a revert serializes");
    crate::durable_file::replace(&common_dir.join(REVERTING), &bytes)
        .or_failed("write a revert down")
}

pub(super) fn end_revert(common_dir: &Path) {
    let _ = std::fs::remove_file(common_dir.join(REVERTING));
}

/// Move what branches a killed revert left, and leave each checkout it was
/// to bring the note its own next opening finishes. A branch that moved since
/// stays where it went.
fn hand_out_revert(common_dir: &Path) -> Result<(), VcsError> {
    let bytes = match std::fs::read(common_dir.join(REVERTING)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).or_failed("read a revert left unfinished"),
    };
    let reverting: Reverting =
        serde_json::from_slice(&bytes).or_failed("read a revert left unfinished")?;
    if runs(reverting.pid) {
        return Ok(());
    }
    for (git_dir, writing) in &reverting.checkouts {
        drop_locks(writing, git_dir, common_dir);
    }
    for m in &reverting.moves {
        let _ = std::fs::remove_file(common_dir.join(format!("{}.lock", m.name)));
    }
    let git = gix_at(common_dir)?;
    for m in &reverting.moves {
        if head::tip(&git, &m.name)? == m.from {
            head::move_refs(
                common_dir,
                std::slice::from_ref(m),
                "rwv: finished after a kill",
            )?;
        }
    }
    for (git_dir, writing) in reverting.checkouts.iter().filter(|(d, _)| d.exists()) {
        let bytes = serde_json::to_vec(writing).expect("a move serializes");
        crate::durable_file::replace(&file_in(git_dir), &bytes).or_failed("write a move down")?;
    }
    end_revert(common_dir);
    Ok(())
}

/// The locks the dead call held: in-process, nothing outlives it to let go of
/// them.
fn drop_locks(writing: &Writing, git_dir: &Path, common_dir: &Path) {
    let mut held = vec![
        git_dir.join("HEAD.lock"),
        git_dir.join("index.lock"),
        common_dir.join("packed-refs.lock"),
    ];
    held.extend(
        writing
            .moves
            .iter()
            .map(|m| common_dir.join(format!("{}.lock", m.name))),
    );
    for lock in held {
        let _ = std::fs::remove_file(lock);
    }
}

/// Bring refs, HEAD, the files and the index to `onto`; whether they were
/// still where the dead call left them.
fn finish(dir: &Path, writing: &Writing, from: &Stand, onto: &Stand) -> Result<bool, VcsError> {
    let git = gix_at(dir)?;
    let stands = Stand::of(&head::on(&git)?);
    let known = |s: &Stand| {
        s.branch == stands.branch
            && (s.branch.is_some() || s.at == stands.at || Some(&s.at) == Some(&stands.at))
    };
    if !known(from) && !known(onto) {
        return Ok(false);
    }
    let mut left = Vec::new();
    for m in &writing.moves {
        let (from, to) = match writing.stops {
            true => (&m.to, &m.from),
            false => (&m.from, &m.to),
        };
        let tip = head::tip(&git, &m.name)?;
        if tip == *from {
            left.push(RefMove {
                name: m.name.clone(),
                from: from.clone(),
                to: to.clone(),
            });
        } else if tip != *to {
            return Ok(false);
        }
    }
    if writing.stops {
        let store = StoreId::of(git.common_dir())?;
        let mark = Some(RestorePointMark::AbortedWorkingCopy);
        records::keep_files(&store, dir, &super::checkout::read(dir)?, mark, &[])?;
    }
    head::move_refs(dir, &left, "rwv: finished after a kill")?;
    let Some(to) = onto.on() else {
        return Ok(true);
    };
    let now = head::on(&gix_at(dir)?)?;
    if now != to {
        head::attach(&gix_at(dir)?, &now, &to, Some("rwv: finished after a kill"))?;
    } else if head::last_brought_to(git.git_dir()).as_ref() != to.commit() {
        head::log_head(
            &git,
            from.at.as_ref(),
            to.commit(),
            "rwv: finished after a kill",
        )?;
    }
    if writing.stops {
        stops::clear(git.git_dir())?;
        integrate::forget_state(git.git_dir());
    }
    let mut session = Session::open(dir)?;
    if writing.stops {
        session.discard_edits()?;
    }
    let tx = session.transaction();
    session.write_files(
        tx,
        "rwv: finish a killed write",
        Settle {
            files_at: from.at.clone(),
            ..Settle::at(to)
        },
    )?;
    if let (true, Some(at)) = (writing.stops, &onto.at) {
        let git = gix_at(dir)?;
        index::reset(&git, &index::entries_of(&git, at)?)?;
    }
    Ok(true)
}

const MAKING: &str = "rwv-jj-making";

/// Held while a checkout's `.jj` is made, which jj-lib does file by file.
pub(super) struct Making(PathBuf);

impl Making {
    pub(super) fn begin(git_dir: &Path) -> Result<Self, VcsError> {
        let mark = git_dir.join(MAKING);
        std::fs::write(&mark, std::process::id().to_string()).or_failed("write a move down")?;
        Ok(Self(mark))
    }
}

impl Drop for Making {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Remove the `.jj` a call killed while it made one left in `checkout`.
pub(super) fn unmake_half_made(checkout: &Path, git_dir: &Path) -> Result<(), VcsError> {
    let mark = git_dir.join(MAKING);
    let Some(pid) = std::fs::read_to_string(&mark)
        .ok()
        .map(|text| text.parse::<u32>().unwrap_or(0))
    else {
        return Ok(());
    };
    if runs(pid) {
        return Ok(());
    }
    let made = checkout.join(".jj");
    if made.exists() {
        std::fs::remove_dir_all(&made).or_failed("remove a half-made .jj")?;
    }
    std::fs::remove_file(&mark).or_failed("remove a half-made .jj")
}
