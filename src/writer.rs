//! The one place that makes a plan so: all of it or none, known from one
//! entry on disk, which the next command that needs anything in it ends.
//!
//! Whatever can fail by itself comes before the first ref moves: every new text
//! is laid beside its place while nothing is claimed, git locks the refs and
//! asks its hooks, the entry is written, and the files change theirs. Up to
//! there a failure leads back. Then only refs are left, and the way leads on.
//! How far a run came is read from what stands there, and noted nowhere.

pub mod afterwards;
mod aside;
mod bits;
mod by_word;
mod checkouts;
mod clones;
#[cfg(test)]
mod counted;
mod disk;
pub mod effects;
mod emptied;
pub mod entry;
mod fetched;
mod folders;
mod gits_file;
mod heads;
mod holds;
#[cfg(test)]
mod killed;
mod lays;
mod linked;
mod making;
mod moved;
#[cfg(test)]
pub(crate) mod on_disk;
#[cfg(test)]
mod outputs;
mod part;
mod records;
#[cfg(test)]
mod root_goes;
mod since;
mod starts;
pub(crate) mod stopped;

use crate::address;
use crate::durable_file::{ClaimError, ClaimFile};
use crate::liveness;
use crate::path_spelling::CanonicalPath;
use crate::plan::afterwards::Afterwards;
use crate::plan::back::{NotBack, WhyNotBack};
use crate::plan::clones::OfClone;
use crate::plan::linked::OfLinked;
use crate::plan::part::OfPart;
use crate::plan::snapshot::{isnt_there, isnt_there_alone, Relied, Snapshot};
use crate::plan::{
    self, Between, Change, Content, LeadsTo, Left, Looked, NoneBack, OfCheckout, OfFile, Plan,
    Planned, Planner, ToBring,
};
use crate::share::FilePlacement;
use crate::tree_path::TreePath;
use crate::vcs::{
    BackupName, Bits, CommitId, ConfigFile, HeldCheckout, Logged, MadeHold, OnCommit, PreparedRefs,
    RawRefName, RefMove, RefWrites, RemoteWrites, Untouched, VcsError, Which, WriteBit,
    WritesCheckouts,
};
use crate::whose::change::{CheckoutAt, PathAt, RefAt, StoreAt, Thing};
use crate::whose::facts::Unread;
use crate::workspace::WeaveRoot;
use afterwards::{After, AtWork, GoesOn, ToDo};
use aside::{Aside, Side, Swap};
use bits::OfRest;
pub(crate) use by_word::command_that_ends;
pub use by_word::{Blocked, ByWord, InTheWay, Kept, Stays, Was};
use checkouts::{beside_each_other, OfIndex, OfPath, OnDisk};
use clones::{aside_of, aside_of_folders, clone_of};
pub(crate) use disk::set_write_bit;
use disk::FileSeen;
pub(crate) use effects::Watch;
use effects::{Effects, Makes, Numbered};
use entry::{Entries, Entry, Head, HeldByGit, How, Needs, Open, TextToKeep, Unreadable, Who, Why};
use folders::{aside_of_file, swap};
pub(crate) use gits_file::run_that_laid;
use heads::Turn;
use lays::Laying;
use linked::linked_of;
use making::Made;
use part::Whole;
use serde::{Deserialize, Serialize};
use since::Since;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use stopped::OfStop;

pub(crate) const CLAIM: &str = "rwv-writing";

/// Whether `at` is in the folder of a run that some writer made for itself, and so
/// is no person's, whatever stands there.
pub(crate) fn is_aside(at: &Path) -> bool {
    Aside::around(at).is_some()
}

pub struct Writer<'a> {
    pub root: WeaveRoot,
    pub untouched: &'a dyn Untouched,
    pub refs: &'a dyn RefWrites,
    pub remotes: &'a dyn RemoteWrites,
    /// How many branches at remotes may be on their way side by side. Those of one
    /// store never are.
    pub sends_at_once: usize,
    pub files: &'a dyn WritesCheckouts,
    pub config: &'a dyn ConfigFile,
    pub watch: &'a dyn Watch,
    /// Whether the person asked for it to stop, which leads back while no ref
    /// has moved, and leaves undone what would come afterwards.
    pub stopped: &'a dyn Fn() -> bool,
}

/// A name that nothing else of rwv's has.
pub(crate) fn new_id() -> String {
    entry::new_id(entry::now_ms())
}

/// The command a plan is written for.
#[derive(Debug, Clone)]
pub struct Typed {
    pub verb: String,
    pub args: Vec<String>,
    pub workspace: PathBuf,
    /// The store that keeps the entry once it has ended, where the plan changes
    /// anything in one: `None` for a project in no repository.
    pub kept_in: Option<StoreAt>,
    pub takes_back: Option<String>,
    /// The run this command [goes on](GoesOn) from, which the one that writes this
    /// is the rest of.
    pub goes_on_from: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Way {
    On,
    Back,
    /// A person ended it where it stood.
    Neither,
}

/// What became of one thing. A change may answer more than once, for each piece
/// of it that can be left by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    pub thing: Thing,
    pub became: Became,
    /// Where it was left, and why, for a person to decide by.
    pub blocked: Option<by_word::Blocked>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Became {
    Written,
    /// It stood there before this run came to it, or somebody went on from it.
    AlreadySo,
    Left(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub id: String,
    /// What ran, with its arguments, when and where.
    pub run: String,
    pub way: Way,
    /// What closed the way on, where it went back.
    pub why: Vec<String>,
    pub told: Vec<Told>,
    /// Branches of others that stand on a commit this took a ref back from.
    pub others_on_it: Vec<String>,
    /// The store that keeps the entry with every text and commit in it, `None`
    /// where nothing in a store changed, or why none does. Without one it can't be
    /// taken back later.
    pub kept: Result<Option<StoreAt>, String>,
    /// Why the entry's file still stands, which keeps nobody from anything.
    pub file_stays: Option<String>,
    /// Texts of somebody's that lie in a folder aside and in no file a person would look in.
    pub still_aside: Vec<PathBuf>,
    /// What it did without once it had ended.
    pub left: Vec<Left>,
    /// The restore point that has what only a store's record of a checkout led to whose
    /// folder was gone, by where that stood. One whose record stays has none.
    pub restore_points: BTreeMap<CheckoutAt, BackupName>,
    /// What was to come after it, where it went on. Whoever says so to the
    /// person says it to [`Writer::told`] too.
    pub afterwards: Vec<After>,
    /// How the files of each checkout came that this very run made, but for
    /// submodules. No entry has it.
    pub placed: BTreeMap<CheckoutAt, FilePlacement>,
    /// The paths this run rewrote in each checkout it moved, for whoever
    /// shares them once the entry has ended. Nothing waits for that.
    pub moved: BTreeMap<CheckoutAt, Vec<TreePath>>,
    /// Where it was to take a whole root away and went back.
    pub root_is_back: Option<RootIsBack>,
}

/// A root that stands again, and what was typed to have it go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootIsBack {
    pub root: PathBuf,
    pub workspace: PathBuf,
    pub verb: String,
    pub args: Vec<String>,
}

impl Ended {
    /// Each text of somebody's that lies aside, after the place it stood at.
    pub(crate) fn aside(&self) -> impl Iterator<Item = (PathBuf, &Path)> {
        self.still_aside.iter().map(|lies| {
            let stood = Aside::stood_at(lies).unwrap_or_else(|| lies.clone());
            (stood, lies.as_path())
        })
    }
}

/// A change of an entry's that lies within this weave. Of a copied weave an entry names
/// the stores of the first, so only [`Writer::within_reach`] makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reached {
    change: Change,
    /// How many changes of its entry come before it.
    nth: usize,
}

impl Reached {
    pub fn change(&self) -> &Change {
        &self.change
    }

    pub(crate) fn into_change(self) -> Change {
        self.change
    }

    pub(crate) fn nth(&self) -> usize {
        self.nth
    }

    /// The same, with the files of a checkout writable or not as its role has them by
    /// now.
    #[must_use]
    pub fn by_role(mut self, bit: WriteBit) -> Self {
        match &mut self.change {
            Change::Checkout(it) => it.bit = bit,
            Change::Linked(it) => it.bit = bit,
            Change::Bits(it) => it.sides.from = bit,
            Change::Ref(_)
            | Change::File(_)
            | Change::Part(_)
            | Change::Clone(_)
            | Change::Record(_) => {}
        }
        self
    }
}

/// `T` is `None` for a plan that does nothing.
#[derive(Debug)]
pub struct Went<T = Option<Ended>> {
    /// The entries of earlier runs that were ended on the way, whatever became
    /// of this one.
    pub before: Vec<Ended>,
    /// What the last plan did without, also where it changed nothing.
    pub left: Vec<Left>,
    pub this: Outcome<T>,
    /// Where the plan has the command go on, and it can.
    pub goes_on: Option<GoesOn>,
}

#[derive(Debug)]
pub enum NotWritten {
    /// Something is no more as the plan has it. Nothing was written.
    Moved(Vec<String>),
    /// Nothing was written.
    Refused(String),
    /// Nothing could be planned.
    Unread(Unread),
    /// It was begun and all of it taken back, but for what is told as left.
    WentBack(Box<Ended>),
    /// An entry that can go neither on nor back. It stays, and keeps others
    /// from writing in what it needs.
    Stuck {
        id: String,
        /// The command that ends it where everything stands.
        to_end: String,
        run: String,
        why: Vec<String>,
        told: Vec<Told>,
    },
    Unreadable(Box<Unreadable>),
}

pub type Outcome<T> = Result<T, NotWritten>;

enum Stands {
    From,
    /// `ours` is whether this run brought it there.
    To {
        ours: bool,
    },
    /// This run brought it there and somebody moved it since, wherever to.
    Beyond,
    /// Nothing stands there, for this run took it and put nothing yet.
    Between,
    Theirs(String),
    /// It can't be read, and counts as theirs until it can.
    Unread(String),
    /// Nothing can be done there, on or back.
    OutOfReach(String),
}

impl Stands {
    fn moved_by_us(&self) -> bool {
        matches!(self, Self::To { ours: true } | Self::Beyond)
    }
}

struct RefsRead<'e> {
    now: Snapshot<'e>,
    logged: BTreeMap<&'e RefAt, Result<Logged, String>>,
}

/// An entry with whether its file stands.
struct Doing {
    entry: Entry,
    published: bool,
    /// What this very run is to do once it's written.
    afterwards: Vec<Afterwards>,
}

/// Every new text of a plan beside its place, by the entry that is to come.
struct Laid {
    id: String,
    files: Vec<OfFile>,
    checkouts: Vec<OfCheckout>,
    parts: Vec<OfPart>,
    bits: Vec<OfRest>,
    linked: Vec<OfLinked>,
    clones: Vec<OfClone>,
    /// Which each of these is.
    which: RefCell<Vec<Which>>,
    placed: RefCell<BTreeMap<CheckoutAt, FilePlacement>>,
    entered: Cell<bool>,
}

struct Run<'r, 'a> {
    writer: &'r Writer<'a>,
    effects: Effects<'r>,
    entries: Entries,
    /// The folders aside this run made, each claimed for as long as it needs it.
    asides: RefCell<BTreeMap<Aside, ClaimFile>>,
    /// The stores this run asked to keep a new checkout.
    laid_in: RefCell<BTreeSet<StoreAt>>,
    laying: RefCell<Option<Laying>>,
    unread_notes: RefCell<Vec<Left>>,
    still_aside: RefCell<Vec<PathBuf>>,
    to_do: RefCell<Vec<ToDo>>,
    held: RefCell<Claims>,
    held_checkouts: RefCell<Vec<HeldCheckout>>,
    /// How the files stand whose write bit changes, by the look under the
    /// claims, until this run changes the first.
    looked: RefCell<BTreeMap<CheckoutAt, Bits>>,
}

#[derive(Default)]
struct Claims(Vec<ClaimFile>);

#[derive(Default)]
struct Steps {
    /// Whether a ref had moved before these.
    refs_moved: bool,
    files: Vec<(usize, Piece)>,
    parts: Vec<(usize, OfPart)>,
    refs: Vec<Together>,
    turns: Vec<Turn>,
    stops: Vec<(usize, OfStop)>,
    since: BTreeMap<CheckoutAt, Since>,
    /// The checkouts these make, take away or have on something else. Before and
    /// after its move a ref may be in use there.
    linked: BTreeSet<CheckoutAt>,
}

impl Steps {
    /// A store that is asked for two of these at once refuses the second.
    fn moves(&mut self, n: usize, one: RefMove, checkout: Option<CheckoutAt>) {
        let store = one.at.store().clone();
        let is_with = |of: &&mut Together| of.store == store;
        let together = match self.refs.iter_mut().find(is_with) {
            Some(together) => together,
            None => {
                let moves = Vec::new();
                self.refs.push(Together { store, moves });
                self.refs.last_mut().expect("it was pushed above")
            }
        };
        together.moves.push((n, (one, checkout)));
    }
}

/// Refs of a store that the VCS moves in one go, each with the one checkout on
/// it.
struct Together {
    store: StoreAt,
    moves: Vec<(usize, (RefMove, Option<CheckoutAt>))>,
}

fn moving(refs: &[Together], which: impl Fn(&RefMove) -> bool) -> Vec<(RefAt, Option<CheckoutAt>)> {
    let moves = refs.iter().flat_map(|of| &of.moves);
    let moves = moves.filter(|(_, (one, _))| which(one));
    let moves = moves.map(|(_, (one, checkout))| (one.at.clone(), checkout.clone()));
    moves.collect()
}

/// What of a change stands or is left by itself.
#[derive(Clone)]
enum Piece {
    Ref(Between<RefAt, Option<CommitId>>, Option<CheckoutAt>),
    /// The HEAD of a checkout that goes to another branch, or onto none, and who else
    /// was on which as it left that.
    Head(
        Between<RefAt, OnCommit>,
        CheckoutAt,
        BTreeMap<CheckoutAt, RawRefName>,
    ),
    File(OfFile),
    Path(OfPath),
    Index(OfIndex),
    Part(OfPart),
    Clone(OfClone),
    Linked(OfLinked),
    Bits(OfRest),
    Stop(OfStop),
}

impl Piece {
    fn thing(&self) -> Thing {
        match self {
            Self::Ref(it, _) => Thing::Ref(it.at.clone()),
            Self::Head(it, ..) => Thing::Ref(it.at.clone()),
            Self::File(it) => it.sides.at.thing(),
            Self::Path(it) => Thing::Path(it.at.clone()),
            Self::Index(it) => Thing::Checkout(it.checkout().clone()),
            Self::Part(it) => it.sides.at.thing(),
            Self::Clone(it) => it.thing(),
            Self::Linked(it) => it.thing(),
            Self::Bits(it) => it.of.thing(),
            Self::Stop(it) => Thing::Checkout(it.at.clone()),
        }
    }

    /// From where to where, for a person.
    fn sides(&self) -> (String, String) {
        match self {
            Self::Ref(it, _) => Change::Ref(it.clone()).sides(),
            Self::Head(it, ..) => (heads::said(&it.from), heads::said(&it.to)),
            Self::File(it) => Change::<CommitId>::File(it.clone()).sides(),
            Self::Path(it) => it.told(),
            Self::Part(it) => Change::<CommitId>::Part(it.clone()).sides(),
            Self::Index(_) => ("its index".to_owned(), "the new one".to_owned()),
            Self::Clone(it) => it.said(),
            Self::Linked(it) => it.said(),
            Self::Bits(it) => it.of.said(),
            Self::Stop(it) => it.said(),
        }
    }

    /// Whether the run is on its way once this is, and not to be led back by its files
    /// alone.
    fn decides(&self) -> bool {
        self.leads().is_some() || matches!(self, Self::Stop(_))
    }

    fn as_ref(&self) -> Option<&Between<RefAt, Option<CommitId>>> {
        match self {
            Self::Ref(it, _) => Some(it),
            _ => None,
        }
    }

    /// The ref or HEAD that it moves, and where to.
    fn leads(&self) -> Option<(&RefAt, Option<&CommitId>)> {
        match self {
            Self::Ref(it, _) => Some((&it.at, it.to.as_ref())),
            Self::Head(it, ..) => Some((&it.at, Some(&it.to.commit))),
            _ => None,
        }
    }
}

impl Entry {
    fn pieces(&self) -> Vec<Piece> {
        let (mut on_disk, mut pieces) = (self.on_disk.iter(), Vec::new());
        for change in &self.changes {
            let of_disk = match change {
                Change::Checkout(_) => on_disk.next(),
                _ => None,
            };
            let [before, after] = self.pieces_of(change, of_disk);
            pieces.extend(before);
            if let (Change::Checkout(it), Some(on_disk)) = (change, of_disk) {
                let paths = checkouts::paths_of(it, on_disk).into_iter();
                pieces.extend(paths.map(Piece::Path));
            }
            pieces.extend(after);
        }
        pieces
    }

    /// Those that are no file of a checkout, of which there can be many, each with its
    /// number among [`pieces`](Self::pieces).
    fn pieces_but_paths(&self) -> Vec<(usize, Piece)> {
        let (mut on_disk, mut pieces) = (self.on_disk.iter(), Vec::new());
        let mut next = 0;
        for change in &self.changes {
            let of_disk = match change {
                Change::Checkout(_) => on_disk.next(),
                _ => None,
            };
            let [before, after] = self.pieces_of(change, of_disk);
            let paths = of_disk.map_or(0, |on_disk| on_disk.paths().count());
            for (skipped, of) in [(0, before), (paths, after)] {
                next += skipped;
                let count = of.len();
                pieces.extend((next..).zip(of));
                next += count;
            }
        }
        pieces
    }

    /// Those of `change` but for its files, which come between the two.
    fn pieces_of(&self, change: &Change, on_disk: Option<&OnDisk>) -> [Vec<Piece>; 2] {
        let (mut pieces, mut after) = (Vec::new(), Vec::new());
        match change {
            Change::Ref(it) => pieces.push(Piece::Ref(it.clone(), None)),
            Change::File(it) => pieces.push(Piece::File(it.clone())),
            Change::Part(it) => pieces.push(Piece::Part(it.clone())),
            Change::Clone(it) => pieces.push(Piece::Clone(it.clone())),
            Change::Linked(it) => pieces.push(Piece::Linked(it.clone())),
            // Nothing of it goes before the entry has ended.
            Change::Record(_) => {}
            Change::Bits(it) => {
                pieces.push(Piece::Bits(OfRest::beside(it, &self.changes)));
            }
            Change::Checkout(it) => {
                if it.switches() {
                    let sides = Between {
                        at: it.its_head(),
                        from: it.head.from.clone(),
                        to: it.head.to.clone(),
                    };
                    pieces.push(Piece::Head(sides, it.at.clone(), it.others.clone()));
                } else if it.head.from != it.head.to {
                    let sides = Between {
                        at: it.moves(),
                        from: Some(it.head.from.commit.clone()),
                        to: Some(it.head.to.commit.clone()),
                    };
                    pieces.push(Piece::Ref(sides, Some(it.at.clone())));
                }
                if let Some(on_disk) = on_disk {
                    let index = checkouts::index_of(it, on_disk);
                    after.push(Piece::Index(index.clone()));
                    let stop = it.ends.clone().map(|stop| OfStop {
                        at: it.at.clone(),
                        stop,
                        index,
                    });
                    after.extend(stop.map(Piece::Stop));
                }
            }
        }
        [pieces, after]
    }
}

/// What of a [`Writer`] several threads share.
#[derive(Clone, Copy)]
struct Asks<'a> {
    untouched: &'a dyn Untouched,
    refs: &'a dyn RefWrites,
    files: &'a dyn WritesCheckouts,
    config: &'a dyn ConfigFile,
}

impl<'a> Asks<'a> {
    fn snapshot(&self) -> Snapshot<'a> {
        Snapshot::of(self.untouched, self.refs, self.files, self.config)
    }

    /// A checkout that goes to one of `refs` between this and git's own move of
    /// it isn't seen, as git's own command doesn't see it.
    fn in_their_checkouts(
        &self,
        refs: &[(RefAt, Option<CheckoutAt>)],
        linked: &BTreeSet<CheckoutAt>,
    ) -> Result<(), String> {
        let now = self.snapshot();
        for (at, stays_in) in refs {
            let mut in_use = now.in_use(at).map_err(|unread| why_unread(&unread))?;
            in_use.retain(|at| !linked.contains(&plan::snapshot::checkout_named(at)));
            let why = match (stays_in, in_use.first()) {
                (Some(checkout), _) => isnt_there_alone(at, &in_use, checkout),
                (None, Some(checkout)) => Some(format!("is in use in {checkout}")),
                (None, None) => None,
            };
            if let Some(why) = why {
                return Err(format!("{at} {why}"));
            }
        }
        Ok(())
    }
}

impl<'a> Writer<'a> {
    pub fn snapshot(&self) -> Snapshot<'a> {
        self.asks().snapshot()
    }

    fn asks(&self) -> Asks<'a> {
        Asks {
            untouched: self.untouched,
            refs: self.refs,
            files: self.files,
            config: self.config,
        }
    }

    /// The entries that stand open, for a command that needs nothing in them,
    /// and those that have ended and [owe](Self::owed_by) something nobody is
    /// known to do. One that another goes on from is that one's to tell of.
    pub fn open(&self) -> std::io::Result<Open> {
        let mut open = self.entries().open()?;
        let entries = &mut open.entries;
        let stood_for = entries.iter().filter_map(|it| it.goes_on_from.clone());
        let stood_for: BTreeSet<String> = stood_for.collect();
        entries.retain(|entry| {
            let is_told_of =
                || !stood_for.contains(entry.id()) && self.at_work(entry) != AtWork::Yes;
            entry.ended.is_none() || is_told_of()
        });
        Ok(open)
    }

    /// Whether the next command that writes takes `entry` back: one that its store
    /// keeps has ended, though its file doesn't say so yet.
    pub(crate) fn is_to_go_back(&self, entry: &Entry) -> bool {
        entry.called_off && entry.ended.is_none() && matches!(self.run().kept(entry), Ok(None))
    }

    /// What `store` keeps of the runs that ended, the newest first, with what
    /// another release wrote and this one can't read named in its place.
    pub fn ended(&self, store: &StoreAt) -> Result<Vec<Result<Entry, Why>>, VcsError> {
        let texts = self.refs.held_texts(store)?.into_iter();
        let entries = texts.filter(|text| text.starts_with('{'));
        let root = self.root.as_path();
        Ok(entries
            .map(|text| entry::parse(text.as_bytes(), root))
            .collect())
    }

    /// Those of [`ended`](Self::ended) that can be taken back.
    pub fn finished(&self, store: &StoreAt) -> Result<Vec<Result<Entry, Why>>, VcsError> {
        let went_on = |entry: &Entry| {
            entry.ended.as_ref().is_some_and(|how| how.way == Way::On) && !entry.changes.is_empty()
        };
        let mut ended = self.ended(store)?;
        ended.retain(|entry| entry.as_ref().map_or(true, went_on));
        Ok(ended)
    }

    /// Bring what a plan lacks into its stores, to plan again with it, and answer
    /// what couldn't be, each with why. Each round may show what a submodule inside
    /// one lacks; where nothing came, another has no use. It writes no ref and no
    /// entry, so a plan that isn't made after all leaves only objects that nobody
    /// has: git's gc deletes those once they are old enough, by its settings.
    pub fn bring_over(&self, lacks: &[ToBring]) -> Vec<Left> {
        let run = self.run();
        let brought = lacks.iter().map(|it| {
            let files = self.files;
            let done = run.effects.make("bring a submodule's commit over", |by| {
                files.bring_over(by, &it.store, &it.from, &it.commit)
            });
            done.err().map(|why| Left {
                thing: Thing::Checkout(it.at.clone()),
                why: format!("{} couldn't be brought over: {why:#}", it.commit.short()),
            })
        });
        brought.flatten().collect()
    }

    /// The changes of `entry` that can be taken back from here, and those of another
    /// weave or of a store that is gone.
    pub fn within_reach(&self, entry: &Entry) -> (Vec<Reached>, Vec<NotBack>) {
        let (mut reached, mut out_of_reach) = (Vec::new(), Vec::new());
        for (nth, change) in entry.changes().iter().enumerate() {
            let why = match change {
                Change::File(it) => Ok(self.of_another_weave(entry, &it.sides.at.path())),
                Change::Ref(it) => self.store_out_of_reach(entry, &it.at.store().0),
                Change::Checkout(it) => self.store_out_of_reach(entry, &it.store().0),
                Change::Part(it) => match it.sides.at.store() {
                    Some(store) => self.store_out_of_reach(entry, &store.0),
                    None => Ok(self.of_another_weave(entry, &it.sides.at.file())),
                },
                Change::Bits(it) => self.store_out_of_reach(entry, &it.store.0),
                Change::Linked(it) => self.store_out_of_reach(entry, &it.store.0),
                Change::Record(it) => self.store_out_of_reach(entry, &it.store.0),
                Change::Clone(it) => self.clone_out_of_reach(entry, it),
            };
            let change = change.clone();
            match why {
                Ok(Some(why)) => out_of_reach.push(NotBack {
                    change,
                    why: WhyNotBack::OutOfReach(why),
                }),
                // What can't be read is asked again, and says so then.
                Ok(None) | Err(_) => reached.push(Reached { change, nth }),
            }
        }
        (reached, out_of_reach)
    }

    /// The plan that takes `entry` back, but for what can stay by itself.
    pub fn taking_back(&self, entry: &Entry) -> Result<Result<Plan, NoneBack>, Unread> {
        let (reached, out_of_reach) = self.within_reach(entry);
        plan::taking_back(&self.snapshot(), &reached, &out_of_reach)
    }

    fn out_of_reach(&self, entry: &Entry, piece: &Piece) -> Result<Option<String>, String> {
        let is_gone = |at: &CheckoutAt| matches!(disk::exists(&at.0), Ok(false));
        match piece {
            Piece::File(it) => Ok(self.of_another_weave(entry, &it.sides.at.path())),
            Piece::Ref(it, _) => self.store_out_of_reach(entry, &it.at.store().0),
            Piece::Path(it) => {
                let of_another = self.of_another_weave(entry, &it.at.checkout.0);
                let gone = is_gone(&it.at.checkout).then(|| "its checkout is gone".to_owned());
                Ok(of_another.or(gone))
            }
            Piece::Stop(it) => match self.store_out_of_reach(entry, &it.index.store().0)? {
                None if is_gone(&it.at) => Ok(Some("its folder is gone".to_owned())),
                why => Ok(why),
            },
            Piece::Head(it, at, _) => match self.store_out_of_reach(entry, &it.at.store().0)? {
                None if is_gone(at) => Ok(Some("its folder is gone".to_owned())),
                why => Ok(why),
            },
            Piece::Index(it) => match self.store_out_of_reach(entry, &it.store().0)? {
                None if is_gone(it.checkout()) => Ok(Some("its folder is gone".to_owned())),
                why => Ok(why),
            },
            Piece::Part(it) => match it.sides.at.store() {
                Some(store) => self.store_out_of_reach(entry, &store.0),
                None => Ok(self.of_another_weave(entry, &it.sides.at.file())),
            },
            Piece::Bits(it) => match self.store_out_of_reach(entry, &it.of.store.0)? {
                None if is_gone(&it.of.sides.at) => Ok(Some("its folder is gone".to_owned())),
                why => Ok(why),
            },
            Piece::Clone(it) => self.clone_out_of_reach(entry, it),
            Piece::Linked(it) if self.run().has_a_store(it, entry.id()) => {
                let mut places = [&it.store.0, &it.sides.at.0].into_iter();
                match places.find_map(|at| self.of_another_weave(entry, at)) {
                    None => self.run().leads_elsewhere(it, entry.id()),
                    why => Ok(why),
                }
            }
            Piece::Linked(it) => self.store_out_of_reach(entry, &it.store.0),
        }
    }

    fn clone_out_of_reach(&self, entry: &Entry, it: &OfClone) -> Result<Option<String>, String> {
        let of_another = it.places().find_map(|at| self.of_another_weave(entry, at));
        match (of_another, it.is.store()) {
            (None, Some(store)) => self.store_out_of_reach(entry, &store.0),
            (why, _) => Ok(why),
        }
    }

    fn of_another_weave(&self, entry: &Entry, at: &Path) -> Option<String> {
        let elsewhere = entry.head.is_elsewhere(at, self.root.as_path());
        elsewhere.then(|| {
            let of = entry.head.root.display();
            format!("it lies outside this weave, and the entry was written for the one at {of}")
        })
    }

    /// Why nothing of `entry` can be done in `store`, with what its git had
    /// locked there. An error where that can't be told.
    fn store_out_of_reach(&self, entry: &Entry, store: &Path) -> Result<Option<String>, String> {
        let unread = |e| format!("the store {} can't be read: {e:#}", store.display());
        let why = match self.of_another_weave(entry, store) {
            Some(why) => why,
            None if disk::is_gone(store).map_err(unread)? => "its store is gone".to_owned(),
            None => return Ok(None),
        };
        let locked = entry.git.iter().flat_map(|held| &held.files);
        let locked = locked.filter(|file| file.path.strip_prefix(store).is_ok());
        let locked: Vec<_> = locked.map(|file| file.path.display().to_string()).collect();
        Ok(Some(match locked.is_empty() {
            true => why,
            false => format!("{why}; git had locked {} for it", locked.join(", ")),
        }))
    }

    /// Make `plan` so, which lacks no text any more.
    pub fn write(&self, plan: &Plan, typed: &Typed) -> Went {
        let run = self.run();
        let (mut before, mut laid) = (Vec::new(), None);
        let has_all = match plan.to_get().first_key_value() {
            None => Ok(()),
            Some((store, texts)) => Err(refused(format!(
                "{} texts aren't in {store}, a partial clone",
                texts.len()
            ))),
        };
        let places = has_all.and_then(|()| run.begins());
        let places = places.and_then(|()| self.places(plan, typed));
        let mut this = places.and_then(|(writes, looks)| {
            let laid = run.lay_all(plan, &mut laid)?;
            run.holding(&writes, looks, &mut before, || {
                run.begin(plan, writes.clone(), typed, laid)
            })
        });
        run.let_go_of(laid);
        let goes_on = match &mut this {
            Ok(Some(ended)) => run.do_afterwards(ended),
            _ => None,
        };
        Went {
            before,
            left: run.with_unread_notes(plan.left_as_it_is()),
            this,
            goes_on,
        }
    }

    /// Make so what `planner` plans of the weave. Where something moved between
    /// its look and the writer's, it plans once more, a question of the person's
    /// too: so it does where an open entry stood in what it looked at, which is
    /// ended in between. What a partial clone lacks for the plan is fetched before
    /// that, with nothing held, and planned anew with. The commits it leads to are made
    /// first.
    pub fn write_planned<C: LeadsTo>(
        &self,
        planner: &Planner<'_, C>,
        typed: &Typed,
    ) -> Went<Planned<Option<Ended>>> {
        let run = self.run();
        let (mut before, mut laid) = (Vec::new(), None);
        if let Err(why) = run.begins() {
            return Went {
                before,
                left: Vec::new(),
                this: Err(why),
                goes_on: None,
            };
        }
        let (mut moved, mut made) = (false, Made::default());
        let mut fetched = Arc::default();
        loop {
            let now = self.snapshot().once_fetched(&fetched);
            let Looked { planned, asked } = plan::looked(&now, planner);
            if let Ok(Planned::Plan(plan)) = &planned {
                if !plan.to_get().is_empty() {
                    run.fetch(plan.to_get(), Arc::make_mut(&mut fetched));
                    if !(self.stopped)() {
                        continue;
                    }
                    run.let_go_of(laid);
                    return Went {
                        before,
                        left: Vec::new(),
                        this: Err(refused("it was stopped")),
                        goes_on: None,
                    };
                }
            }
            let left = match &planned {
                Ok(Planned::Plan(plan)) => plan.left_as_it_is(),
                _ => Vec::new(),
            };
            let planned = match planned {
                Ok(Planned::Plan(plan)) => match run.settle(&now, plan, &mut made) {
                    Ok(plan) => Ok(Planned::Plan(plan)),
                    Err(why) => {
                        run.let_go_of(laid);
                        return Went {
                            before,
                            left: run.with_unread_notes(left),
                            this: Err(why),
                            goes_on: None,
                        };
                    }
                },
                other => other.map(|other| other.map(|_| unreachable!("it's no plan"))),
            };
            let places = match &planned {
                Ok(Planned::Plan(plan)) => self.places(plan, typed),
                _ => Ok((Needs::default(), looked_at(&asked))),
            };
            let mut this = places.and_then(|(writes, looks)| {
                let laid = match &planned {
                    Ok(Planned::Plan(plan)) => Some(run.lay_all(plan, &mut laid)?),
                    _ => None,
                };
                run.holding(&writes, looks, &mut before, || {
                    let planned = match (planned, laid) {
                        (Ok(Planned::Plan(plan)), Some(laid)) => {
                            let ended = run.begin(&plan, writes.clone(), typed, laid)?;
                            return Ok(Planned::Plan(ended));
                        }
                        (other, _) => other.map(|other| other.map(|_| None)),
                    };
                    run.look_again(&asked).map_err(NotWritten::Moved)?;
                    planned.map_err(NotWritten::Unread)
                })
            });
            if moved || !matches!(this, Err(NotWritten::Moved(_))) {
                run.let_go_of(laid);
                let goes_on = match &mut this {
                    Ok(Planned::Plan(Some(ended))) => run.do_afterwards(ended),
                    _ => None,
                };
                return Went {
                    before,
                    left: run.with_unread_notes(left),
                    this,
                    goes_on,
                };
            }
            moved = true;
        }
    }

    /// End every entry that stands in the way of writing in `needs`.
    pub fn end_open_in(&self, needs: &Needs) -> Outcome<Vec<Ended>> {
        let mut before = Vec::new();
        let nothing = Needs::default();
        let run = self.run();
        run.begins()?;
        run.holding(&nothing, needs.clone(), &mut before, || Ok(()))?;
        Ok(before)
    }

    /// Where `plan` writes, and all that it looked at, the former included.
    fn places(&self, plan: &Plan, typed: &Typed) -> Outcome<(Needs, Needs)> {
        let mut writes = Needs::default();
        for change in plan.changes() {
            writes.needs(store_of(change));
        }
        afterwards::places(plan.afterwards(), &mut writes);
        if let Some(kept_in) = kept_in(plan, typed).map_err(refused)? {
            writes.stores.insert(kept_in);
        }
        if !plan.does_nothing() {
            // Whoever comes upon the first then comes upon this one too. A clone that
            // the first moved or took away has no store there any more.
            if let Some(first) = &typed.goes_on_from {
                if let Some(first) = self.entries().one(first).map_err(refused)? {
                    let mut needs = first.head.needs;
                    let stands = |store: &PathBuf| !matches!(disk::is_gone(store), Ok(true));
                    needs.stores.retain(stands);
                    writes.add(&needs);
                }
            }
        }
        let mut looks = looked_at(plan.relies_on());
        looks.add(&writes);
        Ok((writes, looks))
    }

    fn entries(&self) -> Entries {
        Entries {
            root: self.root.as_path().to_path_buf(),
        }
    }

    fn run(&self) -> Run<'_, 'a> {
        Run {
            writer: self,
            effects: Effects::new(self.watch),
            entries: self.entries(),
            asides: RefCell::default(),
            laid_in: RefCell::default(),
            laying: RefCell::default(),
            unread_notes: RefCell::default(),
            still_aside: RefCell::default(),
            to_do: RefCell::default(),
            held: RefCell::default(),
            held_checkouts: RefCell::default(),
            looked: RefCell::default(),
        }
    }

    fn entry_of(
        &self,
        plan: &Plan,
        mut needs: Needs,
        typed: &Typed,
        id: &str,
    ) -> Result<Entry, String> {
        let clones = plan.changes().iter().filter_map(clone_of);
        needs.stores.extend(clones.flat_map(OfClone::stores));
        Ok(Entry {
            head: Head {
                version: entry::VERSION,
                release: env!("CARGO_PKG_VERSION").to_owned(),
                id: id.to_owned(),
                created_ms: entry::now_ms(),
                takes_back: typed.takes_back.clone(),
                root: self.root.as_path().to_path_buf(),
                needs,
                verb: typed.verb.clone(),
                who: Who {
                    workspace: typed.workspace.clone(),
                    host: liveness::host(),
                    pid: std::process::id(),
                },
            },
            args: typed.args.clone(),
            kept_in: kept_in(plan, typed)?,
            changes: plan.changes().to_vec(),
            on_disk: Vec::new(),
            left: plan
                .left_as_it_is()
                .iter()
                .map(ToString::to_string)
                .collect(),
            afterwards: Vec::new(),
            goes_on_from: typed.goes_on_from.clone(),
            git: Vec::new(),
            called_off: plan.goes_back_where_cut_short,
            ended: None,
        })
    }
}

fn refused(why: impl fmt::Display) -> NotWritten {
    NotWritten::Refused(format!("{why:#}"))
}

/// Where the entry of `plan` is kept once it has ended: nowhere, where it changes
/// nothing in a store or only in those that come with it. The one that is named may
/// not be there yet.
fn kept_in(plan: &Plan, typed: &Typed) -> Result<Option<PathBuf>, String> {
    if !plan.changes_a_store() {
        return Ok(None);
    }
    let verb = &typed.verb;
    let Some(store) = &typed.kept_in else {
        return Err(format!(
            "internal: `rwv {verb}` changes something in a store and names none to keep its entry"
        ));
    };
    let named = CanonicalPath::of(&store.0);
    let is_named = |store: PathBuf| CanonicalPath::of(&store) == named;
    let mut clones = plan.changes().iter().filter_map(clone_of);
    match clones.find(|it| it.stores().any(is_named)) {
        Some(it) if !it.comes() => Err(format!(
            "{}: that store is to keep what this did, and so it can't go itself",
            it.thing()
        )),
        Some(_) if plan.brings_the_stores_it_changes() => Ok(None),
        Some(it) => Err(format!(
            "internal: `rwv {verb}` changes something in a store that was there, and names one \
             to keep its entry that only comes with it: {}",
            it.thing()
        )),
        None => crate::path_spelling::resolve(&store.0)
            .map(Some)
            .map_err(|e| format!("{}: {e:#}", store.0.display())),
    }
}

fn looked_at(asked: &[Relied]) -> Needs {
    let mut looks = Needs::default();
    for relied in asked {
        looks.needs(relied.store());
    }
    looks
}

fn store_of(change: &Change) -> Option<&StoreAt> {
    match change {
        Change::Ref(it) => Some(it.at.store()),
        Change::Checkout(it) => Some(it.store()),
        Change::Part(it) => it.sides.at.store(),
        Change::Bits(it) => Some(&it.store),
        // One that comes is held with its clone.
        Change::Linked(it) => it.waits_in.is_none().then_some(&it.store),
        Change::Clone(it) => it.is.store(),
        Change::Record(it) => Some(&it.store),
        Change::File(_) => None,
    }
}

fn file_of(change: &Change) -> Option<&OfFile> {
    match change {
        Change::File(it) => Some(it),
        Change::Ref(_)
        | Change::Checkout(_)
        | Change::Part(_)
        | Change::Clone(_)
        | Change::Linked(_)
        | Change::Record(_)
        | Change::Bits(_) => None,
    }
}

fn checkout_of(change: &Change) -> Option<&OfCheckout> {
    match change {
        Change::Checkout(it) => Some(it),
        Change::Ref(_)
        | Change::File(_)
        | Change::Part(_)
        | Change::Clone(_)
        | Change::Linked(_)
        | Change::Record(_)
        | Change::Bits(_) => None,
    }
}

fn part_of(change: &Change) -> Option<&OfPart> {
    match change {
        Change::Part(it) => Some(it),
        Change::Ref(_)
        | Change::File(_)
        | Change::Checkout(_)
        | Change::Clone(_)
        | Change::Linked(_)
        | Change::Record(_)
        | Change::Bits(_) => None,
    }
}

/// Those of `files` whose text lies aside as it's to stand, by their numbers. This run
/// has read them where it began the entry itself. What is changed there after that is put
/// in its place as it is, and nothing of it is lost.
fn waiting(files: &[(usize, Piece)], id: &str, on: bool, begins: bool) -> BTreeSet<usize> {
    let paths = files.iter().filter_map(|(n, piece)| match piece {
        Piece::Path(it) => Some((*n, it)),
        _ => None,
    });
    let paths: Vec<_> = paths.collect();
    if begins {
        return paths.into_iter().map(|(n, _)| n).collect();
    }
    let waits = beside_each_other(&paths, |(n, it)| it.swap(id).waits(on).then_some(*n));
    waits.into_iter().flatten().collect()
}

/// Clear what lies aside of `swap`, and answer what stays.
fn empty<S: Side>(effects: &impl Makes, swap: &Swap<'_, S>, keeps_old: bool) -> Vec<PathBuf> {
    let clear = |at: &Path| {
        let _ = effects.make("clear a text aside", |by| disk::clear(by, at));
    };
    let is = |side: Option<&S>, at: &Path| side.is_some_and(|it| it.stands_at(at) == Ok(true));
    let mut stay = Vec::new();
    if !matches!(disk::is_file(&swap.old), Ok(false)) {
        // What a kill cut off while it was kept is no whole text.
        let goes = !keeps_old || is(swap.from, &swap.at);
        match goes && (is(swap.from, &swap.old) || swap.over().is_some()) {
            true => clear(&swap.old),
            false => stay.push(swap.old.clone()),
        }
    }
    if !matches!(disk::is_file(&swap.new), Ok(false)) {
        match is(swap.to, &swap.new) || disk::is_one_file(&swap.new, &swap.at) {
            true => clear(&swap.new),
            false => {
                let kept = effects.make("keep a text of somebody's", |by| {
                    disk::put(by, &swap.new, &swap.old, None)
                });
                stay.push(kept.map_or(swap.new.clone(), |()| swap.old.clone()));
            }
        }
    }
    stay
}

/// An error where it isn't: that of a file which git doesn't have lies in no entry, and
/// so nowhere once the folder aside was cleaned away.
fn its_text_is_there(piece: &Piece, id: &str) -> Result<(), String> {
    let Piece::File(it) = piece else {
        return Ok(());
    };
    let Some(to) = it.sides.to.as_ref().filter(|to| !to.is_at_hand()) else {
        return Ok(());
    };
    let new = swap(it, id).new;
    match to.stands_at(&new) {
        Ok(true) => Ok(()),
        _ => Err(format!(
            "what was to stand there lay at {}, somebody removed it, and rwv keeps no other \
             copy of a file that git doesn't have",
            new.display()
        )),
    }
}

fn numbered<T>(all: &[T]) -> Vec<(usize, &T)> {
    all.iter().enumerate().collect()
}

impl Run<'_, '_> {
    /// Lay every new text of `plan` beside its place, which may take long and
    /// keeps nobody from anything. What was laid for the plan before stays
    /// where this one leads to the same.
    fn lay_all<'l>(&self, plan: &Plan, laid: &'l mut Option<Laid>) -> Outcome<&'l Laid> {
        let files: Vec<OfFile> = plan.changes().iter().filter_map(file_of).cloned().collect();
        let checkouts = plan.changes().iter().filter_map(checkout_of).cloned();
        let checkouts: Vec<OfCheckout> = checkouts.collect();
        let parts: Vec<OfPart> = plan.changes().iter().filter_map(part_of).cloned().collect();
        let bits = OfRest::all(plan.changes());
        let linked = plan.changes().iter().filter_map(linked_of);
        let linked = linked.filter(|it| !it.is_taken_away()).cloned();
        let linked: Vec<OfLinked> = linked.collect();
        let clones = plan.changes().iter().filter_map(clone_of);
        let clones: Vec<OfClone> = clones.filter(|it| !it.is_taken_away()).cloned().collect();
        let is_for_these = |laid: &Laid| {
            laid.files == files
                && laid.checkouts == checkouts
                && laid.parts == parts
                && laid.bits == bits
                && laid.linked == linked
                && laid.clones == clones
        };
        if laid.as_ref().is_some_and(|laid| !is_for_these(laid)) {
            self.let_go_of(laid.take());
        }
        if laid.is_none() {
            let new = laid.insert(Laid {
                id: entry::new_id(entry::now_ms()),
                files,
                checkouts,
                parts,
                bits,
                linked,
                clones,
                which: RefCell::default(),
                placed: RefCell::default(),
                entered: Cell::new(false),
            });
            self.lay_first(new, plan).map_err(refused)?;
        }
        Ok(laid.as_ref().expect("it was laid above"))
    }

    fn lay_first(&self, laid: &Laid, plan: &Plan) -> Result<(), String> {
        let of_file = |it: &OfFile| aside_of_file(it, &laid.id);
        let mut asides: BTreeSet<Aside> = laid.files.iter().map(of_file).collect();
        for it in &laid.checkouts {
            asides.extend(self.asides_of(it, &laid.id)?);
        }
        let parts = numbered(&laid.parts);
        let wholes = Whole::all(&parts, &laid.id);
        for whole in &wholes {
            self.make_its_folder(whole)?;
            asides.insert(whole.aside(&laid.id));
        }
        let mut to_part = Vec::new();
        for it in &laid.bits {
            let names = it.to_part(plan);
            if !names.is_empty() {
                asides.insert(it.aside(&laid.id));
                to_part.push((it, names));
            }
        }
        let linked = laid.linked.iter();
        asides.extend(linked.map(|it| Self::aside_of_linked(it, &laid.id)));
        let clones = laid.clones.iter();
        asides.extend(clones.filter_map(|it| aside_of_folders(it, &laid.id)));
        // A text that its person keeps out of the VCS is not to lie there for good.
        let is_told = |it: &OfFile| {
            let mut ends = [&it.sides.from, &it.sides.to].into_iter().flatten();
            ends.any(Content::is_by_digest) || !it.makes.is_empty()
        };
        let any_is_told = laid.files.iter().any(is_told) || !laid.clones.is_empty();
        if any_is_told || !laid.linked.is_empty() {
            let stores = laid.linked.iter().map(|it| self.store_now(it, &laid.id));
            self.say_it_lays(&laid.id, &asides, stores.collect())?;
        }
        asides
            .iter()
            .try_for_each(|aside| self.claim_aside(aside))?;
        for (it, names) in to_part {
            self.lay_copies(it, &names, &laid.id)?;
        }
        for it in &laid.files {
            if (self.writer.stopped)() {
                return Err("it was stopped".to_owned());
            }
            self.lay(it, &laid.id)?;
        }
        self.lay_checkouts(&laid.checkouts, &laid.id)?;
        wholes.iter().try_for_each(|whole| self.try_parts(whole))?;
        if !laid.linked.is_empty() {
            for (it, (which, came)) in laid.linked.iter().zip(self.lay_linked(laid)?) {
                laid.which.borrow_mut().push(which);
                let came = came.map(|came| (it.sides.at.clone(), came));
                laid.placed.borrow_mut().extend(came);
            }
        }
        asides.iter().try_for_each(|aside| self.finish(aside))
    }

    /// `deed` for each of `all`: each an effect of its own, in their order, for whoever
    /// sees each, else side by side as one. Of several that fail the first is told.
    fn make_each<T: Sync, R: Send>(
        &self,
        what: &str,
        all: &[T],
        deed: impl Fn(&Numbered, &T) -> Result<R, String> + Send + Sync,
    ) -> Result<Vec<R>, String> {
        if self.effects.sees_each() {
            let one_by_one = all.iter();
            return one_by_one
                .map(|one| self.effects.make(what, |by| deed(by, one)))
                .collect();
        }
        let jobs = crate::parallel::resolve_jobs(None);
        let made = self.effects.make(what, |by| {
            crate::parallel::run_in_parallel(all, jobs, |_, one| deed(by, one))
        });
        made.into_iter().collect()
    }

    fn claim_aside(&self, aside: &Aside) -> Result<(), String> {
        let said = |why: String| format!("{}: {why}", aside.dir.display());
        self.sweep_beside(aside);
        let claim = self
            .effects
            .make("make a folder aside", |by| {
                disk::make_aside(by, &aside.dir, &self.entries.root)
            })
            .map_err(|e| said(claim_failed(e)))?;
        self.asides.borrow_mut().insert(aside.clone(), claim);
        self.fill(aside).map_err(said)
    }

    fn fill(&self, aside: &Aside) -> Result<(), String> {
        let new = aside.new_texts();
        self.effects
            .make("fill it", |by| {
                disk::fill_aside(by, &aside.dir, &new, &self.entries.root)
            })
            .map_err(|e| format!("{e:#}"))
    }

    fn lay(&self, it: &OfFile, id: &str) -> Result<(), String> {
        let Some(content) = &it.sides.to else {
            return Ok(());
        };
        let new = swap(it, id).new;
        self.effects
            .make("lay a text aside", |by| {
                disk::lay(by, &new, &it.sides.at.path(), content, it.mode)
            })
            .map_err(|why| format!("{}: {why}", it.sides.at.path().display()))
    }

    fn finish(&self, aside: &Aside) -> Result<(), String> {
        let old = aside.old_texts();
        self.effects
            .make("have it whole", |by| disk::finish_aside(by, &old))
            .map_err(|e| format!("{}: {e:#}", aside.dir.display()))
    }

    /// Remove what killed runs laid beside where this one lays, for entries that
    /// never came. Outside the weave's root others may lay too, for entries that
    /// stand elsewhere, so there only what says that it's of this weave goes.
    fn sweep_beside(&self, aside: &Aside) {
        let (root, folder) = (&self.entries.root, aside.dir.parent());
        let folder = folder.unwrap_or(Path::new(""));
        let is_below = folder.strip_prefix(root).is_ok();
        for (other, id) in Aside::all_in(folder) {
            let is_open = || self.is_of(&id);
            let is_ours = self.asides.borrow().contains_key(&other);
            let is_of_weave = is_below || disk::is_of_weave(&other.dir, root);
            if is_ours || !is_of_weave || is_open() || !self.has_claimed(&other) {
                continue;
            }
            // It may have come while its run still held the claim.
            if is_open() {
                self.release_aside(&other);
                continue;
            }
            self.clear_aside(&other);
        }
    }

    /// Remove `aside`, which this run has claimed and no entry is for. Where
    /// anything was taken there it's somebody's.
    fn clear_aside(&self, aside: &Aside) {
        match aside.taken() {
            Ok(taken) if taken.is_empty() => {
                for laid in aside.all() {
                    let _ = self.effects.make("sweep what nobody waits for", |by| {
                        disk::sweep_aside(by, &laid)
                    });
                }
                self.remove_aside(aside);
            }
            taken => {
                let taken = taken.unwrap_or_else(|_| vec![aside.old_texts()]);
                self.still_aside.borrow_mut().extend(taken);
                self.release_aside(aside);
            }
        }
    }

    /// Whether an entry stands that the folders aside with `id` are for.
    fn is_of(&self, id: &str) -> bool {
        !matches!(disk::exists(&self.entries.file_of(id)), Ok(false))
    }

    /// Whether it's this run's now, which one of a live process never is.
    fn has_claimed(&self, aside: &Aside) -> bool {
        if self.asides.borrow().contains_key(aside) {
            return true;
        }
        let claim = aside.dir.join(CLAIM);
        let claim = self.effects.make("claim what lies aside", |by| {
            disk::claim_unless_held(by, &claim)
        });
        let claim = claim.map(|claim| self.asides.borrow_mut().insert(aside.clone(), claim));
        claim.is_ok()
    }

    fn release_aside(&self, aside: &Aside) {
        if let Some(claim) = self.asides.borrow_mut().remove(aside) {
            let _ = self.effects.make("release", |by| disk::release(by, claim));
        }
    }

    fn remove_aside(&self, aside: &Aside) {
        self.release_aside(aside);
        self.effects.make("remove a folder aside", |by| {
            disk::remove_aside(by, &aside.dir, &aside.all());
        });
    }

    /// Without an entry nothing was taken, and all that lies aside is new. One
    /// that has ended has let go of its own.
    fn let_go_of(&self, laid: Option<Laid>) {
        let Some(laid) = laid else { return };
        if !laid.entered.get() {
            for it in &laid.files {
                let new = swap(it, &laid.id).new;
                let _ = self.clear_if_there(&new);
            }
            self.let_go_of_checkouts(&laid);
            self.let_go_of_linked(&laid);
            for it in &laid.bits {
                self.empty_bits_aside(it, &laid.id);
            }
            for whole in Whole::all(&numbered(&laid.parts), &laid.id) {
                self.empty_parts_aside(&whole, false);
            }
        }
        let made: Vec<Aside> = self.asides.borrow().keys().cloned().collect();
        for aside in &made {
            match laid.entered.get() {
                true => self.release_aside(aside),
                false => self.remove_aside(aside),
            }
        }
        self.lays_no_more(laid.entered.get(), &made);
    }

    /// Remove what lies aside for `entry`, and answer what stays in `old/`: the
    /// texts of somebody's, and what stood where a file is left, if it's of no commit
    /// and not rwv's own, no store `keeps` the entry or a person ended it. That an
    /// entry has it tells a person nothing.
    fn empty_asides(&self, entry: &Entry, became: &[Became], keeps: bool) -> Vec<PathBuf> {
        let root = &self.entries.root;
        let (mut asides, mut stay) = (BTreeSet::new(), Vec::new());
        let by_word = matches!(&entry.ended, Some(how) if how.way == Way::Neither);
        let to_delete = self.to_delete(entry);
        let (pieces, id) = (entry.pieces(), entry.id());
        let keeps_old = |became: &Became, is_theirs: bool| {
            by_word || (is_theirs || !keeps) && matches!(became, Became::Left(_))
        };
        let of_paths = pieces.iter().zip(became);
        let of_paths = of_paths.filter_map(|(piece, became)| match piece {
            Piece::Path(it) if !entry.head.is_elsewhere(&it.at.checkout.0, root) => {
                Some((it, keeps_old(became, !it.was_committed)))
            }
            _ => None,
        });
        stay.extend(self.empty_paths(&of_paths.collect::<Vec<_>>(), id));
        for (piece, became) in pieces.iter().zip(became) {
            match piece {
                Piece::File(it) if !entry.head.is_elsewhere(&it.sides.at.path(), root) => {
                    self.clear_folders_of_file(it, id);
                    let is_theirs = !matches!(it.sides.at, plan::FileAt::Own(_));
                    let keeps_old = keeps_old(became, is_theirs);
                    stay.extend(empty(&self.effects, &swap(it, id), keeps_old));
                    asides.insert(aside_of_file(it, id));
                }
                Piece::Path(it) if !entry.head.is_elsewhere(&it.at.checkout.0, root) => {
                    asides.insert(Aside::within(&it.at.checkout.0, id));
                }
                Piece::Index(it) if !entry.head.is_elsewhere(&it.store().0, root) => {
                    stay.extend(self.let_go_of_index(it, id, by_word));
                    asides.insert(Aside::within(&it.checkout().0, id));
                }
                Piece::Bits(it) if !entry.head.is_elsewhere(&it.of.sides.at.0, root) => {
                    stay.extend(self.empty_bits_aside(it, id));
                    asides.insert(it.aside(id));
                }
                Piece::Linked(it) if !entry.head.is_elsewhere(&it.sides.at.0, root) => {
                    stay.extend(self.empty_checkout_aside(it, entry));
                    self.clear_folders(&it.sides.at.0, it.clears());
                    asides.insert(Self::aside_of_linked(it, id));
                }
                Piece::Clone(it) => {
                    self.let_go_of_records(it, entry);
                    let here = |aside: &Aside| !entry.head.is_elsewhere(&aside.dir, root);
                    asides.extend(aside_of_folders(it, id).filter(here));
                    if let Some(to) = &it.sides.to {
                        self.clear_folders(&to.0, it.folders.unwrap_or(0));
                    }
                    if let Some(from) = &it.sides.from {
                        self.clear_folders(&from.0, it.clears());
                    }
                    match self.lies_aside(it, entry) {
                        Some(lies) if to_delete.iter().any(|(_, at)| *at == lies) => {}
                        Some(lies) => stay.push(lies),
                        None => asides.extend(aside_of(it, id).filter(here)),
                    }
                }
                _ => {}
            }
        }
        self.clear_folders_of_records(entry);
        asides.extend(self.asides_of_records(entry));
        let pieces = entry.pieces();
        let parts = pieces.iter().enumerate();
        let parts = parts.filter_map(|(n, piece)| match piece {
            Piece::Part(it) => Some((n, it)),
            _ => None,
        });
        let parts = parts.filter(|(_, it)| !entry.head.is_elsewhere(&it.sides.at.file(), root));
        for whole in Whole::all(&Vec::from_iter(parts), entry.id()) {
            let is_left = |n: usize| matches!(became[n], Became::Left(_));
            let keeps_old = by_word || !keeps && whole.changes().any(is_left);
            stay.extend(self.empty_parts_aside(&whole, keeps_old));
            asides.insert(whole.aside(entry.id()));
        }
        for aside in asides.difference(&self.asides_with_more(entry)) {
            self.remove_if_ours(aside);
        }
        stay
    }

    fn remove_if_ours(&self, aside: &Aside) {
        let stands = !matches!(disk::exists(&aside.dir), Ok(false));
        if stands && self.has_claimed(aside) {
            self.remove_aside(aside);
        }
    }

    /// Each of `paths` with whether what stood there is kept.
    fn empty_paths(&self, paths: &[(&OfPath, bool)], id: &str) -> Vec<PathBuf> {
        if self.effects.sees_each() {
            let one_by_one = paths.iter();
            return one_by_one
                .flat_map(|(it, keeps_old)| empty(&self.effects, &it.swap(id), *keeps_old))
                .collect();
        }
        if paths.is_empty() {
            return Vec::new();
        }
        let stay = self.effects.make("clear the texts aside", |by| {
            beside_each_other(paths, |(it, keeps_old)| empty(by, &it.swap(id), *keeps_old))
        });
        stay.into_iter().flatten().collect()
    }

    /// Do `work` with every claim on `looks`, once the entries that stand
    /// anywhere in it have ended.
    fn holding<T>(
        &self,
        writes: &Needs,
        looks: Needs,
        before: &mut Vec<Ended>,
        work: impl FnOnce() -> Outcome<T>,
    ) -> Outcome<T> {
        let (claims, open) = self.claim_all(writes, looks)?;
        self.held.replace(claims);
        let done = self.end_all(open, before).and_then(|()| work());
        self.release(self.held.take());
        self.delete_left(before);
        self.clear_after_the_killed(before.iter().map(|it| it.id.clone()).collect());
        done
    }

    fn with_unread_notes(&self, mut left: Vec<Left>) -> Vec<Left> {
        left.append(&mut self.unread_notes.borrow_mut());
        left
    }

    /// What a killed run left goes before anything is planned or laid: a store with a
    /// record in it that lost its text can't be read.
    fn begins(&self) -> Outcome<()> {
        self.no_hook_of_ours()?;
        self.clear_after_the_killed(self.entries.with_notes());
        Ok(())
    }

    fn no_hook_of_ours(&self) -> Outcome<()> {
        match self.writer.refs.waits_for_us() {
            None => Ok(()),
            Some(rwv) => Err(refused(format!(
                "a git hook started this, and the rwv that runs the hook (process {}) is \
                 writing and waits for it to end",
                rwv.pid
            ))),
        }
    }

    /// Claims are taken in one order by every run, so an entry that needs more
    /// than `looks` has them all let go and taken again.
    fn claim_all(&self, writes: &Needs, looks: Needs) -> Outcome<(Claims, Vec<Entry>)> {
        let mut all = looks.clone();
        loop {
            let claims = self.claim(writes, &all)?;
            let mut open = match self.entries.open() {
                Ok(open) => open,
                Err(e) => {
                    self.release(claims);
                    return Err(refused(e));
                }
            };
            open.unreadable.retain(|it| it.stands_in(&looks));
            for ended in open.unreadable.extract_if(.., |it| self.ended_unread(it)) {
                // It's found so by the next command too.
                let _ = self
                    .effects
                    .make("remove the entry", |by| disk::clear(by, &ended.file));
            }
            if !open.unreadable.is_empty() {
                self.release(claims);
                return Err(NotWritten::Unreadable(Box::new(
                    open.unreadable.swap_remove(0),
                )));
            }
            open.entries.retain(|entry| entry.head.needs.meet(&looks));
            let had = all.clone();
            for entry in &open.entries {
                all.add(&entry.head.needs);
            }
            if all == had {
                return Ok((claims, open.entries));
            }
            self.release(claims);
        }
    }

    /// A folder that's looked at and that rwv can't write in is read without a
    /// claim: whether an entry can do there what it has to is told later, of
    /// that entry.
    fn claim(&self, writes: &Needs, looks: &Needs) -> Outcome<Claims> {
        let closed = |e: &std::io::Error| {
            use ErrorKind::{NotADirectory, NotFound, PermissionDenied, ReadOnlyFilesystem};
            let kinds = [
                NotADirectory,
                NotFound,
                PermissionDenied,
                ReadOnlyFilesystem,
            ];
            kinds.contains(&e.kind())
        };
        let mut places = Vec::new();
        if looks.weave {
            let dir = self.entries.dir();
            let made = self
                .effects
                .make("make the entries' folder", |by| disk::make_folder(by, &dir));
            match made {
                Ok(()) => places.push((dir, writes.weave)),
                Err(e) if closed(&e) && !writes.weave => {}
                Err(e) => return Err(refused(format!("{}: {e:#}", dir.display()))),
            }
        }
        let stores = looks.stores.iter();
        places.extend(stores.map(|store| (store.clone(), writes.stores.contains(store))));
        let mut claims = Claims(Vec::new());
        for (folder, writes) in places {
            let file = folder.join(CLAIM);
            let place = match folder == self.entries.dir() {
                true => &self.entries.root,
                false => &folder,
            };
            let tells = |held_by: &str| tell_of_a_wait(place, held_by);
            let claimed = self
                .effects
                .make("claim", |by| disk::claim_telling(by, &file, &tells));
            let why = match claimed {
                Ok(claim) => {
                    claims.0.push(claim);
                    continue;
                }
                Err(ClaimError::Io(e)) if closed(&e) && !writes => continue,
                Err(e) => claim_failed(e),
            };
            self.release(claims);
            return Err(refused(format!("{}: {why}", file.display())));
        }
        Ok(claims)
    }

    /// A claim that can't be removed is free all the same once this process
    /// has let go of it.
    fn release(&self, claims: Claims) {
        for claim in claims.0.into_iter().rev() {
            let _ = self.effects.make("release", |by| disk::release(by, claim));
        }
    }

    fn end_all(&self, open: Vec<Entry>, ended: &mut Vec<Ended>) -> Outcome<()> {
        let to_end = open.iter().filter(|entry| entry.ended.is_none());
        let all = to_end.flat_map(|entry| {
            let all = entry.changes.iter().flat_map(holds::checkouts_in);
            all.filter(|at| !entry.head.is_elsewhere(&at.0, &self.entries.root))
        });
        self.holding_checkouts(&all.collect(), || self.end_all_held(open, ended))
    }

    /// One that goes on from another ends before it, and where it goes on that
    /// other is through and told of no more.
    fn end_all_held(&self, open: Vec<Entry>, ended: &mut Vec<Ended>) -> Outcome<()> {
        let goes_on = |entry: &Entry| entry.goes_on_from.is_some();
        let (rests, others): (Vec<_>, Vec<_>) = open.into_iter().partition(goes_on);
        let first_of: BTreeMap<_, _> = rests
            .iter()
            .map(|it| (it.goes_on_from.clone(), it.id().to_owned()))
            .collect();
        let open: Vec<_> = rests.into_iter().rev().chain(others).collect();
        for entry in &open {
            self.fill_heads(entry)?;
        }
        self.mend_logs()?;
        for entry in open {
            let rest = first_of.get(&Some(entry.id().to_owned()));
            let is_through = |it: &Ended| Some(&it.id) == rest && it.way == Way::On;
            if ended.iter().any(is_through) {
                continue;
            }
            if self.has_ended(&entry, ended)? {
                continue;
            }
            let mut doing = Doing {
                entry,
                published: true,
                afterwards: Vec::new(),
            };
            let ways: &[Way] = match doing.entry.called_off {
                true => &[Way::Back],
                false => &[Way::On, Way::Back],
            };
            ended.push(self.end(&mut doing, ways, Vec::new())?);
        }
        self.clear_nobodys_locks();
        Ok(())
    }

    /// Whether everything is as it was when it was asked.
    fn look_again(&self, asked: &[Relied]) -> Result<(), Vec<String>> {
        let now = self.writer.snapshot();
        now.read_ahead(asked);
        let mut moved = Vec::new();
        for relied in asked {
            let again = now.again(relied);
            if again != *relied {
                let (was, is) = (relied.to_string(), again.to_string());
                moved.push(match was == is {
                    true => format!("{was}, and now something else in what isn't shown of it"),
                    false => format!("{was}, and now {is}"),
                });
            }
        }
        match moved.is_empty() {
            true => Ok(()),
            false => Err(moved),
        }
    }

    /// `None` where `plan` does nothing.
    fn begin(
        &self,
        plan: &Plan,
        needs: Needs,
        typed: &Typed,
        laid: &Laid,
    ) -> Outcome<Option<Ended>> {
        let all = plan.changes().iter().flat_map(holds::checkouts_in);
        self.holding_checkouts(&all.collect(), || {
            let went = self.begin_held(plan, needs, typed, laid);
            if !laid.entered.get() {
                self.unlock_all(laid);
            }
            went
        })
    }

    fn begin_held(
        &self,
        plan: &Plan,
        needs: Needs,
        typed: &Typed,
        laid: &Laid,
    ) -> Outcome<Option<Ended>> {
        self.note_answers(&laid.checkouts);
        let on_disk = self.hold_checkouts(laid).map_err(refused)?;
        self.look_again(plan.relies_on())
            .map_err(NotWritten::Moved)?;
        if plan.does_nothing() {
            return Ok(None);
        }
        if plan.writes_no_entry() {
            let ended = self.has_run_under_no_entry(plan, needs, typed, &laid.id);
            return ended.map(Some).map_err(refused);
        }
        let moves = |at: &CheckoutAt| {
            let is_at = |change: &Change| matches!(change, Change::Checkout(it) if it.at == *at);
            plan.changes().iter().any(is_at)
        };
        let looked = plan.relies_on().iter().filter_map(Relied::bits);
        let looked = looked.filter(|(at, _)| !moves(at));
        let looked = looked.map(|(at, bits)| (at.clone(), bits.clone()));
        self.looked.replace(looked.collect());
        let entry = self.writer.entry_of(plan, needs, typed, &laid.id);
        let mut entry = Entry {
            on_disk,
            ..entry.map_err(refused)?
        };
        self.lay_folders_of(&mut entry).map_err(refused)?;
        let mut which = laid.which.borrow().clone().into_iter();
        for change in &mut entry.changes {
            if let Change::Linked(it) = change {
                it.which = it.which.take().or_else(|| which.next());
            }
        }
        let afterwards = self
            .placed(plan.afterwards(), entry.id())
            .map_err(refused)?;
        entry.afterwards = afterwards.iter().map(|it| it.act.clone()).collect();
        self.ready_the_waiting(&mut entry).map_err(refused)?;
        self.keep_what_is_gone(&mut entry).map_err(refused)?;
        self.make_indexes(laid, &entry.on_disk).map_err(refused)?;
        entry.text(&self.entries.root).map_err(refused)?;
        self.hold(&entry).map_err(refused)?;
        let mut doing = Doing {
            entry,
            published: false,
            afterwards,
        };
        let standing = doing.entry.pieces().iter().map(|_| Stands::From).collect();
        let went = self.go(&mut doing, Way::On, standing);
        laid.entered.set(doing.published);
        let why = match went {
            Ok(became) => {
                let ended = self.close(&doing, Way::On, Vec::new(), became)?;
                let placed = laid.placed.take();
                let moved = laid
                    .checkouts
                    .iter()
                    .map(|it| (it.at.clone(), it.paths.keys().cloned().collect::<Vec<_>>()));
                let moved = moved.collect();
                return Ok(Some(Ended {
                    placed,
                    moved,
                    ..ended
                }));
            }
            Err(why) => why,
        };
        if !doing.published {
            return Err(NotWritten::Refused(why));
        }
        let standing = self.standing(&doing.entry).into_iter();
        let pieces = doing.entry.pieces();
        let moved = pieces.iter().zip(standing).any(|(piece, stands)| {
            piece.decides() && stands.is_ok_and(|stands| stands.moved_by_us())
        });
        let ways: &[Way] = match moved {
            true => &[Way::On, Way::Back],
            false => &[Way::Back],
        };
        let ended = self.end(&mut doing, ways, vec![why])?;
        match ended.way {
            Way::On => Ok(Some(ended)),
            Way::Back | Way::Neither => Err(NotWritten::WentBack(Box::new(ended))),
        }
    }

    /// What the entry needs and nothing else would keep is held where it is, so that
    /// it can go on, go back, and be taken back later, and so is what a remote loses
    /// afterwards. A store that it needs nothing of is left alone.
    fn hold(&self, entry: &Entry) -> Result<(), String> {
        let clones = entry.changes.iter().filter_map(clone_of);
        let go: BTreeSet<PathBuf> = clones.flat_map(OfClone::stores).collect();
        let stores = entry.head.needs.stores.difference(&go);
        let to_hold = stores.map(|store| (StoreAt(store.clone()), self.to_hold(store, entry)));
        let to_hold: Vec<_> = to_hold
            .filter(|(_, (commits, beside))| !commits.is_empty() || !beside.is_empty())
            .collect();
        let refs = self.writer.refs;
        let text = TextToKeep::held_for(entry.id());
        let holds = self.make_each(
            "make what holds the commits",
            &to_hold,
            |by, (store, (commits, beside))| {
                let made = refs.make_hold(by, store, commits, beside, text.text());
                made.map_err(|e| format!("{e:#}"))
            },
        )?;
        let holds: Vec<_> = to_hold.iter().map(|(store, _)| store).zip(holds).collect();
        if self.effects.sees_each() {
            return holds.iter().try_for_each(|(store, holds)| {
                let ready = self.ready_with(store, holds);
                let held = ready.and_then(|ready| self.commit("hold them", ready));
                held.map_err(|e| format!("{e:#}"))
            });
        }
        let held = self.make_each("hold them", &holds, |by, (store, holds)| {
            let mut each = holds.first.iter().chain([&holds.last]);
            let held = each.try_for_each(|id| refs.prepare_to_hold(by, store, id)?.commit(by));
            held.map_err(|e| format!("{e:#}"))
        });
        held.map(drop)
    }

    /// The commits of `store`, and the texts that no commit has.
    fn to_hold<'e>(
        &self,
        store: &Path,
        entry: &'e Entry,
    ) -> (BTreeSet<CommitId>, BTreeSet<&'e str>) {
        let pieces = entry.pieces_but_paths();
        let of_store = pieces.iter().filter_map(|(_, piece)| piece.as_ref());
        let of_store = of_store.filter(|it| it.at.store().0 == store);
        let checkouts = entry.changes.iter().filter_map(checkout_of);
        let checkouts = checkouts.filter(|it| it.store().0 == store);
        let ends = |it: &OfCheckout| [&it.head.from, &it.head.to].map(|on| Some(on.commit.clone()));
        let stays = checkouts.clone().flat_map(ends);
        let linked = entry.changes.iter().filter_map(linked_of);
        let linked = linked.filter(|it| it.store.0 == store);
        let (go, come): (Vec<_>, Vec<_>) = linked.partition(|it| it.is_taken_away());
        let stays = stays.chain(go.iter().map(|it| Some(it.on().commit.clone())));
        // One that comes keeps its commit itself, from before the entry stands, also for
        // a branch that comes after it. Where it's gone all the same there is nothing to
        // lose.
        let keeps = |it: &&&OfLinked| {
            let (which, on) = (it.which.as_ref(), &it.on().commit);
            let record = self.store_now(it, entry.id());
            which.is_some_and(|which| self.writer.untouched.keeps(&record, &which.id, on))
        };
        let come: BTreeSet<_> = come
            .iter()
            .filter(keeps)
            .filter_map(|it| it.branch())
            .collect();
        let is_its = |at: &RefAt| matches!(at, RefAt::Branch(at) if come.contains(at));
        // Once a restore point is dropped, what stood in a checkout is to be gone.
        let holds_it_alone = |at: &RefAt| match at {
            RefAt::RestorePoint { mark, .. } => !mark.is_some_and(|mark| mark.is_of_a_tip()),
            _ => false,
        };
        let of_store = of_store.filter(|it| !holds_it_alone(&it.at));
        let ends =
            of_store.flat_map(|it| [it.from.clone(), it.to.clone().filter(|_| !is_its(&it.at))]);
        let acts = entry.afterwards.iter();
        let of_gone = records::gone_in(entry).filter(|it| it.store.0 == store);
        let of_gone = of_gone.map(|it| it.kept.map(|kept| kept.commit));
        let commits = ends
            .chain(stays)
            .chain(of_gone)
            .flatten()
            .chain(acts.flat_map(|act| act.commits_in(store)))
            .collect();
        let beside = checkouts
            .flat_map(OfCheckout::texts_beside)
            .map(|text| text.id.as_str())
            .collect();
        (commits, beside)
    }

    /// Have all of `commits` held but for the last step, which is the answer.
    fn ready_to_hold(
        &self,
        store: &Path,
        commits: &BTreeSet<CommitId>,
        beside: &BTreeSet<&str>,
        text: &TextToKeep,
    ) -> Result<Box<dyn PreparedRefs>, VcsError> {
        let store = StoreAt(store.to_path_buf());
        let refs = self.writer.refs;
        let holds = self.effects.make("make what holds the commits", |by| {
            refs.make_hold(by, &store, commits, beside, text.text())
        })?;
        self.ready_with(&store, &holds)
    }

    fn ready_with(
        &self,
        store: &StoreAt,
        holds: &MadeHold,
    ) -> Result<Box<dyn PreparedRefs>, VcsError> {
        let refs = self.writer.refs;
        let ready = |id: &CommitId| {
            self.prepared("lock what holds them", |by| {
                refs.prepare_to_hold(by, store, id)
            })
        };
        for id in &holds.first {
            self.commit("hold them", ready(id)?)?;
        }
        ready(&holds.last)
    }

    /// Git runs from here until it's told to commit, or let go.
    fn prepared(
        &self,
        what: &str,
        prepare: impl FnOnce(&Numbered) -> Result<Box<dyn PreparedRefs>, VcsError>,
    ) -> Result<Box<dyn PreparedRefs>, VcsError> {
        let ready = self.effects.make(what, prepare)?;
        self.effects.git_runs(ready.process().pid);
        Ok(ready)
    }

    fn commit(&self, what: &str, refs: Box<dyn PreparedRefs>) -> Result<(), VcsError> {
        let process = refs.process().pid;
        let done = self.effects.make(what, |by| refs.commit(by));
        self.effects.git_ended(process);
        done
    }

    /// Try `ways` in turn until one ends the entry. Where something can't be
    /// read, neither is open.
    fn end(&self, doing: &mut Doing, ways: &[Way], mut why: Vec<String>) -> Outcome<Ended> {
        for way in ways {
            let went = self.clear_after_git(&doing.entry).and_then(|()| {
                let standing = self.standing(&doing.entry).into_iter();
                let standing = standing.collect::<Result<_, _>>()?;
                self.go(doing, *way, standing)
            });
            match went {
                Ok(became) => return self.close(doing, *way, why, became),
                Err(reason) => why.push(reason),
            }
        }
        why.dedup();
        Err(self.stuck(&doing.entry, why))
    }

    /// Wait until no git that this entry started runs, and remove what one
    /// left that was killed. A lock the entry doesn't know is somebody's, and
    /// so is one outside a weave that the entry wasn't written for.
    fn clear_after_git(&self, entry: &Entry) -> Result<(), String> {
        let root = &self.entries.root;
        for held in &entry.git {
            let files = held.files.iter();
            let files = files.filter(|file| !entry.head.is_elsewhere(&file.path, root));
            let files: Vec<&FileSeen> = files.collect();
            let gone =
                || entry.head.who.host == liveness::host() && self.writer.refs.ended(&held.process);
            let until = Instant::now() + crate::durable_file::CLAIM_WAIT;
            while files.iter().any(|file| file.stands()) && !gone() {
                if Instant::now() >= until {
                    let locks = files.iter().filter(|file| file.stands());
                    let locks: Vec<_> = locks.map(|file| file.path.display().to_string()).collect();
                    return Err(format!(
                        "the git that `rwv {}` ran (process {} on {}) had locked {}, which can be \
                         removed once no git runs there",
                        entry.head.verb,
                        held.process.pid,
                        entry.head.who.host,
                        locks.join(", ")
                    ));
                }
                std::thread::sleep(crate::durable_file::CLAIM_POLL);
            }
            for file in files.into_iter().filter(|file| file.stands()) {
                self.effects
                    .make("remove what a killed git left", |by| {
                        disk::clear(by, &file.path)
                    })
                    .map_err(|e| format!("{}: {e:#}", file.path.display()))?;
            }
        }
        Ok(())
    }

    fn standing(&self, entry: &Entry) -> Vec<Result<Stands, String>> {
        let pieces = entry.pieces();
        let read = self.refs_read(entry, &pieces);
        let stands = pieces.iter().map(|piece| self.stands(piece, entry, &read));
        stands.collect()
    }

    /// The refs of `entry` that stand and were to, with their logs.
    fn refs_read<'e>(&'e self, entry: &Entry, pieces: &'e [Piece]) -> RefsRead<'e> {
        let now = self.writer.snapshot();
        let mut led: BTreeMap<&StoreAt, Vec<(&RefAt, &CommitId)>> = BTreeMap::new();
        for piece in pieces {
            let in_reach = || matches!(self.writer.out_of_reach(entry, piece), Ok(None));
            let Some((of, Some(to))) = piece.leads() else {
                continue;
            };
            // The log of a HEAD stays, whatever branch it was put on since.
            let stands = match of {
                RefAt::Head { checkout, .. } => checkout.0.is_dir(),
                at => matches!(now.tip(at), Ok(Some(_))),
            };
            if in_reach() && stands {
                led.entry(of.store()).or_default().push((of, to));
            }
        }
        let mut logged = BTreeMap::new();
        for (store, led) in led {
            let read = self.writer.refs.logged(store, &led, entry.id());
            let said = |e: VcsError| format!("{e:#}");
            let read: Vec<Result<Logged, String>> = match read.map_err(said) {
                Ok(read) => read.into_iter().map(|one| one.map_err(said)).collect(),
                Err(why) => vec![Err(why); led.len()],
            };
            logged.extend(led.into_iter().map(|(at, _)| at).zip(read));
        }
        RefsRead { now, logged }
    }

    /// Where `piece` is on its way, as a ref's own log tells what the run of
    /// `entry` did to it. A log that has expired since names nobody, and then
    /// what the run moved counts as somebody else's; a branch it made and
    /// somebody deleted since stands where it did before, and is made again.
    fn stands(&self, piece: &Piece, entry: &Entry, read: &RefsRead<'_>) -> Result<Stands, String> {
        if let Some(why) = self.writer.out_of_reach(entry, piece)? {
            return Ok(Stands::OutOfReach(why));
        }
        let named = |stands: Result<Stands, String>| {
            let named = |why| format!("{}: {why}", piece.thing());
            Ok(match stands {
                Ok(Stands::Theirs(why)) => Stands::Theirs(named(why)),
                Ok(stands) => stands,
                Err(why) => Stands::Unread(named(format!("it can't be read: {why}"))),
            })
        };
        let logged = |at: &RefAt| match read.logged.get(at) {
            Some(Ok(logged)) => Ok(*logged),
            Some(Err(why)) => Err(format!("{} can't be read: {why}", piece.thing())),
            // A ref that goes takes its log with it.
            None => Ok(Logged::Last),
        };
        let it = match piece {
            Piece::File(it) => return named(swap(it, entry.id()).stands()),
            Piece::Path(it) => return named(it.swap(entry.id()).stands()),
            Piece::Index(it) => return named(self.index_stands(it, entry.id())),
            Piece::Part(it) => return named(self.part_stands(it, entry.id())),
            Piece::Clone(it) => return self.clone_stands(it, entry.id()),
            Piece::Linked(it) => return named(self.linked_stands(it, entry.id())),
            Piece::Bits(it) => return self.bits_stand(it, entry.id()),
            Piece::Stop(it) => return named(self.stop_stands(it, entry.id())),
            Piece::Head(it, at, _) => return named(self.head_stands(it, at, logged(&it.at)?)),
            Piece::Ref(it, _) => it,
        };
        let tip = read.now.tip_as(&it.at).map_err(|e| why_unread(&e))?;
        let logged = logged(&it.at)?;
        Ok(match tip {
            _ if logged == Logged::ThenOthers => Stands::Beyond,
            tip if tip == it.from => Stands::From,
            tip if tip == it.to => Stands::To {
                ours: logged == Logged::Last,
            },
            Some(tip) => Stands::Theirs(format!("{} was moved to {}", piece.thing(), tip.short())),
            None if matches!(it.at, RefAt::Head { .. }) => {
                Stands::Theirs(format!("{} {}", it.at, isnt_there(&it.at)))
            }
            None => Stands::Theirs(format!("{} was removed", piece.thing())),
        })
    }

    /// Bring everything to one side. An error before any ref has moved leaves
    /// files on either side and every ref where it was.
    fn go(
        &self,
        doing: &mut Doing,
        way: Way,
        standing: Vec<Stands>,
    ) -> Result<Vec<Became>, String> {
        let mut told = vec![Became::AlreadySo; standing.len()];
        let steps = self.steps(&doing.entry, way, standing, &mut told)?;
        let mut prepared = Vec::new();
        let went = self.carry_out(doing, way, steps, &mut prepared, &mut told);
        for refs in prepared {
            self.let_go(refs);
        }
        went.map(|()| told)
    }

    /// What is still to be done, or why this way is closed.
    fn steps(
        &self,
        entry: &Entry,
        way: Way,
        standing: Vec<Stands>,
        told: &mut [Became],
    ) -> Result<Steps, String> {
        let pieces = &entry.pieces()[..];
        let moved = pieces
            .iter()
            .zip(&standing)
            .any(|(piece, stands)| piece.decides() && stands.moved_by_us());
        let to_turn = heads::to_turn(pieces, &standing);
        let mut since = match way {
            Way::Back => self.written_since(pieces, &standing)?,
            Way::On | Way::Neither => BTreeMap::new(),
        };
        let mut steps = Steps {
            refs_moved: moved,
            ..Steps::default()
        };
        for (n, (piece, stands)) in pieces.iter().zip(standing).enumerate() {
            let is_ref = piece.leads().is_some();
            // Its HEAD is not to go without it.
            let waits = matches!(piece, Piece::Index(it) if to_turn.contains(it.checkout()));
            match (piece, &stands) {
                (Piece::Index(it), _) if since.contains_key(it.checkout()) => continue,
                (Piece::Path(it), Stands::To { ours: true }) => {
                    let since = since.get(&it.at.checkout);
                    if since.is_some_and(|since| since.took_in(&it.at.path)) {
                        if !it.was_committed {
                            let why = "what stood there before was committed nowhere";
                            told[n] = Became::Left(why.to_owned());
                        }
                        continue;
                    }
                }
                (Piece::Path(it), Stands::Between) => {
                    if let Some(since) = since.get_mut(&it.at.checkout) {
                        since.comes_back(&it.at.path);
                    }
                }
                _ => {}
            }
            match (way, stands) {
                (Way::Neither, _) => continue,
                (Way::Back, Stands::To { ours: true } | Stands::Between)
                    if matches!(piece, Piece::Stop(_)) =>
                {
                    let (from, _) = piece.sides();
                    return Err(format!("{from} in {} was taken away", piece.thing()));
                }
                (Way::On, Stands::From)
                | (Way::Back, Stands::To { ours: true })
                | (_, Stands::Between) => {}
                (Way::On, Stands::To { .. } | Stands::Beyond) | (Way::Back, Stands::From) => {
                    continue
                }
                (Way::Back, Stands::To { ours: false }) => {
                    told[n] = Became::Left("somebody else brought it there".to_owned());
                    continue;
                }
                (Way::Back, Stands::Beyond) if is_ref => {
                    return Err(format!("somebody went on from {}", piece.thing()))
                }
                (Way::Back, Stands::Beyond) => {
                    told[n] = Became::Left("somebody changed it since".to_owned());
                    continue;
                }
                (Way::On, Stands::Theirs(why) | Stands::Unread(why))
                    if is_ref || waits || !moved =>
                {
                    return Err(why)
                }
                (_, Stands::Theirs(why) | Stands::Unread(why) | Stands::OutOfReach(why)) => {
                    told[n] = Became::Left(why);
                    continue;
                }
            };
            match piece.clone() {
                Piece::Part(it) => steps.parts.push((n, it)),
                Piece::Stop(it) => steps.stops.push((n, it)),
                Piece::Head(it, at, others) => {
                    let turn = heads::turn_of(&mut steps.turns, at);
                    (turn.head, turn.others) = (Some((n, it)), others);
                }
                Piece::Index(it) if it.is_of_a_switch() => {
                    let turn = heads::turn_of(&mut steps.turns, it.checkout().clone());
                    turn.index = Some((n, it));
                }
                Piece::Ref(it, checkout) => {
                    let it = match way {
                        Way::On => it,
                        Way::Back | Way::Neither => it.reversed(),
                    };
                    let one = RefMove {
                        at: it.at,
                        from: it.from,
                        to: it.to,
                    };
                    steps.moves(n, one, checkout);
                }
                file => steps.files.push((n, file)),
            }
        }
        if way == Way::Back {
            steps.files.reverse();
        }
        steps.since = since;
        for piece in pieces {
            let Piece::Linked(it) = piece else { continue };
            steps.linked.insert(it.sides.at.clone());
            // In a copy of a weave the record is of one that isn't ours to look at,
            // and a branch of our store is made all the same.
            if way == Way::On {
                steps.linked.extend(self.recorded_elsewhere(it));
            }
        }
        steps
            .linked
            .extend(records::still_gone(entry, &self.entries.root));
        let turning = steps.turns.iter().map(|turn| turn.at.clone());
        steps.linked.extend(turning);
        // One that is made has no other name yet that a checkout could be on.
        let stands = |one: &RefMove| one.from.is_some();
        self.writer
            .asks()
            .in_their_checkouts(&moving(&steps.refs, stands), &steps.linked)?;
        Ok(steps)
    }

    fn carry_out(
        &self,
        doing: &mut Doing,
        way: Way,
        mut steps: Steps,
        prepared: &mut Vec<Box<dyn PreparedRefs>>,
        told: &mut [Became],
    ) -> Result<(), String> {
        let why = match way {
            Way::On => format!("rwv {}, {}", doing.entry.head.verb, doing.entry.id()),
            Way::Back | Way::Neither => {
                format!(
                    "rwv {}, taken back, {}",
                    doing.entry.head.verb,
                    doing.entry.id()
                )
            }
        };
        let stops = std::mem::take(&mut steps.stops);
        let begins = way == Way::On && !doing.published;
        if begins {
            self.keep_old_tips(&doing.entry)?;
        }
        let id = doing.entry.id().to_owned();
        let [before, after] = heads::around_the_turns(steps.refs, &steps.turns, way);
        self.prepare_all(&before, &why, prepared)?;
        self.publish(doing, prepared)?;
        if way == Way::On {
            let waits = waiting(&steps.files, &id, true, begins);
            self.write_files(doing, &steps.files, &waits, steps.refs_moved, told)?;
            self.write_parts(doing, &steps.parts, steps.refs_moved, told)?;
        }
        self.move_refs(prepared, before, &steps.linked, told)?;
        self.turn_all(&steps.turns, way, [&id, &why], told)?;
        self.prepare_all(&after, &why, prepared)?;
        self.publish(doing, prepared)?;
        self.move_refs(prepared, after, &steps.linked, told)?;
        match way {
            Way::On => self.end_stops(&stops, told),
            Way::Neither => Ok(()),
            Way::Back => {
                let waits = waiting(&steps.files, &id, false, false);
                for (n, piece) in &steps.files {
                    let back = self.change(piece, &id, false, waits.contains(n));
                    told[*n] = match back {
                        Ok(()) => Became::Written,
                        Err(why) => Became::Left(self.not_put_back(piece, &id, why)),
                    };
                }
                self.take_parts_back(&id, &steps.parts, told);
                self.settle_since(steps.since, &doing.entry, told);
                Ok(())
            }
        }
    }

    fn prepare_all(
        &self,
        refs: &[Together],
        why: &str,
        prepared: &mut Vec<Box<dyn PreparedRefs>>,
    ) -> Result<(), String> {
        for of in refs {
            let moves: Vec<_> = of.moves.iter().map(|(_, one)| one.clone()).collect();
            let ready = self.prepared("prepare the refs", |by| {
                self.writer.refs.prepare(by, &of.store, &moves, why)
            });
            prepared.push(ready.map_err(|e| format!("{e:#}"))?);
        }
        Ok(())
    }

    /// Write the entry with the locks git holds now. Where it holds none, those
    /// of a git that has ended can stay in it, and a full disk is in no one's way.
    fn publish(&self, doing: &mut Doing, prepared: &[Box<dyn PreparedRefs>]) -> Result<(), String> {
        if doing.published && prepared.is_empty() {
            return Ok(());
        }
        let mut git = Vec::new();
        for refs in prepared {
            let mut files = Vec::new();
            for file in refs.files() {
                let seen = FileSeen::of(file);
                let seen = seen.map_err(|e| format!("{}: {e:#}", file.display()))?;
                files.extend(seen);
            }
            git.push(HeldByGit {
                process: refs.process().clone(),
                files,
            });
        }
        if doing.published && git == doing.entry.git {
            return Ok(());
        }
        let host = liveness::host();
        let mut entry = doing.entry.clone();
        entry.git = git;
        entry.head.who.host = host;
        if doing.published {
            return self.write_again(doing, entry);
        }
        let text = entry.text(&self.entries.root);
        let text = text.map_err(|e| format!("{e:#}"))?;
        let (dir, file) = (self.entries.dir(), self.entries.file_of(entry.id()));
        self.effects
            .make("make the entries' folder", |by| disk::make_folder(by, &dir))
            .map_err(|e| format!("{}: {e:#}", dir.display()))?;
        self.effects
            .make("sweep what killed runs left", |by| disk::sweep(by, &dir));
        self.effects
            .make("write the entry", |by| {
                disk::publish_entry(by, &file, &text, entry::has_a_secret(&text))
            })
            .map_err(|e| format!("{}: {}", file.display(), disk::said(&e)))?;
        doing.entry = entry;
        doing.published = true;
        Ok(())
    }

    fn write_again(&self, doing: &mut Doing, entry: Entry) -> Result<(), String> {
        self.write_over(&entry)?;
        doing.entry = entry;
        Ok(())
    }

    fn write_over(&self, entry: &Entry) -> Result<(), String> {
        let text = entry.text(&self.entries.root);
        let text = text.map_err(|e| format!("{e:#}"))?;
        let file = self.entries.file_of(entry.id());
        self.effects
            .make("write the entry again", |by| {
                disk::publish_entry_again(by, &file, &text, entry::has_a_secret(&text))
            })
            .map_err(|e| format!("{e:#}"))
    }

    /// Where the person stopped it, the entry says so before anything goes
    /// back. One that can't be written goes back all the same.
    fn unless_stopped(&self, doing: &mut Doing, moved: bool) -> Result<(), String> {
        if moved || !(self.writer.stopped)() {
            return Ok(());
        }
        let mut entry = doing.entry.clone();
        entry.called_off = true;
        let _ = self.write_again(doing, entry);
        Err("it was stopped".to_owned())
    }

    fn nothing_is_in_the_way(&self, at: &PathAt) -> Result<(), String> {
        let why = self.writer.files.in_the_way(&at.checkout, &at.path);
        why.map_or(Ok(()), Err)
    }

    /// `waits` is whether what is to stand there was read and is what it's to be.
    fn change(&self, piece: &Piece, id: &str, on: bool, waits: bool) -> Result<(), String> {
        match piece {
            Piece::File(it) => {
                if let Some(at) = it.sides.at.in_its_root() {
                    self.nothing_is_in_the_way(&at)?;
                }
                if !on {
                    self.lay_what_stood(it, id)?;
                    return swap(it, id).back(&self.effects, waits);
                }
                self.bring_folders(&it.sides.at.path(), &aside_of_file(it, id), it.folders)?;
                swap(it, id).on(&self.effects, waits)
            }
            Piece::Path(it) => {
                self.nothing_is_in_the_way(&it.at)?;
                match on {
                    true => it.swap(id).on(&self.effects, waits),
                    false => it.swap(id).back(&self.effects, waits),
                }
            }
            Piece::Index(it) if on => self.index_on(it, id),
            Piece::Index(it) => it.put_back(&self.effects, id),
            Piece::Bits(it) if on => self.bring_bits(it, id, it.of.sides.to),
            Piece::Bits(it) => self.bring_bits(it, id, it.of.sides.from),
            Piece::Clone(it) if on => self.carry_clone(it, id, Way::On),
            Piece::Clone(it) => self.carry_clone(it, id, Way::Back),
            Piece::Linked(it) if on => self.carry_linked(it, id, Way::On),
            Piece::Linked(it) => self.carry_linked(it, id, Way::Back),
            Piece::Ref(..) => unreachable!("the VCS moves the refs"),
            Piece::Head(..) => unreachable!("it turns with its index"),
            Piece::Stop(_) => unreachable!("it goes after all else"),
            Piece::Part(_) => unreachable!("all parts of a file are one writing of it"),
        }
    }

    /// Before the first ref has moved a file that fails leads back. After it
    /// that one file is left.
    fn write_files(
        &self,
        doing: &mut Doing,
        files: &[(usize, Piece)],
        waits: &BTreeSet<usize>,
        moved: bool,
        told: &mut [Became],
    ) -> Result<(), String> {
        let id = doing.entry.id().to_owned();
        if !moved {
            for (_, piece) in files {
                let is_there = its_text_is_there(piece, &id);
                is_there.map_err(|why| format!("{}: {why}", piece.thing()))?;
            }
        }
        let laid = self.lay_what_is_gone(&doing.entry, files);
        let mut put = Vec::new();
        for (n, piece) in files {
            self.unless_stopped(doing, moved)?;
            let named = |why| format!("{}: {why}", piece.thing());
            let on = |()| {
                self.change(piece, &id, true, waits.contains(n))
                    .map_err(named)
            };
            let is_there = |()| its_text_is_there(piece, &id);
            match laid.clone().and_then(is_there).and_then(on) {
                Ok(()) => put.push(*n),
                Err(why) if moved => told[*n] = Became::Left(why),
                Err(why) => return Err(why),
            }
        }
        self.unless_stopped(doing, moved)?;
        for n in put {
            told[n] = Became::Written;
        }
        Ok(())
    }

    fn write_parts(
        &self,
        doing: &mut Doing,
        parts: &[(usize, OfPart)],
        moved: bool,
        told: &mut [Became],
    ) -> Result<(), String> {
        let id = doing.entry.id().to_owned();
        let parts: Vec<_> = parts.iter().map(|(n, it)| (*n, it)).collect();
        for whole in Whole::all(&parts, &id) {
            self.unless_stopped(doing, moved)?;
            match self.bring_parts(&whole, &id, Way::On, moved) {
                Ok(each) => each.into_iter().for_each(|(n, became)| told[n] = became),
                Err(why) if moved => whole
                    .changes()
                    .for_each(|n| told[n] = Became::Left(why.clone())),
                Err(why) => return Err(why),
            }
        }
        self.unless_stopped(doing, moved)
    }

    fn take_parts_back(&self, id: &str, parts: &[(usize, OfPart)], told: &mut [Became]) {
        let parts: Vec<_> = parts.iter().map(|(n, it)| (*n, it)).collect();
        for whole in Whole::all(&parts, id) {
            match self.bring_parts(&whole, id, Way::Back, true) {
                Ok(each) => each.into_iter().for_each(|(n, became)| told[n] = became),
                Err(why) => whole.each().for_each(|(n, it)| {
                    let piece = Piece::Part(it.clone());
                    told[n] = Became::Left(self.not_put_back(&piece, id, why.clone()));
                }),
            }
        }
    }

    /// `why`, with whose text stands there where it's the run's own, which the next
    /// command takes for an edit, and with what brings the older one back.
    fn not_put_back(&self, piece: &Piece, id: &str, why: String) -> String {
        let (stands, line) = match piece {
            Piece::File(it) => (swap(it, id).stands(), None),
            Piece::Path(it) => (it.swap(id).stands(), it.line_back()),
            Piece::Part(it) => (self.part_stands(it, id), None),
            _ => return why,
        };
        let whose = match stands {
            Ok(Stands::To { ours: true }) => "what stands there is rwv's, not yours",
            Ok(Stands::Between) => "nothing stands there now",
            _ => return why,
        };
        let (before, _) = piece.sides();
        let none_stood = before == "nothing";
        let back = match line {
            Some(line) => {
                let does = match none_stood {
                    true => "removes it",
                    false => "brings back what stood before",
                };
                format!(". Once nothing is in the way there, this {does}: `{line}`")
            }
            None if none_stood || matches!(piece, Piece::Part(_)) => format!(" (before: {before})"),
            None => String::new(),
        };
        format!("{why}; {whose}{back}")
    }

    /// Somebody may have cleaned away what a killed run had laid. The entry has
    /// every text but those it has by their digests, which stay gone.
    fn lay_what_is_gone(&self, entry: &Entry, pieces: &[(usize, Piece)]) -> Result<(), String> {
        let id = entry.id();
        let files = pieces.iter().filter_map(|(_, piece)| match piece {
            Piece::File(it) => Some((aside_of_file(it, id), it)),
            _ => None,
        });
        let files: Vec<(Aside, &OfFile)> = files.filter(|(aside, _)| !aside.is_whole()).collect();
        let mut asides: BTreeSet<Aside> = files.iter().map(|(aside, _)| aside.clone()).collect();
        let to_lay = |it: &&OfCheckout| {
            let of_it =
                |piece: &Piece| matches!(piece, Piece::Path(path) if path.at.checkout == it.at);
            pieces.iter().any(|(_, piece)| of_it(piece)) && !Aside::within(&it.at.0, id).is_whole()
        };
        for it in entry.changes.iter().filter_map(checkout_of).filter(to_lay) {
            let aside = Aside::within(&it.at.0, id);
            let new = aside.new_texts();
            self.effects
                .make("sweep what a kill cut off", |by| {
                    disk::sweep_aside(by, &new)
                })
                .and_then(|()| {
                    self.effects
                        .make("make a folder", |by| disk::make_folder(by, &new))
                })
                .map_err(|e| format!("{}: {e:#}", aside.dir.display()))?;
            self.fill(&aside)?;
            self.lay_checkouts(std::slice::from_ref(it), id)?;
            asides.insert(aside);
        }
        for aside in &asides {
            self.fill(aside)
                .map_err(|why| format!("{}: {why}", aside.dir.display()))?;
            for (_, it) in files.iter().filter(|(of, _)| of == aside) {
                if it.sides.to.as_ref().is_none_or(Content::is_at_hand) {
                    // One that a kill cut off is laid anew.
                    self.clear_if_there(&swap(it, id).new)
                        .map_err(|e| format!("{}: {e:#}", it.sides.at.path().display()))?;
                    self.lay(it, id)?;
                }
                self.lay_folders_of_file(it, id)?;
            }
            self.finish(aside)?;
        }
        Ok(())
    }

    /// The text that a file of rwv's own is to go back to is the entry's.
    fn lay_what_stood(&self, it: &OfFile, id: &str) -> Result<(), String> {
        let swap = swap(it, id);
        let Some((from, _)) = swap.over() else {
            return Ok(());
        };
        self.clear_if_there(&swap.old)
            .map_err(|e| format!("{e:#}"))?;
        self.effects.make("lay a text aside", |by| {
            disk::lay(by, &swap.old, &swap.at, from, it.mode)
        })
    }

    fn clear_if_there(&self, file: &Path) -> std::io::Result<()> {
        match disk::exists(file)? {
            true => self
                .effects
                .make("clear a text aside", |by| disk::clear(by, file)),
            false => Ok(()),
        }
    }

    fn move_refs(
        &self,
        prepared: &mut Vec<Box<dyn PreparedRefs>>,
        refs: Vec<Together>,
        linked: &BTreeSet<CheckoutAt>,
        told: &mut [Became],
    ) -> Result<(), String> {
        self.writer
            .asks()
            .in_their_checkouts(&moving(&refs, |_| true), linked)?;
        for of in refs {
            let moved = self.commit("move the refs", prepared.remove(0));
            moved.map_err(|e| format!("{e:#}"))?;
            for (n, _) in of.moves {
                told[n] = Became::Written;
            }
        }
        Ok(())
    }

    fn let_go(&self, refs: Box<dyn PreparedRefs>) {
        let process = refs.process().pid;
        self.effects.make("let the refs go", |by| refs.give_up(by));
        self.effects.git_ended(process);
    }

    /// The run has ended once its store keeps the entry, with every text it
    /// went from and to, or where nothing in a store changed once the entry's own
    /// file says so. A store that doesn't take it costs the way back later and no
    /// more.
    fn close(
        &self,
        doing: &Doing,
        way: Way,
        why: Vec<String>,
        mut became: Vec<Became>,
    ) -> Outcome<Ended> {
        if way == Way::On {
            self.put_changed_checkouts_back(&doing.entry, &mut became);
            self.put_changed_clones_back(&doing.entry, &mut became);
        }
        let others_on_it = match way {
            Way::On | Way::Neither => Vec::new(),
            Way::Back => self.others_on(&doing.entry.pieces(), &became),
        };
        let afterwards = match way {
            Way::On => self.owed_of(&doing.entry, &became),
            Way::Back | Way::Neither => doing.entry.afterwards.clone(),
        };
        let to_do = doing.afterwards.iter();
        let to_do = to_do.filter(|it| afterwards.contains(&it.act));
        let to_do: Vec<_> = to_do.cloned().collect();
        let entry = Entry {
            changes: self.with_folders_that_came(&doing.entry),
            afterwards,
            git: Vec::new(),
            ended: Some(How {
                way,
                why,
                became,
                others_on_it,
            }),
            ..doing.entry.clone()
        };
        self.forget_what_was_laid(entry.id());
        let kept = self.keep(&entry);
        let first_stays = self.forget_the_first_of(&entry).err();
        let comes_more = !entry.afterwards.is_empty() || self.has_a_rest(&entry);
        let ended = match way == Way::On && comes_more {
            true => self.stays(entry, kept, &to_do),
            false => self.remove_entry(entry, kept),
        }?;
        Ok(Ended {
            file_stays: ended.file_stays.or(first_stays),
            ..ended
        })
    }

    fn others_on(&self, pieces: &[Piece], became: &[Became]) -> Vec<String> {
        let mut taken: BTreeMap<&StoreAt, Vec<(&RefAt, &CommitId)>> = BTreeMap::new();
        for (piece, became) in pieces.iter().zip(became) {
            let (Piece::Ref(it, _), Became::Written) = (piece, became) else {
                continue;
            };
            let of_store = taken.entry(it.at.store()).or_default();
            of_store.extend(it.to.as_ref().map(|from| (&it.at, from)));
        }
        let mut told = Vec::new();
        for (store, taken) in taken {
            let commits = taken.iter().map(|(_, from)| (*from).clone()).collect();
            let on = match self.writer.refs.branches_on(store, &commits) {
                Ok(on) => on,
                Err(e) => {
                    told.push(format!("who else stands on it can't be read: {e:#}"));
                    continue;
                }
            };
            for (at, from) in taken {
                let others = on.iter().filter(|(on, tip)| on != at && tip == from);
                told.extend(others.map(|(on, _)| {
                    let commit = from.short();
                    format!("{on} stands on {commit}, which {at} was taken back from")
                }));
            }
        }
        told
    }

    /// What stays aside of `entry`, which has ended, once all else there is gone.
    fn asides_left_by(
        &self,
        entry: &Entry,
        kept: &Result<Option<StoreAt>, String>,
    ) -> Vec<PathBuf> {
        let became = entry.ended.as_ref().map_or(&[][..], |how| &how.became);
        let mut still = self.empty_asides(entry, became, matches!(kept, Ok(Some(_))));
        still.append(&mut self.still_aside.borrow_mut());
        still
    }

    fn remove_entry(&self, entry: Entry, kept: Result<Option<StoreAt>, String>) -> Outcome<Ended> {
        let still_aside = self.asides_left_by(&entry, &kept);
        let file = self.entries.file_of(entry.id());
        let removed = self
            .effects
            .make("remove the entry", |by| disk::clear(by, &file));
        let file_stays = removed.err().map(|e| format!("{}: {e:#}", file.display()));
        if let (Err(kept), Some(stays)) = (&kept, &file_stays) {
            let ended = ended(&entry, Err(kept.clone()));
            let all = match ended.way {
                Way::On => "all of it is written",
                Way::Back => "all of it was taken back",
                Way::Neither => "it was ended where everything stood",
            };
            let why =
                format!("{all}, and the entry can be neither kept ({kept}) nor removed ({stays})");
            return Err(self.stuck(&entry, vec![why]));
        }
        Ok(Ended {
            file_stays,
            still_aside,
            ..ended(&entry, kept)
        })
    }

    /// The text its store keeps of `entry`, which has ended where there is one.
    fn kept(&self, entry: &Entry) -> Outcome<Option<Entry>> {
        let unread = |e| {
            let why = format!("whether it has ended can't be read: {e:#}");
            self.stuck(entry, vec![why])
        };
        let Some(store) = &entry.kept_in else {
            return Ok(None);
        };
        let gone = self.writer.store_out_of_reach(entry, store);
        if gone.map_err(unread)?.is_some() {
            return Ok(None);
        }
        let ended = self.writer.ended(&StoreAt(store.clone()));
        let ended = ended.map_err(|e| unread(format!("{e:#}")))?;
        let kept = ended.into_iter().flatten();
        let kept = kept.into_iter().find(|kept| kept.id() == entry.id());
        Ok(kept.map(|kept| Entry {
            on_disk: entry.on_disk.clone(),
            ..kept
        }))
    }

    fn stuck(&self, entry: &Entry, why: Vec<String>) -> NotWritten {
        stuck(
            entry,
            &self.entries.root,
            why,
            self.told_where_it_stands(entry),
        )
    }

    /// Have the store of `entry`, which has ended, keep it, and its own file say that
    /// it has where no store is to.
    fn keep(&self, entry: &Entry) -> Result<Option<StoreAt>, String> {
        let Some(store) = &entry.kept_in else {
            return self.write_over(entry).map(|()| None);
        };
        let ready = self.ready_to_keep(entry, store)?;
        let kept = self.commit("hold them", ready);
        kept.map_err(|e| format!("{e:#}"))?;
        Ok(Some(StoreAt(store.clone())))
    }

    fn ready_to_keep(&self, entry: &Entry, store: &Path) -> Result<Box<dyn PreparedRefs>, String> {
        if let Some(why) = self.writer.store_out_of_reach(entry, store)? {
            return Err(format!("{}: {why}", store.display()));
        }
        // How its files stood serves whoever clears what lies aside, and is in its own file.
        let kept = Entry {
            on_disk: Vec::new(),
            ..entry.clone()
        };
        let text = TextToKeep::entry(&kept, &self.entries.root);
        let text = text.map_err(|e| format!("{e:#}"))?;
        let (commits, beside) = self.to_hold(store, entry);
        self.ready_to_hold(store, &commits, &beside, &text)
            .map_err(|e| format!("{e:#}"))
    }
}

/// Said once by a command, for however many claims it waits.
fn tell_of_a_wait(place: &Path, held_by: &str) {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if !TOLD.swap(true, Ordering::Relaxed) {
        eprintln!(
            "rwv: waiting for another rwv that is writing in {} ({held_by})",
            place.display()
        );
    }
}

fn claim_failed(e: ClaimError) -> String {
    match e {
        ClaimError::Held(by) => format!("it's held by {by}"),
        ClaimError::Io(e) => format!("{e:#}"),
        ClaimError::Refused(e) => format!("{e:#}"),
    }
}

/// What an entry that has ended says of itself.
fn ended(entry: &Entry, kept: Result<Option<StoreAt>, String>) -> Ended {
    let how = entry.ended.clone().expect("only of one that has ended");
    let pieces = entry.pieces();
    let told = pieces.iter().map(Piece::thing).zip(how.became);
    Ended {
        id: entry.id().to_owned(),
        run: entry.run(),
        way: how.way,
        why: match how.way {
            Way::On => Vec::new(),
            Way::Back | Way::Neither => how.why,
        },
        told: told
            .map(|(thing, became)| Told {
                thing,
                became,
                blocked: None,
            })
            .collect(),
        others_on_it: how.others_on_it,
        kept,
        file_stays: None,
        still_aside: Vec::new(),
        left: (folders::roots_that_stay(entry).into_iter())
            .chain(records::that_stay(entry))
            .collect(),
        restore_points: BTreeMap::new(),
        afterwards: Vec::new(),
        placed: BTreeMap::new(),
        moved: BTreeMap::new(),
        root_is_back: root_that_is_back(entry, how.way),
    }
}

fn root_that_is_back(entry: &Entry, way: Way) -> Option<RootIsBack> {
    let mut roots = entry.changes.iter().filter_map(Change::root_that_goes);
    let root = roots.next().filter(|_| way == Way::Back)?;
    Some(RootIsBack {
        root: root.to_path_buf(),
        workspace: entry.head.who.workspace.clone(),
        verb: entry.head.verb.clone(),
        args: entry.args.clone(),
    })
}

fn stuck(entry: &Entry, root: &Path, why: Vec<String>, told: Vec<Told>) -> NotWritten {
    NotWritten::Stuck {
        id: entry.id().to_owned(),
        to_end: command_that_ends(root, entry.id()),
        run: entry.head.run(),
        why,
        told,
    }
}

fn listed_paths(paths: &[PathBuf]) -> String {
    let paths: Vec<_> = paths
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    paths.join(", ")
}

pub(crate) fn why_unread(unread: &Unread) -> String {
    let why = match &unread.why {
        crate::whose::facts::WhyUnread::CouldNotRead(why) => why.as_str(),
        _ => "it wasn't asked",
    };
    format!("{} can't be read: {why}", unread.of)
}

impl fmt::Display for NotWritten {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut said = String::new();
        self.say(&mut said)?;
        f.write_str(&address::hidden(&said))
    }
}

impl NotWritten {
    /// With whatever git said, which may name an address in full.
    fn say(&self, f: &mut impl fmt::Write) -> fmt::Result {
        match self {
            Self::Moved(what) => write!(f, "nothing was written: {}", what.join("; ")),
            Self::Refused(why) => write!(f, "nothing was written: {why}"),
            Self::Unread(unread) => write!(f, "nothing was written: {}", why_unread(unread)),
            Self::WentBack(ended) => {
                write!(f, "it was taken back: {}", ended.why.join("; "))?;
                let mut any = false;
                for told in &ended.told {
                    if let Became::Left(why) = &told.became {
                        write!(f, "; left: {}: {why}", told.thing)?;
                        any = true;
                    }
                }
                for other in &ended.others_on_it {
                    write!(f, "; {other}")?;
                }
                match &ended.kept {
                    Ok(Some(store)) if any => {
                        write!(f, "; {store} keeps what stood there, in entry {}", ended.id)?
                    }
                    Err(why) => write!(f, "; what stood there is kept nowhere: {why}")?,
                    Ok(_) => {}
                }
                for text in &ended.still_aside {
                    write!(
                        f,
                        "; a file that isn't rwv's was moved aside to {}",
                        text.display()
                    )?;
                }
                match &ended.file_stays {
                    Some(why) => write!(f, "; its entry has ended and its file stays: {why}"),
                    None => Ok(()),
                }
            }
            Self::Stuck {
                to_end,
                run,
                why,
                told,
                ..
            } => {
                writeln!(
                    f,
                    "{run} was cut short and can go neither on nor back: {}.",
                    why.join("; ")
                )?;
                by_word::write_not_done(f, told)?;
                by_word::write_way_on(f, told)?;
                write!(
                    f,
                    "Or end it with everything where it stands, giving up what it was still to \
                     write: `{to_end}`"
                )
            }
            Self::Unreadable(unreadable) => write!(f, "{unreadable}"),
        }
    }
}

impl std::error::Error for NotWritten {}

#[cfg(test)]
mod tests {
    use super::effects::SeesEach;
    use super::entry::{Entries, Needs};
    use super::on_disk::sample::{
        below, git, one_of_each_kind, text, that_go_back, ActKind, Kind, Side, Weave,
    };
    use super::{NotWritten, Typed, Way, Writer};
    use crate::plan::snapshot::Snapshot;
    use crate::plan::{Change, Draft, FileAt, NoneBack, Planned};
    use crate::vcs::CommitId;
    use crate::whose::change::{CheckoutAt, PathAt, RefAt, StoreAt};
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};

    fn made(storage: &[&str]) -> (tempfile::TempDir, Weave) {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), storage);
        (dir, weave)
    }

    /// Does `deed` before the effect of its choice, whose number and name it's told.
    struct Before<F: Fn(usize, &str)>(F);

    impl<F: Fn(usize, &str)> SeesEach for Before<F> {
        fn before(&self, n: usize, what: &str, _: &[u32]) {
            (self.0)(n, what);
        }

        fn after(&self, _: usize) {}
    }

    fn all_are(weave: &Weave, changes: &[Change], side: &Side) {
        let sides = weave.sides_of(changes);
        assert!(sides.iter().all(|now| now == side), "{sides:?}");
    }

    type Tree = BTreeMap<PathBuf, (u128, Vec<u8>)>;

    /// The folders too, so one made, or a file that came and went, is seen.
    fn tree(dir: &Path) -> Tree {
        let files = below(dir);
        let of_file = files.iter().flat_map(|file| file.ancestors().skip(1));
        let folders = of_file.filter(|folder| folder.strip_prefix(dir).is_ok());
        let all: BTreeSet<PathBuf> = folders
            .map(Path::to_path_buf)
            .chain(files.clone())
            .collect();
        let all = all.into_iter().map(|at| {
            let written = at.symlink_metadata().unwrap().modified().unwrap();
            let since = written.duration_since(std::time::UNIX_EPOCH).unwrap();
            let text = std::fs::read(&at).unwrap_or_default();
            (at, (since.as_nanos(), text))
        });
        all.collect()
    }

    /// Fails where the disk isn't as the last effect left it.
    struct NothingBetween {
        dir: PathBuf,
        left: RefCell<Tree>,
        effects: Cell<usize>,
    }

    impl NothingBetween {
        fn is_as_left(&self, when: &str) {
            let (now, left) = (tree(&self.dir), self.left.borrow());
            let names = now.keys().chain(left.keys());
            let changed: Vec<_> = names.filter(|at| now.get(*at) != left.get(*at)).collect();
            assert!(
                changed.is_empty(),
                "changed {when}, in no effect: {changed:?}"
            );
        }
    }

    impl SeesEach for NothingBetween {
        fn before(&self, n: usize, what: &str, _: &[u32]) {
            self.is_as_left(&format!("before effect {n}, {what}"));
        }

        fn after(&self, n: usize) {
            *self.left.borrow_mut() = tree(&self.dir);
            self.effects.set(n);
        }
    }

    fn watched(weave: &Weave, deed: &dyn Fn(&Writer<'_>)) {
        let watch = NothingBetween {
            dir: weave.dir.clone(),
            left: RefCell::new(tree(&weave.dir)),
            effects: Cell::new(0),
        };
        deed(&weave.watched(&watch));
        watch.is_as_left("at the end");
        assert!(watch.effects.get() > 5);
    }

    #[test]
    fn nothing_changes_a_disk_but_a_numbered_effect() {
        for storage in crate::git::ref_storages() {
            let (_dir, weave) = made(storage);
            let plan = weave.plan_of_all(Kind::ALL);
            watched(&weave, &|writer| {
                let went = writer.write(&plan, &weave.typed("write"));
                assert_eq!(went.this.unwrap().unwrap().way, Way::On);
            });
            watched(&weave, &|writer| {
                let kept = writer.finished(&weave.store("a")).unwrap();
                let back = writer
                    .taking_back(kept[0].as_ref().unwrap())
                    .unwrap()
                    .unwrap();
                writer.write(&back, &weave.typed("undo")).this.unwrap();
            });
            all_are(&weave, &that_go_back(plan.changes()), &Side::From);
        }
        for storage in crate::git::ref_storages() {
            let (_dir, weave) = made(storage);
            let plan = weave.plan_of_all(Kind::ALL);
            let stopped = |writer: &Writer<'_>| {
                let writer = Writer {
                    root: writer.root.clone(),
                    stopped: &|| !weave.entry_files().is_empty(),
                    ..*writer
                };
                let went = writer.write(&plan, &weave.typed("write")).this;
                assert!(matches!(went, Err(NotWritten::WentBack(_))), "{went:?}");
            };
            watched(&weave, &stopped);
            all_are(&weave, plan.changes(), &Side::From);
            #[cfg(unix)]
            {
                weave.cut_short(&plan, 2);
                watched(&weave, &|writer| {
                    let ended = weave.next(writer).before;
                    assert_eq!((ended.len(), ended[0].way), (1, Way::On));
                });
                all_are(&weave, plan.changes(), &Side::To);
            }
        }
    }

    #[test]
    fn nothing_that_comes_afterwards_changes_a_disk_but_a_numbered_effect() {
        let (_dir, weave) = made(&[]);
        let weave = weave.with_remotes();
        let acts = weave.plan(|draft| {
            let mut fails = weave.tool("fails");
            fails.args = vec!["no-such-command".to_owned()];
            draft.runs(fails, "type it", Vec::new());
            weave.sample_acts(ActKind::ALL, draft);
        });
        let watch = NothingBetween {
            dir: weave.dir.clone(),
            left: RefCell::new(tree(&weave.dir)),
            effects: Cell::new(0),
        };
        let writer = weave.watched(&watch);
        let went = writer.write(&acts, &weave.typed("write"));
        let ended = went.this.unwrap().unwrap();
        assert_eq!(ended.owed().count(), 1);
        writer.told(&ended).unwrap();
        watch.is_as_left("at the end");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    /// The types let nothing in the writer change a disk without a number but by
    /// calling the standard library or another module past them.
    #[test]
    fn what_the_writer_does_to_files_stands_in_one_place_and_asks_for_the_number() {
        let changes = [
            "create",
            "write(",
            "remove_",
            "rename",
            "hard_link",
            "set_",
            "OpenOptions",
            "copy(",
            "symlink(",
            "Command",
            "durable_file::replace",
            "durable_file::claim",
        ];
        let named = |line: &str| {
            let code = line.split("//").next().unwrap_or_default();
            ["fs::", "File::", "durable_file::", "Command"]
                .iter()
                .any(|of| code.contains(of))
                && changes.iter().any(|change| code.contains(change))
        };
        let product = |file: &str| {
            let lines: Vec<&str> = file.lines().collect();
            let opens_tests = |n: &usize| {
                let mut next = lines.iter().skip(n + 1).skip_while(|l| l.starts_with("#["));
                lines[*n] == "#[cfg(test)]"
                    && next
                        .next()
                        .is_some_and(|l| l.contains("mod ") && l.ends_with('{'))
            };
            let end = (0..lines.len()).find(opens_tests).unwrap_or(lines.len());
            lines[..end].join("\n")
        };
        let mut elsewhere = vec![
            include_str!("writer.rs").to_owned(),
            include_str!("plan/part.rs").to_owned(),
            include_str!("plan/region.rs").to_owned(),
            include_str!("plan.rs").to_owned(),
            include_str!("plan/clones.rs").to_owned(),
            include_str!("plan/snapshot.rs").to_owned(),
        ];
        let mut dirs = vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/writer")];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let at = entry.unwrap().path();
                let is_tests = at
                    .file_stem()
                    .is_some_and(|name| name == "killed" || name == "tests");
                if is_tests {
                    continue;
                }
                if at.is_dir() {
                    dirs.push(at);
                } else if at.extension().is_some_and(|ext| ext == "rs")
                    && at.file_name().is_some_and(|name| name != "disk.rs")
                {
                    elsewhere.push(std::fs::read_to_string(&at).unwrap());
                }
            }
        }
        assert!(elsewhere.len() > 20, "{}", elsewhere.len());
        for file in elsewhere {
            let made = product(&file);
            let found: Vec<_> = made.lines().filter(|line| named(line)).collect();
            assert!(found.is_empty(), "{found:?}");
        }
        let disk = include_str!("writer/disk.rs");
        let deeds: Vec<_> = disk.split("\npub(super) fn ").skip(1).collect();
        assert!(deeds.len() > 8);
        let mut numbered = 0;
        for deed in deeds {
            let body = deed.split("\n}\n").next().unwrap();
            if body.lines().any(named) {
                assert!(body.contains("_: &Numbered"), "{body}");
                numbered += 1;
            }
        }
        assert!(numbered > 5, "{numbered}");
    }

    #[test]
    fn what_a_person_does_while_it_runs_stands_afterwards() {
        let dir = crate::tempdir().unwrap();
        let template = Weave::make(&dir.path().join("template"), &[]);
        let plan = template.plan_of_all(Kind::ALL);
        // Tried is one of each kind, and whatever takes another way through the writer
        // than the first of its kind.
        let goes_another_way = |change: &Change| match change {
            Change::Clone(it) => it.is_taken_away(),
            Change::Linked(it) => it.is_taken_away(),
            Change::Ref(it) => it.at == template.branch("b", "linked"),
            _ => false,
        };
        let changes = plan.changes();
        let others = (0..changes.len()).filter(|n| goes_another_way(&changes[*n]));
        let each: BTreeSet<usize> = one_of_each_kind(changes)
            .into_iter()
            .chain(others)
            .collect();
        let disturbed = &|theirs: usize| {
            let mut at = 0;
            loop {
                at += 1;
                let dir = crate::tempdir().unwrap();
                let weave = template.copied(&dir.path().join("weave"));
                let plan = weave.plan_of_all(Kind::ALL);
                let change = &plan.changes()[theirs];
                let (reached, did) = (Cell::new(false), Cell::new(false));
                let watch = Before(|n, _: &str| {
                    if n == at {
                        reached.set(true);
                        did.set(weave.disturb(change));
                    }
                });
                let went = weave
                    .watched(&watch)
                    .write(&plan, &weave.typed("write"))
                    .this;
                if !reached.get() {
                    break;
                }
                let (stands, sides) = weave.sides_beside(plan.changes(), theirs);
                let when = format!("{change}, before effect {at}: {went:?}");
                assert_eq!(matches!(stands, Side::Neither(_)), did.get(), "{when}");
                assert!(sides.iter().all(|s| *s == sides[0]), "{when}: {sides:?}");
                // A claim goes along with a store that somebody moves.
                let elsewhere = weave.dir.join("elsewhere");
                let mut left = weave.left_by_rwv();
                left.retain(|file| !file.ancestors().any(|at| at == elsewhere));
                // What stood where they wrote between the two moves stays, by its name.
                let named = match &went {
                    Ok(ended) => ended.iter().flat_map(|it| &it.still_aside).collect(),
                    Err(NotWritten::WentBack(ended)) => ended.still_aside.iter().collect(),
                    Err(_) => Vec::new(),
                };
                left.retain(|left| {
                    let old = left.join("old");
                    !named.iter().any(|lies| lies.strip_prefix(&old).is_ok())
                });
                assert_eq!(left, Vec::<PathBuf>::new(), "{when}");
            }
            assert!(at > 10);
        };
        std::thread::scope(|scope| {
            for theirs in each {
                scope.spawn(move || disturbed(theirs));
            }
        });
    }

    /// Its commit is made on nothing's behalf before the plan leads there.
    #[test]
    fn a_branch_record_is_written_by_moving_the_branch_all_records_are_on() {
        let (_dir, weave) = made(&[]);
        let vcs = crate::git::git_vcs();
        let project = vcs.project_store().unwrap();
        let store = vcs.open_store(&weave.dir.join("a")).unwrap();
        let recorded = |parents: &[CommitId], text: &str| {
            let change = crate::vcs::FileChange {
                path: "work.toml".into(),
                content: Some(text.into()),
            };
            project
                .write_records(&store, parents, &[change], text)
                .unwrap()
        };
        let at = weave.branch("a", project.records_branch());
        let reads = || {
            let args = ["show", "refs/heads/rwv-records:work.toml"];
            git(&weave.dir.join("a"), &args)
        };
        let first = recorded(&[], "first");
        let writes = |to: &CommitId| {
            let plan = weave.plan(|draft| draft.moves(at.clone(), Some(to.clone())));
            weave.writer().write(&plan, &weave.typed("write")).this
        };
        writes(&first).unwrap();
        assert_eq!(reads(), "first");
        let [second, others] =
            ["second", "another's"].map(|text| recorded(std::slice::from_ref(&first), text));
        let plan = weave.plan(|draft| draft.moves(at.clone(), Some(second.clone())));
        let args = ["update-ref", "refs/heads/rwv-records", others.as_str()];
        git(&weave.dir.join("a"), &args);
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        assert!(matches!(went, Err(NotWritten::Moved(_))), "{went:?}");
        assert_eq!(reads(), "another's");
        writes(&recorded(&[others], "second")).unwrap();
        assert_eq!(reads(), "second");
    }

    #[test]
    fn a_ref_nobody_asked_about_may_move_all_the_while() {
        let (_dir, weave) = made(&[]);
        let plan = weave.plan_of_all(Kind::ALL);
        let ids = ["one", "two"].map(|text| weave.commit("a", text));
        let last = Cell::new(0);
        let watch = Before(|n, _: &str| {
            let at = weave.dir.join("a");
            git(
                &at,
                &["update-ref", "refs/heads/foreign", ids[n % 2].as_str()],
            );
            last.set(n % 2);
        });
        let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
        assert_eq!(went.this.unwrap().unwrap().way, Way::On);
        all_are(&weave, plan.changes(), &Side::To);
        let foreign = weave.stands("a", "refs/heads/foreign");
        assert_eq!(foreign.as_deref(), Some(ids[last.get()].as_str()));
    }

    #[cfg(unix)]
    #[test]
    fn a_hook_that_says_no_to_a_ref_says_so_before_anything_is_written() {
        for storage in crate::git::ref_storages() {
            let (_dir, weave) = made(storage);
            let hooks = weave.dir.join("b/.git/hooks");
            std::fs::create_dir_all(&hooks).unwrap();
            crate::write_executable(
                &hooks.join("reference-transaction"),
                "#!/bin/sh\n[ \"$1\" != prepared ] || ! grep -q refs/heads/ || { echo not here >&2; exit 1; }\n",
            );
            let plan = weave.plan_of_all(Kind::ALL);
            let why = weave.writer().write(&plan, &weave.typed("write")).this;
            let why = why.unwrap_err();
            assert!(matches!(why, NotWritten::Refused(_)), "{why:?}");
            assert!(why.to_string().contains("not here"), "{why}");
            all_are(&weave, plan.changes(), &Side::From);
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
            assert_eq!(weave.left_by_git(), Vec::<PathBuf>::new());
        }
    }

    /// The hook lies at a relative path, which is another folder in each: `asks`
    /// is the one a person finds it from, and nobody asks one that isn't there.
    #[cfg(unix)]
    #[test]
    fn the_hook_that_a_persons_git_asks_is_asked_for_rwv() {
        let places = [
            "a clone",
            "a clone whose files are gone",
            "a clone whose hooks are gone",
            "a clone with another checkout linked to it",
            "a bare one",
            "a bare one with a checkout linked to it",
            "one never checked out, with a checkout linked to it",
        ];
        for storage in crate::git::ref_storages() {
            for place in places {
                let (dir, weave) = made(storage);
                let asked = dir.path().join("asked");
                let hook = |folder: &Path, name: &str| {
                    let hooks = folder.join(".githooks");
                    std::fs::create_dir(&hooks).unwrap();
                    let asked = asked.display();
                    let script = format!(
                        "#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\n\
                         while read -r _ _ ref; do echo \"{name} $ref\" >> '{asked}'; done\n"
                    );
                    crate::write_executable(&hooks.join("reference-transaction"), &script);
                };
                let b = weave.dir.join("b");
                let another = dir.path().join("another");
                let linked = dir.path().join("linked");
                let cloned = |how: &str| {
                    let to = [b.to_str().unwrap(), another.to_str().unwrap()];
                    let clone = [&["clone", "-q", how], storage, &to[..]].concat();
                    git(dir.path(), &clone);
                    another.clone()
                };
                let link = |to: &Path| {
                    let at = linked.to_str().unwrap();
                    git(to, &["worktree", "add", "-q", "--detach", at, "main"]);
                    hook(&linked, "linked");
                };
                let (store, asks) = match place {
                    "a bare one" => {
                        let bare = cloned("--bare");
                        hook(&bare, "own");
                        (bare.clone(), bare)
                    }
                    "a bare one with a checkout linked to it" => {
                        let bare = cloned("--bare");
                        link(&bare);
                        (bare, linked.clone())
                    }
                    "one never checked out, with a checkout linked to it" => {
                        let clone = cloned("--no-checkout");
                        link(&clone);
                        (clone.join(".git"), linked.clone())
                    }
                    _ => {
                        hook(&b, "own");
                        (b.join(".git"), b.clone())
                    }
                };
                match place {
                    "a clone whose files are gone" => std::fs::remove_file(b.join("f")).unwrap(),
                    "a clone whose hooks are gone" => {
                        std::fs::remove_dir_all(b.join(".githooks")).unwrap();
                    }
                    "a clone with another checkout linked to it" => link(&b),
                    _ => {}
                }
                git(&store, &["config", "core.hooksPath", ".githooks"]);
                let one = weave.commit("b", "one");
                git(&asks, &["update-ref", "refs/heads/by-hand", one.as_str()]);
                let store = StoreAt(store);
                let by_rwv = weave.branch("b", "by-rwv").in_store(store.clone());
                let plan = weave.plan(|draft| draft.moves(by_rwv.clone(), Some(one.clone())));
                let mut typed = weave.typed("write");
                typed.kept_in = Some(store);
                weave.writer().write(&plan, &typed).this.unwrap();
                let asked = std::fs::read_to_string(&asked).unwrap_or_default();
                let of = |name: &str| {
                    let lines = asked.lines().filter_map(|line| line.split_once(' '));
                    let of_it = lines.filter(|(_, of)| *of == name);
                    of_it.map(|(hook, _)| hook).next()
                };
                let expected = match place {
                    "a clone whose hooks are gone" => None,
                    _ if asks == linked => Some("linked"),
                    _ => Some("own"),
                };
                assert_eq!(of("refs/heads/by-hand"), expected, "{place}: {asked}");
                assert_eq!(of("refs/heads/by-rwv"), expected, "{place}: {asked}");
                assert_eq!(of("refs/rwv/entries/log"), expected, "{place}: {asked}");
            }
        }
    }

    /// Whenever a person stops it, all of it is so or none.
    #[test]
    fn a_stop_leads_back_until_the_first_ref_moves_and_not_after() {
        let dir = crate::tempdir().unwrap();
        let template = Weave::make(&dir.path().join("template"), &[]);
        let mut ways = Vec::new();
        for at in 1.. {
            let dir = crate::tempdir().unwrap();
            let weave = template.copied(&dir.path().join("weave"));
            let plan = weave.plan_of_all(Kind::ALL);
            let stopped = Cell::new(false);
            let watch = Before(|n, _: &str| stopped.set(stopped.get() || n == at));
            let asked = || stopped.get();
            let writer = Writer {
                stopped: &asked,
                ..weave.watched(&watch)
            };
            let went = writer.write(&plan, &weave.typed("write")).this;
            if !stopped.get() {
                break;
            }
            let (way, side) = match went {
                Ok(_) => (Way::On, Side::To),
                Err(NotWritten::WentBack(_) | NotWritten::Refused(_)) => (Way::Back, Side::From),
                other => panic!("{at}: {other:?}"),
            };
            all_are(&weave, plan.changes(), &side);
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
            ways.push(way);
        }
        ways.dedup();
        assert_eq!(ways, [Way::Back, Way::On]);
    }

    #[test]
    fn a_text_that_cannot_be_laid_refuses_before_anything_is_claimed() {
        let (_dir, weave) = made(&[]);
        let note = FileAt::InCheckout(PathAt {
            checkout: CheckoutAt(weave.dir.join("no-checkout")),
            path: "note".into(),
        });
        let plan = weave.plan(|draft| {
            weave.sample(Kind::ALL, draft);
            draft.writes(note.clone(), text("x"));
        });
        let effects = RefCell::new(Vec::new());
        let watch = Before(|_, what: &str| effects.borrow_mut().push(what.to_owned()));
        let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
        let why = went.this.unwrap_err();
        assert!(matches!(why, NotWritten::Refused(_)), "{why:?}");
        assert!(why.to_string().contains("no-checkout"), "{why}");
        assert!(!effects.borrow().iter().any(|what| what == "claim"));
        all_are(&weave, plan.changes(), &Side::From);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[cfg(unix)]
    fn mode_of(at: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_text_that_could_not_be_put_back_is_in_the_entry_its_store_keeps() {
        let (_dir, weave) = made(&[]);
        let plan = weave.plan_of_all(&[Kind::File, Kind::Ref]);
        let notes = weave.dir.join("notes");
        let puts = Cell::new(0);
        let watch = Before(|_, what: &str| {
            puts.set(puts.get() + usize::from(what == "put it in its place"));
            if puts.get() == 2 {
                mode_of(&notes, 0o555);
            }
        });
        let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
        mode_of(&notes, 0o755);
        let why = went.this.unwrap_err();
        let NotWritten::WentBack(ended) = &why else {
            panic!("{why:?}");
        };
        let store = ended.kept.as_ref().unwrap().as_ref().unwrap();
        for said in [&ended.id, &store.to_string(), &"left: ".to_owned()] {
            assert!(why.to_string().contains(said), "{why}");
        }
        let whose = "; what stands there is rwv's, not yours";
        assert!(why.to_string().contains(whose), "{why}");
        let kept = weave.writer().ended(store).unwrap();
        let kept = kept[0].as_ref().unwrap();
        assert_eq!(kept.id(), ended.id);
        let Change::File(changes) = &kept.changes()[0] else {
            panic!("{kept:?}");
        };
        let ends = [&changes.sides.from, &changes.sides.to];
        assert_eq!(ends, [&text("old"), &text("new")]);
        assert!(ends.into_iter().flatten().all(|end| !end.is_by_digest()));
        assert!(weave.writer().finished(store).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_text_that_could_not_be_put_back_lies_aside_where_no_store_keeps_it() {
        let (_dir, weave) = made(&[]);
        let plan = weave.plan_of_all(&[Kind::File]);
        let notes = weave.dir.join("notes");
        let puts = Cell::new(0);
        let watch = Before(|_, what: &str| {
            puts.set(puts.get() + usize::from(what == "put it in its place"));
            if puts.get() == 2 {
                mode_of(&notes, 0o555);
            }
        });
        let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
        mode_of(&notes, 0o755);
        let why = went.this.unwrap_err();
        let NotWritten::WentBack(ended) = &why else {
            panic!("{why:?}");
        };
        assert_eq!(ended.kept, Ok(None));
        let lies = ended.still_aside.iter().map(std::fs::read_to_string);
        let lies: Vec<_> = lies.map(Result::unwrap).collect();
        assert_eq!(lies, ["old"], "{why}");
        let named = ended.still_aside[0].display().to_string();
        assert!(why.to_string().contains(&named), "{why}");
        assert_eq!(weave.entry_files(), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_run_of_files_alone_needs_no_store_and_is_kept_in_none() {
        let named = |weave: &Weave| weave.typed("write");
        let of_no_repository = |weave: &Weave| Typed {
            kept_in: None,
            ..named(weave)
        };
        let typed: [&dyn Fn(&Weave) -> Typed; 2] = [&of_no_repository, &named];
        for typed in typed {
            let (_dir, weave) = made(&[]);
            let plan = weave.plan_of_all(&[Kind::File, Kind::Region]);
            let went = weave.writer().write(&plan, &typed(&weave)).this;
            assert_eq!(went.unwrap().unwrap().kept, Ok(None));
            all_are(&weave, plan.changes(), &Side::To);
            assert!(weave.writer().ended(&weave.store("a")).unwrap().is_empty());
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn a_change_in_a_store_that_no_store_is_named_for_is_refused_before_anything_is_written() {
        let (_dir, weave) = made(&[]);
        for kind in [Kind::Ref, Kind::Config, Kind::Excluded, Kind::Clone] {
            let plan = weave.plan_of_all(&[Kind::File, kind]);
            let typed = Typed {
                kept_in: None,
                ..weave.typed("write")
            };
            let why = weave.writer().write(&plan, &typed).this.unwrap_err();
            assert!(matches!(why, NotWritten::Refused(_)), "{kind:?}: {why:?}");
            assert!(why.to_string().contains("names none to keep"), "{why}");
            all_are(&weave, plan.changes(), &Side::From);
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    /// Whether the store takes the entry, and whether its file can go.
    #[cfg(unix)]
    #[test]
    fn a_run_has_ended_where_its_entry_is_kept_or_its_file_is_gone() {
        for (keeps, goes) in [(true, true), (true, false), (false, true), (false, false)] {
            let (_dir, weave) = made(&[]);
            let plan = weave.plan_of_all(Kind::ALL);
            let lock = weave.dir.join("a/.git/refs/rwv/entries/log.lock");
            let entries = weave.dir.join(super::entry::DIR);
            let watch = Before(|_, what: &str| {
                if what == "move the refs" && !goes {
                    mode_of(&entries, 0o555);
                }
                if what == "move the refs" && !keeps {
                    std::fs::write(&lock, "").unwrap();
                }
            });
            let went = weave
                .watched(&watch)
                .write(&plan, &weave.typed("write"))
                .this;
            mode_of(&entries, 0o755);
            // A record goes once the entry says that it has ended.
            let at_once = plan.changes().iter();
            let at_once = at_once.filter(|it| goes || !matches!(it, Change::Record(_)));
            all_are(&weave, &at_once.cloned().collect::<Vec<_>>(), &Side::To);
            let when = format!("kept: {keeps}, removed: {goes}: {went:?}");
            assert_eq!(weave.entry_files().is_empty(), goes, "{when}");
            match went {
                Ok(Some(ended)) => {
                    assert_eq!(ended.kept.is_ok(), keeps, "{when}");
                    assert_eq!(ended.file_stays.is_none(), goes, "{when}");
                    assert!(keeps || goes, "{when}");
                }
                Err(why @ NotWritten::Stuck { .. }) => {
                    assert!(!keeps && !goes, "{when}");
                    let why = why.to_string();
                    for said in ["all of it is written", "log.lock", ".rwv-entries"] {
                        assert!(why.contains(said), "{why}");
                    }
                }
                _ => panic!("{when}"),
            }
            if !keeps {
                std::fs::remove_file(&lock).unwrap();
            }
            let next = weave.next(&weave.writer());
            next.this.unwrap();
            assert_eq!(next.before.len(), usize::from(!goes));
            assert!(next.before.iter().all(|ended| ended.way == Way::On));
            all_are(&weave, plan.changes(), &Side::To);
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    /// Git syncs no object it writes by its own default, and the ref that names
    /// it is synced.
    #[test]
    fn an_object_of_its_log_that_a_power_cut_took_does_not_shut_the_store() {
        for lost in [false, true] {
            let (_dir, weave) = made(&[]);
            weave.next(&weave.writer()).this.unwrap();
            let a = weave.dir.join("a");
            let id = git(&a, &["rev-parse", "refs/rwv/entries/log"]);
            let object = a.join(".git/objects").join(&id[..2]).join(&id[2..]);
            std::fs::remove_file(&object).unwrap();
            if !lost {
                std::fs::write(&object, "").unwrap();
            }
            let ended = weave.next(&weave.writer()).this.unwrap().unwrap();
            assert!(ended.kept.is_ok(), "{ended:?}");
        }
    }

    #[test]
    fn a_store_under_two_names_is_one_store() {
        for storage in crate::git::ref_storages() {
            let (_dir, weave) = made(storage);
            let two = weave.commit("a", "two");
            let store = StoreAt(weave.dir.join("b/../a/.git"));
            let again = weave.branch("a", "made").in_store(store);
            let plan = weave.plan(|draft| {
                draft.moves(weave.branch("a", "moves"), Some(two.clone()));
                draft.moves(again.clone(), Some(two.clone()));
            });
            let effects = RefCell::new(Vec::new());
            let watch = Before(|_, what: &str| effects.borrow_mut().push(what.to_owned()));
            weave
                .watched(&watch)
                .write(&plan, &weave.typed("write"))
                .this
                .unwrap();
            all_are(&weave, plan.changes(), &Side::To);
            let effects = effects.borrow();
            let count = |of: &str| effects.iter().filter(|what| *what == of).count();
            assert_eq!(
                (count("claim"), count("move the refs")),
                (1, 1),
                "{effects:?}"
            );
        }
    }

    #[test]
    fn a_question_is_asked_of_what_still_stands_as_it_was_read() {
        let (_dir, weave) = made(&[]);
        let plans = Cell::new(0);
        let planner = |now: &Snapshot<'_>, _: Draft<CommitId>| {
            now.tip(&weave.branch("b", "goes"))?;
            plans.set(plans.get() + 1);
            if plans.get() == 1 {
                let b = weave.dir.join("b");
                git(&b, &["update-ref", "refs/heads/goes", "refs/x/one"]);
            }
            Ok(Planned::Questions(Vec::new()))
        };
        let went = weave.writer();
        let went = went.write_planned(&planner, &weave.typed("asks")).this;
        assert!(matches!(went, Ok(Planned::Questions(_))), "{went:?}");
        assert_eq!(plans.get(), 2);
    }

    #[test]
    fn a_checkout_that_goes_to_a_ref_before_the_first_one_moves_has_all_go_back() {
        for branch in ["moves", "goes"] {
            for before in [
                "prepare the refs",
                "write the entry",
                "take what stands aside",
                "put it in its place",
            ] {
                let (_dir, weave) = made(&[]);
                let plan = weave.plan_of_all(Kind::ALL);
                let a = weave.dir.join("a");
                let went = Cell::new(false);
                let watch = Before(|_, what: &str| {
                    if what == before && !went.replace(true) {
                        git(&a, &["switch", "-q", branch]);
                    }
                });
                let ended = weave.watched(&watch).write(&plan, &weave.typed("write"));
                assert!(went.get());
                let Err(NotWritten::WentBack(ended)) = ended.this else {
                    panic!("{branch}, before {before}: {:?}", ended.this);
                };
                assert!(ended.why[0].contains("is in use in"), "{:?}", ended.why);
                all_are(&weave, plan.changes(), &Side::From);
                assert_eq!(git(&a, &["status", "--porcelain"]), "");
            }
        }
    }

    /// Going back needs no room: it writes no entry again where it has no ref
    /// to move.
    #[cfg(unix)]
    #[test]
    fn a_run_that_can_write_nothing_more_goes_back_and_stays_so() {
        let (_dir, weave) = made(&[]);
        let plan = weave.plan_of_all(Kind::ALL);
        let folders = [weave.dir.join(super::entry::DIR), weave.dir.join("notes")];
        let shut = |mode| folders.iter().for_each(|folder| mode_of(folder, mode));
        let watch = Before(|_, what: &str| {
            if what == "take what stands aside" {
                shut(0o555);
            }
        });
        let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
        let closed = std::fs::write(folders[0].join("probe"), "").is_err();
        shut(0o755);
        if !closed {
            return crate::report_skip("this user writes in every folder");
        }
        let went = went.this;
        assert!(matches!(went, Err(NotWritten::WentBack(_))), "{went:?}");
        all_are(&weave, plan.changes(), &Side::From);
        let next = weave.next(&weave.writer());
        next.this.unwrap();
        let ways: Vec<_> = next.before.iter().map(|ended| ended.way).collect();
        assert_eq!(ways, [Way::Back]);
        all_are(&weave, plan.changes(), &Side::From);
    }

    #[test]
    fn a_plan_whose_changes_a_store_cannot_make_in_one_go_is_none() {
        let (_dir, weave) = made(&[]);
        let two = weave.commit("a", "two");
        let of = |changes: &[(&str, bool)]| {
            let planner = |_: &Snapshot<'_>, mut draft: Draft<CommitId>| {
                for (name, stays) in changes {
                    draft.moves(weave.branch("a", name), stays.then(|| two.clone()));
                }
                Ok(Planned::Plan(draft))
            };
            let writer = weave.writer();
            writer.write_planned(&planner, &weave.typed("write")).this
        };
        for (one, other) in [
            (("goes", false), ("goes/on", true)),
            (("moves", true), ("moves/on", true)),
            (("new", true), ("new/er/still", true)),
            (("goes", false), ("Goes", true)),
        ] {
            for changes in [[one, other], [other, one]] {
                let Ok(Planned::Refused(why)) = of(&changes) else {
                    panic!("{changes:?}");
                };
                for (name, _) in changes {
                    let named = weave.branch("a", name).to_string();
                    assert!(why.contains(&named), "{why}");
                }
            }
        }
        let twice = of(&[("goes", false), ("goes", true)]);
        assert!(matches!(twice, Ok(Planned::Refused(_))), "{twice:?}");
        assert!(weave.left_by_rwv().is_empty());
        let fits = of(&[("goes", false), ("new/one", true), ("new/two", true)]);
        assert!(matches!(fits, Ok(Planned::Plan(Some(_)))), "{fits:?}");
    }

    /// By another name nobody would be asked whether a checkout is on it.
    #[test]
    fn a_ref_of_a_kind_of_its_own_is_not_moved_under_another() {
        let (_dir, weave) = made(&[]);
        let one = weave.commit("a", "one");
        for (name, is_moved) in [
            ("refs/heads/main", false),
            ("refs/Heads/main", false),
            ("refs/tags/v1", false),
            ("refs/remotes/origin/main", false),
            ("refs/rwv/backup/x", false),
            ("HEAD", false),
            ("refs/notes/x", true),
        ] {
            let at = RefAt::Other {
                store: weave.store("a"),
                spelled: name.to_owned(),
            };
            let planner = |_: &Snapshot<'_>, mut draft: Draft<CommitId>| {
                draft.moves(at.clone(), Some(one.clone()));
                Ok(Planned::Plan(draft))
            };
            let went = weave.writer();
            let went = went.write_planned(&planner, &weave.typed("write")).this;
            match is_moved {
                true => assert!(went.is_ok(), "{name}: {went:?}"),
                false => {
                    let why = went.unwrap_err().to_string();
                    assert!(why.contains(name), "{why}");
                }
            }
        }
    }

    #[test]
    fn a_lock_no_entry_knows_of_stays_and_is_named() {
        for storage in crate::git::ref_storages() {
            let (_dir, weave) = made(storage);
            let store = weave.store("a").0;
            let lock = match storage.is_empty() {
                true => store.join(crate::path_spelling::native_relative(
                    "refs/rwv/entries/log.lock",
                )),
                false => store.join("reftable").join("tables.list.lock"),
            };
            weave.next(&weave.writer()).this.unwrap();
            std::fs::write(&lock, "").unwrap();
            let why = weave.next(&weave.writer()).this.unwrap_err().to_string();
            for part in [lock.to_str().unwrap(), "removed once no git runs there"] {
                assert!(why.contains(part), "{why}");
            }
            assert!(lock.exists());
            assert_eq!(weave.entry_files(), Vec::<PathBuf>::new());
            std::fs::remove_file(&lock).unwrap();
            weave.next(&weave.writer()).this.unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_note_that_only_its_owner_reads_stays_so_on_and_back() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, weave) = made(&[]);
        let at = weave.note("changes");
        mode_of(&at, 0o600);
        let mode = |at: &Path| at.metadata().unwrap().permissions().mode() & 0o777;
        let plan = weave.plan_of_all(&[Kind::File, Kind::Ref]);
        let waiting = RefCell::new(Vec::new());
        let watch = Before(|_, what: &str| {
            if what == "take what stands aside" {
                let beside = below(at.parent().unwrap()).into_iter();
                let of_it = |file: &PathBuf| file.ends_with("new/changes");
                waiting
                    .borrow_mut()
                    .extend(beside.filter(of_it).map(|file| mode(&file)));
            }
        });
        let writer = weave.watched(&watch);
        let ended = writer.write(&plan, &weave.typed("write")).this.unwrap();
        assert_eq!(ended.unwrap().way, Way::On);
        assert_eq!(mode(&at), 0o600);
        mode_of(&at, 0o640);
        let next = weave.plan(|draft| {
            draft.writes(weave.file("changes"), text("next"));
            draft.excludes(weave.line("a", "next/"), true);
        });
        writer.write(&next, &weave.typed("next")).this.unwrap();
        assert_eq!(mode(&at), 0o640);
        mode_of(&at, 0o600);
        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        assert_eq!(mode(&at), 0o600);
        assert_eq!(waiting.into_inner(), [0o600, 0o640, 0o600]);
    }

    fn tag(weave: &Weave, name: &str) -> RefAt {
        RefAt::Tag {
            store: weave.store("a"),
            tag: crate::vcs::RawRefName::new(name),
        }
    }

    /// What may take minutes, while every other command goes on.
    const LAYS: [&str; 11] = [
        "say that it lays",
        "note what it lays",
        "make a folder aside",
        "fill it",
        "lay a text aside",
        "lay a copy of its own aside",
        "lay the texts of a checkout aside",
        "have it whole",
        "make the folder it is in",
        // In a folder aside that is claimed, with a locked record in its store.
        "have the store keep a new checkout",
        "write its files",
    ];

    /// Once its entry has ended, for which no other command waits.
    const DELETES: [&str; 5] = [
        "make a restore point of it",
        "put it where it's deleted",
        "delete the checkout",
        "remove the record of a checkout that was gone",
        "delete the clone",
    ];

    /// Once to see that it can be done, and again from what stands under the
    /// claims.
    const COPIES: [&str; 3] = [
        "lay a copy aside",
        "change a value in the copy",
        "change lines in the copy",
    ];

    #[test]
    fn every_place_a_run_looked_at_is_claimed_from_when_all_is_laid_until_its_end() {
        let (_dir, weave) = made(&[]);
        let plan = weave.plan_of_all(Kind::ALL);
        let stores = ["a", "b"].map(|clone| weave.store(clone).0);
        let places = [&stores[..], &[weave.dir.join(super::entry::DIR)]].concat();
        let claims = || places.iter().map(|place| place.join(super::CLAIM).exists());
        let (effects, deletes) = (Cell::new(0), Cell::new(false));
        let watch = Before(|_, what: &str| {
            deletes.set(deletes.get() || DELETES.contains(&what));
            if COPIES.contains(&what) {
            } else if LAYS.contains(&what) || deletes.get() {
                assert!(!claims().any(|claimed| claimed), "before {what}");
            } else if !["make the entries' folder", "claim", "release"].contains(&what) {
                assert!(claims().all(|claimed| claimed), "before {what}");
                effects.set(effects.get() + 1);
            }
        });
        let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
        went.this.unwrap();
        assert!(effects.get() > 5 && deletes.get());
    }

    #[test]
    fn every_commit_a_run_goes_from_or_to_is_held_before_its_entry_stands() {
        for storage in crate::git::ref_storages() {
            let (_dir, weave) = made(storage);
            let plan = weave.plan_of_all(Kind::ALL);
            let looked = Cell::new(false);
            let watch = Before(|_, what: &str| {
                if what != "write the entry" {
                    return;
                }
                looked.set(true);
                for change in plan.changes() {
                    let Change::Ref(it) = change else { continue };
                    for commit in [&it.from, &it.to].into_iter().flatten() {
                        let log = ["merge-base", "--is-ancestor", commit.as_str()];
                        let log = [&log[..], &["refs/rwv/entries/log"]].concat();
                        git(&it.at.store().0, &log);
                    }
                }
            });
            let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
            went.this.unwrap();
            assert!(looked.get());
        }
    }

    #[test]
    fn what_a_run_took_away_outlives_the_cleaning_of_its_store() {
        for storage in crate::git::ref_storages() {
            let (_dir, weave) = made(storage);
            let a = weave.dir.join("a");
            git(&a, &["switch", "-q", "--orphan", "only-here"]);
            git(&a, &["commit", "-q", "--allow-empty", "-m", "only here"]);
            git(&a, &["tag", "-a", "-m", "tag of it", "marks", "HEAD"]);
            let went = ["refs/heads/only-here", "refs/tags/marks"];
            let stood = went.map(|name| git(&a, &["rev-parse", name]));
            git(&a, &["switch", "-q", "main"]);
            let plan = weave.plan(|draft| {
                draft.moves(weave.branch("a", "only-here"), None);
                draft.moves(tag(&weave, "marks"), None);
            });
            let writer = weave.writer();
            writer.write(&plan, &weave.typed("write")).this.unwrap();
            git(&a, &["reflog", "expire", "--expire=now", "HEAD"]);
            git(&a, &["gc", "-q", "--prune=now"]);
            let kept = writer.finished(&weave.store("a")).unwrap();
            let undo = writer
                .taking_back(kept[0].as_ref().unwrap())
                .unwrap()
                .unwrap();
            writer.write(&undo, &weave.typed("undo")).this.unwrap();
            assert_eq!(went.map(|name| git(&a, &["rev-parse", name])), stood);
        }
    }

    /// Its ref could go, and nothing would bring it back.
    #[test]
    fn a_ref_on_a_commit_that_is_missing_is_not_moved() {
        let (_dir, weave) = made(&[]);
        let missing = CommitId::parse(&"1234567890".repeat(4)).unwrap();
        let at = weave.dir.join("a/.git/refs/heads/broken");
        std::fs::write(&at, format!("{missing}\n")).unwrap();
        let broken = weave.branch("a", "broken");
        for (name, change) in [
            (broken, None),
            (weave.branch("a", "moves"), Some(missing.clone())),
        ] {
            let planner = |_: &Snapshot<'_>, mut draft: Draft<CommitId>| {
                draft.moves(name.clone(), change.clone());
                Ok(Planned::Plan(draft))
            };
            let went = weave.writer();
            let went = went.write_planned(&planner, &weave.typed("write")).this;
            let why = went.unwrap_err();
            assert!(
                !matches!(why, NotWritten::WentBack(_) | NotWritten::Stuck { .. }),
                "{why}"
            );
            assert!(why.to_string().contains(missing.short()), "{why}");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
        assert!(at.exists());
    }

    /// Git keeps none for a tag by itself, and none at all where it's told so.
    #[test]
    fn every_ref_that_moves_has_a_log_that_names_the_run() {
        for storage in crate::git::ref_storages() {
            let (_dir, weave) = made(storage);
            let a = weave.dir.join("a");
            git(&a, &["config", "core.logAllRefUpdates", "false"]);
            let two = weave.commit("a", "two");
            let plan = weave.plan(|draft| {
                draft.moves(weave.branch("a", "new"), Some(two.clone()));
                draft.moves(tag(&weave, "new"), Some(two.clone()));
            });
            let went = weave.writer().write(&plan, &weave.typed("write"));
            let id = went.this.unwrap().unwrap().id;
            for name in ["refs/heads/new", "refs/tags/new"] {
                let line = git(&a, &["log", "-g", "--format=%gs", name, "--"]);
                assert!(line.contains(&id) && line.contains("write"), "{line:?}");
            }
        }
    }

    /// Nothing but git's last answer says it.
    #[cfg(unix)]
    #[test]
    fn a_git_that_fails_as_it_moves_the_refs_is_not_taken_to_have_moved_them() {
        let (_dir, weave) = made(&[]);
        let plan = weave.plan_of_all(&[Kind::Ref]);
        let heads = weave.dir.join("a/.git/refs/heads");
        let watch = Before(|_, what: &str| {
            if what == "move the refs" {
                mode_of(&heads, 0o555);
            }
        });
        let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
        let closed = std::fs::write(heads.join("probe"), "").is_err();
        mode_of(&heads, 0o755);
        if !closed {
            return crate::report_skip("this user writes in every folder");
        }
        let went = went.this;
        assert!(matches!(went, Err(NotWritten::Stuck { .. })), "{went:?}");
        let said = went.unwrap_err().to_string();
        let verb = weave.typed("write").verb;
        let was = format!(
            " UTC in {} was cut short and can go neither",
            weave.dir.display()
        );
        let begins = format!("`rwv {verb}` of ");
        assert!(said.starts_with(&begins) && said.contains(&was), "{said}");
        assert!(
            said.contains(&format!(
                "`rwv -C {} doctor --end-where-it-stands ",
                crate::workspace::quoted(&weave.dir)
            )),
            "{said}"
        );
        let goes_on = "the next rwv command that writes here ends the run by itself.\nOr end it";
        assert!(said.contains(goes_on), "{said}");
        all_are(&weave, plan.changes(), &Side::From);
        assert_eq!(weave.end_open().unwrap()[0].way, Way::On);
        all_are(&weave, plan.changes(), &Side::To);
        assert_eq!(weave.left_by_git(), Vec::<PathBuf>::new());
    }

    /// `git switch` takes it for that branch as well, and moves it.
    #[test]
    fn a_checkout_on_another_name_of_a_branch_is_on_that_branch() {
        let (_dir, weave) = made(&[]);
        let a = weave.dir.join("a");
        let alias = ["symbolic-ref", "refs/heads/alias", "refs/heads/moves"];
        git(&a, &alias);
        git(&a, &["switch", "-q", "alias"]);
        let two = weave.commit("a", "two");
        let plan = weave.plan(|draft| draft.moves(weave.branch("a", "moves"), Some(two.clone())));
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        assert!(matches!(went, Err(NotWritten::Refused(_))), "{went:?}");
        all_are(&weave, plan.changes(), &Side::From);
    }

    #[test]
    fn a_store_rwv_never_wrote_in_keeps_no_entry() {
        for storage in crate::git::ref_storages() {
            let (_dir, weave) = made(storage);
            let kept = weave.writer().finished(&weave.store("a"));
            assert!(kept.unwrap().is_empty());
        }
    }

    /// Nobody can write there, so nothing in it has to be held.
    #[cfg(unix)]
    #[test]
    fn a_store_that_is_closed_to_writing_can_be_looked_at_and_not_written_in() {
        let (_dir, weave) = made(&[]);
        let b = weave.store("b").0;
        let looks_at_b = weave.branch("b", "goes");
        let writes = |clone: &str| {
            let planner = |now: &Snapshot<'_>, mut draft: Draft<CommitId>| {
                now.tip(&looks_at_b)?;
                draft.moves(weave.branch(clone, "goes"), None);
                Ok(Planned::Plan(draft))
            };
            let writer = weave.writer();
            writer.write_planned(&planner, &weave.typed("write")).this
        };
        mode_of(&b, 0o555);
        if std::fs::write(b.join("probe"), "").is_ok() {
            mode_of(&b, 0o755);
            return crate::report_skip("this user writes in every folder");
        }
        let (in_a, in_b) = (writes("a"), writes("b"));
        mode_of(&b, 0o755);
        assert!(matches!(in_a, Ok(Planned::Plan(Some(_)))), "{in_a:?}");
        let why = in_b.unwrap_err().to_string();
        assert!(why.contains(b.to_str().unwrap()), "{why}");
        assert!(weave.stands("b", "refs/heads/goes").is_some());
    }

    #[test]
    fn a_run_is_not_taken_back_over_what_changed_since() {
        let (_dir, weave) = made(&[]);
        let plan = weave.plan_of_all(Kind::ALL);
        let writer = weave.writer();
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        let of_linked = weave.branch("b", "linked");
        // Of these an undo leaves what somebody changed, and names it.
        let is_apart = |change: &&Change| match change {
            Change::Clone(_) | Change::Linked(_) | Change::Record(_) | Change::Bits(_) => true,
            Change::Ref(it) => it.at == of_linked,
            _ => false,
        };
        let (apart, others): (Vec<_>, Vec<_>) = plan.changes().iter().partition(is_apart);
        for change in [others[0], others[others.len() - 1]] {
            let kept = writer.finished(&weave.store("a")).unwrap();
            assert!(weave.disturb(change));
            let undo = writer.taking_back(kept[0].as_ref().unwrap()).unwrap();
            let Err(NoneBack::For(not_back)) = undo else {
                panic!("{undo:?}");
            };
            assert!(
                not_back.iter().any(|it| it.change == *change),
                "{not_back:?}"
            );
        }
        let rest = others[1..others.len() - 1].iter().chain(&apart);
        let rest: Vec<Change> = rest.map(|change| (*change).clone()).collect();
        all_are(&weave, &rest, &Side::To);
    }

    #[test]
    fn a_plan_that_changes_nothing_only_claims_what_it_looked_at() {
        let (_dir, weave) = made(&[]);
        let stands = weave.commit("a", "one");
        let plan =
            weave.plan(|draft| draft.moves(weave.branch("a", "moves"), Some(stands.clone())));
        let files = || {
            let mut tree = tree(&weave.dir);
            tree.retain(|at, _| !at.is_dir());
            tree
        };
        let before = files();
        let effects = RefCell::new(Vec::new());
        let watch = Before(|_, what: &str| effects.borrow_mut().push(what.to_owned()));
        let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
        assert_eq!(went.this.unwrap(), None);
        assert_eq!(effects.into_inner(), ["claim", "release"]);
        assert_eq!(files(), before);
    }

    #[test]
    fn a_branch_a_checkout_is_on_is_not_moved_under_it() {
        let (_dir, weave) = made(&[]);
        let one = weave.commit("a", "one");
        let plan = weave.plan(|draft| draft.moves(weave.branch("a", "main"), Some(one.clone())));
        let why = weave.writer().write(&plan, &weave.typed("write")).this;
        let why = why.unwrap_err().to_string();
        assert!(why.contains("is in use in"), "{why}");
        all_are(&weave, plan.changes(), &Side::From);
    }

    /// Of a ref the plan only asked about.
    #[test]
    fn an_answer_that_changed_since_has_the_command_plan_once_more_and_then_refuse() {
        for keeps_moving in [false, true] {
            let (_dir, weave) = made(&[]);
            let plans = Cell::new(0);
            let planner = |weave_now: &Snapshot<'_>, mut draft: Draft<CommitId>| {
                weave_now.tip(&weave.branch("b", "goes"))?;
                draft.moves(weave.branch("a", "moves"), Some(weave.commit("a", "two")));
                if keeps_moving || plans.get() == 0 {
                    let to = ["refs/x/one", "refs/x/three"][plans.get() % 2];
                    git(&weave.dir.join("b"), &["update-ref", "refs/heads/goes", to]);
                }
                plans.set(plans.get() + 1);
                Ok(Planned::Plan(draft))
            };
            let went = weave
                .writer()
                .write_planned(&planner, &weave.typed("write"));
            assert_eq!(plans.get(), 2);
            match (keeps_moving, went.this) {
                (false, Ok(Planned::Plan(Some(ended)))) => assert_eq!(ended.way, Way::On),
                (true, Err(NotWritten::Moved(what))) => {
                    assert!(what[0].contains("branch goes"), "{what:?}");
                    assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
                }
                (_, other) => panic!("{other:?}"),
            }
        }
    }

    fn written_by_another(weave: &Weave, text: &str) -> PathBuf {
        let entries = Entries {
            root: weave.dir.clone(),
        };
        std::fs::create_dir_all(entries.dir()).unwrap();
        let file = entries.file_of("0000000000001-00000000");
        std::fs::write(&file, text).unwrap();
        file
    }

    #[test]
    fn an_entry_of_a_newer_rwv_is_named_and_nothing_is_written_where_it_is() {
        let (_dir, weave) = made(&[]);
        let store = crate::path_spelling::resolve(&weave.store("b").0).unwrap();
        let text = serde_json::json!({
            "head": {
                "version": 2, "release": "9.9.9", "id": "0000000000001-00000000",
                "created_ms": 1, "takes_back": null, "root": weave.dir,
                "needs": { "weave": false, "stores": [store] },
                "verb": "sync",
                "who": { "workspace": weave.dir, "host": "there", "pid": 1 },
            },
            "what": "no release of this version knows",
        });
        let file = written_by_another(&weave, &text.to_string());
        let of = |clone: &str| {
            let plan = weave.plan(|draft| {
                draft.moves(weave.branch(clone, "goes"), None);
            });
            let mut typed = weave.typed("write");
            typed.kept_in = Some(weave.store(clone));
            (
                plan.changes()[0].clone(),
                weave.writer().write(&plan, &typed).this,
            )
        };
        let (change, why) = of("b");
        let why = why.unwrap_err().to_string();
        let run = "`rwv sync` of 1970-01-01 00:00 UTC in ";
        let said = [
            "9.9.9",
            "version 2",
            "Upgrade rwv: rwv 9.9.9",
            run,
            file.to_str().unwrap(),
        ];
        for said in said {
            assert!(why.contains(said), "{why}");
        }
        all_are(&weave, &[change], &Side::From);
        let (change, went) = of("a");
        assert_eq!(went.unwrap().unwrap().way, Way::On);
        all_are(&weave, &[change], &Side::To);
    }

    #[test]
    fn a_file_that_is_no_whole_entry_keeps_everybody_from_writing() {
        let (_dir, weave) = made(&[]);
        let file = written_by_another(&weave, "{\"head\": {\"version\": 1, ");
        let why = weave.next(&weave.writer()).this.unwrap_err().to_string();
        assert!(why.contains(file.to_str().unwrap()), "{why}");
        let needs = Needs {
            weave: false,
            stores: [crate::path_spelling::resolve(&weave.store("c").0).unwrap()].into(),
        };
        let ended = weave.writer().end_open_in(&needs);
        assert!(matches!(ended, Err(NotWritten::Unreadable(_))), "{ended:?}");
        assert_eq!(weave.stands("a", "refs/heads/next"), None);
    }
}
