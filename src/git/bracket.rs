//! The kill bracket: a checkout's hold, the marker of rwv's own write in
//! progress there, and the VCS processes that write starts.
//!
//! A write takes the hold ([`CheckoutHold::take`]), re-reads and compares,
//! publishes its [`Marker`] ([`Bracket::mark`]), runs its steps (each VCS
//! process through [`Bracket::git`], whose process group or job the marker
//! names before git runs), records its result, and removes the marker
//! ([`Bracket::unmark`]). The hold is released when the [`Bracket`] drops, and
//! by the kernel when the process dies. A marker with no live holder and no
//! running group is an interruption ([`observe`]).

use super::argv::{Argv, GitCommand};
use crate::liveness;
use crate::state_file::StateFile;
use crate::vcs::{
    Busy, BusyBy, CheckoutView, CommitId, Holder, Interrupted, Operation, Progress, RawRefName,
    RecordKey, RecoverHow, Refusal, StepFailed, VcsError, Why,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{Duration, Instant, SystemTime};

pub(crate) const HOLD_FILE: &str = "rwv-hold";
pub(crate) const MARKER_FILE: &str = "rwv-marker";
const POLL: Duration = Duration::from_millis(20);

/// Where a checkout stood: on a branch, or detached where `on` is `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Standpoint {
    pub(super) on: Option<RawRefName>,
    pub(super) tip: Option<CommitId>,
}

impl Standpoint {
    pub(super) fn of(view: &CheckoutView) -> Self {
        Self {
            on: view.on.branch().cloned(),
            tip: view.on.commit().cloned(),
        }
    }
}

/// What a restore kept before its first write, and the files hidden from git
/// that it has git look at again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct KeptFirst {
    pub(super) backup: super::backup::BackupRef,
    pub(super) unhidden: Vec<crate::vcs::Unhidden>,
}

/// What a bracketed write set out to do, with what it needs to finish it or
/// put it back. Each operation's own steps read and write their variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum Intent {
    BringUp {
        files_at: CommitId,
        tip: CommitId,
        paths: Vec<String>,
    },
    Advance {
        branch: RawRefName,
        from: CommitId,
        to: CommitId,
    },
    Switch {
        branch: RawRefName,
        tip: CommitId,
        created: bool,
    },
    Detach {
        at: CommitId,
    },
    SetAside {
        backup: super::backup::BackupRef,
        paths: Vec<String>,
        files_at: CommitId,
        tip: CommitId,
        set_back: Option<RawRefName>,
    },
    Commit {
        parent: Option<CommitId>,
        tree: String,
        message: String,
    },
    CreateCheckout {
        dir: PathBuf,
        at: CommitId,
    },
    RemoveCheckout {
        dir: PathBuf,
        /// The keep-first restore point of what the checkout held, where it held
        /// anything no branch does.
        kept: Option<CommitId>,
        /// The stores in the checkout that were judged and may go with it, each
        /// with the id of what its refs named.
        #[serde(default)]
        nested: Vec<(PathBuf, Vec<String>)>,
        #[serde(default)]
        nested_judged_at: Option<std::time::SystemTime>,
    },
    /// No verb writes this. rwv 0.28 and earlier leave one where a restore is cut short,
    /// and what it names is kept until a person gives that up.
    RestoreBackup {
        backup: super::backup::BackupRef,
        keep_first: String,
        kept: CommitId,
        target: serde_json::Value,
        whole: serde_json::Value,
        taken_back: serde_json::Value,
    },
    Replay {
        branch: Option<RawRefName>,
        start: CommitId,
        onto: CommitId,
        from: CommitId,
    },
    Merge {
        branch: Option<RawRefName>,
        start: CommitId,
        with: CommitId,
    },
    Copy {
        branch: Option<RawRefName>,
        start: CommitId,
        commits: Vec<CommitId>,
    },
    /// Continuing the VCS's own operation an integration under `key`
    /// stopped, which began at `start` on `branch`.
    Resume {
        branch: Option<RawRefName>,
        start: CommitId,
        kind: Operation,
    },
    /// Abort's write of one checkout back to its starting state `to`; with
    /// `cancel`, by the VCS's own cancel of the operation stopped there.
    Restore {
        branch: Option<RawRefName>,
        to: CommitId,
        cancel: bool,
        savepoint: String,
        kept: Option<KeptFirst>,
    },
    Carry(super::carry_plan::write::CarryIntent),
}

/// rwv's record, in a checkout's private state, of its own write in progress
/// there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Marker {
    pub(super) operation: Operation,
    pub(super) key: Option<RecordKey>,
    /// [`liveness::holder_body`] of the process that wrote it last.
    pub(super) holder: String,
    pub(super) since: SystemTime,
    pub(super) start: Standpoint,
    pub(super) intent: Intent,
    /// How many of the operation's steps after the marker are done.
    pub(super) phase: u8,
    pub(super) progress: Option<Progress>,
    /// The process group (Unix) or process (Windows) of the VCS process the
    /// write runs, named before that process runs the VCS.
    pub(super) group: Option<u32>,
    /// What [`process_birth`] read of the group's leader when `group` was
    /// named: a number alone is reused once its process is gone. Absent where
    /// the platform reads none, and in a marker written before this field.
    #[serde(default)]
    pub(super) group_born: Option<String>,
    pub(super) recovering: Option<RecoverHow>,
    pub(super) failed: Option<StepFailed>,
}

impl Marker {
    pub(super) fn new(
        operation: Operation,
        key: Option<RecordKey>,
        start: Standpoint,
        intent: Intent,
    ) -> Self {
        Self {
            operation,
            key,
            holder: liveness::holder_body(),
            since: SystemTime::now(),
            start,
            intent,
            phase: 0,
            progress: None,
            group: None,
            group_born: None,
            recovering: None,
            failed: None,
        }
    }

    fn name_group(&mut self, pgid: u32) {
        self.group = Some(pgid);
        self.group_born = process_birth(pgid);
    }

    fn clear_group(&mut self) {
        self.group = None;
        self.group_born = None;
    }

    /// The group the marker names, if its leader is the process that was
    /// named and still leads it.
    fn group_running(&self) -> Option<u32> {
        self.group
            .filter(|g| group_leader_runs(*g, self.group_born.as_deref()))
    }

    fn holder(&self) -> Holder {
        let mut words = self.holder.split_whitespace();
        let pid = match (words.next(), words.next()) {
            (Some("pid"), Some(pid)) => pid.parse().unwrap_or(0),
            _ => 0,
        };
        let host = match (words.next(), words.next()) {
            (Some("host"), Some(host)) => host.to_owned(),
            _ => String::new(),
        };
        Holder {
            pid,
            host,
            reachable: true,
        }
    }

    fn interrupted(&self) -> Interrupted {
        Interrupted {
            operation: self.operation,
            key: self.key.clone(),
            since: Some(self.since),
            progress: self.progress,
            failed: self.failed.clone(),
        }
    }
}

fn marker_at(private_dir: &Path) -> crate::state_file::StatePath {
    StateFile::CheckoutMarker.in_dir(private_dir)
}

fn hold_at(private_dir: &Path) -> crate::state_file::StatePath {
    StateFile::CheckoutHold.in_dir(private_dir)
}

fn io(ctx: impl Into<String>, source: std::io::Error) -> VcsError {
    VcsError::io(ctx.into(), source)
}

pub(super) fn read_marker(private_dir: &Path) -> Result<Option<Marker>, VcsError> {
    let at = marker_at(private_dir);
    match at.read() {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| {
            VcsError::unreadable(
                private_dir.to_path_buf(),
                format!("{at} does not read: {e:#}"),
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(format!("failed to read {at}"), e)),
    }
}

pub(super) fn write_marker(
    private_dir: &Path,
    marker: &Marker,
    refining: bool,
) -> Result<(), VcsError> {
    let at = marker_at(private_dir);
    let bytes = serde_json::to_vec(marker).expect("a marker serializes");
    let published = match refining {
        true => at.publish_refinement(&bytes),
        false => at.publish(&bytes),
    };
    published.map_err(|e| {
        VcsError::io(
            format!("failed to write {at}"),
            std::io::Error::other(format!("{e:#}")),
        )
    })
}

fn remove_marker(private_dir: &Path) -> Result<(), VcsError> {
    let at = marker_at(private_dir);
    match at.remove() {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io(format!("failed to remove {at}"), e)),
    }
}

fn refused(dir: &Path, why: Why) -> VcsError {
    VcsError::Refused {
        repo: dir.to_path_buf(),
        refusal: Box::new(Refusal {
            why,
            now: None,
            effect: None,
        }),
    }
}

/// A checkout's hold, kept exclusive for as long as this value lives.
#[derive(Debug)]
pub(super) struct CheckoutHold {
    _file: liveness::LockedFile,
    /// The filesystem keeps no advisory locks, so exclusion rests on the
    /// marker naming a live holder.
    by_body: bool,
    _held: HeldHere,
}

/// The checkouts whose hold this process has, each with the marker its
/// write last published there: a view this process reads of one never reads
/// that hold as another's, and reads its own write's marker as neither busy
/// nor interrupted.
static HELD_HERE: std::sync::Mutex<Vec<(PathBuf, Option<OwnMarker>)>> =
    std::sync::Mutex::new(Vec::new());

/// The holder and time of the marker a write published.
type OwnMarker = (String, SystemTime);

#[derive(Debug)]
struct HeldHere(PathBuf);

impl HeldHere {
    fn new(private_dir: &Path) -> Self {
        let key = held_key(private_dir);
        HELD_HERE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((key.clone(), None));
        Self(key)
    }
}

impl Drop for HeldHere {
    fn drop(&mut self) {
        let mut held = HELD_HERE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(i) = held.iter().position(|(d, _)| *d == self.0) {
            held.swap_remove(i);
        }
    }
}

fn held_key(private_dir: &Path) -> PathBuf {
    crate::path_spelling::resolve(private_dir).unwrap_or_else(|_| private_dir.to_path_buf())
}

/// Whether this process holds the checkout, and whether `marker` is the one
/// its write there published.
fn held_here(private_dir: &Path, marker: &Marker) -> (bool, bool) {
    let key = held_key(private_dir);
    let held = HELD_HERE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match held.iter().find(|(d, _)| *d == key) {
        None => (false, false),
        Some((_, own)) => (
            true,
            own.as_ref()
                .is_some_and(|(holder, since)| *holder == marker.holder && *since == marker.since),
        ),
    }
}

fn note_own(private_dir: &Path, marker: &Marker) {
    let key = held_key(private_dir);
    let mut held = HELD_HERE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, own)) = held.iter_mut().find(|(d, _)| *d == key) {
        *own = Some((marker.holder.clone(), marker.since));
    }
}

impl CheckoutHold {
    /// Take the hold, waiting on a live holder within the claim budget, then
    /// refusing `Busy`.
    pub(super) fn take(dir: &Path, private_dir: &Path) -> Result<Self, VcsError> {
        Self::take_within(dir, private_dir, crate::durable_file::CLAIM_WAIT)
    }

    /// Take the hold at once or refuse `Busy`, also while the VCS process of a
    /// call that is gone still runs: it holds nothing, and goes on writing.
    pub(super) fn take_now(dir: &Path, private_dir: &Path) -> Result<Self, VcsError> {
        let hold = Self::take_within(dir, private_dir, Duration::ZERO)?;
        nobody_writes(dir, private_dir)?;
        Ok(hold)
    }

    fn take_within(dir: &Path, private_dir: &Path, wait: Duration) -> Result<Self, VcsError> {
        let at = hold_at(private_dir);
        let file = liveness::LockedFile::new(
            at.open_to_hold()
                .map_err(|e| io(format!("failed to open {at}"), e))?,
        );
        let deadline = Instant::now() + wait;
        loop {
            let busy = match liveness::try_hold(&file, private_dir) {
                liveness::Hold::Taken => {
                    return Ok(Self {
                        _file: file,
                        by_body: false,
                        _held: HeldHere::new(private_dir),
                    })
                }
                liveness::Hold::Busy => busy_by_holder(private_dir),
                liveness::Hold::Unavailable => match read_marker(private_dir)? {
                    Some(m) if !liveness::holder_is_gone(&m.holder) => Some(BusyBy::Rwv {
                        operation: m.operation,
                        holder: Holder {
                            reachable: liveness::names_this_host(&m.holder),
                            ..m.holder()
                        },
                    }),
                    _ => {
                        return Ok(Self {
                            _file: file,
                            by_body: true,
                            _held: HeldHere::new(private_dir),
                        })
                    }
                },
            };
            if Instant::now() >= deadline {
                return Err(match busy {
                    Some(by) => refused(dir, Why::Busy(by)),
                    None => VcsError::Refused {
                        repo: dir.to_path_buf(),
                        refusal: Box::new(Refusal {
                            why: Why::Busy(BusyBy::Rwv {
                                operation: Operation::BringUp,
                                holder: Holder {
                                    pid: 0,
                                    host: String::new(),
                                    reachable: true,
                                },
                            }),
                            now: None,
                            effect: None,
                        }),
                    },
                });
            }
            std::thread::sleep(POLL);
        }
    }
}

pub(super) fn release_unreachable(private_dir: &Path, holder: &Holder) -> Result<bool, VcsError> {
    if holder.reachable {
        return Ok(false);
    }
    match observe(private_dir).1 {
        Some(Busy {
            by: BusyBy::Rwv { holder: now, .. },
            ..
        }) if &now == holder => {}
        _ => return Ok(false),
    }
    let Some(mut marker) = read_marker(private_dir)? else {
        return Ok(false);
    };
    marker.holder = liveness::holder_body();
    write_marker(private_dir, &marker, false)?;
    Ok(true)
}

fn busy_by_holder(private_dir: &Path) -> Option<BusyBy> {
    read_marker(private_dir)
        .ok()
        .flatten()
        .map(|m| BusyBy::Rwv {
            operation: m.operation,
            holder: m.holder(),
        })
}

/// Refuse `Busy` where another call, or what one that is gone started, still writes.
pub(super) fn nobody_writes(dir: &Path, private_dir: &Path) -> Result<(), VcsError> {
    match observe(private_dir).1 {
        Some(busy) => Err(refused(dir, Why::Busy(busy.by))),
        None => Ok(()),
    }
}

/// What a reader learns of rwv's own writes in a checkout: busy while a live
/// call holds it or the VCS process a dead call started still runs,
/// interrupted once neither does.
pub(super) fn observe(private_dir: &Path) -> (Option<Interrupted>, Option<Busy>) {
    let Ok(Some(marker)) = read_marker(private_dir) else {
        return (None, None);
    };
    let (held, own) = held_here(private_dir, &marker);
    if own {
        return (None, None);
    }
    let at = hold_at(private_dir);
    let mut by_body = false;
    let live = match at.open_existing() {
        _ if held => false,
        Err(_) => false,
        Ok(file) => match try_hold_shared(&liveness::LockedFile::new(file), private_dir) {
            liveness::Hold::Busy => true,
            liveness::Hold::Taken => false,
            liveness::Hold::Unavailable => {
                by_body = true;
                !liveness::holder_is_gone(&marker.holder)
            }
        },
    };
    if live {
        let reachable = !by_body || liveness::names_this_host(&marker.holder);
        return (
            None,
            Some(Busy {
                by: BusyBy::Rwv {
                    operation: marker.operation,
                    holder: Holder {
                        reachable,
                        ..marker.holder()
                    },
                },
                since: Some(marker.since),
                mark: None,
            }),
        );
    }
    if let Some(group) = marker.group_running() {
        return (
            None,
            Some(Busy {
                by: BusyBy::LeftRunning {
                    operation: marker.operation,
                    process: group,
                },
                since: Some(marker.since),
                mark: None,
            }),
        );
    }
    (Some(marker.interrupted()), None)
}

fn try_hold_shared(file: &liveness::LockedFile, path: &Path) -> liveness::Hold {
    liveness::try_hold_shared(file, path)
}

/// Whether the process that leads group `pgid` still runs, still leads it,
/// and is the process `born` was read from. Without `born` the number alone
/// decides, and a process that leads its own group under a reused number reads
/// as the group.
#[cfg(unix)]
pub(super) fn group_leader_runs(pgid: u32, born: Option<&str>) -> bool {
    let Ok(pid) = i32::try_from(pgid) else {
        return false;
    };
    let pid = nix::unistd::Pid::from_raw(pid);
    nix::unistd::getpgid(Some(pid)) == Ok(pid)
        && born.is_none_or(|born| process_birth(pgid).is_some_and(|now| now == born))
}

/// What identifies the process `pid` among every process that will hold that
/// number: on Linux its start time since boot beside the boot's id, on macOS
/// the second and microsecond it started, on Windows the time it was created.
/// Other Unixes read none, so whatever names a process there names it by
/// number alone.
#[cfg(target_os = "linux")]
pub(crate) fn process_birth(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_name = &stat[stat.rfind(')')? + 1..];
    let started = after_name.split_whitespace().nth(19)?;
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(format!("{}:{started}", boot.trim()))
}

#[cfg(target_os = "macos")]
pub(crate) fn process_birth(pid: u32) -> Option<String> {
    let mut info = std::mem::MaybeUninit::<nix::libc::proc_bsdinfo>::zeroed();
    let size = std::mem::size_of::<nix::libc::proc_bsdinfo>() as i32;
    // SAFETY: `info` is a writable buffer of `size` bytes, which is all
    // proc_pidinfo writes.
    let read = unsafe {
        nix::libc::proc_pidinfo(
            i32::try_from(pid).ok()?,
            nix::libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if read != size {
        return None;
    }
    // SAFETY: proc_pidinfo filled the whole structure.
    let info = unsafe { info.assume_init() };
    Some(format!(
        "{}.{}",
        info.pbi_start_tvsec, info.pbi_start_tvusec
    ))
}

#[cfg(windows)]
pub(crate) fn process_birth(pid: u32) -> Option<String> {
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: OpenProcess takes no pointers; the handle it returns is closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    // SAFETY: `process` is open and the four times outlive the call.
    let read = unsafe { GetProcessTimes(process, created, exited, kernel, user) };
    // SAFETY: `process` was opened above and is closed once.
    let _ = unsafe { CloseHandle(process) };
    read.ok()?;
    Some(format!(
        "{}.{}",
        times[0].dwHighDateTime, times[0].dwLowDateTime
    ))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn process_birth(_pid: u32) -> Option<String> {
    None
}

/// On Windows the VCS process runs in a job that dies with rwv, so nothing it
/// started outlives a killed rwv: the hold alone decides.
#[cfg(not(unix))]
pub(super) fn group_leader_runs(_pgid: u32, _born: Option<&str>) -> bool {
    false
}

/// A write in progress in one checkout: its hold, and its marker once
/// published.
#[derive(Debug)]
pub(super) struct Bracket {
    dir: PathBuf,
    private_dir: PathBuf,
    hold: CheckoutHold,
    marker: Option<Marker>,
}

impl Bracket {
    /// The frame's hold and compare: take the hold, re-read the checkout,
    /// and refuse `Moved` with what stands where `same` says it differs from
    /// `seen`, `Interrupted` where a marker stands, `Busy` where the VCS
    /// marks it in use.
    pub(super) fn open(
        dir: &Path,
        private_dir: &Path,
        seen: &CheckoutView,
        read: impl Fn() -> Result<CheckoutView, VcsError>,
        same: impl Fn(&CheckoutView, &CheckoutView) -> bool,
    ) -> Result<(Self, CheckoutView), VcsError> {
        let hold = CheckoutHold::take(dir, private_dir)?;
        let bracket = Self {
            dir: dir.to_path_buf(),
            private_dir: private_dir.to_path_buf(),
            hold,
            marker: None,
        };
        let now = read()?;
        if let Some(busy) = &now.busy {
            let why = Why::Busy(busy.by.clone());
            return Err(bracket.refuse(why, now));
        }
        if read_marker(private_dir)?.is_some() {
            return Err(bracket.refuse(Why::Interrupted, now));
        }
        if !same(seen, &now) {
            return Err(bracket.refuse(Why::Moved, now));
        }
        Ok((bracket, now))
    }

    /// The frame's hold and compare for a write that makes a checkout at
    /// `dir`: take the hold in `private_dir`, and refuse `Interrupted` where
    /// a marker stands there, `Moved` where anything stands at `dir` but an
    /// empty directory.
    pub(super) fn open_where_nothing_stands(
        dir: &Path,
        private_dir: &Path,
    ) -> Result<Self, VcsError> {
        let hold = CheckoutHold::take(dir, private_dir)?;
        let bracket = Self {
            dir: dir.to_path_buf(),
            private_dir: private_dir.to_path_buf(),
            hold,
            marker: None,
        };
        if read_marker(private_dir)?.is_some() {
            return Err(refused(dir, Why::Interrupted));
        }
        let stands = match std::fs::read_dir(dir) {
            Ok(mut entries) => entries.next().is_some(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => true,
        };
        if stands {
            return Err(refused(dir, Why::Moved));
        }
        Ok(bracket)
    }

    /// Take over the marker standing in the checkout, for `recover`: refuses
    /// `Busy` while the VCS process it names still runs.
    pub(super) fn take_over(
        dir: &Path,
        private_dir: &Path,
        how: RecoverHow,
    ) -> Result<Option<(Self, Marker)>, VcsError> {
        let hold = CheckoutHold::take(dir, private_dir)?;
        let Some(mut marker) = read_marker(private_dir)? else {
            return Ok(None);
        };
        if let Some(group) = marker.group_running() {
            return Err(refused(
                dir,
                Why::Busy(BusyBy::LeftRunning {
                    operation: marker.operation,
                    process: group,
                }),
            ));
        }
        marker.holder = liveness::holder_body();
        marker.recovering = Some(how);
        marker.clear_group();
        let mut bracket = Self {
            dir: dir.to_path_buf(),
            private_dir: private_dir.to_path_buf(),
            hold,
            marker: None,
        };
        bracket.publish(marker.clone())?;
        crate::test_pause::point("recover-marked");
        Ok(Some((bracket, marker)))
    }

    pub(super) fn dir(&self) -> &Path {
        &self.dir
    }

    pub(super) fn marker(&self) -> Option<&Marker> {
        self.marker.as_ref()
    }

    /// Publish the marker. Everything it names must already be reachable
    /// from a ref in the store's shared namespace.
    pub(super) fn mark(&mut self, marker: Marker) -> Result<(), VcsError> {
        if self.hold.by_body {
            let bytes = serde_json::to_vec(&marker).expect("a marker serializes");
            match marker_at(&self.private_dir).create(&bytes) {
                Ok(()) => {
                    note_own(&self.private_dir, &marker);
                    self.marker = Some(marker);
                    return Ok(());
                }
                Err(_) => return Err(refused(&self.dir, Why::Interrupted)),
            }
        }
        self.publish(marker)
    }

    fn publish(&mut self, marker: Marker) -> Result<(), VcsError> {
        self.publish_as(marker, false)
    }

    fn publish_as(&mut self, marker: Marker, refining: bool) -> Result<(), VcsError> {
        write_marker(&self.private_dir, &marker, refining)?;
        note_own(&self.private_dir, &marker);
        self.marker = Some(marker);
        Ok(())
    }

    /// Change the published marker: one durable replace.
    pub(super) fn update(&mut self, change: impl FnOnce(&mut Marker)) -> Result<(), VcsError> {
        let mut marker = self.marker.clone().expect("a marker is published");
        change(&mut marker);
        self.publish(marker)
    }

    /// Record that `phase` steps after the marker are done.
    pub(super) fn reached(&mut self, phase: u8) -> Result<(), VcsError> {
        self.update(|m| m.phase = phase)
    }

    /// Run git in the checkout as a process the marker names before it runs
    /// git, so a kill of rwv alone leaves it named.
    pub(super) fn git(&mut self, args: impl Into<Argv>) -> Result<Output, VcsError> {
        self.git_in(args, None)
    }

    pub(super) fn git_with_input(
        &mut self,
        args: impl Into<Argv>,
        input: &[u8],
    ) -> Result<Output, VcsError> {
        self.git_in(args, Some(input))
    }

    fn git_in(&mut self, args: impl Into<Argv>, input: Option<&[u8]>) -> Result<Output, VcsError> {
        let mut command = super::git_command();
        command.args(args).current_dir(&self.dir);
        self.run(command, input)
    }

    /// Run `command`, a git the caller has set up (its environment
    /// included), as [`Bracket::git`] runs one.
    pub(super) fn run(
        &mut self,
        mut command: GitCommand,
        input: Option<&[u8]>,
    ) -> Result<Output, VcsError> {
        let on = self.marker.as_ref().and_then(|m| m.start.on.as_ref());
        let on = on.map_or("HEAD", |branch| branch.as_str());
        command.set_aside(format!("branch.{on}.mergeOptions"), "");
        let words = command.words();
        let dir = self.dir.clone();
        let ends = super::integrate::test_kill_marker(&dir).map(ending::At::Marked);
        let out = led::run(command, input, ends, |group| {
            let mut marker = self.marker.clone().expect("a marker is published");
            marker.name_group(group);
            self.publish_as(marker, true)
        })
        .map_err(|e| match e {
            led::Failed::Io(source) => io(
                format!("failed to run git {} in {}", words.join(" "), dir.display()),
                source,
            ),
            led::Failed::Vcs(e) => e,
        })?;
        self.marker
            .as_mut()
            .expect("a marker is published")
            .clear_group();
        Ok(out)
    }

    /// The step failed and its undo could not be made: the marker records
    /// the failure and stays, and the checkout reads interrupted.
    pub(super) fn failed(mut self, paths: Vec<String>, vcs_said: String) -> VcsError {
        let failed = StepFailed { paths, vcs_said };
        if let Err(e) = self.update(|m| m.failed = Some(failed)) {
            return e;
        }
        let dir = self.dir.clone();
        drop(self);
        refused(&dir, Why::Interrupted)
    }

    /// Remove the marker of a step that wrote nothing, keeping the hold.
    pub(super) fn withdraw(&mut self) -> Result<(), VcsError> {
        remove_marker(&self.private_dir)?;
        self.marker = None;
        Ok(())
    }

    /// Remove the marker; the hold goes when the bracket drops.
    pub(super) fn unmark(mut self) -> Result<(), VcsError> {
        remove_marker(&self.private_dir)?;
        self.marker = None;
        Ok(())
    }

    /// Refuse with what stands, removing the marker this bracket published.
    pub(super) fn refuse(self, why: Why, now: CheckoutView) -> VcsError {
        if self.marker.is_some() {
            if let Err(e) = remove_marker(&self.private_dir) {
                return e;
            }
        }
        VcsError::Refused {
            repo: self.dir.clone(),
            refusal: Box::new(Refusal {
                why,
                now: Some(crate::vcs::Now::Checkout(Box::new(now))),
                effect: None,
            }),
        }
    }
}

/// Run git in `repo` until `by`, when it is ended with all it started; where
/// that has passed, start none. It asks nobody for a password: nobody could
/// finish typing one by then.
pub(super) fn run_until(
    args: &[&str],
    repo: &Path,
    input: Option<&[u8]>,
    by: Instant,
) -> Result<Vec<u8>, VcsError> {
    let mut command = super::git_command();
    command
        .args(Argv::from(args.iter().copied()))
        .current_dir(repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "false")
        .env("GCM_INTERACTIVE", "false")
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env("SSH_ASKPASS", "false");
    let is_late = || Instant::now() >= by;
    let run = || led::run(command, input, Some(ending::At::Time(by)), |_| Ok(()));
    let said = match (!is_late()).then(run) {
        None => "no answer in time".to_owned(),
        Some(Ok(out)) if out.status.success() => return Ok(out.stdout),
        Some(Err(led::Failed::Vcs(e))) => return Err(e),
        Some(_) if is_late() => "no answer in time".to_owned(),
        Some(Ok(out)) => String::from_utf8_lossy(&out.stderr).into_owned(),
        Some(Err(led::Failed::Io(source))) => {
            return Err(io(format!("failed to run git {}", args.join(" ")), source))
        }
    };
    Err(VcsError::command_failed(
        args.iter().map(|a| (*a).to_owned()).collect(),
        repo,
        said,
    ))
}

/// VCS processes that lead their own group (Unix) or run in their own job
/// (Windows), named to the caller before they run the VCS.
mod led {
    use super::GitCommand;
    use crate::vcs::VcsError;
    use std::process::Output;

    pub(super) enum Failed {
        Io(std::io::Error),
        Vcs(VcsError),
    }

    impl From<std::io::Error> for Failed {
        fn from(e: std::io::Error) -> Self {
            Self::Io(e)
        }
    }

    /// Run `command`, calling `named` with its group before it runs git.
    ///
    /// On Unix the child leads a new process group and blocks in a shell
    /// reading a pipe; `named` runs, then one byte lets it exec git. If rwv
    /// dies first, the pipe reads end of file and the child exits without
    /// running git. Once git runs it outlives rwv: its output goes to files
    /// no name reaches, not to pipes, so nothing git or a hook writes after
    /// rwv is gone ends it.
    #[cfg(unix)]
    pub(super) fn run(
        command: GitCommand,
        input: Option<&[u8]>,
        ends: Option<super::ending::At>,
        named: impl FnOnce(u32) -> Result<(), VcsError>,
    ) -> Result<Output, Failed> {
        let (read_end, write_end) = std::io::pipe()?;
        run_through(command, input, ends, named, read_end.into(), write_end)
    }

    #[cfg(unix)]
    pub(super) fn run_through(
        command: GitCommand,
        input: Option<&[u8]>,
        ends: Option<super::ending::At>,
        named: impl FnOnce(u32) -> Result<(), VcsError>,
        read_end: std::os::fd::OwnedFd,
        mut write_end: std::io::PipeWriter,
    ) -> Result<Output, Failed> {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        use std::process::Stdio;

        let mut command = command.into_wrapped(HANDSHAKE);
        let read_fd = read_end.as_raw_fd();
        let mut out = unnamed_file()?;
        let mut err = unnamed_file()?;
        command
            .process_group(0)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(out.try_clone()?)
            .stderr(err.try_clone()?);
        // SAFETY: dup2 is async-signal-safe, and the closure touches nothing
        // else between fork and exec.
        unsafe {
            command.pre_exec(move || {
                let handed = if read_fd == HANDSHAKE_FD {
                    nix::libc::fcntl(read_fd, nix::libc::F_SETFD, 0)
                } else {
                    nix::libc::dup2(read_fd, HANDSHAKE_FD)
                };
                if handed < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        drop(read_end);
        if let Err(e) = named(child.id()) {
            drop(write_end);
            let _ = child.wait();
            return Err(Failed::Vcs(e));
        }
        // A child already gone (killed, or its shell unable to start) closed
        // the pipe; its exit status, read below, is the account.
        let _ = write_end.write_all(b"\n");
        drop(write_end);
        let group = nix::unistd::Pid::from_raw(child.id() as i32);
        let killer = ends.map(|at| {
            super::ending::watch(at, move || {
                let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL);
            })
        });
        let feeder = input.map(|bytes| {
            let mut stdin = child.stdin.take().expect("stdin is piped");
            let bytes = bytes.to_vec();
            std::thread::spawn(move || stdin.write_all(&bytes))
        });
        let status = child.wait()?;
        if let Some(killer) = killer {
            killer.stop();
        }
        if let Some(feeder) = feeder {
            let _ = feeder.join();
        }
        Ok(Output {
            status,
            stdout: read_from_start(&mut out)?,
            stderr: read_from_start(&mut err)?,
        })
    }

    #[cfg(unix)]
    fn read_from_start(file: &mut std::fs::File) -> std::io::Result<Vec<u8>> {
        use std::io::{Read, Seek};
        file.rewind()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// A file in the temporary directory whose name is removed as soon as it
    /// is open, so it ends with the last process holding it.
    #[cfg(unix)]
    fn unnamed_file() -> std::io::Result<std::fs::File> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir();
        loop {
            let path = dir.join(format!(
                "rwv-git-output-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => {
                    std::fs::remove_file(&path)?;
                    return Ok(file);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    /// A descriptor `dup2` onto which closes nothing the child needs: a
    /// `dup2` onto 0 to 2 would replace its standard streams, and a number
    /// above 9 is not one every `sh` redirects.
    #[cfg(unix)]
    pub(super) const HANDSHAKE_FD: i32 = 9;

    /// Waits for one line on fd 9, then runs git with fd 9 closed. Exits 125
    /// without running git if the line never comes.
    #[cfg(unix)]
    const HANDSHAKE: &str = "IFS= read -r _ <&9 || exit 125; exec 9<&-; exec \"$0\" \"$@\"";

    /// On Windows the child runs in a job of its own that is killed when the
    /// job's last handle closes, so a kill of rwv ends it and what it started;
    /// a process that asks to break away from the job (a daemon) may, except
    /// in a run with a time limit: Git for Windows' `sh` asks it for all it
    /// starts wherever the job allows it. When the child exits normally the
    /// limit is cleared before the handle closes, so what it left running
    /// legitimately survives.
    #[cfg(windows)]
    pub(super) fn run(
        command: GitCommand,
        input: Option<&[u8]>,
        ends: Option<super::ending::At>,
        named: impl FnOnce(u32) -> Result<(), VcsError>,
    ) -> Result<Output, Failed> {
        use std::io::Write;
        use std::process::Stdio;
        let mut command = command.into_suspended();
        command
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let by = match &ends {
            Some(super::ending::At::Time(by)) => Some(*by),
            _ => None,
        };
        let mut child = command.spawn()?;
        let job = match job::Job::around(&child, by.is_none()) {
            Ok(job) => job,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Failed::Io(e));
            }
        };
        if let Err(e) = named(child.id()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Failed::Vcs(e));
        }
        job.resume(&child)?;
        let killer = ends.map(|at| {
            let job = job.killer();
            super::ending::watch(at, move || job.kill())
        });
        let feeder = input.map(|bytes| {
            let mut stdin = child.stdin.take().expect("stdin is piped");
            let bytes = bytes.to_vec();
            std::thread::spawn(move || stdin.write_all(&bytes))
        });
        let out = output_by(child, by);
        if let Some(killer) = killer {
            killer.stop();
        }
        let out = out?;
        if let Some(feeder) = feeder {
            let _ = feeder.join();
        }
        job.release();
        Ok(out)
    }

    /// The output of `child`, given up on soon after `by`: a process that was
    /// not ended with it can hold its pipes open for good.
    #[cfg(any(windows, test))]
    pub(super) fn output_by(
        child: std::process::Child,
        by: Option<std::time::Instant>,
    ) -> std::io::Result<Output> {
        const TO_CLOSE: std::time::Duration = std::time::Duration::from_secs(2);
        let Some(by) = by else {
            return child.wait_with_output();
        };
        let (send, output) = std::sync::mpsc::channel();
        std::thread::spawn(move || send.send(child.wait_with_output()));
        output
            .recv_timeout(by.saturating_duration_since(std::time::Instant::now()) + TO_CLOSE)
            .unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into()))
    }

    #[cfg(windows)]
    mod job {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
        };
        use windows::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT,
            JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        use windows::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

        pub(super) struct Job(HANDLE);

        fn limit(job: HANDLE, flags: JOB_OBJECT_LIMIT) -> windows::core::Result<()> {
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = flags;
            // SAFETY: `info` is the structure the class names and outlives the call.
            unsafe {
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            }
        }

        impl Job {
            pub(super) fn around(
                child: &std::process::Child,
                may_break_away: bool,
            ) -> std::io::Result<Self> {
                let err = |e: windows::core::Error| std::io::Error::other(format!("{e:#}"));
                // SAFETY: no pointers; the handle is owned by the returned Job.
                let job = Job(unsafe { CreateJobObjectW(None, None) }.map_err(err)?);
                let mut limits = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if may_break_away {
                    limits |= JOB_OBJECT_LIMIT_BREAKAWAY_OK;
                }
                limit(job.0, limits).map_err(err)?;
                // SAFETY: both handles are open for the call.
                unsafe { AssignProcessToJobObject(job.0, HANDLE(child.as_raw_handle())) }
                    .map_err(err)?;
                Ok(job)
            }

            pub(super) fn resume(&self, child: &std::process::Child) -> std::io::Result<()> {
                let err = |e: windows::core::Error| std::io::Error::other(format!("{e:#}"));
                // SAFETY: the snapshot handle is closed below.
                let snapshot =
                    unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }.map_err(err)?;
                let mut entry = THREADENTRY32 {
                    dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
                    ..Default::default()
                };
                // SAFETY: `entry` is sized as the call requires.
                let mut more = unsafe { Thread32First(snapshot, &mut entry) }.is_ok();
                while more {
                    if entry.th32OwnerProcessID == child.id() {
                        // SAFETY: the thread handle is closed right after.
                        if let Ok(thread) =
                            unsafe { OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) }
                        {
                            // SAFETY: `thread` is open.
                            unsafe {
                                ResumeThread(thread);
                                let _ = CloseHandle(thread);
                            }
                        }
                    }
                    // SAFETY: as above.
                    more = unsafe { Thread32Next(snapshot, &mut entry) }.is_ok();
                }
                // SAFETY: opened above, closed once.
                let _ = unsafe { CloseHandle(snapshot) };
                Ok(())
            }

            pub(super) fn release(self) {
                let _ = limit(self.0, JOB_OBJECT_LIMIT(0));
            }

            /// What ends every process of the job;
            /// it is used only while the job is open.
            pub(super) fn killer(&self) -> Killer {
                Killer(self.0 .0 as isize)
            }
        }

        /// The job's handle as a value another thread can hold.
        pub(super) struct Killer(isize);

        impl Killer {
            pub(super) fn kill(self) {
                // SAFETY: the job stays open until the killer's watch has
                // stopped, which the run waits for before it releases the job.
                let _ = unsafe {
                    windows::Win32::System::JobObjects::TerminateJobObject(
                        HANDLE(self.0 as *mut core::ffi::c_void),
                        1,
                    )
                };
            }
        }

        impl Drop for Job {
            fn drop(&mut self) {
                // SAFETY: the handle is owned and closed once.
                let _ = unsafe { CloseHandle(self.0) };
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::led;

    #[cfg(unix)]
    fn a_group_leader() -> std::process::Child {
        use std::os::unix::process::CommandExt;
        crate::test_env::command("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap()
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_group_leader_whose_birth_differs_from_the_one_named_is_gone() {
        let mut leader = a_group_leader();
        let pgid = leader.id();
        let born = super::process_birth(pgid).expect("this platform reads a birth");
        assert!(super::group_leader_runs(pgid, Some(&born)));
        assert!(!super::group_leader_runs(pgid, Some("another-birth")));
        assert!(
            super::group_leader_runs(pgid, None),
            "a marker with no birth is judged by the number alone"
        );
        leader.kill().unwrap();
        leader.wait().unwrap();
        assert!(!super::group_leader_runs(pgid, Some(&born)));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn what_a_killed_call_started_refuses_by_the_look_that_saw_it_though_it_has_ended_since() {
        use crate::vcs::{refuse_interrupted, BusyBy, Vcs, VcsError, Why};
        let dir = crate::tempdir().unwrap();
        let init = crate::git::git_command_in_test()
            .args(["init", "-q", "--initial-branch=main"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(init.status.success());
        let mut leader = a_group_leader();
        let start = super::Standpoint {
            on: None,
            tip: None,
        };
        let at = crate::vcs::CommitId::parse(&"0".repeat(40)).unwrap();
        let intent = super::Intent::Detach { at };
        let mut marker = super::Marker::new(crate::vcs::Operation::Advance, None, start, intent);
        marker.holder = "pid 4294967295 host nowhere".to_owned();
        marker.name_group(leader.id());
        super::write_marker(&dir.path().join(".git"), &marker, false).unwrap();
        let look = || {
            let handle = crate::git::GitVcs.open(dir.path()).unwrap();
            handle.view().unwrap()
        };
        let why = |seen| match refuse_interrupted(dir.path(), seen) {
            Err(VcsError::Refused { refusal, .. }) => refusal.why,
            other => panic!("{other:?}"),
        };

        let seen = look();
        leader.kill().unwrap();
        leader.wait().unwrap();

        assert!(matches!(
            why(seen),
            Why::Busy(BusyBy::LeftRunning { process, .. }) if process == leader.id()
        ));
        assert!(matches!(why(look()), Why::Interrupted));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_marker_naming_a_reused_group_reads_interrupted_not_busy() {
        let mut leader = a_group_leader();
        let dir = crate::tempdir().unwrap();
        let private = dir.path().to_path_buf();
        let mut marker = super::Marker::new(
            crate::vcs::Operation::Advance,
            None,
            super::Standpoint {
                on: None,
                tip: None,
            },
            super::Intent::Detach {
                at: crate::vcs::CommitId::parse(&"0".repeat(40)).unwrap(),
            },
        );
        marker.holder = "pid 4294967295 host nowhere".to_owned();
        marker.name_group(leader.id());
        super::write_marker(&private, &marker, false).unwrap();
        let (interrupted, busy) = super::observe(&private);
        assert!(interrupted.is_none(), "the group's own leader runs");
        assert!(busy.is_some());
        marker.group_born = Some("another-birth".to_owned());
        super::write_marker(&private, &marker, false).unwrap();
        let (interrupted, busy) = super::observe(&private);
        leader.kill().unwrap();
        leader.wait().unwrap();
        assert!(busy.is_none(), "a reused number read as a write running");
        assert!(interrupted.is_some());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_marker_written_without_a_birth_is_read_and_judged_by_the_number_alone() {
        let mut leader = a_group_leader();
        let dir = crate::tempdir().unwrap();
        let private = dir.path().to_path_buf();
        let mut marker = super::Marker::new(
            crate::vcs::Operation::Advance,
            None,
            super::Standpoint {
                on: None,
                tip: None,
            },
            super::Intent::Detach {
                at: crate::vcs::CommitId::parse(&"0".repeat(40)).unwrap(),
            },
        );
        marker.holder = "pid 4294967295 host nowhere".to_owned();
        marker.name_group(leader.id());
        let mut as_0_28_0_wrote_it = serde_json::to_value(&marker).unwrap();
        assert!(as_0_28_0_wrote_it
            .as_object_mut()
            .unwrap()
            .remove("group_born")
            .is_some());
        super::marker_at(&private)
            .publish(&serde_json::to_vec(&as_0_28_0_wrote_it).unwrap())
            .unwrap();
        let read = super::read_marker(&private).unwrap().unwrap();
        assert_eq!(read.group, Some(leader.id()));
        assert_eq!(read.group_born, None);
        let (interrupted, busy) = super::observe(&private);
        assert!(interrupted.is_none(), "a running leader read as gone");
        assert!(busy.is_some());
        leader.kill().unwrap();
        leader.wait().unwrap();
        let (interrupted, busy) = super::observe(&private);
        assert!(busy.is_none(), "a gone leader read as running");
        assert!(interrupted.is_some());
    }

    /// A hold let go while a child another thread started sits between its
    /// fork and its exec, holding a copy of the hold's description, is free
    /// once the drop returns: no reader reads it busy.
    #[test]
    fn a_hold_let_go_while_a_child_is_between_fork_and_exec_is_free() {
        let dir = crate::tempdir().unwrap();
        let private = dir.path().to_path_buf();
        let hold = super::CheckoutHold::take(&private, &private).unwrap();
        let after_the_drop = crate::liveness::beside_a_child_between_fork_and_exec(move || {
            drop(hold);
            let probe =
                crate::liveness::LockedFile::new(super::hold_at(&private).open_to_hold().unwrap());
            crate::liveness::try_hold_shared(&probe, &private)
        });
        assert!(
            matches!(after_the_drop, crate::liveness::Hold::Taken),
            "the hold read busy after it was let go"
        );
    }

    #[test]
    fn a_handshake_pipe_already_on_the_handshake_descriptor_still_reaches_git() {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        const ALONE: &str = "RWV_TEST_HANDSHAKE_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let out = crate::test_env::command(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "git::bracket::tests::a_handshake_pipe_already_on_the_handshake_descriptor_still_reaches_git",
                    "--test-threads=1",
                    "--nocapture",
                ])
                .env(ALONE, "1")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        let (read_end, write_end) = std::io::pipe().unwrap();
        let read_end = OwnedFd::from(read_end);
        // SAFETY: F_DUPFD_CLOEXEC makes a new descriptor and takes none; the
        // value made from it owns it.
        let moved = unsafe {
            nix::libc::fcntl(
                read_end.as_raw_fd(),
                nix::libc::F_DUPFD_CLOEXEC,
                led::HANDSHAKE_FD,
            )
        };
        assert_eq!(
            moved,
            led::HANDSHAKE_FD,
            "{}",
            std::io::Error::last_os_error()
        );
        // SAFETY: `moved` is an open descriptor no other value owns.
        let on_nine = unsafe { OwnedFd::from_raw_fd(moved) };
        drop(read_end);
        let mut command = super::super::git_command();
        command.args(["--version"]);
        let out = led::run_through(command, None, None, |_| Ok(()), on_nine, write_end)
            .unwrap_or_else(|_| panic!("the led git did not run"));
        assert!(out.status.success(), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("git version"));
    }

    #[test]
    fn output_a_process_beyond_the_child_holds_open_is_given_up_on() {
        use std::os::unix::process::CommandExt;
        use std::process::Stdio;
        let child = crate::test_env::command("sh")
            .args(["-c", "sleep 30 &"])
            .process_group(0)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let group = nix::unistd::Pid::from_raw(child.id() as i32);
        let out = led::output_by(child, Some(std::time::Instant::now()));
        nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL).unwrap();
        assert_eq!(out.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn a_child_whose_writer_ends_before_the_handshake_exits_without_running_git() {
        let scratch = crate::tempdir().unwrap();
        let made = scratch.path().join("made");
        let (read_end, write_end) = std::io::pipe().unwrap();
        let mut command = super::super::git_command();
        command.args(["init", "-q", made.to_str().unwrap()]);
        let ended = led::run_through(
            command,
            None,
            None,
            |_| {
                Err(crate::vcs::VcsError::io(
                    "the writer ends here",
                    std::io::Error::other("ended"),
                ))
            },
            read_end.into(),
            write_end,
        );
        assert!(ended.is_err());
        assert!(!made.exists(), "git ran without the handshake");
    }

    #[test]
    fn a_led_child_gone_before_the_handshake_is_reported_by_its_exit_not_a_broken_pipe() {
        let (read_end, write_end) = std::io::pipe().unwrap();
        let mut command = super::super::git_command();
        command.args(["--version"]);
        let out = led::run_through(
            command,
            None,
            None,
            |pid| {
                let pid = nix::unistd::Pid::from_raw(pid as i32);
                nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL).unwrap();
                while std::fs::read_to_string(format!("/proc/{pid}/stat"))
                    .is_ok_and(|stat| !stat.contains(") Z "))
                {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Ok(())
            },
            read_end.into(),
            write_end,
        )
        .unwrap_or_else(|_| panic!("the run reports the child, not the pipe"));
        assert!(!out.status.success(), "{out:?}");
    }
}

/// Ends a VCS process with all it started, once its time comes.
mod ending {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    pub(super) enum At {
        Time(std::time::Instant),
        /// Test builds only: once the run's kill line writes this marker,
        /// which is then removed so the line ends.
        Marked(PathBuf),
    }

    impl At {
        fn is_now(&self) -> bool {
            match self {
                Self::Time(at) => std::time::Instant::now() >= *at,
                Self::Marked(marker) => marker.exists(),
            }
        }
    }

    pub(super) struct Watch {
        stop: Arc<AtomicBool>,
        thread: std::thread::JoinHandle<()>,
    }

    impl Watch {
        pub(super) fn stop(self) {
            self.stop.store(true, Ordering::SeqCst);
            let _ = self.thread.join();
        }
    }

    pub(super) fn watch(at: At, kill: impl FnOnce() + Send + 'static) -> Watch {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            while !stopping.load(Ordering::SeqCst) {
                if at.is_now() {
                    kill();
                    if let At::Marked(marker) = &at {
                        let _ = std::fs::remove_file(marker);
                    }
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        });
        Watch { stop, thread }
    }
}
