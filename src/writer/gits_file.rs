//! A file of git's own, which a run changes as git does: `<file>.lock` is made
//! where none stands, what stands is looked at under it, and the new one moves
//! over that. No git writes the file while its lock stands, and none ever finds
//! it missing, which for a config can make the store unreadable, the refs an
//! entry's own end needs with it.

use super::aside::Aside;
use super::effects::Effects;
use super::{disk, Run};
use crate::liveness;
use crate::plan::part::PartAt;
use std::path::{Path, PathBuf};

/// Made for a store's config and a checkout's index alone, so that no other file
/// is written over.
pub(super) struct GitsFile {
    at: PathBuf,
    lock: PathBuf,
    /// Where the lock waits, by a name that locks nothing: a kill may leave it.
    laid: PathBuf,
    /// The entry it's of, by which it's told from anybody else's.
    id: String,
}

impl GitsFile {
    pub(super) fn config(part: &PartAt, id: &str) -> Option<Self> {
        matches!(part, PartAt::Config(_)).then(|| Self::new(part.file(), id))
    }

    pub(super) fn index(at: &Path, id: &str) -> Self {
        Self::new(at.to_path_buf(), id)
    }

    fn new(at: PathBuf, id: &str) -> Self {
        let was = Aside::beside(&at, id).texts_before();
        Self {
            laid: disk::with_end(&was.join(at.file_name().unwrap_or_default()), ".held"),
            id: id.to_owned(),
            lock: disk::with_end(&at, ".lock"),
            at,
        }
    }

    pub(super) fn is_locked_by_us(&self) -> bool {
        holder(&self.lock).is_some_and(|(id, _)| id == self.id)
    }

    /// A lock of anybody else's stays.
    pub(super) fn unlock(&self, effects: &Effects<'_>) {
        if self.is_locked_by_us() {
            let _ = effects.make("unlock git's file", |by| disk::clear(by, &self.lock));
        }
    }

    /// Whether `new` stands, with a copy of what stood at `old`: `false` where
    /// what stands `is_still` what it was made from no more. What somebody who
    /// heeds no lock saves between that look and the move is lost, as it is with
    /// git's own.
    pub(super) fn put_over(
        &self,
        effects: &Effects<'_>,
        is_still: impl FnOnce() -> Result<bool, String>,
        [new, was, old]: [&Path; 3],
    ) -> Result<bool, String> {
        effects
            .make("keep a copy aside", |by| {
                disk::keep_over(by, &self.at, was, old)
            })
            .map_err(|e| format!("{e:#}"))?;
        if !is_still()? {
            return Ok(false);
        }
        self.put(effects, new)?;
        Ok(true)
    }

    pub(super) fn put(&self, effects: &Effects<'_>, aside: &Path) -> Result<(), String> {
        effects
            .make("put git's file in its place", |by| {
                disk::put_over(by, aside, &self.at)
            })
            .map_err(|e| format!("{e:#}"))
    }
}

/// The entry that `lock` is of and its process, `None` where it's no run's.
fn holder(lock: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(lock).ok()?;
    let (id, process) = text.strip_prefix("rwv ")?.split_once('\n')?;
    Some((id.to_owned(), process.to_owned()))
}

impl Run<'_, '_> {
    /// One that a killed run of the same entry left counts as taken.
    pub(super) fn lock(&self, file: &GitsFile) -> Result<(), String> {
        if file.is_locked_by_us() {
            return Ok(());
        }
        let text = format!("rwv {}\n{}", file.id, liveness::holder_body());
        self.effects
            .make("lay a lock", |by| {
                disk::lay_lock(by, &file.laid, text.as_bytes())
            })
            .map_err(|e| format!("{}: {e:#}", file.laid.display()))?;
        let locked = self.effects.make("lock git's file", |by| {
            disk::put(by, &file.laid, &file.lock, None)
        });
        let lock = file.lock.display();
        locked.map_err(|why| match disk::exists(&file.lock) {
            Ok(true) => format!("{lock} stands there, which can be removed once no git runs there"),
            _ => format!("{lock}: {why}"),
        })
    }

    /// Remove each lock of a run that was killed before its entry came, in the
    /// stores this one has claimed, where no other puts its own in that place.
    pub(super) fn clear_nobodys_locks(&self) {
        for claim in &self.held.borrow().0 {
            let store = claim.path().parent().unwrap_or(Path::new(""));
            let linked = std::fs::read_dir(store.join("worktrees"));
            let linked = linked.into_iter().flatten().flatten();
            let linked = linked.map(|it| it.path().join("index.lock"));
            let locks = linked.chain(["index.lock", "config.lock"].map(|name| store.join(name)));
            for (lock, (of, process)) in locks.filter_map(|it| holder(&it).map(|of| (it, of))) {
                let entry = disk::exists(&self.entries.file_of(&of));
                if liveness::holder_is_gone(&process) && matches!(entry, Ok(false)) {
                    let _ = self.clear_if_there(&lock);
                }
            }
        }
    }
}
