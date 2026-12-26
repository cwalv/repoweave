//! Whose a thing is, and what becomes of it when a verb is about to change it
//! or take it away.
//!
//! [`judge`] works on what was read beforehand and does nothing itself: no
//! file, no process, no network, no clock. Whether a verb then stops over a
//! thing that is held, or leaves that one thing and goes on, is the verb's to
//! say.

pub mod change;
pub mod facts;
mod files;
mod names;
pub mod readers;
mod repositories;

use crate::vcs::{CommitId, HeldAlone, RawRefName, RemoteHandle, RestorePointMark, StoppedKind};
use change::{
    Change, CheckoutAt, ConfigAt, EntryAt, PathAt, RefAt, RegionAt, StoreAt, Thing, Words,
};
use facts::{
    unread, Facts, ListedBy, OnlyHere, OwnInStore, PlaceOf, RootEntry, Unread, WhyUnread, WrittenBy,
};
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// rwv's own, or held by a commit, or nothing there.
    Free,
    /// It goes on, and the output says so.
    Named(Vec<Noted>),
    /// What is in `kept` goes into a restore point first.
    Keep { kept: Vec<Kept>, named: Vec<Noted> },
    /// A person's, and nobody said the word for it.
    Held { by: Vec<Hold>, unknown: Vec<Doubt> },
    /// As held, for nothing says it isn't a person's.
    Unknown(Vec<Doubt>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Doubt {
    Unread(Unread),
    /// This can be left alone by itself, and the list has no line for it.
    NotListed(Thing),
}

/// What the output has to say although nothing is kept or held for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Noted {
    IgnoredGoes(PathAt),
    CloneGoes(CheckoutAt),
    LinkGoes {
        at: PathBuf,
        to: PathBuf,
    },
    EntryGoes(EntryAt),
    OwnInStoreGoes(OwnInStore),
    /// By the person's word, and no store stays that could keep it.
    GoesForGood(Persons),
    EntryGoesForGood(EntryAt),
    RecordGoes(CheckoutAt),
    RefGoes {
        gone: RefAt,
        into: RawRefName,
    },
    RestorePointGoes(RefAt),
    StaysUncommitted(PathAt),
    StaysWritable(PathAt),
    RegionStays(RegionAt),
    SubmoduleStays(CheckoutAt),
    FolderMissing(CheckoutAt),
    PinGoes(RegionAt),
    PinFollows {
        pin: RegionAt,
        to: CommitId,
    },
    TakenAlong(CommitId),
    RecordMadeAgain(change::RecordAt),
    ConfigRepaired(ConfigAt),
}

/// What a restore point takes in before it goes. A clone is no variant of it:
/// a restore point can't hold one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    GeneratedFile(PathAt),
    Region(RegionAt),
    Persons(Persons),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Persons {
    Edit(PathAt),
    /// A staged text that neither the commit nor the file has.
    StagedText(PathAt),
    Ignored(PathAt),
    Commit(HeldAlone, CommitId),
    Branch(RefAt),
    RemoteTip(CommitId),
    /// What the record of a checkout holds whose folder is gone.
    Record(CheckoutAt),
}

impl Kept {
    /// The mark of its restore point, which lets a prune take it. A region is
    /// changed by a person, never by a tool.
    pub fn mark(&self) -> Option<RestorePointMark> {
        match self {
            Self::GeneratedFile(_) => Some(RestorePointMark::Generated),
            Self::Region(_) | Self::Persons(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hold {
    Edit {
        at: PathAt,
        seen: Seen,
    },
    Ignored(PathAt),
    Region(RegionAt),
    /// A person set it to a commit, by a verb or by hand.
    Pin(RegionAt),
    /// It has both sides of a conflict.
    Unsettled(PathAt),
    /// A tool's file that rwv didn't write in this run, or that was changed
    /// before it did.
    ChangedBefore(PathAt),
    Entry(EntryAt, RootEntry),
    Clone(CheckoutAt),
    Link {
        at: CheckoutAt,
        to: PathBuf,
    },
    NoRepository(CheckoutAt),
    StoreGone(StoreAt),
    FolderMissing(CheckoutAt),
    StillStands(CheckoutAt),
    Commit(HeldAlone, CommitId),
    /// Nobody can say whether these remotes have it.
    Unconfirmed {
        held: HeldAlone,
        commit: CommitId,
        no_answer: Vec<RemoteHandle>,
    },
    PlaceOf(PlaceOf),
    Locked {
        reason: String,
    },
    Stopped(StoppedKind),
    UsedByAnotherProcess,
    OwnInStore(OwnInStore),
    /// The verb was typed for something else, and this store goes only by one
    /// that names it.
    StoreNotNamed(StoreAt),
    StandsOnIt(CheckoutAt),
    BorrowsFromIt(PathBuf),
    ListedBy(ListedBy),
    /// Git itself says the files stand where the person put them.
    MovedByThePerson,
    /// No log says where the files stand.
    NoLog,
    OnABranch(RawRefName),
    NotLanded {
        target: RawRefName,
        commits: Vec<CommitId>,
    },
    LandsIntoIt(RawRefName),
    PinnedBy {
        lock: String,
        commit: CommitId,
    },
    OnlyHomeOfAKeptVersion(RefAt),
    NotRwvs(RefAt),
    DeclaredBranch,
    Theirs(Vec<WrittenBy>),
    /// No log or restore point says whether it was ever ours.
    MaybeTheirs(CommitId),
    /// The branch it's the record of stays, or isn't in the list.
    ItsBranchStays(RawRefName),
    FromANewerRwv(change::RecordAt),
    ConfigIsSet(ConfigAt),
}

/// How git sees an edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    Changed,
    Untracked,
    Hidden,
}

/// One verdict for each change, in order.
pub fn judge(facts: &Facts, changes: &[Change], words: &Words) -> Vec<Verdict> {
    let list = List {
        facts,
        words,
        changes,
        listed: changes.iter().map(Change::thing).collect(),
        going: changes
            .iter()
            .filter(|c| c.lets_go())
            .map(Change::thing)
            .collect(),
    };
    changes.iter().map(|change| list.verdict(change)).collect()
}

impl From<Unread> for Doubt {
    fn from(unread: Unread) -> Self {
        Self::Unread(unread)
    }
}

#[derive(Debug, Default)]
struct Found {
    unknown: Vec<Doubt>,
    held: Vec<Hold>,
    kept: Vec<Kept>,
    named: Vec<Noted>,
}

impl Found {
    fn verdict(self) -> Verdict {
        if !self.held.is_empty() {
            Verdict::Held {
                by: self.held,
                unknown: self.unknown,
            }
        } else if !self.unknown.is_empty() {
            Verdict::Unknown(self.unknown)
        } else if !self.kept.is_empty() {
            Verdict::Keep {
                kept: self.kept,
                named: self.named,
            }
        } else if !self.named.is_empty() {
            Verdict::Named(self.named)
        } else {
            Verdict::Free
        }
    }

    /// One part that can't be read doesn't hide what the others say.
    fn note(&mut self, part: Result<(), Doubt>) {
        self.unknown.extend(part.err());
    }

    fn keep(&mut self, persons: Persons) {
        self.kept.push(Kept::Persons(persons));
    }

    fn persons(&mut self, let_go: bool, kept: Persons, held: Hold) {
        if let_go {
            self.keep(kept);
        } else {
            self.held.push(held);
        }
    }

    /// As [`Self::persons`], where no store stays that could keep it.
    fn persons_for_good(&mut self, let_go: bool, gone: Persons, held: Hold) {
        if let_go {
            self.named.push(Noted::GoesForGood(gone));
        } else {
            self.held.push(held);
        }
    }
}

struct List<'a> {
    facts: &'a Facts,
    words: &'a Words,
    changes: &'a [Change],
    listed: BTreeSet<Thing>,
    going: BTreeSet<Thing>,
}

impl List<'_> {
    fn verdict(&self, change: &Change) -> Verdict {
        let mut found = Found::default();
        let whole = match change {
            Change::Path(at, deed) => self.path(&mut found, at, deed),
            Change::Region(at, deed) => self.region(&mut found, at, deed),
            Change::Entry(at, deed) => self.entry(&mut found, at, *deed),
            Change::Checkout(at, deed) => self.checkout(&mut found, at, deed),
            Change::Store(at, deed) => self.store(&mut found, at, deed),
            Change::Inside(at, deed) => self.inside(&mut found, at, deed),
            Change::Ref(at, deed) => self.reference(&mut found, at, deed),
            Change::RemoteBranch(at, deed) => self.remote_branch(&mut found, at, deed),
            Change::Record(at, deed) => self.record(&mut found, at, *deed),
            Change::Config(at, deed) => {
                self.config(&mut found, at, *deed);
                Ok(())
            }
        };
        found.note(whole);
        found.verdict()
    }

    fn needs_a_line(&self, found: &mut Found, thing: Thing) {
        if !self.listed.contains(&thing) {
            found.unknown.push(Doubt::NotListed(thing));
        }
    }

    /// What only `this` holds, read with everything in mind that goes with it.
    fn only_here(&self, this: &Thing) -> Result<&OnlyHere, Doubt> {
        let only_here = self.facts.only_here.of(this)?;
        let not_counted_on = |thing: &&Thing| *thing != this && !only_here.beside.contains(*thing);
        match self.going.iter().find(not_counted_on) {
            Some(thing) => {
                let why = WhyUnread::AskedWithout(thing.clone());
                Err(unread::<OnlyHere>(this, why).into())
            }
            None => Ok(only_here),
        }
    }
}
