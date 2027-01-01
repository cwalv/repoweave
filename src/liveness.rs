//! What a process holds only while it runs, and how another process tells a
//! live holder from a dead one.
//!
//! A holder keeps an advisory lock on a file for as long as it runs; the
//! kernel drops it when the process dies, so a file whose lock can be taken
//! has no holder. A filesystem with no advisory locks (NFS without a lock
//! daemon, some FUSE and SMB mounts) cannot say: the holder's file then
//! names its pid and host, and a process on the same host reads the pid.
//! A holder on another host cannot be shown gone from here, so its file
//! counts as held.
//!
//! [`Running`] is the one way to hold a file while running, and [`Running::asks`]
//! the one way to ask whether its holder runs. The lock is on one file, the
//! lock file, and a lock is on a file, not on its name: a state file that is
//! replaced while its holder runs (a new file renamed over it) is no longer the
//! file the holder locked. A state file replaced that way is therefore held
//! through a lock file of its own beside it, [`Running::hold_beside`], which
//! nothing replaces and whose body names the holder. A file that is created
//! once and removed only after its holder let go of it, as a landing claim is,
//! is its own lock file.

#![cfg_attr(
    not(windows),
    expect(
        clippy::disallowed_methods,
        reason = "the one place a lock on a file is taken or let go, through LockedFile"
    )
)]

use std::fs::File;
use std::path::Path;

/// The outcome of asking for the lock on a holder's file.
pub(crate) enum Hold {
    /// The lock is taken, and kept until the file handle drops.
    Taken,
    /// Another process holds it.
    Busy,
    /// The filesystem has no advisory locks, so nothing is learned.
    Unavailable,
}

/// The process a holder's file names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Who {
    pub pid: u32,
    pub host: String,
}

impl std::fmt::Display for Who {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "pid {} on {}", self.pid, self.host)
    }
}

/// Whether the holder of a lock file runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Runs {
    /// It holds the lock. The process is named where the file names it.
    Yes(Option<Who>),
    /// Its lock can be taken, or it names a process on this host that ended.
    No,
    /// The filesystem has no advisory locks, or the file can't be read, and
    /// nothing shows the process it names, if any, gone.
    Unknown(Option<Who>),
}

/// What a process holds while it runs: the lock on its lock file, let go when
/// this drops or the process ends. A child this process starts holds none of
/// it, so one it leaves running keeps nothing held.
#[derive(Debug)]
pub struct Running {
    _held: LockedFile,
}

impl Running {
    /// Hold the open file `file`, at `at`. A waiter's probe holds the lock
    /// shared for an instant, so a busy lock is asked for again; none is held
    /// where the filesystem has no advisory locks, or past the claim budget.
    pub(crate) fn hold_open(file: File, at: &Path) -> Option<Running> {
        Running::take(file, at).ok()
    }

    fn take(file: File, at: &Path) -> Result<Running, Hold> {
        let file = LockedFile::new(file);
        let deadline = std::time::Instant::now() + crate::durable_file::CLAIM_WAIT;
        loop {
            match try_hold(&file, at) {
                Hold::Taken => return Ok(Running { _held: file }),
                Hold::Busy if std::time::Instant::now() >= deadline => return Err(Hold::Busy),
                Hold::Busy => std::thread::sleep(crate::durable_file::CLAIM_POLL),
                Hold::Unavailable => return Err(Hold::Unavailable),
            }
        }
    }

    /// Hold the lock file beside `state`, made if absent, whose body names
    /// this process. `state` may be replaced and removed while this is held.
    /// `None` where the filesystem has no advisory locks: the body is then
    /// what tells a reader the holder.
    pub fn hold_beside(state: &Path) -> std::io::Result<Option<Running>> {
        let at = beside(state);
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&at)?;
        let held = match Running::take(file.try_clone()?, &at) {
            Ok(held) => Some(held),
            Err(Hold::Unavailable) => None,
            Err(_) => {
                return Err(std::io::Error::other(format!(
                    "{} is held by a process that runs",
                    at.display()
                )))
            }
        };
        file.set_len(0)?;
        std::io::Write::write_all(&mut file, holder_body().as_bytes())?;
        Ok(held)
    }

    /// Whether the holder of `lock_file` runs.
    pub fn asks(lock_file: &Path) -> Runs {
        let file = match File::open(lock_file) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Runs::No,
            Err(_) => return Runs::Unknown(None),
        };
        match try_hold_shared(&LockedFile::new(file), lock_file) {
            Hold::Busy => Runs::Yes(
                std::fs::read_to_string(lock_file)
                    .ok()
                    .and_then(|b| who(&b)),
            ),
            Hold::Taken => Runs::No,
            Hold::Unavailable => match std::fs::read_to_string(lock_file) {
                Ok(body) => match who(&body) {
                    Some(_) if holder_is_gone(&body) => Runs::No,
                    named => Runs::Unknown(named),
                },
                Err(_) => Runs::Unknown(None),
            },
        }
    }

    /// Whether the holder of the lock file beside `state` runs.
    pub fn asks_beside(state: &Path) -> Runs {
        Running::asks(&beside(state))
    }
}

/// What [`beside`] adds to the name of the file it is beside.
pub(crate) const BESIDE: &str = ".running";

/// The lock file [`Running::hold_beside`] keeps for `state`.
pub fn beside(state: &Path) -> std::path::PathBuf {
    let mut name = state.file_name().unwrap_or_default().to_os_string();
    name.push(BESIDE);
    state.with_file_name(name)
}

/// The process `body`, as [`holder_body`] wrote it, names.
pub(crate) fn who(body: &str) -> Option<Who> {
    let mut words = body.split_whitespace();
    let (Some("pid"), Some(pid), Some("host"), Some(host)) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return None;
    };
    Some(Who {
        pid: pid.parse().ok()?,
        host: host.to_owned(),
    })
}

/// A file that may hold a lock on its open description: every lock rwv takes
/// on a file is taken through this type.
#[derive(Debug)]
pub(crate) struct LockedFile(Option<File>);

impl LockedFile {
    pub(crate) fn new(file: File) -> LockedFile {
        LockedFile(Some(file))
    }

    pub(crate) fn file(&self) -> &File {
        self.0
            .as_ref()
            .expect("a locked file is let go only when dropped")
    }

    pub(crate) fn file_mut(&mut self) -> &mut File {
        self.0
            .as_mut()
            .expect("a locked file is let go only when dropped")
    }

    /// Take the lock exclusively, now or not at all.
    pub(crate) fn try_exclusive(&self) -> Result<(), std::fs::TryLockError> {
        try_lock(self.file())
    }

    /// Take the lock shared, now or not at all.
    pub(crate) fn try_shared(&self) -> Result<(), std::fs::TryLockError> {
        try_lock_shared(self.file())
    }
}

/// The lock is let go on the open description before the file closes, so a
/// copy of the description a child holds between its fork and its exec,
/// however it was started, keeps no lock.
impl Drop for LockedFile {
    fn drop(&mut self) {
        let file = self.0.take();
        if let Some(file) = &file {
            unlock(file);
        }
        drop(file);
    }
}

pub(crate) fn try_hold(file: &LockedFile, at: &Path) -> Hold {
    if crate::test_pause::withheld_at("advisory-lock", at) {
        return Hold::Unavailable;
    }
    match file.try_exclusive() {
        Ok(()) => Hold::Taken,
        Err(std::fs::TryLockError::WouldBlock) => Hold::Busy,
        Err(std::fs::TryLockError::Error(_)) => Hold::Unavailable,
    }
}

/// [`try_hold`] shared: two shared holders never make each other busy, and
/// an exclusive holder makes a shared one busy.
pub(crate) fn try_hold_shared(file: &LockedFile, at: &Path) -> Hold {
    if crate::test_pause::withheld_at("advisory-lock", at) {
        return Hold::Unavailable;
    }
    match file.try_shared() {
        Ok(()) => Hold::Taken,
        Err(std::fs::TryLockError::WouldBlock) => Hold::Busy,
        Err(std::fs::TryLockError::Error(_)) => Hold::Unavailable,
    }
}

/// A Windows lock is mandatory: one over the holder's own bytes would refuse
/// every reader of the file that names its holder. The byte locked lies past
/// anything a holder's file holds, which a lock may.
#[cfg(windows)]
const HOLD_BYTE: u64 = 1 << 62;

#[cfg(not(windows))]
fn unlock(file: &File) {
    let _ = file.unlock();
}

/// std's unlock on Windows lets go of a range from offset 0, which is not the
/// byte locked, and a lock left to the file's close is let go whenever the
/// system gets to it.
#[cfg(windows)]
fn unlock(file: &File) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::UnlockFile;
    // SAFETY: the handle is open for the duration of the call.
    let _ = unsafe {
        UnlockFile(
            HANDLE(file.as_raw_handle()),
            HOLD_BYTE as u32,
            (HOLD_BYTE >> 32) as u32,
            1,
            0,
        )
    };
}

#[cfg(not(windows))]
fn try_lock_shared(file: &File) -> Result<(), std::fs::TryLockError> {
    file.try_lock_shared()
}

#[cfg(windows)]
fn try_lock_shared(file: &File) -> Result<(), std::fs::TryLockError> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{ERROR_LOCK_VIOLATION, HANDLE};
    use windows::Win32::Storage::FileSystem::{LockFileEx, LOCKFILE_FAIL_IMMEDIATELY};
    use windows::Win32::System::IO::OVERLAPPED;
    let mut at = OVERLAPPED::default();
    at.Anonymous.Anonymous.Offset = HOLD_BYTE as u32;
    at.Anonymous.Anonymous.OffsetHigh = (HOLD_BYTE >> 32) as u32;
    // SAFETY: the handle is open and `at` outlives the call.
    match unsafe {
        LockFileEx(
            HANDLE(file.as_raw_handle()),
            LOCKFILE_FAIL_IMMEDIATELY,
            None,
            1,
            0,
            &mut at,
        )
    }
    .map_err(crate::durable_file::win32_io_error)
    {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(ERROR_LOCK_VIOLATION.0 as i32) => {
            Err(std::fs::TryLockError::WouldBlock)
        }
        Err(e) => Err(std::fs::TryLockError::Error(e)),
    }
}

#[cfg(not(windows))]
fn try_lock(file: &File) -> Result<(), std::fs::TryLockError> {
    file.try_lock()
}

#[cfg(windows)]
fn try_lock(file: &File) -> Result<(), std::fs::TryLockError> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{ERROR_LOCK_VIOLATION, HANDLE};
    use windows::Win32::Storage::FileSystem::LockFile;
    // SAFETY: the handle is open for the duration of the call.
    match unsafe {
        LockFile(
            HANDLE(file.as_raw_handle()),
            HOLD_BYTE as u32,
            (HOLD_BYTE >> 32) as u32,
            1,
            0,
        )
    }
    .map_err(crate::durable_file::win32_io_error)
    {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(ERROR_LOCK_VIOLATION.0 as i32) => {
            Err(std::fs::TryLockError::WouldBlock)
        }
        Err(e) => Err(std::fs::TryLockError::Error(e)),
    }
}

/// What a holder's file says about its holder: this process and host.
pub(crate) fn holder_body() -> String {
    body_of(std::process::id(), &host())
}

pub(crate) fn body_of(pid: u32, host: &str) -> String {
    format!("pid {pid} host {host}\n")
}

#[cfg(unix)]
pub(crate) fn host() -> String {
    nix::unistd::gethostname()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(windows)]
pub(crate) fn host() -> String {
    use windows::core::PWSTR;
    use windows::Win32::System::SystemInformation::{ComputerNameDnsHostname, GetComputerNameExW};
    let mut len = 0u32;
    // SAFETY: a null buffer with a length asks only for the length.
    let _ = unsafe { GetComputerNameExW(ComputerNameDnsHostname, None, &mut len) };
    let mut name = vec![0u16; len as usize];
    // SAFETY: `name` holds `len` units and outlives the call.
    match unsafe {
        GetComputerNameExW(
            ComputerNameDnsHostname,
            Some(PWSTR(name.as_mut_ptr())),
            &mut len,
        )
    } {
        Ok(()) => String::from_utf16_lossy(&name[..len as usize]),
        Err(_) => String::new(),
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn host() -> String {
    String::new()
}

/// The pid in `body`, as [`holder_body`] wrote it, when it names this host.
fn local_pid(body: &str) -> Option<i32> {
    who(body)
        .filter(|named| named.host == host())
        .and_then(|named| i32::try_from(named.pid).ok())
}

/// Whether `body`, as [`holder_body`] wrote it, names a process on this host.
pub(crate) fn names_this_host(body: &str) -> bool {
    local_pid(body).is_some()
}

/// Whether `body`, as [`holder_body`] wrote it, names a process on this host
/// that no longer runs.
#[cfg(unix)]
pub(crate) fn holder_is_gone(body: &str) -> bool {
    local_pid(body).is_some_and(|pid| {
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None)
            == Err(nix::errno::Errno::ESRCH)
    })
}

/// `OpenProcess` refuses a pid no process holds with
/// `ERROR_INVALID_PARAMETER`; one it opens has ended once its exit code is
/// other than `STILL_ACTIVE`. Any other refusal (a process of another user)
/// is a process that runs.
#[cfg(windows)]
pub(crate) fn holder_is_gone(body: &str) -> bool {
    use windows::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, STILL_ACTIVE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let Some(pid) = local_pid(body).and_then(|pid| u32::try_from(pid).ok()) else {
        return false;
    };
    // SAFETY: OpenProcess takes no pointers; the handle it returns is closed below.
    match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Err(e) => e.code() == ERROR_INVALID_PARAMETER.to_hresult(),
        Ok(process) => {
            let mut code = 0u32;
            // SAFETY: `process` is open and `code` outlives the call.
            let read = unsafe { GetExitCodeProcess(process, &mut code) };
            // SAFETY: `process` was opened above and is closed once.
            let _ = unsafe { CloseHandle(process) };
            read.is_ok() && code != STILL_ACTIVE.0 as u32
        }
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn holder_is_gone(_body: &str) -> bool {
    false
}

/// Whether the process `pid` on this host no longer runs, read the way a
/// holder file naming it is read: a test-only hook.
#[cfg(feature = "test-pause")]
pub fn pid_reads_gone(pid: u32) -> bool {
    holder_is_gone(&format!("pid {pid} host {}\n", host()))
}

/// What the file of a holder with the process `pid` on this host reads: a test-only
/// hook.
#[cfg(feature = "test-pause")]
pub fn body_of_pid(pid: u32) -> String {
    body_of(pid, &host())
}

/// Whether the claim that reads `body` has no holder that may still run. One is
/// published with its text and never forced to disk, so only a power loss leaves
/// one without. Any other holder's file is written in place and may be a live
/// one's without a text for a moment.
pub(crate) fn claim_is_nobodys(body: &[u8]) -> bool {
    has_no_text(body) || holder_is_gone(&String::from_utf8_lossy(body))
}

/// A filesystem may keep a file's length and lose what was in it.
pub(crate) fn has_no_text(body: &[u8]) -> bool {
    body.iter().all(|byte| *byte == 0)
}

/// What the claim at `path` says of its holder when this host cannot tell
/// whether it still runs: the filesystem has no advisory locks, and the file
/// names a process on another host or no process at all. `None` wherever the
/// lock is the evidence, and wherever a process on this host answers.
pub(crate) fn unreachable_holder(path: &Path) -> Option<String> {
    let file = LockedFile::new(std::fs::OpenOptions::new().write(true).open(path).ok()?);
    if !matches!(try_hold(&file, path), Hold::Unavailable) {
        return None;
    }
    let body = std::fs::read(path);
    if body.as_deref().is_ok_and(has_no_text) {
        return None;
    }
    let body = body.ok().and_then(|body| String::from_utf8(body).ok());
    let body = body.unwrap_or_default();
    (local_pid(&body).is_none()).then(|| body.trim().to_owned())
}

/// Remove the file at `path` while it still reads as `seen` from
/// [`unreachable_holder`].
pub(crate) fn release_unreachable(path: &Path, seen: &str) -> std::io::Result<bool> {
    if unreachable_holder(path).as_deref() != Some(seen) {
        return Ok(false);
    }
    std::fs::remove_file(path).map(|()| true)
}

/// Whether the file at `path` has no live holder, taking its lock to say so.
/// Opened for writing: an NFS client grants an exclusive lock only on a file
/// open for writing. The lock is released when this returns; a caller that
/// removes the file must do so through [`with_abandoned`].
pub(crate) fn with_abandoned(path: &Path, then: impl FnOnce()) {
    let Ok(file) = std::fs::OpenOptions::new().write(true).open(path) else {
        return;
    };
    let file = LockedFile::new(file);
    let gone = match try_hold(&file, path) {
        Hold::Taken => true,
        Hold::Busy => false,
        Hold::Unavailable => std::fs::read_to_string(path).is_ok_and(|body| holder_is_gone(&body)),
    };
    if gone {
        then();
    }
}

/// Whether `file` is still what stands at `path`: a holder removes its file
/// before it lets go of the lock, so a lock taken on the removed file holds
/// nothing.
///
/// Where the filesystem names no file identity the lock counts. Exclusion
/// then rests on the name: a filesystem that deletes a still-open file
/// without reserving its name until the last handle closes (Windows' POSIX
/// delete) is one that names identities, so on the rest no new file can
/// stand at the name while the lock's handle is open.
pub(crate) fn is_current(file: &File, path: &Path) -> bool {
    !matches!(
        standing_of(identity(file), identity_at(path)),
        Standing::Replaced
    )
}

/// Whether `path` positively names a file other than `file`: both
/// identities read and differ. A path that cannot be read, or a filesystem
/// that names no identities, answers `false`.
pub(crate) fn path_names_another_file(file: &File, path: &Path) -> bool {
    matches!(
        (identity(file), identity_at(path)),
        (Ok(Some(held)), Ok(Some(at_path))) if held != at_path
    )
}

pub(crate) type Identity = (u64, u128);

/// The file identity of the directory at `path`, `None` on a filesystem that
/// names none.
pub(crate) fn directory_identity(path: &Path) -> std::io::Result<Option<Identity>> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        let dir = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(path)?;
        identity(&dir)
    }
    #[cfg(not(windows))]
    {
        identity_at(path)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Standing {
    Current,
    Replaced,
    Unidentified,
}

/// `Ok(None)` is a filesystem that names no identity; an error reading the
/// path is a name that no longer opens to the held file.
fn standing_of(
    held: std::io::Result<Option<Identity>>,
    at_path: std::io::Result<Option<Identity>>,
) -> Standing {
    match (held, at_path) {
        (Err(_), _) | (_, Err(_)) => Standing::Replaced,
        (Ok(Some(held)), Ok(Some(at_path))) if held == at_path => Standing::Current,
        (Ok(Some(_)), Ok(Some(_))) => Standing::Replaced,
        _ => Standing::Unidentified,
    }
}

#[cfg(unix)]
fn identity(file: &File) -> std::io::Result<Option<Identity>> {
    use std::os::unix::fs::MetadataExt;
    file.metadata()
        .map(|m| Some((m.dev(), u128::from(m.ino()))))
}

#[cfg(unix)]
pub(crate) fn identity_at(path: &Path) -> std::io::Result<Option<Identity>> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).map(|m| Some((m.dev(), u128::from(m.ino()))))
}

/// The 128-bit id where the filesystem answers one, else the 64-bit file
/// index, else none.
#[cfg(windows)]
fn identity(file: &File) -> std::io::Result<Option<Identity>> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        BY_HANDLE_FILE_INFORMATION, FILE_ID_INFO,
    };
    let handle = HANDLE(file.as_raw_handle());
    let mut id = FILE_ID_INFO::default();
    // SAFETY: the handle is open for the call and `id` is as large as stated.
    if unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            (&raw mut id).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    }
    .is_ok()
    {
        return Ok(Some((
            id.VolumeSerialNumber,
            u128::from_ne_bytes(id.FileId.Identifier),
        )));
    }
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is open for the call and `info` outlives it.
    Ok(unsafe { GetFileInformationByHandle(handle, &mut info) }
        .is_ok()
        .then(|| {
            (
                u64::from(info.dwVolumeSerialNumber),
                (u128::from(info.nFileIndexHigh) << 32) | u128::from(info.nFileIndexLow),
            )
        }))
}

/// Stable Rust reads no file identity from a path on Windows, so the path is
/// opened: a file deleted while still open refuses that, and reads as gone.
#[cfg(windows)]
pub(crate) fn identity_at(path: &Path) -> std::io::Result<Option<Identity>> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
    let mut open = std::fs::OpenOptions::new();
    // Without that flag no folder opens.
    open.read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0);
    identity(&open.open(path)?)
}

#[cfg(not(any(unix, windows)))]
fn identity(_file: &File) -> std::io::Result<Option<Identity>> {
    Ok(None)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn identity_at(path: &Path) -> std::io::Result<Option<Identity>> {
    std::fs::metadata(path).map(|_| None)
}

/// Run `let_go` while a child of this process, started on another thread,
/// sits between its fork and its exec holding a copy of every open
/// description, and return what `let_go` returned.
#[cfg(all(test, unix))]
pub(crate) fn beside_a_child_between_fork_and_exec<T>(let_go: impl FnOnce() -> T) -> T {
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    let (mut forked_read, forked_write) = std::io::pipe().unwrap();
    let (go_read, mut go_write) = std::io::pipe().unwrap();
    let (forked_fd, go_fd) = (forked_write.as_raw_fd(), go_read.as_raw_fd());
    let mut command = crate::test_env::command("true");
    // SAFETY: the hook calls only write and read, both async-signal-safe.
    unsafe {
        command.pre_exec(move || {
            let mut byte = [0u8; 1];
            nix::libc::write(forked_fd, b"f".as_ptr().cast(), 1);
            nix::libc::read(go_fd, byte.as_mut_ptr().cast(), 1);
            Ok(())
        });
    }
    let started = std::thread::spawn(move || command.status().unwrap());
    let mut byte = [0u8; 1];
    forked_read.read_exact(&mut byte).unwrap();
    let result = let_go();
    go_write.write_all(b"g").unwrap();
    assert!(started.join().unwrap().success());
    drop((forked_write, go_read));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hold let go while a child another thread started sits between its
    /// fork and its exec, holding a copy of the hold's open description, is
    /// free at once.
    #[cfg(unix)]
    #[test]
    fn a_hold_let_go_beside_a_child_between_fork_and_exec_is_free() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join("hold");
        let held = LockedFile::new(std::fs::File::create(&path).unwrap());
        assert!(matches!(try_hold(&held, &path), Hold::Taken));
        let read = beside_a_child_between_fork_and_exec(move || {
            drop(held);
            let probe = LockedFile::new(std::fs::File::open(&path).unwrap());
            try_hold(&probe, &path)
        });
        assert!(matches!(read, Hold::Taken), "the hold let go is still held");
    }

    #[cfg(unix)]
    fn dead_pid() -> u32 {
        let mut child = crate::test_env::command("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    }

    #[test]
    #[cfg(unix)]
    fn a_holder_on_this_host_is_gone_once_its_process_is() {
        let dead = format!("pid {} host {}\n", dead_pid(), host());
        assert!(holder_is_gone(&dead));
        assert!(!holder_is_gone(&holder_body()));
    }

    #[test]
    #[cfg(unix)]
    fn a_holder_on_another_host_or_unreadable_is_never_shown_gone() {
        assert!(!holder_is_gone(&format!(
            "pid {} host another-host.invalid\n",
            dead_pid()
        )));
        assert!(!holder_is_gone("pid 1\n"));
        assert!(!holder_is_gone(""));
    }

    #[test]
    fn a_lock_let_go_is_free_while_its_file_is_still_open() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("held");
        std::fs::write(&path, holder_body()).unwrap();
        let open = || std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        type Lock = fn(&File) -> Result<(), std::fs::TryLockError>;
        let locks: [(&str, Lock); 2] = [("an exclusive", try_lock), ("a shared", try_lock_shared)];
        for (kind, lock) in locks {
            let holder = open();
            lock(&holder).unwrap();
            unlock(&holder);
            let next = LockedFile::new(open());
            assert!(
                matches!(try_hold(&next, &path), Hold::Taken),
                "{kind} lock let go still read held while its file stayed open"
            );
        }
    }

    #[test]
    fn a_file_whose_lock_is_free_is_abandoned_and_a_held_one_is_not() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("held");
        std::fs::write(&path, holder_body()).unwrap();
        let mut removed = false;
        with_abandoned(&path, || removed = true);
        assert!(removed);

        let held = LockedFile::new(std::fs::OpenOptions::new().write(true).open(&path).unwrap());
        assert!(matches!(try_hold(&held, &path), Hold::Taken));
        let mut removed = false;
        with_abandoned(&path, || removed = true);
        assert!(!removed, "a file whose lock is held is not abandoned");
    }
}
