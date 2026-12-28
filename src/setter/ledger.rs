//! What rwv writes down of its own files in the project, as a setter leaves it.

use super::authored::Authored;
use super::checkout::{unread, ProjectAt};
use crate::owned_state::{ledger_path, ledger_to_be, LedgerClaim, LEDGER_FILES};
use crate::plan::snapshot::Snapshot;
use crate::plan::{Bytes, Commit, Content, Draft, FileAt};
use crate::whose::change::LineAt;
use crate::whose::notes;
use crate::whose::parts::ProjectFiles;
use crate::writer::effects::Watch;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::Path;

/// The ledger's claim, held as the writer works but not while it waits for
/// hooks: one may run a verb that takes the claim. The writer has none of its own
/// claims then, and compares the ledger with what was planned from it afterwards.
pub(super) struct LedgerHeld<'a> {
    dir: &'a Path,
    claim: RefCell<Option<LedgerClaim>>,
    /// Why the claim couldn't be taken again: another rwv may write the ledger
    /// from then on, and what it notes would be written over.
    lost: RefCell<Option<anyhow::Error>>,
}

impl<'a> LedgerHeld<'a> {
    pub(super) fn from_now(dir: &'a Path) -> anyhow::Result<Self> {
        Ok(Self {
            dir,
            claim: RefCell::new(Some(LedgerClaim::acquire(dir)?)),
            lost: RefCell::default(),
        })
    }

    pub(super) fn is_lost(&self) -> bool {
        self.lost.borrow().is_some()
    }

    /// `refused`, with why the claim is lost where it is.
    pub(super) fn why_stopped(&self, refused: anyhow::Error) -> anyhow::Error {
        match self.lost.take() {
            Some(why) => why.context(format!("{refused:#}")),
            None => refused,
        }
    }
}

impl Watch for LedgerHeld<'_> {
    fn before(&self, _: usize, _: &str, _: &[u32]) {}

    fn after(&self, _: usize) {}

    fn before_hooks(&self) {
        self.claim.take();
    }

    fn after_hooks(&self) {
        match LedgerClaim::acquire(self.dir) {
            Ok(claim) => drop(self.claim.replace(Some(claim))),
            Err(why) => drop(self.lost.replace(Some(why))),
        }
    }
}

impl ProjectAt<'_> {
    /// Ask for the ledger, before anything is read from it: what is planned from
    /// it holds only while it stands so.
    pub(super) fn ledger(&self, asking: &Snapshot<'_>) -> anyhow::Result<FileAt> {
        let ledger = ledger_path(&self.at.0).only_rwv_writes();
        let ledger = FileAt::Own(ledger.expect("nobody but rwv writes the ledger"));
        asking.content_of(&ledger).map_err(unread)?;
        crate::owned_state::require_readable_ledger(&self.at.0)?;
        Ok(ledger)
    }

    /// Note what the integrations wrote in `authored`, and the links that are
    /// `surfaced` then.
    pub(super) fn notes(
        &self,
        draft: &mut Draft<Commit>,
        ledger: FileAt,
        on_disk: &ProjectFiles<'_>,
        authored: &Authored,
        surfaced: Option<BTreeSet<String>>,
    ) -> anyhow::Result<()> {
        let note = notes::as_authored(on_disk, &authored.changed, &authored.then)?;
        let Some(text) = ledger_to_be(&self.at.0, note, surfaced)? else {
            return Ok(());
        };
        draft.writes(ledger, Some(Content::Text(Bytes(text))));
        for line in LEDGER_FILES {
            let (store, line) = (self.store.clone(), line.to_owned());
            draft.excludes(LineAt { store, line }, true);
        }
        Ok(())
    }
}
