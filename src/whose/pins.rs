//! What is asked before a member's pin is taken from where the member stands.

use super::change::{
    Change, CheckoutAt, CheckoutDeed, PathAt, Region, RegionAt, RegionDeed, RootAt, StoreAt, Words,
};
use super::facts::{Facts, Folder, WhyUnread, Written};
use super::parts::ProjectFiles;
use super::readers::{checkout_state, texts, Belongs};
use super::removal::store_at;
use super::{judge, weave, Doubt, Verdict};
use crate::manifest::{LockFile, RepoPath};
use crate::path_spelling::CanonicalPath;
use crate::vcs::{CommitId, Vcs};
use std::collections::BTreeSet;
use std::path::Path;

pub(crate) struct Pins<'a> {
    files: ProjectFiles<'a>,
    root: RootAt,
    /// Where the members' own clones are, for a workweave.
    primary: Option<&'a Path>,
    facts: Facts,
    words: Words,
}

impl<'a> Pins<'a> {
    /// `named` are the members whose pins the person gave to this verb.
    pub(crate) fn of<'m>(
        vcs: &dyn Vcs,
        files: ProjectFiles<'a>,
        root: &Path,
        primary: Option<&'a Path>,
        named: impl IntoIterator<Item = &'m RepoPath>,
    ) -> Self {
        let (at, root) = (files.at().clone(), RootAt(root.to_path_buf()));
        let folder = Folder(at.0.clone());
        let lock = Written::File(PathAt::new(&at, LockFile::FILE_NAME));
        let mut facts = Facts::default();
        facts
            .leads
            .take(folder.clone(), weave::leads(&folder, &root));
        let read = texts(vcs, &at, None, &BTreeSet::new(), Some(&files));
        facts.texts.take(at, read);
        facts
            .would_write
            .take(lock.clone(), files.would_write(&lock));
        facts.last_wrote.take(lock.clone(), files.last_wrote(&lock));
        let mut pins = Self {
            files,
            root,
            primary,
            facts,
            words: Words::default(),
        };
        pins.words.regions = named.into_iter().map(|m| pins.pin_of(m)).collect();
        pins
    }

    fn pin_of(&self, member: &RepoPath) -> RegionAt {
        RegionAt {
            file: PathAt::new(self.files.at(), LockFile::FILE_NAME),
            region: Region::Pin(member.clone()),
        }
    }

    /// Whose the pin is that another would take the place of.
    pub(crate) fn written_over(&mut self, member: &RepoPath) -> Verdict {
        let pin = self.pin_of(member);
        let of = Written::Region(pin.clone());
        let last = self.files.last_wrote(&of);
        self.facts.last_wrote.take(of, last);
        self.one(Change::Region(pin, RegionDeed::WritesOver))
    }

    /// Whether the commit that `dir` stands on may be the pin of `member`, whose
    /// place it is.
    pub(crate) fn taken_from(&mut self, vcs: &dyn Vcs, member: &RepoPath, dir: &Path) -> Verdict {
        let clone = self.primary.map(|primary| primary.join(member.as_path()));
        let (at, belongs) = match clone {
            Some(clone) if clone != dir => {
                let store = store_at(vcs, &clone).ok().flatten();
                let store = store.unwrap_or(StoreAt(clone));
                (dir.to_path_buf(), Belongs::LinkedTo(store))
            }
            _ => (CanonicalPath::of(dir).into_path_buf(), Belongs::Clone),
        };
        let at = CheckoutAt(at);
        let state = checkout_state(vcs, &at, &self.root, &belongs);
        self.facts.state.take(at.clone(), state);
        self.one(Change::Checkout(at, CheckoutDeed::CommitTaken))
    }

    fn one(&self, change: Change) -> Verdict {
        let mut verdicts = judge(&self.facts, &[change], &self.words);
        verdicts.pop().expect("one verdict for one change")
    }

    /// Whether the weave's own clone of `member` is known to lack `commit`.
    pub(crate) fn lacked_by_its_clone(
        &self,
        vcs: &dyn Vcs,
        member: &RepoPath,
        commit: &CommitId,
    ) -> bool {
        let clone = self.primary.map(|primary| primary.join(member.as_path()));
        let store = clone.and_then(|clone| store_at(vcs, &clone).ok().flatten());
        let held = store.map(|store| {
            let commit = std::slice::from_ref(commit);
            vcs.untouched().held(&store, commit)
        });
        held.is_some_and(|held| held.is_ok_and(|held| held.is_empty()))
    }
}

/// Why nobody can say, in words.
pub(crate) fn doubts(unknown: &[Doubt]) -> String {
    let why = unknown.iter().map(|doubt| match doubt {
        Doubt::Unread(unread) => match &unread.why {
            WhyUnread::CouldNotRead(why) => why.clone(),
            _ => unread.of.clone(),
        },
        Doubt::NotListed(thing) => thing.to_string(),
    });
    why.collect::<Vec<_>>().join("; ")
}
