//! Publishing a whole file so no reader ever sees it half-written, and so a
//! crash cannot lose what a caller was told had landed.
//!
//! Both entry points write the full content into a sibling temp, fsync it,
//! then publish it in one step and fsync the containing directory. They
//! differ only in what publishing means when something is already at the
//! target path: `create_new` refuses, `replace` overwrites.
//!
//! ## Why the fsyncs are here
//!
//! Atomic is not durable. A temp written with `write(2)` and published leaves
//! both the bytes and the directory entry in the page cache: a power loss can
//! lose either, and ext4's delayed-allocation flush on rename-over-an-existing
//! file is a heuristic, not a guarantee. The workweave index is the sharp
//! case — a workweave it records is addressed by name from then on. Git does
//! not fsync the loose refs it writes by default. The entry is the only record
//! that names the workweave, so without it no verb can find what is on the disk.
//!
//! ## What a refinement gives up
//!
//! `replace_refining` forces the temp's bytes and not the directory. It is
//! for a file whose previous content is itself a valid state and whose new
//! content only refines it: a power loss shows either whole, never a splice.
//! A caller that cannot read the previous content as a valid state uses
//! `replace`.
//!
//! ## Why the temp name carries a pid, a process key and a counter and no clock
//!
//! The pid keeps concurrent processes apart; a process-local monotonic
//! counter keeps threads within one process apart; a key drawn once per
//! process keeps a later process that reuses a pid from ever spelling a dead
//! one's temp, so a temp's name is never reused. All three are structural.
//! An earlier revision used a nanosecond timestamp for the intra-process half: two barrier-synchronized threads read the same
//! `SystemTime::now()` under load, collided on the temp path, and each
//! unlinked the other's in-flight temp, so the winner's publish hit ENOENT
//! and *both* calls failed. Uniqueness here must not be re-derived from a
//! clock.
//!
//! ## Who removes a temp a killed writer left
//!
//! A temp is never at a published name, so one left behind blocks nothing.
//! The next publish of a file whose name it begins with removes it, once it
//! can tell no writer still holds it: on unix a writer holds an advisory lock
//! on its temp for as long as the publish runs, which the kernel drops when
//! the process dies; on Windows a writer holds its temp open without sharing
//! deletion until just before it publishes, and a sweep holds the temp it
//! removes the same way, so no writer publishes a temp while a sweep is
//! removing it. A temp that may still be held is left. The lock never decides
//! anything else: a writer that cannot take it publishes all the same, and its
//! temp is only the more sweepable. A writer whose temp vanished before it
//! published it stages it again.

use anyhow::Context;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// Why a [`create_new`] publish did not happen.
#[derive(Debug)]
pub(crate) enum CreateNewError {
    /// Something was already at the target path. The caller owns what that
    /// means — for op-state it is a peer op holding the workspace.
    AlreadyExists,
    Io(std::io::Error),
    /// The filesystem makes neither a hard link nor a rename that refuses an
    /// occupied target, so nothing can be published on it exclusively. Holds
    /// the refusal naming the filesystem.
    NoExclusivePublish(anyhow::Error),
}

/// Serial number for temp files, so two threads publishing to the same path
/// in one process cannot pick the same name and clobber each other's temp.
static TMP_SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How long a caller waits for a peer's claim on a state file that nothing
/// shows running before it refuses, how long a holder retries the removal
/// that releases one, and how long a publish retries a call Windows refuses
/// while another handle has the file open ([`held_open`]).
///
/// A waiter queues behind every holder ahead of it, so this bounds a queue of
/// held sections rather than one, and it has to outlast a full queue on a slow
/// host. Both claims in the tree share the number: two waits that drift apart
/// would make "how long does rwv hang before it complains" depend on which
/// file it was.
pub(crate) const CLAIM_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// How often a wait re-attempts the claim, the removal, or the replacement.
pub(crate) const CLAIM_POLL: std::time::Duration = std::time::Duration::from_millis(5);

/// Why a [`claim`] was not won.
#[derive(Debug)]
pub(crate) enum ClaimError {
    /// Nothing showed the peer holding the claim running for [`CLAIM_WAIT`].
    /// Carries what the claim file records about its holder.
    Held(String),
    Io(std::io::Error),
    /// A refusal that names its own condition and exits.
    Refused(anyhow::Error),
}

/// What an operator does about a [`ClaimError::Held`] claim at `path`: wait,
/// and where nothing here can tell whether its holder still runs, the verb
/// that releases it on their word that the holder's host is gone.
pub(crate) fn held_advice(path: &Path) -> String {
    if crate::liveness::unreachable_holder(path).is_some() {
        format!(
            "Rerun once it finishes, or, if the host it runs on is gone, run `{}`.",
            crate::consent_lines::release_unreachable_claims(path)
        )
    } else {
        "Rerun once it finishes.".to_owned()
    }
}

/// A claim file this process holds, removed by [`ClaimFile::release`]. Where
/// the filesystem has advisory locks the claim is the lock on the file, which
/// the kernel drops with the process; elsewhere it is the file's existence.
#[derive(Debug)]
pub(crate) struct ClaimFile {
    path: PathBuf,
    released: bool,
    holder: String,
    lock: Option<crate::liveness::LockedFile>,
    waited: bool,
}

impl ClaimFile {
    /// Whether taking the claim had to wait: a peer held it, or left one that
    /// was taken over.
    pub(crate) fn waited(&self) -> bool {
        self.waited
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

/// Take the claim at `path`, waiting for a live peer's to go. A claim file
/// whose holder has died is taken over at once: the lock is free, or, where
/// the filesystem has no locks, the file names a process on this host that no
/// longer runs.
///
/// A peer whose lock is held runs, and is waited on however long it holds the
/// claim. Only where nothing shows it running, its lock free or the
/// filesystem without locks, does the wait end [`CLAIM_WAIT`] after it was
/// last seen running.
///
/// Nothing of it is forced to disk: a claim counts while its process runs, and none
/// outlives a power loss.
pub(crate) fn claim(path: &Path) -> Result<ClaimFile, ClaimError> {
    claim_within(path, CLAIM_WAIT)
}

/// [`claim`], refused at once where a peer holds it.
pub(crate) fn claim_unless_held(path: &Path) -> Result<ClaimFile, ClaimError> {
    claim_within(path, std::time::Duration::ZERO)
}

fn claim_within(path: &Path, wait: std::time::Duration) -> Result<ClaimFile, ClaimError> {
    let holder = crate::liveness::holder_body();
    let mut deadline = std::time::Instant::now() + wait;
    let mut attempts = 0;
    loop {
        attempts += 1;
        let waited = attempts > 1;
        let created = if std::fs::symlink_metadata(path).is_ok() {
            false
        } else {
            let native = Publisher::native_at(path);
            match create_new_forcing(native, path, holder.as_bytes(), Flush::Nothing) {
                Ok(()) => true,
                Err(CreateNewError::AlreadyExists) => false,
                Err(CreateNewError::Io(e)) => return Err(ClaimError::Io(e)),
                Err(CreateNewError::NoExclusivePublish(e)) => return Err(ClaimError::Refused(e)),
            }
        };
        match std::fs::OpenOptions::new().write(true).open(path) {
            Ok(file) => {
                let file = crate::liveness::LockedFile::new(file);
                match crate::liveness::try_hold(&file, path) {
                    crate::liveness::Hold::Taken
                        if crate::liveness::is_current(file.file(), path) =>
                    {
                        if !created {
                            let _ = rewrite_holder(file.file(), &holder);
                        }
                        return Ok(ClaimFile {
                            path: path.to_path_buf(),
                            released: false,
                            holder,
                            lock: Some(file),
                            waited,
                        });
                    }
                    crate::liveness::Hold::Unavailable if created => {
                        return Ok(ClaimFile {
                            path: path.to_path_buf(),
                            released: false,
                            holder,
                            lock: None,
                            waited,
                        });
                    }
                    crate::liveness::Hold::Unavailable => {
                        let body = std::fs::read(path).ok();
                        if let Some(body) =
                            body.filter(|body| crate::liveness::claim_is_nobodys(body))
                        {
                            drop(file);
                            if let Err(e) =
                                remove_abandoned_claim(path, &body, || std::fs::remove_file(path))
                            {
                                return Err(ClaimError::Refused(e));
                            }
                            continue;
                        }
                    }
                    crate::liveness::Hold::Busy => {
                        deadline = std::time::Instant::now() + wait;
                    }
                    _ => {}
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) if held_open(&e) => {
                if std::time::Instant::now() >= deadline {
                    return Err(ClaimError::Io(e));
                }
                waiting::note(path);
                std::thread::sleep(CLAIM_POLL);
                continue;
            }
            Err(e) => return Err(ClaimError::Io(e)),
        }
        if std::time::Instant::now() >= deadline {
            let held_by = std::fs::read_to_string(path)
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| "an unreadable holder".to_string());
            return Err(ClaimError::Held(held_by));
        }
        crate::test_pause::point("claim-held");
        waiting::note(path);
        std::thread::sleep(CLAIM_POLL);
    }
}

/// Remove the claim at `path`, which read `seen` naming a holder that no
/// longer runs, by `remove`. A removal that leaves the name standing, as
/// Windows does while any handle to the file is open, is tried again, backing
/// off, for up to [`CLAIM_WAIT`], and then refused naming the file.
pub(crate) fn remove_abandoned_claim(
    path: &Path,
    seen: &[u8],
    remove: impl Fn() -> std::io::Result<()>,
) -> anyhow::Result<()> {
    const MOST_BETWEEN: std::time::Duration = std::time::Duration::from_millis(250);
    let deadline = std::time::Instant::now() + CLAIM_WAIT;
    let mut between = CLAIM_POLL;
    loop {
        let removed = remove();
        if !still_reads(path, seen) {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(left_standing(path, removed.err()));
        }
        std::thread::sleep(between);
        between = (between * 2).min(MOST_BETWEEN);
    }
}

/// Whether the name `path` still stands as the file that read `seen`, or as
/// one that cannot be read at all.
fn still_reads(path: &Path, seen: &[u8]) -> bool {
    match std::fs::read(path) {
        Ok(now) => now == seen,
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

fn left_standing(path: &Path, removal: Option<std::io::Error>) -> anyhow::Error {
    let said = removal.map_or_else(String::new, |e| format!(" The last removal said: {e:#}."));
    crate::refusal::refusal(
        crate::refusal::RefusalKind::ClaimLeftStanding,
        format!(
            "the claim {path} names a holder that no longer runs, and removing it left its name \
             standing for {secs}s: something holds the file open, and on Windows a removed \
             file keeps its name until every handle to it closes. An antivirus scanner, an \
             indexer or a backup tool may hold it, or a process that opened it.{said} Close \
             what holds it, or wait for it to let go; a rerun removes the claim again.",
            path = path.display(),
            secs = CLAIM_WAIT.as_secs(),
        ),
    )
}

fn rewrite_holder(mut file: &std::fs::File, holder: &str) -> std::io::Result<()> {
    file.set_len(0)?;
    file.write_all(holder.as_bytes())
}

impl ClaimFile {
    /// Remove the claim. A failure is returned only once removal has kept
    /// failing for [`CLAIM_WAIT`].
    pub(crate) fn release(mut self) -> std::io::Result<()> {
        self.released = true;
        self.remove()
    }

    /// On Windows a delete fails while another process — a scanner, an
    /// indexer — holds the file open without sharing deletion, and succeeds
    /// once it closes, so one failed attempt does not yet leave the claim
    /// behind.
    ///
    /// A claim deleted by hand and taken again by a peer is the peer's: the
    /// path names another file than the one this claim holds, or, where there
    /// are no locks, carries another holder line, and it is left.
    fn remove(&self) -> std::io::Result<()> {
        if self.taken_again() {
            eprintln!(
                "rwv: the claim at {} was already gone, deleted while this process held it; \
                 the claim standing there now is another's, and it is left in place",
                self.path.display()
            );
            return Ok(());
        }
        let deadline = std::time::Instant::now() + CLAIM_WAIT;
        loop {
            match std::fs::remove_file(&self.path) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) if std::time::Instant::now() >= deadline => return Err(e),
                Err(_) => std::thread::sleep(CLAIM_POLL),
            }
        }
    }
}

impl ClaimFile {
    /// Whether the path names another claim than this one. A path that
    /// cannot be read is taken as this claim's, so a transient refusal never
    /// leaves this claim behind.
    fn taken_again(&self) -> bool {
        match &self.lock {
            Some(lock) => crate::liveness::path_names_another_file(lock.file(), &self.path),
            None => std::fs::read_to_string(&self.path).is_ok_and(|body| body != self.holder),
        }
    }
}

impl Drop for ClaimFile {
    /// Reached unreleased only when the work under the claim panicked, and
    /// the panic is what reports it.
    fn drop(&mut self) {
        if !self.released {
            let _ = self.remove();
        }
    }
}

/// What work done under a claim returns once the claim's release is known.
///
/// A failed release is an error even after the work succeeded: the claim it
/// leaves behind refuses every later writer.
pub(crate) fn after_release<T>(
    outcome: anyhow::Result<T>,
    released: anyhow::Result<()>,
) -> anyhow::Result<T> {
    match (outcome, released) {
        (outcome, Ok(())) => outcome,
        (Ok(_), Err(release)) => Err(release),
        (Err(e), Err(release)) => Err(e.context(format!("{release:#}"))),
    }
}

/// Publish `bytes` at `path`, replacing whatever is there.
///
/// `rename(2)` is atomic within a filesystem, so a concurrent reader sees
/// either the old file or the new one, never a splice of the two.
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    replace_with(
        Publisher::native_at(path),
        path,
        bytes,
        Flush::Everything,
        None,
    )
}

/// [`replace`] for a file of the operator's: a link to it stays a link, it
/// keeps its permissions, and one closed to writing is not replaced.
pub(crate) fn replace_operators(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let path = &crate::path_spelling::resolve(path)?;
    let open = std::fs::OpenOptions::new().write(true).open(path)?;
    replace_with(
        Publisher::native_at(path),
        path,
        bytes,
        Flush::Everything,
        Some(open.metadata()?.permissions()),
    )
}

/// [`replace`] for a file whose previous content is itself a valid state, and
/// whose new content is only a refinement of it: the bytes are fsynced before
/// the rename, so a power loss shows the old file or the new one whole, but
/// the rename is not forced to disk, so it can show the old one.
pub(crate) fn replace_refining(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    replace_with(
        Publisher::native_at(path),
        path,
        bytes,
        Flush::Contents,
        None,
    )
}

/// [`replace`] once all of `needs` is on the disk with the new bytes.
pub(crate) fn replace_after(
    needs: &BTreeSet<PathBuf>,
    path: &Path,
    bytes: &[u8],
) -> anyhow::Result<()> {
    let flush = Flush::EverythingAfter(needs);
    replace_with(Publisher::native_at(path), path, bytes, flush, None)
}

/// What a publish forces to disk.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flush<'n> {
    /// The temp's bytes, then the directory holding the published name.
    Everything,
    /// The same, with all of these along with the bytes.
    EverythingAfter(&'n BTreeSet<PathBuf>),
    /// The temp's bytes alone.
    Contents,
    /// Nothing: no reader needs it after a power loss.
    Nothing,
}

impl Flush<'_> {
    fn forces_the_name(self) -> bool {
        matches!(self, Self::Everything | Self::EverythingAfter(_))
    }
}

fn replace_with(
    publisher: Publisher,
    path: &Path,
    bytes: &[u8],
    flush: Flush<'_>,
    permissions: Option<std::fs::Permissions>,
) -> anyhow::Result<()> {
    let parent = parent_of(path);
    sweep_abandoned_temps(path);
    let mut restage = Restage::new();
    loop {
        let mut staged = staged_temp(path, bytes, publisher.lock, flush, permissions.clone())
            .with_context(|| format!("failed to stage a write of {}", path.display()))?;
        let tmp = staged.ready_to_publish();
        match rename_over(tmp, path) {
            Ok(()) => break,
            Err(e) if vanished(&e) => restage.again(path)?,
            Err(e) => {
                let _ = std::fs::remove_file(tmp);
                return Err(anyhow::Error::new(e).context(format!(
                    "failed to rename {} to {}",
                    tmp.display(),
                    path.display()
                )));
            }
        }
    }
    if !flush.forces_the_name() {
        return Ok(());
    }
    sync_dir(parent).with_context(|| format!("failed to fsync directory {}", parent.display()))
}

pub(crate) fn rename_over(from: &Path, to: &Path) -> std::io::Result<()> {
    let deadline = std::time::Instant::now() + CLAIM_WAIT;
    loop {
        match std::fs::rename(from, to) {
            Err(e) if held_open(&e) && std::time::Instant::now() < deadline => {
                std::thread::sleep(CLAIM_POLL)
            }
            outcome => return outcome,
        }
    }
}

/// Whether `e` is a refusal that lasts only while another handle has the file
/// open: Windows refuses to open, link, rename or delete a file another handle
/// holds without sharing that access (`ERROR_SHARING_VIOLATION`), and refuses
/// every open of a name whose file is deleted, and every file created in a
/// directory that is deleted, until its last handle closes
/// (`ERROR_ACCESS_DENIED`). A released claim is removed, and with the last
/// claim its directory, while its holder and its waiters have it open; readers of rwv's state files take no claim, and
/// scanners and indexers open what rwv has just written. Each lets go in
/// moments, so a call refused this way is retried rather than reported.
/// Unix refuses none of these calls for an open handle.
#[cfg(windows)]
pub(crate) fn held_open(e: &std::io::Error) -> bool {
    use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};
    [ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION]
        .iter()
        .any(|code| e.raw_os_error() == Some(code.0 as i32))
}

#[cfg(not(windows))]
pub(crate) fn held_open(_e: &std::io::Error) -> bool {
    false
}

/// Publish `bytes` at `path` only if nothing is there, and atomically: a
/// reader sees nothing there or all of `bytes`, never an empty or partial
/// file, and a loser of a race reads the winner's complete file.
///
/// Two publish modes, each atomic and failing on an occupied target: a hard
/// link of the fully written temp, and where the filesystem makes no hard
/// link, a rename of it that refuses to replace. The link is tried first on
/// every call and the rename is reached only on an error that says this
/// filesystem makes no links, never on one that could mean a permission was
/// denied. Where neither is made the publish is refused, naming the
/// filesystem: an exclusive create followed by a write is never a fallback,
/// because a writer killed between the two leaves an empty file that every
/// reader of an op record or a claim refuses.
pub(crate) fn create_new(path: &Path, bytes: &[u8]) -> Result<(), CreateNewError> {
    create_new_forcing(Publisher::native_at(path), path, bytes, Flush::Everything)
}

/// [`create_new`] once all of `needs` is on the disk with the bytes.
pub(crate) fn create_new_after(
    needs: &BTreeSet<PathBuf>,
    path: &Path,
    bytes: &[u8],
) -> Result<(), CreateNewError> {
    let flush = Flush::EverythingAfter(needs);
    create_new_forcing(Publisher::native_at(path), path, bytes, flush)
}

/// [`create_new`] that leaves the name to whoever flushes its folder later: a
/// power loss shows the file whole or not at all.
pub(crate) fn create_new_whole(path: &Path, bytes: &[u8]) -> Result<(), CreateNewError> {
    create_new_forcing(Publisher::native_at(path), path, bytes, Flush::Contents)
}

/// Give what stands at `from` the name `to`, where nothing has it. The caller
/// syncs both folders. Where the filesystem refuses such a rename it takes a
/// link and a removal, and a kill between the two leaves both names.
pub(crate) fn move_where_nothing_stands(from: &Path, to: &Path) -> Result<(), CreateNewError> {
    move_with(Publisher::native_at(to), from, to)
}

fn move_with(publisher: Publisher, from: &Path, to: &Path) -> Result<(), CreateNewError> {
    let occupied = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::AlreadyExists => CreateNewError::AlreadyExists,
        _ => CreateNewError::Io(e),
    };
    let rename = match (publisher.rename_no_replace)(from, to) {
        Ok(()) => return Ok(()),
        Err(e) if makes_no_rename_no_replace(&e) => e,
        Err(e) => return Err(occupied(e)),
    };
    match (publisher.link)(from, to) {
        Ok(()) => std::fs::remove_file(from).map_err(CreateNewError::Io),
        Err(link) if makes_no_hard_links(&link) => Err(CreateNewError::NoExclusivePublish(
            no_exclusive_publish(to, &link, &rename),
        )),
        Err(e) => Err(occupied(e)),
    }
}

/// [`move_where_nothing_stands`] for a folder, which takes no link. A plain
/// rename puts one over nothing but an empty folder, so where no other is to
/// be had that one does.
pub(crate) fn move_folder_where_nothing_stands(
    from: &Path,
    to: &Path,
) -> Result<(), CreateNewError> {
    let renamed = match (Publisher::native_at(to).rename_no_replace)(from, to) {
        Err(e) if makes_no_rename_no_replace(&e) => match to.symlink_metadata() {
            Ok(_) => return Err(CreateNewError::AlreadyExists),
            Err(_) => std::fs::rename(from, to),
        },
        renamed => renamed,
    };
    renamed.map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => CreateNewError::AlreadyExists,
        _ => CreateNewError::Io(e),
    })
}

pub(crate) const PROBE: &str = ".rwv-publish-probe";

/// Refuse, as a publish there would, where `dir` makes neither publish mode:
/// what an operation runs before its first write, for each directory it knows
/// it will publish in, so the refusal comes before anything is written.
///
/// The probe publishes one temp onto another temp's name and removes both:
/// a probe killed midway leaves only names a sweep removes, never a file at
/// a published name. Any failure but the refusal is left to the publish it
/// stands for, which reports it in context.
pub(crate) fn refuse_without_exclusive_publish(dir: &Path) -> anyhow::Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    let path = dir.join(PROBE);
    let publisher = Publisher::native_at(&path);
    sweep_abandoned_temps(&path);
    let Ok(mut staged) = staged_temp(&path, b"", publisher.lock, Flush::Nothing, None) else {
        return Ok(());
    };
    let serial = TMP_SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let target = dir.join(temp_name(PROBE, serial));
    let tmp = staged.let_go_where_held_would_refuse();
    let published = publisher.publish(tmp, &target);
    let _ = std::fs::remove_file(tmp);
    let _ = std::fs::remove_file(&target);
    match published {
        Err(Published::Unsupported { link, rename }) => {
            Err(no_exclusive_publish(&path, &link, &rename))
        }
        _ => Ok(()),
    }
}

fn create_new_forcing(
    publisher: Publisher,
    path: &Path,
    bytes: &[u8],
    flush: Flush<'_>,
) -> Result<(), CreateNewError> {
    let parent = parent_of(path);
    sweep_abandoned_temps(path);
    let mut restage = Restage::new();
    let held_deadline = std::time::Instant::now() + CLAIM_WAIT;
    let published = loop {
        let mut staged =
            staged_temp(path, bytes, publisher.lock, flush, None).map_err(CreateNewError::Io)?;
        let tmp = staged.ready_to_publish();
        let published = loop {
            match publisher.publish(tmp, path) {
                Err(Published::Io(e))
                    if held_open(&e) && std::time::Instant::now() < held_deadline =>
                {
                    std::thread::sleep(CLAIM_POLL)
                }
                published => break published,
            }
        };
        // The temp's role ends here whether or not the publish took.
        let _ = std::fs::remove_file(tmp);
        match published {
            Err(Published::Io(e)) if vanished(&e) => {
                restage.again(path).map_err(CreateNewError::Io)?
            }
            published => break published,
        }
    };
    match published {
        Ok(()) if flush.forces_the_name() => sync_dir(parent).map_err(CreateNewError::Io),
        Ok(()) => Ok(()),
        Err(Published::Occupied) => Err(CreateNewError::AlreadyExists),
        Err(Published::Io(e)) => Err(CreateNewError::Io(e)),
        Err(Published::Unsupported { link, rename }) => Err(CreateNewError::NoExclusivePublish(
            no_exclusive_publish(path, &link, &rename),
        )),
    }
}

/// How a publish stages and publishes a temp: the calls a filesystem makes or
/// refuses, apart so a test can stand in a filesystem that lacks one.
#[derive(Clone, Copy)]
struct Publisher {
    link: fn(&Path, &Path) -> std::io::Result<()>,
    rename_no_replace: fn(&Path, &Path) -> std::io::Result<()>,
    /// The non-blocking lock a unix writer takes on its temp.
    lock: fn(&crate::liveness::LockedFile) -> std::io::Result<()>,
}

enum Published {
    Occupied,
    Io(std::io::Error),
    Unsupported {
        link: std::io::Error,
        rename: std::io::Error,
    },
}

impl Publisher {
    #[cfg(test)]
    fn native() -> Self {
        Self::native_at(Path::new(""))
    }

    fn native_at(path: &Path) -> Self {
        Self {
            link: if crate::test_pause::withheld_at("hard-link", path) {
                |_, _| Err(no_hard_links_error())
            } else {
                |from, to| std::fs::hard_link(from, to)
            },
            rename_no_replace: if crate::test_pause::withheld_at("no-replace-rename", path) {
                |_, _| Err(no_rename_no_replace_error())
            } else {
                rename_no_replace
            },
            lock: |f| f.try_exclusive().map_err(std::io::Error::from),
        }
    }

    fn publish(self, tmp: &Path, path: &Path) -> Result<(), Published> {
        let link = match (self.link)(tmp, path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(Published::Occupied)
            }
            Err(e) if makes_no_hard_links(&e) => e,
            Err(e) => return Err(Published::Io(e)),
        };
        match (self.rename_no_replace)(tmp, path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(Published::Occupied),
            Err(rename) if makes_no_rename_no_replace(&rename) => {
                Err(Published::Unsupported { link, rename })
            }
            Err(e) => Err(Published::Io(e)),
        }
    }
}

/// `link(2)` answers EPERM where the filesystem has no link operation (vfat,
/// exfat on Linux) and EOPNOTSUPP or ENOSYS on some FUSE and SMB mounts. A
/// denied permission is EACCES, and the temp beside the target was created a
/// moment ago, so EPERM here is not a permission rwv could be granted.
#[cfg(unix)]
fn makes_no_hard_links(e: &std::io::Error) -> bool {
    use nix::libc;
    e.raw_os_error().is_some_and(|code| {
        [libc::EPERM, libc::EOPNOTSUPP, libc::ENOTSUP, libc::ENOSYS].contains(&code)
    })
}

/// `CreateHardLinkW` answers these where the volume has no hard links (FAT,
/// exFAT); a denied permission is `ERROR_ACCESS_DENIED`, which is not among
/// them.
#[cfg(windows)]
fn makes_no_hard_links(e: &std::io::Error) -> bool {
    windows_unsupported(e)
}

/// `renameat2` answers EINVAL where the filesystem takes no
/// `RENAME_NOREPLACE` (NFS, FUSE without rename2) and ENOSYS on a kernel
/// before 3.15; `renamex_np` answers ENOTSUP where the volume has no
/// `RENAME_EXCL`.
#[cfg(unix)]
fn makes_no_rename_no_replace(e: &std::io::Error) -> bool {
    use nix::libc;
    e.raw_os_error().is_some_and(|code| {
        [libc::EINVAL, libc::ENOSYS, libc::EOPNOTSUPP, libc::ENOTSUP].contains(&code)
    })
}

#[cfg(windows)]
fn makes_no_rename_no_replace(e: &std::io::Error) -> bool {
    windows_unsupported(e)
}

#[cfg(windows)]
fn windows_unsupported(e: &std::io::Error) -> bool {
    use windows::Win32::Foundation::{ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED};
    [ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED]
        .iter()
        .any(|code| e.raw_os_error() == Some(code.0 as i32))
}

#[cfg(unix)]
fn no_hard_links_error() -> std::io::Error {
    std::io::Error::from_raw_os_error(nix::libc::EPERM)
}

#[cfg(windows)]
fn no_hard_links_error() -> std::io::Error {
    std::io::Error::from_raw_os_error(windows::Win32::Foundation::ERROR_INVALID_FUNCTION.0 as i32)
}

#[cfg(unix)]
fn no_rename_no_replace_error() -> std::io::Error {
    std::io::Error::from_raw_os_error(nix::libc::EINVAL)
}

#[cfg(windows)]
fn no_rename_no_replace_error() -> std::io::Error {
    std::io::Error::from_raw_os_error(windows::Win32::Foundation::ERROR_NOT_SUPPORTED.0 as i32)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use nix::libc;
    let from = c_path(from)?;
    let to = c_path(to)?;
    // SAFETY: both paths are NUL-terminated and outlive the call.
    let renamed = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if renamed == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(target_vendor = "apple")]
fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use nix::libc;
    let from = c_path(from)?;
    let to = c_path(to)?;
    // SAFETY: both paths are NUL-terminated and outlive the call.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(all(
    unix,
    not(any(target_os = "linux", target_os = "android", target_vendor = "apple"))
))]
fn rename_no_replace(_from: &Path, _to: &Path) -> std::io::Result<()> {
    Err(std::io::Error::from_raw_os_error(nix::libc::ENOSYS))
}

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
fn c_path(path: &Path) -> std::io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))
}

/// `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING` fails with
/// `ERROR_ALREADY_EXISTS` on an occupied target. A rename needs delete access
/// to its source, which a scanner holding the just-closed temp without sharing
/// deletion denies for a moment, so that is retried as [`rename_over`] retries.
#[cfg(windows)]
fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS};
    let deadline = std::time::Instant::now() + CLAIM_WAIT;
    loop {
        // SAFETY: both strings are NUL-terminated and outlive the call.
        match unsafe { MoveFileExW(&HSTRING::from(from), &HSTRING::from(to), MOVE_FILE_FLAGS(0)) }
            .map_err(win32_io_error)
        {
            Err(e) if held_open(&e) && std::time::Instant::now() < deadline => {
                std::thread::sleep(CLAIM_POLL)
            }
            outcome => return outcome,
        }
    }
}

/// `windows::core::Error` carries an HRESULT; a Win32 code rides in its low
/// word under `FACILITY_WIN32`, and `std::io::Error` classifies the bare code.
#[cfg(windows)]
pub(crate) fn win32_io_error(e: windows::core::Error) -> std::io::Error {
    let hresult = e.code().0 as u32;
    if hresult & 0xFFFF_0000 == 0x8007_0000 {
        std::io::Error::from_raw_os_error((hresult & 0xFFFF) as i32)
    } else {
        std::io::Error::other(e)
    }
}

fn no_exclusive_publish(
    path: &Path,
    link: &std::io::Error,
    rename: &std::io::Error,
) -> anyhow::Error {
    let dir = parent_of(path);
    crate::refusal::refusal(
        crate::refusal::RefusalKind::FilesystemWithoutExclusivePublish,
        format!(
            "cannot publish {path} exclusively: {dir} is on {fs}, which makes neither a hard \
             link ({link}) nor a rename that refuses an occupied target ({rename}). rwv \
             records its operations and claims through one of the two. Anything this \
             operation wrote before this is taken back. Move what holds {dir} (a workspace, \
             or the project clone whose store it is) to a filesystem that makes hard links \
             (ext4, XFS, Btrfs, APFS, NTFS) or a no-replace rename, then rerun.",
            path = path.display(),
            dir = dir.display(),
            fs = filesystem_of(dir),
        ),
    )
}

/// The filesystem type of `dir` as the OS names it, for a refusal to print.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn filesystem_of(dir: &Path) -> String {
    use nix::libc;
    let Ok(c_dir) = c_path(dir) else {
        return "a filesystem the OS did not name".to_owned();
    };
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the path is NUL-terminated; `stat` is written in full on success.
    if unsafe { libc::statfs(c_dir.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return "a filesystem the OS did not name".to_owned();
    }
    // SAFETY: statfs returned 0.
    let magic = unsafe { stat.assume_init() }.f_type;
    filesystem_named(magic as u64 & 0xffff_ffff)
}

/// A Linux filesystem's name from its `statfs` magic, a 32-bit value: read
/// from a signed `f_type` it is masked rather than sign-extended.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn filesystem_named(magic: u64) -> String {
    let name = match magic {
        0x4d44 => "vfat (FAT)",
        0x2011_bab0 => "exfat",
        0x6573_5546 => "a FUSE mount",
        0x0102_1997 => "9p",
        0xfe53_4d42 => "SMB2",
        0xff53_4d42 => "CIFS",
        0x517b => "SMB",
        0x6969 => "NFS",
        0x7366_746e => "ntfs3",
        0x5346_544e => "ntfs",
        0x9123_683e => "btrfs",
        0x5846_5342 => "xfs",
        0xef53 => "ext4",
        0x0102_1994 => "tmpfs",
        _ => return format!("a filesystem of type 0x{magic:x}"),
    };
    name.to_owned()
}

#[cfg(target_vendor = "apple")]
fn filesystem_of(dir: &Path) -> String {
    use nix::libc;
    let Ok(c_dir) = c_path(dir) else {
        return "a filesystem the OS did not name".to_owned();
    };
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the path is NUL-terminated; `stat` is written in full on success.
    if unsafe { libc::statfs(c_dir.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return "a filesystem the OS did not name".to_owned();
    }
    // SAFETY: statfs returned 0, so `stat` is initialized.
    let stat = unsafe { stat.assume_init() };
    // SAFETY: f_fstypename is NUL-terminated and `stat` outlives the borrow.
    let name = unsafe { std::ffi::CStr::from_ptr(stat.f_fstypename.as_ptr()) };
    name.to_string_lossy().into_owned()
}

#[cfg(all(
    unix,
    not(any(target_os = "linux", target_os = "android", target_vendor = "apple"))
))]
fn filesystem_of(_dir: &Path) -> String {
    "a filesystem the OS did not name".to_owned()
}

#[cfg(windows)]
fn filesystem_of(dir: &Path) -> String {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};
    let mut root = [0u16; 261];
    let mut name = [0u16; 261];
    // SAFETY: every buffer outlives its call, and each length is its slice's.
    let named = unsafe {
        GetVolumePathNameW(&HSTRING::from(dir), &mut root).and_then(|()| {
            GetVolumeInformationW(
                windows::core::PCWSTR(root.as_ptr()),
                None,
                None,
                None,
                None,
                Some(&mut name),
            )
        })
    };
    match named {
        Ok(()) => {
            let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            String::from_utf16_lossy(&name[..end])
        }
        Err(_) => "a filesystem the OS did not name".to_owned(),
    }
}

/// Whether a publish failed because its staged temp was gone: removed by a
/// [`sweep_abandoned_temps`] that met it before its writer held it.
fn vanished(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound
}

/// How long a publish keeps staging again a temp a sweep removed. The first
/// restage is always made, however long the staging that preceded it took;
/// giving up is an error of its own kind, so a caller reads `NotFound` from a
/// publish only as "the directory is gone".
struct Restage {
    deadline: Option<std::time::Instant>,
}

impl Restage {
    fn new() -> Self {
        Self { deadline: None }
    }

    fn again(&mut self, path: &Path) -> std::io::Result<()> {
        crate::test_pause::point("durable-file-restage");
        let now = std::time::Instant::now();
        match self.deadline {
            None => {
                self.deadline = Some(now + CLAIM_WAIT);
                Ok(())
            }
            Some(deadline) if now < deadline => Ok(()),
            Some(_) => Err(std::io::Error::other(format!(
                "could not publish {}: another process removed the copy staged beside it each \
                 time it was staged, for {}s, as the temp sweep of a host that does not see \
                 this host's file locks does. Nothing was published there; rerunning is safe.",
                path.display(),
                CLAIM_WAIT.as_secs()
            ))),
        }
    }
}

/// Remove a lock file rwv created at `path` with [`create_new`]; one already
/// gone is no error.
pub(crate) fn remove_named(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn parent_of(path: &Path) -> &Path {
    path.parent().unwrap_or_else(|| Path::new("."))
}

/// A temp written and fsynced beside the path it will be published at, held
/// by its writer so no sweep takes it for abandoned.
struct Staged {
    path: PathBuf,
    held: Option<crate::liveness::LockedFile>,
}

impl Staged {
    /// Let go of what marks the temp as held where holding it would stop the
    /// publish, and return its path. A unix lock is advisory and is kept until
    /// this value drops, after the publish; a Windows handle that does not
    /// share deletion would refuse the publish itself.
    fn ready_to_publish(&mut self) -> &Path {
        crate::test_pause::point("durable-file-staged");
        self.let_go_where_held_would_refuse()
    }

    fn let_go_where_held_would_refuse(&mut self) -> &Path {
        if cfg!(not(unix)) {
            self.held = None;
        }
        &self.path
    }
}

/// Drawn once per process, so no later process that reuses this pid spells
/// one of this process's temp names.
fn process_key() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    static KEY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *KEY.get_or_init(|| {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u32(std::process::id());
        hasher.finish()
    })
}

const TEMP_MARK: &str = ".tmp.";

fn temp_name(file_name: &str, serial: u64) -> String {
    format!(
        "{file_name}{TEMP_MARK}{pid}.{key:016x}.{serial}",
        pid = std::process::id(),
        key = process_key()
    )
}

/// Whether `name` spells a temp [`staged_temp`] makes for a file whose name
/// begins with `published`.
pub(crate) fn is_temp_of(name: &str, published: &str) -> bool {
    let Some((base, tail)) = name.rsplit_once(TEMP_MARK) else {
        return false;
    };
    let parts: Vec<&str> = tail.split('.').collect();
    base.starts_with(published)
        && matches!(parts.as_slice(), [pid, key, serial]
            if pid.parse::<u32>().is_ok()
                && key.len() == 16
                && u64::from_str_radix(key, 16).is_ok()
                && serial.parse::<u64>().is_ok())
}

/// Write `bytes` into a sibling temp of `path`, given `permissions` while it is
/// still empty, fsync it, and hold it. On failure nothing is left behind and `path` has not been touched.
fn staged_temp(
    path: &Path,
    bytes: &[u8],
    lock: fn(&crate::liveness::LockedFile) -> std::io::Result<()>,
    flush: Flush<'_>,
    permissions: Option<std::fs::Permissions>,
) -> std::io::Result<Staged> {
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "durable-file".to_owned());
    let serial = TMP_SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp_path = parent_of(path).join(temp_name(&file_name, serial));
    #[cfg(test)]
    STAGED.with(|n| n.set(n.get() + 1));
    let deadline = std::time::Instant::now() + CLAIM_WAIT;
    loop {
        match open_held(&tmp_path, lock) {
            Err(e) if held_open(&e) && std::time::Instant::now() < deadline => {
                std::thread::sleep(CLAIM_POLL)
            }
            Err(e) => return Err(e),
            Ok(created) => break stage_into(created, &tmp_path, bytes, flush, permissions),
        }
    }
}

fn stage_into(
    mut f: crate::liveness::LockedFile,
    tmp_path: &Path,
    bytes: &[u8],
    flush: Flush<'_>,
    permissions: Option<std::fs::Permissions>,
) -> std::io::Result<Staged> {
    let permitted = permissions.map_or(Ok(()), |given| f.file().set_permissions(given));
    let written = permitted.and_then(|()| f.file_mut().write_all(bytes));
    match written.and_then(|()| match flush {
        Flush::Nothing => Ok(()),
        Flush::EverythingAfter(needs) => {
            let mut all = needs.clone();
            all.insert(tmp_path.to_path_buf());
            flush_all(&all)
        }
        Flush::Everything | Flush::Contents => sync_file(f.file()),
    }) {
        Ok(()) => Ok(Staged {
            path: tmp_path.to_path_buf(),
            held: Some(f),
        }),
        Err(e) => {
            // Do not leave the temp behind for a later reader to trip over.
            let _ = std::fs::remove_file(tmp_path);
            Err(e)
        }
    }
}

/// The lock only tells a sweep this temp is not garbage. Whether it is taken
/// changes nothing else: a filesystem that refuses it (NFS `ENOLCK`, macOS
/// `ENOTSUP`) or a sweep that took it first leaves the temp sweepable, and a
/// temp swept from under its writer is staged again.
#[cfg(unix)]
fn open_held(
    tmp: &Path,
    lock: fn(&crate::liveness::LockedFile) -> std::io::Result<()>,
) -> std::io::Result<crate::liveness::LockedFile> {
    let f = crate::liveness::LockedFile::new(
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(tmp)?,
    );
    crate::test_pause::point("durable-file-created");
    let _ = lock(&f);
    Ok(f)
}

/// A Windows lock is mandatory, so it would stop a reader of the published
/// file: the temp is held by a handle that shares no deletion instead.
#[cfg(windows)]
fn open_held(
    tmp: &Path,
    _lock: fn(&crate::liveness::LockedFile) -> std::io::Result<()>,
) -> std::io::Result<crate::liveness::LockedFile> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    let f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(tmp)?;
    crate::test_pause::point("durable-file-created");
    Ok(crate::liveness::LockedFile::new(f))
}

/// Remove each temp beside `path` for a file whose name begins with its own
/// that no writer holds: one a writer killed mid-publish left.
fn sweep_abandoned_temps(path: &Path) {
    let Some(published) = path.file_name().map(|s| s.to_string_lossy().into_owned()) else {
        return;
    };
    sweep_temps_of(parent_of(path), &published);
}

/// Remove what killed publishes staged in `dir` for any file whose name begins
/// with `published`.
pub(crate) fn sweep_temps_of(dir: &Path, published: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if is_temp_of(&entry.file_name().to_string_lossy(), published) {
            remove_if_abandoned(&entry.path());
        }
    }
}

#[cfg(unix)]
fn remove_if_abandoned(tmp: &Path) {
    crate::liveness::with_abandoned(tmp, || {
        let _ = std::fs::remove_file(tmp);
    });
}

#[cfg(windows)]
fn remove_if_abandoned(tmp: &Path) {
    drop(held_to_remove(tmp));
}

/// Open `tmp` so that closing the handle removes it. The open fails with a
/// sharing violation while the writer holds the temp, which shares no
/// deletion.
///
/// The handle shares no deletion either, and must not. Windows deletes a file
/// through a handle to it, never by name, and a handle follows its file
/// through a rename: a rename made between the open and the delete would have
/// the sweep delete the published file. A rename opens its source for delete
/// access, which Windows refuses with a sharing violation while this handle is
/// open, and this open is refused the same way once a rename has its source
/// open, so the writer waits out the sweep and then finds its temp gone. A hard
/// link is not held off and need not be: closing the handle removes only the
/// name it was opened by.
#[cfg(windows)]
fn held_to_remove(tmp: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem as win;
    std::fs::OpenOptions::new()
        .access_mode(win::DELETE.0)
        .share_mode((win::FILE_SHARE_READ | win::FILE_SHARE_WRITE).0)
        .custom_flags((win::FILE_FLAG_DELETE_ON_CLOSE | win::FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(tmp)
}

#[cfg(test)]
thread_local! {
    /// How many times this thread asked for something to be on the disk, whether
    /// or not a test build turned that off.
    pub(crate) static SYNCS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// How many temps this thread wrote.
    static STAGED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(all(test, unix))]
pub(crate) type SeesFlushes = std::rc::Rc<dyn Fn(&[u64])>;

#[cfg(all(test, unix))]
thread_local! {
    /// Told, before it's done, the inodes of what this thread has on the disk.
    pub(crate) static SEES_FLUSHES: std::cell::RefCell<Option<SeesFlushes>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, unix))]
fn told(inodes: &[u64]) {
    let sees = SEES_FLUSHES.with(|sees| sees.borrow().clone());
    if let Some(sees) = sees {
        sees(inodes);
    }
}

/// fsync `file`, unless a test build has turned rwv's fsyncs off.
pub(crate) fn sync_file(file: &std::fs::File) -> std::io::Result<()> {
    #[cfg(test)]
    SYNCS.with(|n| n.set(n.get() + 1));
    #[cfg(all(test, unix))]
    told(&[std::os::unix::fs::MetadataExt::ino(&file.metadata()?)]);
    if crate::test_pause::fsync_skipped() {
        return Ok(());
    }
    file.sync_all()
}

/// Have all of `paths` on the disk, files with their texts and folders with the
/// names in them, by asking the drive once. A link is a name in its folder. What
/// is gone, and what this user may not open, is passed by.
pub(crate) fn flush_all(paths: &BTreeSet<PathBuf>) -> std::io::Result<()> {
    #[cfg(test)]
    SYNCS.with(|n| n.set(n.get() + 1));
    #[cfg(all(test, unix))]
    {
        let inode = |at: &PathBuf| {
            let meta = at.symlink_metadata().ok()?;
            Some(std::os::unix::fs::MetadataExt::ino(&meta))
        };
        told(&paths.iter().filter_map(inode).collect::<Vec<_>>());
    }
    if crate::test_pause::fsync_skipped() {
        return Ok(());
    }
    flush_each(paths)
}

/// Whether the file at `at` has no text, as a power cut leaves one that had its name
/// before that was on the disk.
pub(crate) fn is_emptied(at: &Path) -> bool {
    at.symlink_metadata()
        .is_ok_and(|meta| meta.is_file() && meta.len() == 0)
}

fn unless_out_of_reach<T>(opened: std::io::Result<T>) -> std::io::Result<Option<T>> {
    use std::io::ErrorKind::{NotADirectory, NotFound, PermissionDenied};
    match opened {
        Err(e) if [NotFound, NotADirectory, PermissionDenied].contains(&e.kind()) => Ok(None),
        opened => opened.map(Some),
    }
}

/// One file by itself costs less than its whole file system, and two cost more.
/// Whoever else writes there is waited for too.
#[cfg(target_os = "linux")]
fn flush_each(paths: &BTreeSet<PathBuf>) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let mut devices = BTreeMap::new();
    for path in paths {
        let Some(meta) = unless_out_of_reach(path.symlink_metadata())? else {
            continue;
        };
        if !(meta.is_file() || meta.is_dir()) || matches!(devices.get(&meta.dev()), Some((_, true)))
        {
            continue;
        }
        if let Some(file) = unless_out_of_reach(std::fs::File::open(path))? {
            let more = devices.contains_key(&meta.dev());
            devices.insert(meta.dev(), (file, more));
        }
    }
    devices
        .into_values()
        .try_for_each(|(file, more)| match more {
            true => Ok(nix::unistd::syncfs(&file)?),
            false => file.sync_all(),
        })
}

/// Apple's fsync hands a file to the drive, and its `F_FULLFSYNC`, which
/// `sync_all` is there, has the drive write all that it was handed before.
#[cfg(all(unix, not(target_os = "linux")))]
fn flush_each(paths: &BTreeSet<PathBuf>) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let mut devices = BTreeMap::new();
    for path in paths {
        let Some(meta) = unless_out_of_reach(path.symlink_metadata())? else {
            continue;
        };
        if !(meta.is_file() || meta.is_dir()) {
            continue;
        }
        if let Some(file) = unless_out_of_reach(std::fs::File::open(path))? {
            nix::unistd::fsync(&file)?;
            devices.insert(meta.dev(), file);
        }
    }
    devices.into_values().try_for_each(|file| file.sync_all())
}

/// No folder can be flushed here. A read-only file opens for no writer, and one
/// that isn't open for writing can't be flushed.
#[cfg(windows)]
fn flush_each(paths: &BTreeSet<PathBuf>) -> std::io::Result<()> {
    let mut volumes = BTreeMap::new();
    for path in paths {
        let Some(meta) = unless_out_of_reach(path.symlink_metadata())? else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let open = || std::fs::OpenOptions::new().append(true).open(path);
        let file = match meta.permissions().readonly() {
            false => open(),
            true => {
                crate::settle::set_writable(path, &meta, true)?;
                let file = open();
                std::fs::set_permissions(path, meta.permissions())?;
                file
            }
        };
        let Some(file) = unless_out_of_reach(file)? else {
            continue;
        };
        if !written_through(&file) {
            file.sync_all()?;
        }
        let volume = crate::liveness::identity(&file)?.map(|(volume, _)| volume);
        volumes.insert(volume, file);
    }
    volumes.into_values().try_for_each(|file| file.sync_all())
}

/// Hand `file` to the drive without waiting for that to write it.
#[cfg(windows)]
fn written_through(file: &std::fs::File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows::Wdk::Storage::FileSystem::NtFlushBuffersFileEx;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::IO::IO_STATUS_BLOCK;
    const FLUSH_FLAGS_NO_SYNC: u32 = 0x2;
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: the handle is open as long as `file` is, there are no parameters,
    // and `status` outlives the call, which waits as the handle isn't overlapped.
    let answer = unsafe {
        let handle = HANDLE(file.as_raw_handle());
        NtFlushBuffersFileEx(
            handle,
            FLUSH_FLAGS_NO_SYNC,
            std::ptr::null(),
            0,
            &mut status,
        )
    };
    answer.is_ok()
}

/// fsync the directory so the **publish** is durable, not just the bytes it
/// exposed. Without this a crash can resurrect the pre-publish directory
/// entry with the new file's contents already on disk.
#[cfg(unix)]
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::File::open(dir).and_then(|d| sync_file(&d))
}

/// No portable directory-fsync exists off unix; `File::open` on a directory
/// is itself an error on Windows. The atomic publish still holds there.
#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_move_leaves_what_stands_however_the_filesystem_makes_it() {
        let no_rename = Publisher {
            rename_no_replace: |_, _| Err(no_rename_no_replace_error()),
            ..Publisher::native()
        };
        for publisher in [Publisher::native(), no_rename] {
            let dir = crate::tempdir().unwrap();
            let [from, to] = ["from", "to"].map(|name| dir.path().join(name));
            std::fs::write(&from, "comes").unwrap();
            std::fs::write(&to, "stands").unwrap();
            let occupied = move_with(publisher, &from, &to);
            assert!(matches!(occupied, Err(CreateNewError::AlreadyExists)));
            assert_eq!(std::fs::read(&to).unwrap(), b"stands");
            assert_eq!(std::fs::read(&from).unwrap(), b"comes");
            std::fs::remove_file(&to).unwrap();
            assert!(move_with(publisher, &from, &to).is_ok());
            assert_eq!(std::fs::read(&to).unwrap(), b"comes");
            assert!(!from.exists());
        }
        let neither = Publisher {
            link: |_, _| Err(no_hard_links_error()),
            ..no_rename
        };
        let dir = crate::tempdir().unwrap();
        let [from, to] = ["from", "to"].map(|name| dir.path().join(name));
        std::fs::write(&from, "comes").unwrap();
        let refused = move_with(neither, &from, &to);
        assert!(matches!(
            refused,
            Err(CreateNewError::NoExclusivePublish(_))
        ));
        assert!(from.exists() && !to.exists());
    }

    fn create_new_with(
        publisher: Publisher,
        path: &Path,
        bytes: &[u8],
    ) -> Result<(), CreateNewError> {
        create_new_forcing(publisher, path, bytes, Flush::Everything)
    }

    fn syncs_during(publish: impl FnOnce()) -> u32 {
        let before = SYNCS.with(|n| n.get());
        publish();
        SYNCS.with(|n| n.get()) - before
    }

    #[test]
    fn a_replace_forces_the_bytes_and_then_the_name() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join("state");
        let syncs_of_the_name = u32::from(cfg!(unix));
        assert_eq!(
            syncs_during(|| replace(&path, b"one").unwrap()),
            1 + syncs_of_the_name
        );
    }

    #[test]
    fn a_refinement_forces_the_bytes_alone() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join("state");
        replace(&path, b"one").unwrap();
        assert_eq!(syncs_during(|| replace_refining(&path, b"two").unwrap()), 1);
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
    }

    #[test]
    fn the_publish_probe_forces_nothing() {
        let dir = crate::tempdir().unwrap();
        assert_eq!(
            syncs_during(|| refuse_without_exclusive_publish(dir.path()).unwrap()),
            0
        );
    }

    #[test]
    fn a_removal_that_leaves_the_name_standing_is_tried_again_until_it_takes() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join("claim");
        std::fs::write(&path, b"pid 1 host h\n").unwrap();
        let tries = std::cell::Cell::new(0);
        remove_abandoned_claim(&path, b"pid 1 host h\n", || {
            tries.set(tries.get() + 1);
            if tries.get() < 4 {
                return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
            }
            std::fs::remove_file(&path)
        })
        .unwrap();
        assert_eq!(tries.get(), 4);
        assert!(!path.exists());
    }

    #[test]
    fn a_name_that_stands_through_the_budget_is_refused_by_name_never_spun_on() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join("claim");
        std::fs::write(&path, b"pid 1 host h\n").unwrap();
        let started = std::time::Instant::now();
        let refused = remove_abandoned_claim(&path, b"pid 1 host h\n", || Ok(())).unwrap_err();
        assert!(started.elapsed() >= CLAIM_WAIT);
        assert!(
            started.elapsed() < CLAIM_WAIT * 3,
            "{:?}",
            started.elapsed()
        );
        assert_eq!(
            crate::refusal::kind_of(&refused),
            Some(crate::refusal::RefusalKind::ClaimLeftStanding)
        );
        let said = format!("{refused:#}");
        assert!(said.contains(&path.display().to_string()), "{said}");
        assert!(said.contains("a rerun removes the claim again"), "{said}");
    }

    #[test]
    fn replace_overwrites_and_leaves_no_temp() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("f");
        replace(&path, b"one").unwrap();
        replace(&path, b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        assert_eq!(leftover_temps(tmp.path()), Vec::<String>::new());
    }

    #[test]
    fn create_new_refuses_an_occupied_path_and_leaves_it_intact() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("f");
        create_new(&path, b"first").unwrap();
        assert!(matches!(
            create_new(&path, b"second"),
            Err(CreateNewError::AlreadyExists)
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        assert_eq!(leftover_temps(tmp.path()), Vec::<String>::new());
    }

    #[test]
    fn concurrent_create_new_has_exactly_one_winner() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("f");
        let winners: usize = std::thread::scope(|s| {
            let handles: Vec<_> = (0..16)
                .map(|i| {
                    let path = path.clone();
                    s.spawn(move || create_new(&path, format!("{i}").as_bytes()).is_ok())
                })
                .collect();
            handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .filter(|won| *won)
                .count()
        });
        assert_eq!(winners, 1);
        assert_eq!(leftover_temps(tmp.path()), Vec::<String>::new());
    }

    fn without_hard_links() -> Publisher {
        Publisher {
            link: |_, _| Err(no_hard_links_error()),
            ..Publisher::native()
        }
    }

    #[test]
    fn where_no_hard_link_is_made_the_rename_publishes_exclusively() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("f");
        create_new_with(without_hard_links(), &path, b"first").unwrap();
        assert!(matches!(
            create_new_with(without_hard_links(), &path, b"second"),
            Err(CreateNewError::AlreadyExists)
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        assert_eq!(leftover_temps(tmp.path()), Vec::<String>::new());
    }

    #[test]
    fn concurrent_create_new_without_hard_links_has_exactly_one_winner() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("f");
        let winners: usize = std::thread::scope(|s| {
            let handles: Vec<_> = (0..16)
                .map(|i| {
                    let path = path.clone();
                    s.spawn(move || {
                        match create_new_with(
                            without_hard_links(),
                            &path,
                            format!("{i}").as_bytes(),
                        ) {
                            Ok(()) => true,
                            Err(CreateNewError::AlreadyExists) => false,
                            Err(e) => panic!("a loser must find the path occupied: {e:?}"),
                        }
                    })
                })
                .collect();
            handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .filter(|won| *won)
                .count()
        });
        assert_eq!(winners, 1);
        assert_eq!(leftover_temps(tmp.path()), Vec::<String>::new());
    }

    #[test]
    #[cfg(windows)]
    fn a_temp_a_sweep_holds_to_remove_cannot_be_renamed_to_the_published_name() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join("f");
        let tmp = dir.path().join(temp_name("f", u64::MAX));
        std::fs::write(&tmp, b"staged").unwrap();

        let sweep = held_to_remove(&tmp).unwrap();
        let renamed = std::fs::rename(&tmp, &path);
        drop(sweep);

        assert!(
            renamed.as_ref().is_err_and(held_open),
            "the sweep's handle followed the temp to its published name: renamed {renamed:?}, \
             and the published file {}",
            if path.exists() {
                "outlived the sweep"
            } else {
                "was deleted by it"
            }
        );
        assert!(!tmp.exists());
        assert!(!path.exists());
    }

    #[test]
    #[cfg(unix)]
    fn a_link_refused_for_permission_is_reported_and_never_renamed() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("f");
        let denied = Publisher {
            link: |_, _| Err(std::io::Error::from_raw_os_error(nix::libc::EACCES)),
            rename_no_replace: |_, _| panic!("a denied permission must not reach the rename"),
            ..Publisher::native()
        };
        match create_new_with(denied, &path, b"x") {
            Err(CreateNewError::Io(e)) => {
                assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied)
            }
            other => panic!("expected the permission error itself, got {other:?}"),
        }
        assert!(!path.exists());
        assert_eq!(leftover_temps(tmp.path()), Vec::<String>::new());
    }

    #[test]
    fn a_filesystem_with_links_never_reaches_the_rename() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("f");
        let linking = Publisher {
            rename_no_replace: |_, _| panic!("a filesystem that links must publish by link"),
            ..Publisher::native()
        };
        create_new_with(linking, &path, b"x").unwrap();
        assert!(matches!(
            create_new_with(linking, &path, b"y"),
            Err(CreateNewError::AlreadyExists)
        ));
    }

    #[test]
    fn where_neither_mode_is_made_the_publish_is_refused_naming_the_filesystem() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("f");
        let neither = Publisher {
            link: |_, _| Err(no_hard_links_error()),
            rename_no_replace: |_, _| Err(no_rename_no_replace_error()),
            ..Publisher::native()
        };
        let Err(CreateNewError::NoExclusivePublish(e)) = create_new_with(neither, &path, b"x")
        else {
            panic!("expected the named refusal");
        };
        assert_eq!(
            crate::refusal::kind_of(&e),
            Some(crate::refusal::RefusalKind::FilesystemWithoutExclusivePublish)
        );
        let text = format!("{e:#}");
        assert!(text.contains(&filesystem_of(tmp.path())), "{text}");
        assert!(text.contains("hard links"), "{text}");
        assert!(!path.exists());
        assert_eq!(leftover_temps(tmp.path()), Vec::<String>::new());
    }

    /// A claim let go while a child another thread started sits between its
    /// fork and its exec, holding a copy of the claim's description, is free
    /// once the release returns: the next claimant never finds it held.
    #[cfg(unix)]
    #[test]
    fn a_claim_let_go_while_a_child_is_between_fork_and_exec_is_free() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("claim");
        let held = claim(&path).unwrap();
        let probe = crate::liveness::LockedFile::new(
            std::fs::OpenOptions::new().write(true).open(&path).unwrap(),
        );
        let after_the_release = crate::liveness::beside_a_child_between_fork_and_exec(move || {
            drop(held);
            crate::liveness::try_hold(&probe, &path)
        });
        assert!(
            matches!(after_the_release, crate::liveness::Hold::Taken),
            "the claim read held after it was let go"
        );
    }

    /// Each way a writer's lock on its temp can fail: taken first by a sweep,
    /// NFS's failed lock protocol, macOS's and Linux's "not supported", an
    /// interrupted call. None of them may fail or stall a publish.
    #[cfg(unix)]
    const LOCK_FAILURES: [fn(&crate::liveness::LockedFile) -> std::io::Result<()>; 5] = [
        |_| Err(std::io::Error::from_raw_os_error(nix::libc::EWOULDBLOCK)),
        |_| Err(std::io::Error::from_raw_os_error(nix::libc::ENOLCK)),
        |_| Err(std::io::Error::from_raw_os_error(nix::libc::ENOTSUP)),
        |_| Err(std::io::Error::from_raw_os_error(nix::libc::EOPNOTSUPP)),
        |_| Err(std::io::Error::from_raw_os_error(nix::libc::EINTR)),
    ];

    #[test]
    #[cfg(unix)]
    fn a_lock_that_fails_never_fails_a_publish_in_either_mode() {
        for (i, lock) in LOCK_FAILURES.into_iter().enumerate() {
            let tmp = crate::tempdir().unwrap();
            for (mode, publisher) in [
                ("link", Publisher::native()),
                ("rename", without_hard_links()),
            ] {
                let publisher = Publisher { lock, ..publisher };
                let path = tmp.path().join(format!("created-{mode}"));
                create_new_with(publisher, &path, b"x")
                    .unwrap_or_else(|e| panic!("lock failure {i}, {mode}: {e:?}"));
                assert_eq!(std::fs::read(&path).unwrap(), b"x");
                let path = tmp.path().join(format!("replaced-{mode}"));
                replace_with(publisher, &path, b"one", Flush::Everything, None).unwrap();
                replace_with(publisher, &path, b"two", Flush::Everything, None)
                    .unwrap_or_else(|e| panic!("lock failure {i}, {mode}: {e:#}"));
                assert_eq!(std::fs::read(&path).unwrap(), b"two");
            }
            assert_eq!(leftover_temps(tmp.path()), Vec::<String>::new());
        }
    }

    #[test]
    fn the_first_restage_is_always_made_and_giving_up_is_never_read_as_a_missing_directory() {
        let path = Path::new("f");
        let mut restage = Restage {
            deadline: Some(std::time::Instant::now()),
        };
        let gave_up = restage.again(path).unwrap_err();
        assert_ne!(gave_up.kind(), std::io::ErrorKind::NotFound);
        assert!(
            gave_up.to_string().contains("rerunning is safe"),
            "{gave_up}"
        );

        let mut restage = Restage::new();
        std::thread::sleep(std::time::Duration::from_millis(1));
        restage
            .again(path)
            .expect("a first vanish is staged again however long staging took");
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn the_filesystems_most_likely_to_refuse_are_named() {
        assert_eq!(filesystem_named(0x4d44), "vfat (FAT)");
        assert_eq!(filesystem_named(0x2011_bab0), "exfat");
        assert_eq!(filesystem_named(0x0102_1997), "9p");
        assert_eq!(filesystem_named(0x7366_746e), "ntfs3");
        assert_eq!(
            filesystem_named(0xffff_ffff_fe53_4d42_u64 & 0xffff_ffff),
            "SMB2"
        );
        assert_eq!(filesystem_named(0x1234), "a filesystem of type 0x1234");
    }

    /// Every code each list selects on, and codes it must not: a missing
    /// source, another filesystem, a read-only one, a denied permission.
    #[test]
    #[cfg(unix)]
    fn the_mode_selectors_are_exactly_the_no_such_operation_codes() {
        use nix::libc;
        let code = std::io::Error::from_raw_os_error;
        for selects in [libc::EPERM, libc::EOPNOTSUPP, libc::ENOTSUP, libc::ENOSYS] {
            assert!(makes_no_hard_links(&code(selects)), "{selects}");
        }
        for selects in [libc::EINVAL, libc::ENOSYS, libc::EOPNOTSUPP, libc::ENOTSUP] {
            assert!(makes_no_rename_no_replace(&code(selects)), "{selects}");
        }
        for not in [
            libc::ENOENT,
            libc::EXDEV,
            libc::EROFS,
            libc::EACCES,
            libc::EEXIST,
        ] {
            assert!(!makes_no_hard_links(&code(not)), "{not}");
            assert!(!makes_no_rename_no_replace(&code(not)), "{not}");
        }
    }

    #[test]
    fn a_replace_sweeps_an_abandoned_temp_of_its_name() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("f");
        let abandoned = tmp.path().join(temp_name("f", 99));
        std::fs::write(&abandoned, b"half").unwrap();
        replace(&path, b"x").unwrap();
        assert!(!abandoned.exists());
    }

    #[test]
    fn only_a_name_carrying_the_process_key_reads_as_a_temp() {
        assert!(is_temp_of(&temp_name("f", 3), "f"));
        assert!(!is_temp_of("f.tmp.123.3", "f"));
        assert!(!is_temp_of("f.tmp.123.abc.3", "f"));
    }

    #[test]
    fn a_temp_no_writer_holds_is_removed_by_the_next_publish_of_its_name() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("f.lock");
        let abandoned = tmp.path().join(temp_name("f.lock.takeover.7", 99));
        std::fs::write(&abandoned, b"half").unwrap();
        let unrelated = tmp.path().join(temp_name("g", 99));
        std::fs::write(&unrelated, b"other").unwrap();
        let foreign = tmp.path().join("f.lock.tmp.notes");
        std::fs::write(&foreign, b"a user's").unwrap();

        create_new(&path, b"x").unwrap();

        assert!(!abandoned.exists(), "an abandoned temp must be removed");
        assert!(
            unrelated.exists(),
            "a temp of another file is not this publish's"
        );
        assert!(
            foreign.exists(),
            "a name rwv does not make is never removed"
        );
    }

    #[test]
    fn a_temp_its_writer_still_holds_is_left() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("f");
        let staged = staged_temp(
            &path,
            b"in flight",
            Publisher::native().lock,
            Flush::Everything,
            None,
        )
        .unwrap();
        replace(&path, b"x").unwrap();
        assert!(staged.path.exists(), "a held temp must not be swept");
        drop(staged);
    }

    /// As long as the slowest held section seen on a Windows host with eight
    /// writers contending. Spelled out rather than derived from
    /// [`CLAIM_WAIT`], so the budget cannot shrink without this going red.
    const SLOW_HOST_SECTION: std::time::Duration = std::time::Duration::from_millis(550);

    const QUEUED: u32 = 8;

    /// The last of eight queued holders waits out the seven sections ahead of
    /// it, so the budget has to cover the queue, not one holder.
    #[test]
    fn the_budget_covers_a_queue_of_slow_sections() {
        assert!(CLAIM_WAIT > SLOW_HOST_SECTION * (QUEUED - 1));
    }

    #[test]
    fn every_holder_in_a_queue_gets_its_turn() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("f.lock");
        let refused: Vec<String> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..QUEUED)
                .map(|_| {
                    s.spawn(|| {
                        let held = claim(&path)?;
                        held.release().map_err(ClaimError::Io)
                    })
                })
                .collect();
            handles
                .into_iter()
                .filter_map(|h| h.join().unwrap().err())
                .map(|e| format!("{e:?}"))
                .collect()
        });
        assert_eq!(
            refused,
            Vec::<String>::new(),
            "a holder queued behind others must wait its turn, not refuse"
        );
        assert!(!path.exists());
    }

    /// Whether a test build turned flushes off or not.
    #[test]
    fn whatever_stands_at_a_path_is_flushed_or_passed_by_and_keeps_its_mode() {
        let tmp = crate::tempdir().unwrap();
        let at = |name: &str| tmp.path().join(name);
        for name in ["one", "read-only", "folder/two"] {
            std::fs::create_dir_all(at(name).parent().unwrap()).unwrap();
            std::fs::write(at(name), name).unwrap();
        }
        let meta = at("read-only").metadata().unwrap();
        crate::settle::set_writable(&at("read-only"), &meta, false).unwrap();
        let all = [
            "one",
            "read-only",
            "folder",
            "folder/two",
            "gone",
            "one/below",
        ];
        flush_each(&all.iter().map(|name| at(name)).collect()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::os::unix::fs::symlink("nowhere", at("link")).unwrap();
            std::fs::write(at("closed"), "").unwrap();
            let closed = std::fs::Permissions::from_mode(0o000);
            std::fs::set_permissions(at("closed"), closed).unwrap();
            flush_each(&["link", "closed"].map(at).into()).unwrap();
        }
        flush_each(&BTreeSet::from([at("one")])).unwrap();
        flush_each(&BTreeSet::new()).unwrap();
        assert!(at("read-only").metadata().unwrap().permissions().readonly());
        assert_eq!(std::fs::read(at("read-only")).unwrap(), b"read-only");
    }

    #[test]
    fn a_claim_forces_nothing_to_disk() {
        let tmp = crate::tempdir().unwrap();
        let taken = || claim(&tmp.path().join("claim")).unwrap().release().unwrap();
        assert_eq!(syncs_during(taken), 0);
    }

    /// A claim that stands is looked at, not tried for: a waiter stages a file only
    /// for the claim it finally takes.
    #[test]
    fn a_waiter_writes_nothing_while_a_claim_stands() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("claim");
        let held = claim(&path).unwrap();
        let (taken, staged) = std::thread::scope(|s| {
            let waiter = s.spawn(|| {
                let taken = claim(&path).unwrap();
                (taken, STAGED.with(|n| n.get()))
            });
            std::thread::sleep(std::time::Duration::from_millis(200));
            held.release().unwrap();
            waiter.join().unwrap()
        });
        assert_eq!(staged, 1, "a waiter wrote while a claim stood");
        assert_eq!(leftover_temps(tmp.path()), Vec::<String>::new());
        taken.release().unwrap();
    }

    /// A holder that stalls past the wait while it holds its claim's lock is
    /// waited on until it lets go: whether it runs is read from the lock, not
    /// from how long it has held the claim.
    #[test]
    fn a_holder_stalled_past_the_wait_is_waited_on_while_it_holds_its_lock() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("claim");
        let held = claim(&path).unwrap();
        let wait = std::time::Duration::from_millis(200);
        let started = std::time::Instant::now();
        let holder = std::thread::spawn(move || {
            std::thread::sleep(wait * 3);
            held.release().unwrap();
        });
        let taken = claim_within(&path, wait);
        holder.join().unwrap();
        assert!(taken.is_ok(), "{:?}", taken.err());
        assert!(
            started.elapsed() >= wait * 3,
            "the claim was taken before its holder let go"
        );
        taken.unwrap().release().unwrap();
    }

    /// A delete that fails only until another process lets go of the file is
    /// retried rather than reported, and leaves no claim behind.
    #[test]
    #[cfg(unix)]
    fn a_release_that_fails_for_a_moment_is_retried() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("f.lock");
        let held = claim(&path).unwrap();
        let writable = std::fs::metadata(tmp.path()).unwrap().permissions();
        std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o555)).unwrap();

        let released = std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(200));
                std::fs::set_permissions(tmp.path(), writable.clone()).unwrap();
            });
            held.release()
        });
        std::fs::set_permissions(tmp.path(), writable).unwrap();

        released.expect("a removal that fails only for a moment must be retried");
        assert!(!path.exists(), "the retried release must remove the claim");
    }

    /// Holds `f` open under `share_mode` while replacing it, and lets go
    /// `HOLD` after the staged temp appears, so the first attempt meets the
    /// open handle unless staging outlasts it.
    #[cfg(windows)]
    fn replace_while_held_open(share_mode: u32) {
        use std::os::windows::fs::OpenOptionsExt;
        const HOLD: std::time::Duration = std::time::Duration::from_millis(300);

        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("f");
        replace(&path, b"one").unwrap();
        let holder = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(share_mode)
            .open(&path)
            .unwrap();

        let replaced = std::thread::scope(|s| {
            s.spawn(|| {
                let deadline = std::time::Instant::now() + CLAIM_WAIT;
                while leftover_temps(tmp.path()).is_empty() && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(CLAIM_POLL);
                }
                std::thread::sleep(HOLD);
                drop(holder);
            });
            replace(&path, b"two")
        });

        replaced
            .unwrap_or_else(|e| panic!("the replace failed while the holder had it open: {e:#}"));
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        assert_eq!(leftover_temps(tmp.path()), Vec::<String>::new());
    }

    #[cfg(windows)]
    const FILE_SHARE_READ: u32 = 0x1;
    #[cfg(windows)]
    const FILE_SHARE_WRITE: u32 = 0x2;
    #[cfg(windows)]
    const FILE_SHARE_DELETE: u32 = 0x4;

    /// Shares deletion, as rwv's own readers do. Windows refuses the
    /// replacement where the filesystem lacks POSIX rename semantics, and Wine
    /// refuses it everywhere.
    #[test]
    #[cfg(windows)]
    fn a_replace_waits_out_a_reader_holding_the_target_open() {
        replace_while_held_open(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
    }

    /// Does not share deletion, as a scanner may not. Every Windows
    /// filesystem refuses the replacement.
    #[test]
    #[cfg(windows)]
    fn a_replace_waits_out_a_holder_that_does_not_share_deletion() {
        replace_while_held_open(FILE_SHARE_READ);
    }

    fn leftover_temps(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp."))
            .collect();
        names.sort();
        names
    }

    /// An operator deletes a live claim, as the held-claim refusal says to
    /// when no rwv runs, and a peer takes the claim again. The first holder's
    /// release must leave the peer's claim, or two writers interleave.
    ///
    /// Where deleting an open file leaves its name until the last handle
    /// closes, the deleted claim still stands while its holder runs, and the
    /// peer waits until it lets go.
    #[test]
    fn a_release_leaves_a_claim_a_peer_took_after_this_one_was_deleted() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("claim");
        let first = claim(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        if path.exists() {
            let (let_go, released) = std::sync::mpsc::channel();
            let holder = std::thread::spawn(move || {
                released.recv().unwrap();
                first.release().unwrap();
            });
            let peer = std::thread::spawn({
                let path = path.clone();
                move || claim(&path)
            });
            let_go.send(()).unwrap();
            holder.join().unwrap();
            peer.join().unwrap().unwrap().release().unwrap();
            assert!(!path.exists(), "a release removes its claim");
            return;
        }
        let peer = claim(&path).unwrap();

        first.release().unwrap();
        assert!(
            path.exists(),
            "the peer's claim was removed by the first holder's release"
        );

        peer.release().unwrap();
        assert!(!path.exists(), "the peer's own release removes its claim");
    }
}

#[cfg(test)]
pub(crate) mod waiting {
    static NOTED: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

    pub(crate) fn note(path: &std::path::Path) {
        NOTED.lock().unwrap().push(path.to_path_buf());
    }

    pub(crate) fn until_waiting_on(path: &std::path::Path) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !NOTED.lock().unwrap().iter().any(|noted| noted == path) {
            assert!(
                std::time::Instant::now() < deadline,
                "nothing waited on the claim at {}",
                path.display()
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

#[cfg(not(test))]
mod waiting {
    pub(super) fn note(_: &std::path::Path) {}
}
