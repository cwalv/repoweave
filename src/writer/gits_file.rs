//! A file of git's own, which a run changes as git does: `<file>.lock` is made
//! where none stands, what stands is looked at under it, and the new text moves
//! over that. No git writes the file while its lock stands, and none ever finds
//! it missing, which for some makes the store unreadable, the refs an entry's
//! own end needs with it.

use super::aside::Aside;
use super::disk;
use super::effects::Effects;
use crate::plan::part::{text_at, PartAt};
use std::path::{Path, PathBuf};

/// Made for a store's config alone, so that no other file is written over.
pub(super) struct GitsFile {
    at: PathBuf,
    lock: PathBuf,
    /// Where the lock waits until it's needed.
    laid: PathBuf,
    /// The entry it's of, by which it's told from anybody else's.
    says: String,
}

impl GitsFile {
    pub(super) fn of(part: &PartAt, id: &str) -> Option<Self> {
        let PartAt::Config(_) = part else {
            return None;
        };
        let at = part.file();
        let lock = disk::with_end(&at, ".lock");
        let name = lock.file_name().unwrap_or_default();
        Some(Self {
            laid: Aside::beside(&at, id).texts_before().join(name),
            says: format!("{id}\n"),
            lock,
            at,
        })
    }

    fn is_locked_by_us(&self) -> bool {
        std::fs::read(&self.lock).is_ok_and(|text| text == self.says.as_bytes())
    }

    /// One that a killed run of the same entry left counts as taken.
    pub(super) fn lock(&self, effects: &Effects<'_>) -> Result<(), String> {
        if self.is_locked_by_us() {
            return Ok(());
        }
        effects
            .make("lay a lock", |by| {
                disk::lay_lock(by, &self.laid, self.says.as_bytes())
            })
            .map_err(|e| format!("{e:#}"))?;
        let locked = effects.make("lock git's file", |by| {
            disk::put(by, &self.laid, &self.lock, None)
        });
        locked.map_err(|why| format!("{} keeps it: {why}", self.lock.display()))
    }

    /// A lock of anybody else's stays.
    pub(super) fn unlock(&self, effects: &Effects<'_>) {
        if self.is_locked_by_us() {
            let _ = effects.make("unlock git's file", |by| disk::clear(by, &self.lock));
        }
    }

    /// Whether `new`, made from `made_from`, stands, with a copy of what stood at
    /// `old`: `false` where something else stands. What an editor that heeds no
    /// lock saves between that look and the move is lost, as it is with git's
    /// own.
    pub(super) fn put_over(
        &self,
        effects: &Effects<'_>,
        made_from: &[u8],
        [new, was, old]: [&Path; 3],
    ) -> Result<bool, String> {
        effects
            .make("keep a copy aside", |by| {
                disk::keep_over(by, &self.at, was, old)
            })
            .map_err(|e| format!("{e:#}"))?;
        if text_at(&self.at)?.as_deref() != Some(made_from) {
            return Ok(false);
        }
        effects
            .make("put it over what stood", |by| {
                disk::put_over(by, new, &self.at)
            })
            .map_err(|e| format!("{e:#}"))?;
        Ok(true)
    }
}
