//! What a store still has of a checkout that is gone. What nothing else leads to is kept
//! before an entry stands, and the record goes once that has ended, so nothing in
//! between has to be brought on or back.

use super::linked::linked_of;
use super::{disk, Entry, Run, Way};
use crate::path_spelling::CanonicalPath;
use crate::plan::records::OfRecord;
use crate::plan::{Change, Left};
use crate::vcs::AtCheckout;
use crate::whose::change::{CheckoutAt, StoreAt};
use std::collections::BTreeSet;
use std::path::PathBuf;

/// The records that go for themselves, where `entry` went on.
fn that_go(entry: &Entry) -> impl Iterator<Item = &OfRecord> {
    let went_on = matches!(&entry.ended, Some(how) if how.way == Way::On);
    let changes = entry.changes.iter().filter(move |_| went_on);
    changes.filter_map(|change| match change {
        Change::Record(it) => Some(it),
        _ => None,
    })
}

fn is_back(it: &OfRecord) -> bool {
    !matches!(disk::exists(&it.at.0), Ok(false))
}

/// Those whose folder came back after the last look, each named.
pub(super) fn that_stay(entry: &Entry) -> impl Iterator<Item = Left> + '_ {
    that_go(entry).filter(|it| is_back(it)).map(|it| Left {
        thing: it.thing(),
        why: "its folder was gone and is there again, so its store still has it".to_owned(),
    })
}

impl Run<'_, '_> {
    /// Have a restore point keep what only the records of checkouts that are gone
    /// lead to: of those that go, and of those that new ones take the place of.
    pub(super) fn keep_what_is_gone(&self, entry: &Entry) -> Result<(), String> {
        let gone = entry.changes.iter().filter_map(|change| match change {
            Change::Record(it) => Some((&it.at, &it.store)),
            change => linked_of(change)
                .filter(|it| it.gone.is_some())
                .map(|it| (&it.sides.at, &it.store)),
        });
        for (at, store) in gone {
            self.keep_of_gone(at, store)
                .map_err(|e| format!("{at}: {e:#}"))?;
        }
        Ok(())
    }

    fn keep_of_gone(&self, at: &CheckoutAt, store: &StoreAt) -> Result<(), crate::vcs::VcsError> {
        let (files, untouched) = (self.writer.files, self.writer.untouched);
        let found = untouched.checkout_at(at, store, &BTreeSet::new())?;
        match found {
            AtCheckout::Nothing(Some(gone)) if gone.keeps.is_some() => self
                .effects
                .make("keep what a checkout that is gone left", |by| {
                    files.keep_of_gone(by, store, at)
                }),
            _ => Ok(()),
        }
    }

    /// The folders of the records that are still to be removed for `entry`.
    pub(super) fn records_that_go(&self, entry: &Entry) -> Vec<PathBuf> {
        let is_here = |it: &&OfRecord| {
            let root = &self.entries.root;
            let mut places = [&it.at.0, &it.store.0].into_iter();
            places.all(|at| !entry.head.is_elsewhere(at, root))
        };
        let gone = that_go(entry).filter(is_here).filter(|it| !is_back(it));
        gone.filter_map(|it| self.record_at(&it.store, &it.id, &it.at))
            .collect()
    }

    /// The folder that `store` has as the record `id`, if that is of a checkout at `at`.
    pub(super) fn record_at(&self, store: &StoreAt, id: &str, at: &CheckoutAt) -> Option<PathBuf> {
        let untouched = self.writer.untouched;
        let record = untouched.lock_of(store, id).parent()?.to_path_buf();
        let leads = untouched.recorded_at(store, id).ok()??;
        (CanonicalPath::of(&leads) == CanonicalPath::of(&at.0)).then_some(record)
    }

    pub(super) fn clear_folders_of_records(&self, entry: &Entry) {
        for it in that_go(entry) {
            if !entry.head.is_elsewhere(&it.at.0, &self.entries.root) {
                self.clear_folders(&it.at.0, it.makes.len());
            }
        }
    }
}
