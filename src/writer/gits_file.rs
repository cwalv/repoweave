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
    /// Where the lock waits until it's needed.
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
        let lock = disk::with_end(&at, ".lock");
        let name = lock.file_name().unwrap_or_default();
        Self {
            laid: Aside::beside(&at, id).texts_before().join(name),
            id: id.to_owned(),
            lock,
            at,
        }
    }

    /// The entry that has it locked and its process, `None` where that is
    /// anybody else's lock.
    fn holder(&self) -> Option<(String, String)> {
        let text = std::fs::read_to_string(&self.lock).ok()?;
        let (id, process) = text.strip_prefix("rwv ")?.split_once('\n')?;
        Some((id.to_owned(), process.to_owned()))
    }

    pub(super) fn is_locked_by_us(&self) -> bool {
        self.holder().is_some_and(|(id, _)| id == self.id)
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

impl Run<'_, '_> {
    /// One that a killed run of the same entry left counts as taken. Claimed is
    /// the store already, so one with a run's words whose process is gone and
    /// whose entry never came waits for nobody.
    pub(super) fn lock(&self, file: &GitsFile) -> Result<(), String> {
        let text = format!("rwv {}\n{}", file.id, liveness::holder_body());
        for last in [false, true] {
            if file.is_locked_by_us() {
                return Ok(());
            }
            self.effects
                .make("lay a lock", |by| {
                    disk::lay_lock(by, &file.laid, text.as_bytes())
                })
                .map_err(|e| format!("{}: {e:#}", file.laid.display()))?;
            let locked = self.effects.make("lock git's file", |by| {
                disk::put(by, &file.laid, &file.lock, None)
            });
            let Err(why) = locked else { return Ok(()) };
            let is_nobodys = file.holder().is_some_and(|(of, process)| {
                let entry = self.entries.file_of(&of);
                liveness::holder_is_gone(&process) && matches!(disk::exists(&entry), Ok(false))
            });
            let lock = file.lock.display();
            if last || !is_nobodys {
                return Err(match disk::exists(&file.lock) {
                    Ok(true) => {
                        format!("{lock} stands there, which can be removed once no git runs there")
                    }
                    _ => format!("{lock}: {why}"),
                });
            }
            self.clear_if_there(&file.lock)
                .map_err(|e| format!("{lock}: {e:#}"))?;
        }
        Ok(())
    }
}
