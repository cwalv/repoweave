//! What rwv writes down of its own files in the project, as a setter leaves it.

use super::authored::Authored;
use super::checkout::Site;
use super::lock::Written;
use crate::integration::OwnedPath;
use crate::owned_state::{ledger_at, ledger_to_be, LedgerClaim, OwnTexts, LEDGER_FILES};
use crate::path_spelling::CanonicalPath;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Bytes, Commit, Content, Draft};
use crate::whose::change::LineAt;
use crate::whose::notes;
use crate::whose::parts::ProjectFiles;
use crate::whose::turned_off;
use crate::writer::effects::Watch;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The claim of each project's ledger, held as the writer works but not while it
/// waits for hooks, one of which may run a verb that takes the claim, nor from the
/// first of the tools on. The writer has none of its own claims either then, and
/// compares the ledger with what was planned from it after the hooks. Whoever takes
/// several waits for one as it holds another, so everybody takes them in the order
/// of the folders' own paths.
pub(crate) struct LedgerHeld<'a> {
    dirs: BTreeMap<CanonicalPath, &'a Path>,
    claims: RefCell<Vec<LedgerClaim>>,
    /// Why one couldn't be taken again: another rwv may write the ledger
    /// from then on, and what it notes would be written over.
    lost: RefCell<Option<anyhow::Error>>,
}

impl<'a> LedgerHeld<'a> {
    pub(crate) fn from_now(dirs: impl IntoIterator<Item = &'a Path>) -> anyhow::Result<Self> {
        let dirs = dirs.into_iter().map(|dir| (CanonicalPath::of(dir), dir));
        let held = Self {
            dirs: dirs.collect(),
            claims: RefCell::default(),
            lost: RefCell::default(),
        };
        held.claims.replace(held.claimed()?);
        Ok(held)
    }

    /// All of them, or none.
    fn claimed(&self) -> anyhow::Result<Vec<LedgerClaim>> {
        self.dirs
            .values()
            .map(|dir| LedgerClaim::acquire(dir))
            .collect()
    }

    pub(crate) fn is_lost(&self) -> bool {
        self.lost.borrow().is_some()
    }

    /// `refused`, with why the claim is lost where it is.
    pub(crate) fn why_stopped(&self, refused: anyhow::Error) -> anyhow::Error {
        match self.lost.take() {
            Some(why) => why.context(format!("{refused:#}")),
            None => refused,
        }
    }
}

impl Watch for LedgerHeld<'_> {
    fn before(&self, n: usize, _: &str, _: &[u32]) {
        crate::test_pause::before_effect(n);
    }

    fn after(&self, _: usize) {}

    fn before_hooks(&self) {
        self.claims.take();
    }

    fn after_hooks(&self) {
        match self.claimed() {
            Ok(claims) => drop(self.claims.replace(claims)),
            Err(why) => drop(self.lost.replace(Some(why))),
        }
    }

    fn let_go(&self) {
        self.claims.take();
    }
}

impl Site<'_> {
    /// Note what the integrations wrote in `authored`, and the links that are
    /// `surfaced` then.
    pub(crate) fn notes(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        on_disk: &ProjectFiles<'_>,
        authored: &Authored,
        surfaced: Option<&BTreeSet<String>>,
    ) -> anyhow::Result<()> {
        let text = asking.judged(&|asked| {
            let note = notes::as_authored(on_disk, &authored.changed, &authored.then)?;
            let edit = |own: &mut OwnTexts| {
                let was = own.clone();
                note(own);
                authored.off.notes_what_stays(&was, own);
                for (integration, goes) in &authored.off.goes {
                    let goes = goes.iter().map(OwnedPath::name);
                    turned_off::forgets(own, integration, goes);
                }
                if let Some(lock) = &authored.lock {
                    lock.note(own);
                }
                let files = authored.by_tools.iter();
                own.files
                    .extend(files.map(|(path, digest)| (path.clone(), digest.clone())));
                own.copies.extend(authored.copies.clone());
            };
            let made = authored.made.iter();
            let mut generated: BTreeMap<_, _> = made
                .map(|(file, made)| (file.clone(), Some(made.clone())))
                .collect();
            generated.extend(authored.off.files().map(|file| (file.to_owned(), None)));
            generated.extend(authored.forgotten.iter().map(|file| (file.clone(), None)));
            ledger_to_be(asked, &self.at.0, edit, generated, surfaced.cloned())
        })?;
        self.writes_ledger(draft, text);
        Ok(())
    }

    /// Note the lock where no integration writes anything.
    pub(super) fn notes_lock_alone(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        lock: &Written,
    ) -> anyhow::Result<()> {
        self.notes_alone(asking, draft, &|own| lock.note(own))
    }

    pub(super) fn notes_alone(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        edit: &dyn Fn(&mut OwnTexts),
    ) -> anyhow::Result<()> {
        let text =
            asking.judged(&|asked| ledger_to_be(asked, &self.at.0, edit, BTreeMap::new(), None))?;
        self.writes_ledger(draft, text);
        Ok(())
    }

    pub(super) fn writes_ledger(&self, draft: &mut Draft<Commit>, text: Option<Vec<u8>>) {
        for line in LEDGER_FILES {
            let (store, line) = (self.store.clone(), line.to_owned());
            draft.excludes(LineAt { store, line }, true);
        }
        if let Some(text) = text {
            draft.writes(ledger_at(&self.at.0), Some(Content::Text(Bytes(text))));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LedgerHeld;
    use crate::writer::effects::Watch;
    use std::sync::{mpsc, Barrier};
    use std::time::Duration;

    fn two() -> (tempfile::TempDir, [std::path::PathBuf; 2]) {
        let tmp = crate::tempdir().unwrap();
        let dirs = ["one", "two"].map(|name| tmp.path().join(name));
        dirs.iter()
            .for_each(|dir| std::fs::create_dir(dir).unwrap());
        (tmp, dirs)
    }

    #[test]
    fn two_that_name_their_projects_in_opposite_orders_both_get_the_claims() {
        const ROUNDS: usize = 200;
        let (_tmp, [one, two]) = two();
        let (ended, all) = mpsc::channel();
        let start = std::sync::Arc::new(Barrier::new(2));
        for dirs in [[one.clone(), two.clone()], [two, one]] {
            let (ended, start) = (ended.clone(), start.clone());
            std::thread::spawn(move || {
                for _ in 0..ROUNDS {
                    start.wait();
                    LedgerHeld::from_now(dirs.iter().map(|dir| &**dir)).unwrap();
                }
                ended.send(()).unwrap();
            });
        }
        for _ in 0..2 {
            all.recv_timeout(Duration::from_secs(60)).unwrap();
        }
    }

    #[test]
    fn where_one_cannot_be_had_again_after_hooks_the_other_is_let_go_too() {
        let (_tmp, [one, two]) = two();
        let files = |dir: &std::path::Path| std::fs::read_dir(dir).unwrap().count();
        let held = LedgerHeld::from_now([&*two, &*one]).unwrap();
        assert_eq!([files(&one), files(&two)], [1, 1]);
        held.before_hooks();
        assert_eq!([files(&one), files(&two)], [0, 0]);
        std::fs::remove_dir(&two).unwrap();

        held.after_hooks();

        assert!(held.is_lost());
        assert_eq!(files(&one), 0);
    }
}
