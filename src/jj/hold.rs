//! The locks a write to a store holds, in the order it takes them: rwv's own,
//! then the one a `jj` command holds while it takes in or writes git's state,
//! then git's on each checkout the write moves.
//!
//! A filter or merge driver runs while they are held, and an rwv it starts would
//! wait for the one that waits for it: each such program is told of the stores
//! held in its environment, and that rwv refuses instead.
//!
//! rwv's lock file names every lock file rwv makes, so that after a kill those
//! are removed and nobody else's.

use super::engine::home_unless_bare;
use super::{failed, OrFailed};
use crate::liveness::{self, LockedFile};
use crate::state_file::{StateFile, StatePath};
use crate::vcs::VcsError;
use jj_lib::lock::FileLock;
use std::cell::RefCell;
use std::fs::File;
use std::io::{Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

/// Set for a program run while this rwv holds a store: `<pid> <store>`, a line
/// for each.
const HELD_BY_CALLER: &str = "RWV_STORE_HELD";
const TAKE: &str = "lock the store";
const POLL: Duration = Duration::from_millis(20);
const QUIET: Duration = Duration::from_secs(2);

thread_local! {
    static HELD: RefCell<Vec<Weak<Held>>> = const { RefCell::new(Vec::new()) };
}

/// One store's locks, let go with the last hold on them.
#[derive(Clone)]
pub(super) struct Hold(Rc<Held>);

struct Held {
    common_dir: PathBuf,
    /// The checkout the store lives in, which holds jj's; `None` for a bare
    /// one.
    home: Option<PathBuf>,
    locks: RefCell<Option<Locks>>,
}

struct Locks {
    // Dropped in this order: jj's lock goes before rwv's.
    jj: Option<FileLock>,
    store: LockedFile,
    /// The lock files made and not yet removed.
    made: Vec<PathBuf>,
}

/// A lock file made by this hold, or one an outer write of it made already.
pub(super) struct Made {
    hold: Hold,
    at: PathBuf,
    outer: bool,
}

/// What tells one lock file from another at the same path: a file system may
/// give the next file made the number of one just removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    id: liveness::Identity,
    modified: u128,
}

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        let modified = path.symlink_metadata().ok()?.modified().ok()?;
        Some(Self {
            id: liveness::identity_at(path).ok()??,
            modified: modified
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_nanos(),
        })
    }

    fn line(&self, path: &Path) -> String {
        let (device, file) = self.id;
        let path = path.to_string_lossy();
        format!("made {device} {file} {} {path}\n", self.modified)
    }

    fn read(line: &str) -> Option<(Self, PathBuf)> {
        let mut words = line.strip_prefix("made ")?.splitn(4, ' ');
        let mut number = || words.next()?.parse::<u128>().ok();
        let id = (u64::try_from(number()?).ok()?, number()?);
        let modified = number()?;
        Some((Self { id, modified }, PathBuf::from(words.next()?)))
    }
}

enum Tried {
    Taken(Locks),
    Rwv,
    Jj,
}

fn jj_lock(home: Option<&Path>) -> Option<PathBuf> {
    let store = home.map(|top| top.join(".jj").join("repo"));
    store
        .filter(|store| store.is_dir())
        .map(|store| store.join("git_import_export.lock"))
}

fn try_jj(at: PathBuf) -> Result<Option<FileLock>, VcsError> {
    FileLock::try_lock(at).or_failed("lock jj's store")
}

fn try_locks(common_dir: &Path, home: Option<&Path>, file: File) -> Result<Tried, VcsError> {
    let at = lock_in(common_dir);
    let store = LockedFile::new(file);
    match liveness::try_hold(&store, &at.reported()) {
        liveness::Hold::Taken if liveness::is_current(store.file(), &at.reported()) => {}
        liveness::Hold::Taken | liveness::Hold::Busy => return Ok(Tried::Rwv),
        liveness::Hold::Unavailable => {
            return Err(failed(
                TAKE,
                format!("{at} is on a file system with no file locks"),
            ))
        }
    }
    let jj = match jj_lock(home) {
        None => None,
        Some(at) => match try_jj(at)? {
            Some(lock) => Some(lock),
            None => return Ok(Tried::Jj),
        },
    };
    let made = left_by_a_kill(&at);
    add_line(&store, &format!("\n{}", liveness::holder_body()))?;
    Ok(Tried::Taken(Locks { jj, store, made }))
}

/// The lock files a killed holder left, by what its lock file says. Those on
/// refs and HEAD go at once; an index's stays, this holder's now, until what
/// the kill cut short is settled.
fn left_by_a_kill(at: &StatePath) -> Vec<PathBuf> {
    let said = at.read_to_string().unwrap_or_default();
    let mut kept = Vec::new();
    for (stamp, path) in said.lines().filter_map(Stamp::read) {
        if Stamp::of(&path) != Some(stamp) {
            continue;
        }
        if path.file_name().is_some_and(|name| name == "index.lock") {
            kept.push(path);
        } else {
            let _ = std::fs::remove_file(path);
        }
    }
    kept
}

fn lock_in(common_dir: &Path) -> StatePath {
    StateFile::StoreLock.in_dir(common_dir)
}

fn add_line(store: &LockedFile, line: &str) -> Result<(), VcsError> {
    const WHAT: &str = "write to the store's lock";
    let mut file = store.file();
    file.seek(std::io::SeekFrom::End(0)).or_failed(WHAT)?;
    file.write_all(line.as_bytes()).or_failed(WHAT)
}

/// Whether the store is held, or a kill left it as it was held.
pub(super) fn names_something(common_dir: &Path) -> bool {
    let said = lock_in(common_dir).symlink_metadata();
    said.is_ok_and(|meta| meta.len() > 0)
}

/// Whether the lock at `path` is one a killed rwv left, which whoever takes the
/// store next takes away.
pub(super) fn goes_with_the_store(common_dir: &Path, path: &Path) -> bool {
    let said = lock_in(common_dir).read_to_string().unwrap_or_default();
    let mut left = said.lines().filter_map(Stamp::read);
    left.any(|(stamp, _)| Stamp::of(path) == Some(stamp)) && !is_held(common_dir)
}

/// Whether the process that last took the store still runs. A process that ended
/// may have left its number to a later one, so the lock is asked too, but only
/// where the number runs: the question takes a free lock for an instant, which
/// another process may be asking for.
pub(super) fn is_held(common_dir: &Path) -> bool {
    let at = lock_in(common_dir);
    let said = at.read_to_string().unwrap_or_default();
    said.lines()
        .rfind(|line| line.starts_with("pid "))
        .is_some_and(|line| !liveness::holder_is_gone(line))
        && liveness::Running::asks(&at.reported()) != liveness::Runs::No
}

fn here() -> Vec<Rc<Held>> {
    HELD.with_borrow(|held| held.iter().filter_map(Weak::upgrade).collect())
}

fn standing_here(common_dir: &Path) -> Option<Hold> {
    let same = |held: &&Rc<Held>| held.common_dir == common_dir;
    here().iter().find(same).cloned().map(Hold)
}

fn spelled(common_dir: &Path) -> PathBuf {
    crate::path_spelling::CanonicalPath::of(common_dir).into_path_buf()
}

/// The environment that tells a program what is held while it runs.
pub(super) fn told() -> Option<(&'static str, String)> {
    let held = here();
    if held.is_empty() {
        return None;
    }
    let mut lines = std::env::var(HELD_BY_CALLER).unwrap_or_default();
    for held in held {
        let store = held.common_dir.to_string_lossy();
        lines += &format!("{} {store}\n", std::process::id());
    }
    Some((HELD_BY_CALLER, lines))
}

/// Have each filter and merge driver `repo` names in its config told, if a
/// store is held. Git's library starts them, and takes no environment for them.
pub(super) fn tell_programs_of(repo: &mut gix::Repository) -> Result<(), VcsError> {
    const PROGRAMS: [(&str, &[&str]); 2] = [
        ("filter", &["clean", "smudge", "process"]),
        ("merge", &["driver"]),
    ];
    let Some((name, held)) = told() else {
        return Ok(());
    };
    // The export makes it a command for the shell, never one split by hand.
    let held = format!("export {name}='{}'; ", held.replace('\'', r"'\''"));
    let mut config = repo.config_snapshot_mut();
    for (section, keys) in PROGRAMS {
        let ids: Vec<_> = config
            .sections_and_ids_by_name(section)
            .into_iter()
            .flatten()
            .map(|(_, id)| id)
            .collect();
        for id in ids {
            let Some(mut section) = config.section_mut_by_id(id) else {
                continue;
            };
            for key in keys {
                let Some(command) = section.value(key) else {
                    continue;
                };
                if !command.is_empty() {
                    let told = [held.as_bytes(), &command[..]].concat();
                    section
                        .set(*key, gix::bstr::BStr::new(&told))
                        .or_failed("read the filters")?;
                }
            }
        }
    }
    config.commit().or_failed("read the filters")?;
    Ok(())
}

/// Refuse a verb declared to write nothing: a lock leaves its name in a file.
fn refuse_a_reader(common_dir: &Path) -> Result<(), VcsError> {
    match crate::engine::only_reads() {
        true => Err(failed(
            format!("lock {}", common_dir.display()),
            "this command only reads",
        )),
        false => Ok(()),
    }
}

/// Refuse where the rwv that waits for this one holds the store.
fn refuse_held_by_caller(common_dir: &Path) -> Result<(), VcsError> {
    match held_by_caller(common_dir) {
        None => Ok(()),
        Some(pid) => Err(failed(
            format!("lock {}", common_dir.display()),
            format!(
                "a filter or merge driver started this rwv, and the rwv running that program \
                 (pid {pid}) holds the store until it is done"
            ),
        )),
    }
}

fn held_by_caller(common_dir: &Path) -> Option<String> {
    let held = std::env::var(HELD_BY_CALLER).ok()?;
    let mut lines = held.lines().filter_map(|line| line.split_once(' '));
    lines
        .find(|(_, store)| Path::new(store) == common_dir)
        .map(|(pid, _)| pid.to_owned())
}

impl Hold {
    /// The hold this thread has on the store of `repo`.
    pub(super) fn standing(repo: &gix::Repository) -> Option<Self> {
        standing_here(&spelled(repo.common_dir()))
    }

    /// Wait for the store of `repo`. A thread holds one store at a time, once.
    pub(super) fn take(repo: &gix::Repository) -> Result<Self, VcsError> {
        if let Some(held) = here().first() {
            return Err(failed(
                format!("lock {}", spelled(repo.common_dir()).display()),
                format!("this call holds {} already", held.common_dir.display()),
            ));
        }
        Self::take_beside(repo)
    }

    /// [`Hold::take`] beside the other stores this thread holds. All who take
    /// several take them in one order, or two would wait for each other.
    pub(super) fn take_beside(repo: &gix::Repository) -> Result<Self, VcsError> {
        let common_dir = spelled(repo.common_dir());
        refuse_a_reader(&common_dir)?;
        refuse_held_by_caller(&common_dir)?;
        let home = home_unless_bare(repo)?;
        let locks = wait_for(&common_dir, home.as_deref())?;
        Ok(Self::new(common_dir, home, locks))
    }

    /// The store where nobody holds it. A lock file that is gone is made anew
    /// only where there is something `to_settle`, or a verb that looks would
    /// leave one in a repository rwv has left since.
    pub(super) fn try_take(
        repo: &gix::Repository,
        to_settle: impl FnOnce() -> bool,
    ) -> Result<Option<Self>, VcsError> {
        let common_dir = spelled(repo.common_dir());
        refuse_a_reader(&common_dir)?;
        if !here().is_empty() || held_by_caller(&common_dir).is_some() {
            return Ok(None);
        }
        let at = lock_in(&common_dir);
        let file = match at.open_existing() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !to_settle() {
                    return Ok(None);
                }
                at.open_to_hold()
            }
            opened => opened,
        };
        let file = file.or_failed(TAKE)?;
        let home = home_unless_bare(repo)?;
        Ok(match try_locks(&common_dir, home.as_deref(), file)? {
            Tried::Taken(locks) => Some(Self::new(common_dir, home, locks)),
            Tried::Rwv | Tried::Jj => None,
        })
    }

    fn new(common_dir: PathBuf, home: Option<PathBuf>, locks: Locks) -> Self {
        let held = Rc::new(Held {
            common_dir,
            home,
            locks: RefCell::new(Some(locks)),
        });
        HELD.with_borrow_mut(|all| {
            all.retain(|held| held.strong_count() > 0);
            all.push(Rc::downgrade(&held));
        });
        Self(held)
    }

    pub(super) fn common_dir(&self) -> &Path {
        &self.0.common_dir
    }

    pub(super) fn home(&self) -> Option<&Path> {
        self.0.home.as_deref()
    }

    /// Take jj's lock where the store has just been made jj's too.
    pub(super) fn with_jj(&self) -> Result<(), VcsError> {
        let wanted = {
            let locks = self.0.locks.borrow();
            locks.as_ref().is_some_and(|locks| locks.jj.is_none())
        };
        let Some(at) = jj_lock(self.home()).filter(|_| wanted) else {
            return Ok(());
        };
        let lock = loop {
            match try_jj(at.clone())? {
                Some(lock) => break lock,
                None => std::thread::sleep(POLL),
            }
        };
        if let Some(locks) = self.0.locks.borrow_mut().as_mut() {
            locks.jj = Some(lock);
        }
        Ok(())
    }

    /// Let go of jj's lock, whose file is about to go with jj's store.
    pub(super) fn without_jj(&self) {
        if let Some(locks) = self.0.locks.borrow_mut().as_mut() {
            locks.jj = None;
        }
    }

    /// Let others have the store for a moment, then wait for it again. All
    /// that was read under the hold has to be read again.
    pub(super) fn step_aside(&self, pause: Duration) -> Result<(), VcsError> {
        self.0.let_go();
        std::thread::sleep(pause);
        *self.0.locks.borrow_mut() = Some(wait_for(&self.0.common_dir, self.home())?);
        Ok(())
    }

    fn write_line(&self, line: &str) -> Result<(), VcsError> {
        let locks = self.0.locks.borrow();
        let locks = locks.as_ref().expect("a hold in use has its locks");
        add_line(&locks.store, line)
    }

    /// Make the lock file git and this process agree on for `resource`; `None`
    /// where another holds it.
    pub(super) fn lock(&self, resource: &Path) -> Result<Option<Made>, VcsError> {
        let mut at = resource.as_os_str().to_owned();
        at.push(".lock");
        let at = PathBuf::from(at);
        let made = |outer| {
            Some(Made {
                hold: self.clone(),
                at: at.clone(),
                outer,
            })
        };
        if self.has_made(&at) {
            return Ok(made(true));
        }
        let what = format!("lock {}", resource.display());
        // The lock appears at its name already named in the store's lock file.
        let staged = resource.with_file_name(format!(
            "rwv-new-{}",
            at.file_name().expect("a lock is named").to_string_lossy()
        ));
        let _ = std::fs::remove_file(&staged);
        File::create_new(&staged).or_failed(&what)?;
        if let Some(stamp) = Stamp::of(&staged) {
            self.write_line(&stamp.line(&at))?;
        }
        let linked = match crate::test_pause::withheld_at("hard-link", &at) {
            true => Err(std::io::ErrorKind::Unsupported.into()),
            false => std::fs::hard_link(&staged, &at),
        };
        let _ = std::fs::remove_file(&staged);
        match linked {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(None),
            Err(_) => {
                match File::create_new(&at) {
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(None),
                    made => drop(made.or_failed(&what)?),
                }
                if let Some(stamp) = Stamp::of(&at) {
                    self.write_line(&stamp.line(&at))?;
                }
            }
        }
        if let Some(locks) = self.0.locks.borrow_mut().as_mut() {
            locks.made.push(at.clone());
        }
        Ok(made(false))
    }

    /// Let go of what a killed holder left locked.
    pub(super) fn settled(&self) {
        if let Some(locks) = self.0.locks.borrow_mut().as_mut() {
            for at in locks.made.drain(..) {
                let _ = std::fs::remove_file(at);
            }
        }
    }

    fn has_made(&self, at: &Path) -> bool {
        let locks = self.0.locks.borrow();
        locks
            .as_ref()
            .is_some_and(|locks| locks.made.iter().any(|made| made == at))
    }

    /// Name the lock files git's library made for this hold, of those at
    /// `paths` that stand.
    pub(super) fn name(&self, paths: &[PathBuf]) -> Result<(), VcsError> {
        let lines: String = paths
            .iter()
            .filter_map(|path| Some(Stamp::of(path)?.line(path)))
            .collect();
        self.write_line(&lines)
    }
}

fn wait_for(common_dir: &Path, home: Option<&Path>) -> Result<Locks, VcsError> {
    let started = Instant::now();
    let mut told = false;
    loop {
        let file = lock_in(common_dir).open_to_hold().or_failed(TAKE)?;
        let by = match try_locks(common_dir, home, file)? {
            Tried::Taken(locks) => return Ok(locks),
            Tried::Rwv => holder(common_dir),
            Tried::Jj => "a jj command".to_owned(),
        };
        if !told && started.elapsed() > QUIET {
            told = true;
            eprintln!("rwv: waiting for {}, held by {by}", common_dir.display());
            crate::test_pause::point("store-waited-for");
        }
        std::thread::sleep(POLL);
    }
}

fn holder(common_dir: &Path) -> String {
    let body = lock_in(common_dir).read_to_string().unwrap_or_default();
    match body.lines().rfind(|line| line.starts_with("pid ")) {
        Some(line) => format!("another rwv ({line})"),
        None => "another rwv".to_owned(),
    }
}

impl Held {
    fn let_go(&self) {
        let Some(locks) = self.locks.borrow_mut().take() else {
            return;
        };
        for at in &locks.made {
            let _ = std::fs::remove_file(at);
        }
        let _ = locks.store.file().set_len(0);
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.let_go();
    }
}

impl Made {
    /// Whether it has stood since before this was asked for, a kill between
    /// included: nobody else had the resource meanwhile.
    pub(super) fn stood(&self) -> bool {
        self.outer
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        if self.outer {
            return;
        }
        if let Some(locks) = self.hold.0.locks.borrow_mut().as_mut() {
            if let Some(n) = locks.made.iter().position(|made| *made == self.at) {
                locks.made.remove(n);
                let _ = std::fs::remove_file(&self.at);
            }
        }
    }
}
