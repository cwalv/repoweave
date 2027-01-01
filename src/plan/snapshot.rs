//! The weave as a planner sees it: it asks, and what it asked is noted with the
//! answer, so that a plan says what it rests on.

use super::clones::{Is, OfClone};
use super::part::{part_in, FileThen, PartAt};
use super::{Bytes, Change, Commit, Content, FileAt, HeadAt, LeadsTo, NewCommits, Otherwise, Plan};
use crate::path_spelling::CanonicalPath;
use crate::tree_path::TreePath;
use crate::vcs::{
    AtCheckout, AtPlace, Bits, CommitId, ConfigFile, Files, InTheMiddle, KeepsTexts, Lacks,
    ListedRefs, Look, Looks, Midst, Paths, Place, Places, RawRefName, ReadsCheckouts, Stand,
    StandingRefs, SubmoduleAt, Tracked, Untouched, Wanted, WriteBit,
};
use crate::whose::change::{CheckoutAt, RefAt, RemoteBranchAt, RootAt, StoreAt, Thing};
use crate::whose::facts::{unread, Answers, Fact, Question, Unread, WhyUnread};
use crate::workspace::quoted;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Where a ref stands.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tip(Option<Commit>);

impl Fact for Tip {
    const ASKS: Question = Question::WhereARefStands;
    type Of = RefAt;
}

/// The checkouts that have a ref checked out, or are stopped in an operation
/// that moves it in the end.
#[derive(Debug, Clone, PartialEq, Eq)]
struct InUse(Vec<CheckoutAt>);

impl Fact for InUse {
    const ASKS: Question = Question::WhatStandsOnIt;
    type Of = RefAt;
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Found(Option<(Content, Option<u32>)>);

impl Fact for Found {
    const ASKS: Question = Question::WhichTextsStand;
    type Of = FileAt;
}

/// How the paths a plan moves stand in a checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Stood(Stand);

impl Fact for Stood {
    const ASKS: Question = Question::StateOfTheCheckout;
    type Of = CheckoutAt;
}

/// A checkout with all that is in it.
struct WholeCheckout;

impl Fact for WholeCheckout {
    const ASKS: Question = Question::StateOfTheCheckout;
    type Of = CheckoutAt;
}

/// What the move of a branch writes.
struct WriteBits;

impl Fact for WriteBits {
    const ASKS: Question = Question::StateOfTheCheckout;
    type Of = CheckoutAt;
}

struct Brings;

impl Fact for Brings {
    const ASKS: Question = Question::WhatTheMoveWrites;
    type Of = StoreAt;
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Part(Vec<Bytes>, FileThen);

impl Fact for Part {
    const ASKS: Question = Question::WhichTextsStand;
    type Of = PartAt;
}

/// A folder that goes as a whole or that one comes to, with what is to be done there.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct LookedAt {
    pub(super) at: CheckoutAt,
    pub(super) is: Is,
    /// The one it has, or that has it.
    store: Option<StoreAt>,
    look: Look,
    /// The names of what tools write in it.
    outputs: BTreeSet<String>,
    /// The checkouts that come or go in the same plan.
    beside: BTreeSet<PathBuf>,
}

impl LookedAt {
    pub(super) fn new(
        at: PathBuf,
        is: Is,
        look: Look,
        outputs: &BTreeSet<String>,
        beside: &BTreeSet<PathBuf>,
    ) -> Self {
        let store = match &is {
            Is::Clone => Some(StoreAt(crate::git::store_path_in(&at))),
            is => is.store().cloned(),
        };
        let beside = match &is {
            Is::Clone | Is::CheckoutOf(_) => beside.clone(),
            Is::AtRoot(_) => BTreeSet::new(),
        };
        Self {
            is,
            store,
            at: CheckoutAt(at),
            look,
            outputs: outputs.clone(),
            beside,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Whole(AtPlace);

impl Fact for Whole {
    const ASKS: Question = Question::WhichRepositoriesAreInside;
    type Of = LookedAt;
}

/// An answer, or why there is none. Two that couldn't be read are the same
/// answer, whatever the reason.
#[derive(Debug, Clone)]
pub struct Answer<T>(Result<T, String>);

impl<T: PartialEq> PartialEq for Answer<T> {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Ok(a), Ok(b)) => a == b,
            (Err(_), Err(_)) => true,
            _ => false,
        }
    }
}

impl<T: Eq> Eq for Answer<T> {}

#[cfg(test)]
impl<T> Answer<T> {
    pub(super) fn of(answer: T) -> Self {
        Self(Ok(answer))
    }
}

/// A question with the answer a plan was made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Relied {
    Tip(RefAt, Answer<Option<Commit>>),
    InUse(RefAt, Answer<Vec<CheckoutAt>>),
    File(FileAt, Answer<Option<Content>>),
    /// Which of the texts the store lacks.
    Texts(StoreAt, Wanted, Answer<Lacks>),
    /// Which of the paths a checkout of the store leaves out by its rules.
    LeftOut(
        CheckoutAt,
        StoreAt,
        BTreeSet<TreePath>,
        Answer<BTreeSet<TreePath>>,
    ),
    /// Which files stand unchanged in a checkout of the store that its rules leave out.
    Outside(CheckoutAt, StoreAt, Answer<BTreeMap<TreePath, Tracked>>),
    /// That paths of a checkout of the store stand so.
    Paths(CheckoutAt, StoreAt, Places, Answer<Stand>),
    Part(PartAt, Answer<Vec<Bytes>>),
    Clone(LookedAt, Answer<AtPlace>),
    Bits(CheckoutAt, StoreAt, Answer<Bits>),
    /// With the names of what tools write in it.
    Linked(CheckoutAt, StoreAt, BTreeSet<String>, Answer<AtCheckout>),
    /// What keeps a checkout of the store on what it's on.
    Kept(CheckoutAt, StoreAt, Answer<Option<String>>),
    /// How a checkout stands in the middle of what is done there.
    Midst(CheckoutAt, Looks, Answer<Midst>),
}

/// The tree without a file, which every git has.
const NO_FILES: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

#[derive(Clone)]
struct Sources<'w> {
    untouched: &'w dyn Untouched,
    refs: &'w dyn StandingRefs,
    files: &'w dyn ReadsCheckouts,
    config: &'w dyn ConfigFile,
}

/// A move of a branch, and how each path stands before and after it.
type Moves = (Files, Files, Otherwise);
pub(super) type Moved = Result<BTreeMap<TreePath, [Place; 2]>, String>;

/// The places a checkout was asked about, and what was answered.
type StoodAs = (Places, Result<Stand, String>);

type OnBranches = Result<Vec<(CheckoutAt, Result<Vec<RawRefName>, String>)>, String>;

#[derive(Clone, Default)]
struct Read {
    tips: Answers<Tip>,
    in_use: Answers<InUse>,
    files: Answers<Found>,
    parts: Answers<Part>,
    clones: Answers<Whole>,
    checkouts: BTreeMap<StoreAt, OnBranches>,
    refs: BTreeMap<StoreAt, Option<Arc<ListedRefs>>>,
    moves: BTreeMap<StoreAt, Vec<(Moves, Arc<Moved>)>>,
    stood: BTreeMap<CheckoutAt, Arc<StoodAs>>,
    bits: BTreeMap<CheckoutAt, Result<Bits, String>>,
    linked: BTreeMap<(CheckoutAt, StoreAt, BTreeSet<String>), Result<AtCheckout, String>>,
    kept: BTreeMap<CheckoutAt, Result<Option<String>, String>>,
    /// Each with its answer, of what has no place of its own here.
    others: Vec<Relied>,
    midst: BTreeMap<(CheckoutAt, Looks), Result<Midst, String>>,
    submodules: BTreeMap<(CheckoutAt, TreePath), (Option<Tracked>, SubmoduleAt)>,
    /// What the plans before bring paths to.
    brought: BTreeMap<CheckoutAt, Places>,
}

/// Texts by the store that lacks them.
pub(crate) type ToGet = BTreeMap<StoreAt, BTreeSet<String>>;

/// What was fetched into a store before this was read.
#[derive(Debug, Clone, Default)]
pub(crate) struct Fetched {
    pub(crate) asked: BTreeSet<String>,
    /// Why it didn't come.
    pub(crate) failed: Option<String>,
}

impl Read {
    /// Take in what was read beside this, from the same on.
    fn take_in(&mut self, beside: Self) {
        let Self {
            tips,
            in_use,
            files,
            parts,
            clones,
            checkouts,
            refs,
            moves,
            stood,
            bits,
            linked,
            kept,
            others,
            midst,
            submodules,
            brought: _,
        } = beside;
        self.tips.extend(tips);
        self.in_use.extend(in_use);
        self.files.extend(files);
        self.parts.extend(parts);
        self.clones.extend(clones);
        self.checkouts.extend(checkouts);
        self.refs.extend(refs);
        for (store, moves) in moves {
            let known = self.moves.entry(store).or_default();
            for (of, moved) in moves {
                if !known.iter().any(|(known, _)| *known == of) {
                    known.push((of, moved));
                }
            }
        }
        self.stood.extend(stood);
        self.bits.extend(bits);
        self.linked.extend(linked);
        self.kept.extend(kept);
        for relied in others {
            if !self.others.contains(&relied) {
                self.others.push(relied);
            }
        }
        self.midst.extend(midst);
        self.submodules.extend(submodules);
    }
}

pub struct Snapshot<'w> {
    sources: Sources<'w>,
    read: RefCell<Read>,
    asked: RefCell<Vec<Relied>>,
    /// The texts that what is planned can't be written without.
    to_get: RefCell<ToGet>,
    fetched: Arc<BTreeMap<StoreAt, Fetched>>,
    /// What the plans before make so, and the commits they have yet to be
    /// made.
    by_plan: BTreeSet<Thing>,
    /// The clones that they make, move or take away, of which nothing is known
    /// until they are written.
    clones_by_plan: Vec<OfClone>,
    /// The checkouts that they make or take away, as those.
    linked_by_plan: Vec<PathBuf>,
    to_make: NewCommits,
}

/// `at` as every answer about it is kept: whichever way its store is spelled,
/// it's one.
pub(super) fn named(at: &RefAt) -> RefAt {
    let store = CanonicalPath::of(&at.store().0);
    let mut at = at.clone().in_store(StoreAt(store.into_path_buf()));
    if let RefAt::Head { checkout, .. } = &mut at {
        *checkout = checkout_named(checkout);
    }
    at
}

/// As [`named`].
pub(super) fn head_named(head: &HeadAt) -> HeadAt {
    let store = CanonicalPath::of(&head.store().0);
    head.clone().in_store(StoreAt(store.into_path_buf()))
}

pub(super) fn file_named(at: &FileAt) -> FileAt {
    let folder = |at: &Path| CanonicalPath::of(at).into_path_buf();
    let mut at = at.clone();
    match &mut at {
        FileAt::Own(own) => *own = own.clone().in_folder(folder),
        FileAt::AtRoot(it) => it.root = RootAt(folder(&it.root.0)),
        FileAt::InCheckout(it) => it.checkout = CheckoutAt(folder(&it.checkout.0)),
    }
    at
}

/// As [`named`].
pub(super) fn remote_named(at: RemoteBranchAt) -> RemoteBranchAt {
    let store = CanonicalPath::of(&at.store.0);
    RemoteBranchAt {
        store: StoreAt(store.into_path_buf()),
        ..at
    }
}

/// As [`named`].
pub(super) fn folder_named(at: &Path) -> PathBuf {
    CanonicalPath::of(at).into_path_buf()
}

pub(crate) fn checkout_named(at: &CheckoutAt) -> CheckoutAt {
    CheckoutAt(CanonicalPath::of(&at.0).into_path_buf())
}

/// What to say of `at` where nothing stands.
pub(crate) fn isnt_there(at: &RefAt) -> &'static str {
    match at {
        RefAt::Head { .. } => "is on a branch, or no checkout stands there",
        _ => "isn't there",
    }
}

/// Why `of`, which the checkouts `on_it` are on, isn't that of `at` alone.
pub(crate) fn isnt_there_alone(
    of: &RefAt,
    on_it: &[CheckoutAt],
    at: &CheckoutAt,
) -> Option<String> {
    let is_it = |other: &&CheckoutAt| checkout_named(other) == checkout_named(at);
    match on_it.iter().find(|other| !is_it(other)) {
        Some(other) => Some(format!("is in use in {other}")),
        None if on_it.is_empty() => Some(match of {
            RefAt::Head { .. } => isnt_there(of).to_owned(),
            _ => format!("isn't checked out in {at}"),
        }),
        None => None,
    }
}

/// The one spelling of `at`. The file itself may be a link, which is then what
/// stands there.
pub(super) fn place_of(at: &Path) -> PathBuf {
    match (at.parent(), at.file_name()) {
        (Some(folder), Some(name)) => CanonicalPath::of(folder).as_path().join(name),
        _ => at.to_path_buf(),
    }
}

/// Whether `at` stands in `folder` or is it. A link is where it stands itself,
/// wherever it leads.
pub(super) fn is_in(at: &Path, folder: &Path) -> bool {
    place_of(at).strip_prefix(place_of(folder)).is_ok()
}

/// Whether one of the two is in the other.
pub(super) fn meet(one: &Path, other: &Path) -> bool {
    is_in(one, other) || is_in(other, one)
}

/// What was asked for by the time this was had. A look at the disk that is given
/// it comes after the asking, so that a change in between shows in that look, or
/// in the one the writer takes under its locks.
pub struct Asked {
    relied: Vec<Relied>,
    lacks: RefCell<BTreeSet<FileAt>>,
}

/// What an [`Asked`] has of a place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen<T> {
    Is(T),
    /// It was asked for, and there is no such answer, for this reason.
    Cannot(String),
    /// Whatever is judged without it is dropped: it's asked for, and judged anew.
    NotYet,
}

impl Asked {
    /// What stands at `at`: a file, a link by where it leads, or nothing.
    pub fn place(&self, at: &FileAt) -> Seen<Option<&Content>> {
        let of = file_named(at);
        let answer = self.relied.iter().find_map(|relied| match relied {
            Relied::File(at, Answer(answer)) if *at == of => Some(answer),
            _ => None,
        });
        match answer {
            Some(Ok(found)) => Seen::Is(found.as_ref()),
            Some(Err(why)) => Seen::Cannot(why.clone()),
            None => {
                self.lacks.borrow_mut().insert(of);
                Seen::NotYet
            }
        }
    }

    /// The bytes of the file at `at`. Who has them has the [`place`](Self::place)
    /// too, but not the other way round: a link has no text of its own.
    pub fn text(&self, at: &FileAt) -> Seen<Option<&[u8]>> {
        match self.place(at) {
            Seen::Is(None) => Seen::Is(None),
            Seen::Is(Some(Content::Text(Bytes(text)))) => Seen::Is(Some(text)),
            Seen::Is(Some(Content::Digest(_))) => unreachable!("what is read has its text"),
            Seen::Is(Some(Content::Link(_))) => Seen::Cannot(format!("{at} is a link")),
            Seen::Cannot(why) => Seen::Cannot(why),
            Seen::NotYet => Seen::NotYet,
        }
    }

    pub(crate) fn lacks_any(&self) -> bool {
        !self.lacks.borrow().is_empty()
    }
}

/// Only a judge that asks for something new each time gets so far.
const ROUNDS_THAT_NO_JUDGE_NEEDS: usize = 1000;

/// The weave as it would be once a plan is written.
pub struct After<'w>(pub(super) Snapshot<'w>);

impl<'w> Snapshot<'w> {
    pub(crate) fn of(
        untouched: &'w dyn Untouched,
        refs: &'w dyn StandingRefs,
        files: &'w dyn ReadsCheckouts,
        config: &'w dyn ConfigFile,
    ) -> Self {
        Self {
            sources: Sources {
                untouched,
                refs,
                files,
                config,
            },
            read: RefCell::default(),
            asked: RefCell::default(),
            to_get: RefCell::default(),
            fetched: Arc::default(),
            by_plan: BTreeSet::new(),
            clones_by_plan: Vec::new(),
            linked_by_plan: Vec::new(),
            to_make: NewCommits::default(),
        }
    }

    /// Where `at` stands, `None` where there is no such ref. Only after a plan
    /// can that be a commit that isn't made yet.
    pub fn tip(&self, at: &RefAt) -> Result<Option<Commit>, Unread> {
        let at = &named(at);
        let known = match self.goes_with(&at.store().0) {
            Some(why) => Err(unread::<Tip>(at, why)),
            None => self.read.borrow().tips.of(at).cloned(),
        };
        let answer = known.or_else(|unread| {
            not_asked(unread)?;
            let mut kept = self.read.borrow_mut();
            let refs = self.sources.refs;
            let listed = kept.refs.entry(at.store().clone());
            // One ref that can't be read keeps nobody from the others.
            let listed = listed.or_insert_with(|| refs.listed(at.store()).ok().map(Arc::new));
            let read = match listed {
                Some(listed) if !matches!(at, RefAt::Head { .. }) => refs.stands_among(listed, at),
                _ => refs.stands(at),
            };
            kept.tips
                .take(at.clone(), read.map(|tip| Tip(tip.map(Commit::There))));
            kept.tips.of(at).cloned()
        });
        let answer = answer.map(|Tip(tip)| tip);
        self.note(Relied::Tip(at.clone(), noted(&answer)));
        answer
    }

    /// The checkouts that have `at` checked out, or are stopped in an
    /// operation that moves it in the end.
    pub fn in_use(&self, at: &RefAt) -> Result<Vec<CheckoutAt>, Unread> {
        let at = &named(at);
        let known = match self.goes_with(&at.store().0) {
            Some(why) => Err(unread::<InUse>(at, why)),
            None => self.read.borrow().in_use.of(at).cloned(),
        };
        let answer = known.or_else(|unread| {
            not_asked(unread)?;
            let mut kept = self.read.borrow_mut();
            let read = self.read_in_use(&mut kept, at);
            kept.in_use.take(at.clone(), read.map(InUse));
            kept.in_use.of(at).cloned()
        });
        let answer = answer.map(|InUse(checkouts)| checkouts);
        self.note(Relied::InUse(at.clone(), noted(&answer)));
        answer
    }

    /// What stands at `at`, which lies in no commit, `None` where nothing does.
    pub fn content_of(&self, at: &FileAt) -> Result<Option<Content>, Unread> {
        let of = file_named(at);
        let named = of.in_its_root().map(|at| at.path.on_disk());
        let why = match named {
            Some(Err(why)) => Some(WhyUnread::CouldNotRead(why.to_string())),
            _ => self.goes_with(&of.path()),
        };
        let known = match why {
            Some(why) => Err(unread::<Found>(&of, why)),
            None => self.read.borrow().files.of(&of).cloned(),
        };
        let answer = known.or_else(|unread| {
            not_asked(unread)?;
            let mut kept = self.read.borrow_mut();
            let at = of.path();
            let way = of.in_its_root();
            let way = way.and_then(|of| self.sources.files.in_the_way(&of.checkout, &of.path));
            let read = way.map_or_else(|| content_at(&at), Err);
            let read = read.map(|found| Found(found.map(|it| (it, mode_at(&at)))));
            kept.files.take(of.clone(), read);
            kept.files.of(&of).cloned()
        });
        let answer = answer.map(|Found(found)| found.map(|(content, _)| content));
        self.note(Relied::File(of, noted(&answer)));
        answer
    }

    /// What `judge` says once all that it judges was asked for before it. It may
    /// run more than once, and only its last word counts, so it writes and prints
    /// nothing.
    pub fn judged<T>(&self, judge: &dyn Fn(&Asked) -> anyhow::Result<T>) -> anyhow::Result<T> {
        let mut was_asked = BTreeSet::new();
        for _ in 0..ROUNDS_THAT_NO_JUDGE_NEEDS {
            let asked = Asked {
                relied: self.asked.borrow().clone(),
                lacks: RefCell::default(),
            };
            let judged = judge(&asked);
            let lacks = asked.lacks.into_inner();
            if lacks.is_empty() {
                return judged;
            }
            if lacks.is_subset(&was_asked) {
                break;
            }
            for at in &lacks {
                // An answer that can't be read is one too, and is noted.
                let _ = self.content_of(at);
            }
            was_asked.extend(lacks);
        }
        Err(crate::untokened!(
            InternalInvariant,
            "internal: what is judged here never has all it asks for, last {}",
            was_asked.last().map_or_else(String::new, FileAt::to_string)
        ))
    }

    /// What `moved` answers of `of`, which nobody can change.
    pub(super) fn kept_places(
        &self,
        store: &StoreAt,
        of: Moves,
        moved: impl FnOnce() -> Result<Moved, Unread>,
    ) -> Result<Moved, Unread> {
        if let Some(all) = self.read.borrow().moves.get(store) {
            if let Some((_, moved)) = all.iter().find(|(known, _)| *known == of) {
                return Ok(Moved::clone(moved));
            }
        }
        let moved = Arc::new(moved()?);
        let kept = (of, Arc::clone(&moved));
        let mut read = self.read.borrow_mut();
        read.moves.entry(store.clone()).or_default().push(kept);
        Ok(Moved::clone(&moved))
    }

    /// How `paths` stand in the checkout at `at`, of which the last answer is
    /// kept.
    pub fn stand(&self, at: &CheckoutAt, store: &StoreAt, paths: &Places) -> Result<Stand, Unread> {
        let at = &checkout_named(at);
        let (by_plan, asked) = self.by_the_plan_before(at, paths);
        let known = self.read.borrow().stood.get(at).cloned();
        let known = known.filter(|known| known.0 == asked);
        let known = known.unwrap_or_else(|| {
            let stand = self.sources.files.stand(at, &asked);
            let stand = Arc::new((asked.clone(), stand.map_err(|e| format!("{e:#}"))));
            let mut kept = self.read.borrow_mut();
            kept.stood.insert(at.clone(), Arc::clone(&stand));
            stand
        });
        let stand = known.1.clone();
        let asked = Relied::Paths(at.clone(), store.clone(), asked, Answer(stand.clone()));
        self.note(asked);
        let mut stand = stand.map_err(|e| unread::<Stood>(at, WhyUnread::CouldNotRead(e)))?;
        stand.differ.extend(by_plan.differ);
        stand.conflicts.extend(by_plan.conflicts);
        stand.left_out.extend(by_plan.left_out);
        Ok(stand)
    }

    /// How those of `paths` stand that the plan before brings to the checkout at `at`,
    /// and the others, which are still to be asked about.
    fn by_the_plan_before(&self, at: &CheckoutAt, paths: &Places) -> (Stand, Places) {
        let read = self.read.borrow();
        let brought = read.brought.get(at);
        let (mut by_plan, mut asked) = (Stand::default(), Places::new());
        for (path, side) in paths {
            match (brought.and_then(|brought| brought.get(path)), side) {
                (Some(is), side) if is.is_as(side) => {}
                (Some(Place::InConflict { file, stages }), Place::Committed(Some(is)))
                    if file.as_ref() == Some(is) =>
                {
                    by_plan.conflicts.insert(path.clone(), stages.clone());
                }
                (Some(Place::LeftOut(file)), Place::Committed(Some(is))) if file == is => {
                    by_plan.left_out.insert(path.clone());
                }
                (Some(_), _) => {
                    let why = "the plan before brings something else there".to_owned();
                    by_plan.differ.insert(path.clone(), why);
                }
                (None, _) => drop(asked.insert(path.clone(), side.clone())),
            }
        }
        (by_plan, asked)
    }

    /// Read at once what [`keeps_from_switching`](Self::keeps_from_switching) and
    /// [`stand`](Self::stand) answer of the checkout at `at`, where neither is known.
    pub(super) fn reads_to_switch(&self, at: &CheckoutAt, paths: &Places) {
        let (_, asked) = self.by_the_plan_before(at, paths);
        let mut read = self.read.borrow_mut();
        if read.kept.contains_key(at) || read.stood.contains_key(at) {
            return;
        }
        let both = self.sources.files.stand_to_switch(at, &asked);
        let (keeps, stand) = match both.map_err(|e| format!("{e:#}")) {
            Ok((keeps, stand)) => (Ok(keeps), stand.map_err(|e| format!("{e:#}"))),
            Err(why) => (Err(why.clone()), Err(why)),
        };
        read.kept.insert(at.clone(), keeps);
        read.stood.insert(at.clone(), Arc::new((asked, stand)));
    }

    /// The answer that `of` finds in what was asked, or else what `read` answers.
    fn known_or<T: Clone>(
        &self,
        of: impl Fn(&Relied) -> Option<&Answer<T>>,
        read: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let known = self.read.borrow().others.iter().find_map(of).cloned();
        known.map_or_else(read, |Answer(known)| known)
    }

    /// Have `relied` for [`known_or`](Self::known_or) from then on.
    fn keep_and_note(&self, relied: Relied) {
        let mut read = self.read.borrow_mut();
        if !read.others.contains(&relied) {
            read.others.push(relied.clone());
        }
        drop(read);
        self.note(relied);
    }

    /// Those of `paths` that the checkout at `at` leaves out by its rules.
    pub(super) fn left_out(
        &self,
        at: &CheckoutAt,
        store: &StoreAt,
        paths: BTreeSet<TreePath>,
    ) -> Result<BTreeSet<TreePath>, Unread> {
        let left_out = self.known_or(
            |relied| match relied {
                Relied::LeftOut(of, _, of_them, answer) => {
                    (of == at && *of_them == paths).then_some(answer)
                }
                _ => None,
            },
            || {
                let left_out = self.sources.files.left_out(at, &paths);
                left_out.map_err(|e| format!("{e:#}"))
            },
        );
        let answer = Answer(left_out.clone());
        self.keep_and_note(Relied::LeftOut(at.clone(), store.clone(), paths, answer));
        left_out.map_err(|why| unread::<Stood>(at, WhyUnread::CouldNotRead(why)))
    }

    /// What has the checkout at `at` leave `path` out, and how it's taken back.
    pub(super) fn why_left_out(&self, at: &CheckoutAt, path: &TreePath, by_rule: bool) -> String {
        self.sources.files.why_left_out(at, path, by_rule)
    }

    /// The files that stand unchanged in the checkout at `at` though its rules leave
    /// them out.
    pub(super) fn stand_outside(
        &self,
        at: &CheckoutAt,
        store: &StoreAt,
    ) -> Result<BTreeMap<TreePath, Tracked>, Unread> {
        let stand = self.known_or(
            |relied| match relied {
                Relied::Outside(of, _, answer) => (of == at).then_some(answer),
                _ => None,
            },
            || {
                let stand = self.sources.files.stand_outside(at);
                stand.map_err(|e| format!("{e:#}"))
            },
        );
        let answer = Answer(stand.clone());
        self.keep_and_note(Relied::Outside(at.clone(), store.clone(), answer));
        stand.map_err(|why| unread::<Stood>(at, WhyUnread::CouldNotRead(why)))
    }

    /// Those of `paths` that the VCS has in the checkout at `at`, as far as that can be
    /// told. It isn't noted as asked.
    pub(super) fn tracked(
        &self,
        at: &CheckoutAt,
        paths: &BTreeSet<TreePath>,
    ) -> BTreeSet<TreePath> {
        self.sources.files.tracked(at, paths).unwrap_or_default()
    }

    /// Those of `paths` that the VCS is told to pass over in the checkout at `at` and
    /// that it hasn't all the same. It isn't noted as asked.
    pub(super) fn passed_over(
        &self,
        at: &CheckoutAt,
        paths: &BTreeSet<TreePath>,
    ) -> Result<BTreeSet<TreePath>, Unread> {
        if paths.is_empty() {
            return Ok(BTreeSet::new());
        }
        let passed_over = self.sources.files.passed_over(at, paths);
        let mut passed_over = passed_over
            .map_err(|e| unread::<Stood>(at, WhyUnread::CouldNotRead(format!("{e:#}"))))?;
        if !passed_over.is_empty() {
            let tracked = self.tracked(at, &passed_over);
            passed_over.retain(|path| !tracked.contains(path));
        }
        Ok(passed_over)
    }

    /// Whether that is so, as far as it can be told.
    pub(super) fn is_as_written(
        &self,
        at: &CheckoutAt,
        path: &TreePath,
        text: &Tracked,
        to: &CommitId,
    ) -> bool {
        let files = self.sources.files;
        files.is_as_written(at, path, text, to).unwrap_or(false)
    }

    /// Those of `texts` that `store` hasn't.
    pub(super) fn lacks(
        &self,
        store: &StoreAt,
        texts: &BTreeSet<&str>,
    ) -> Result<Vec<String>, Unread> {
        let lacks = self.sources.files.lacks(store, texts);
        lacks.map_err(|e| unread::<Brings>(store, WhyUnread::CouldNotRead(format!("{e:#}"))))
    }

    /// Why the checkout at `at` can't be led from the one of `sides` to the other and
    /// back: a text is needed for that which its clone never got and can't get. Where it
    /// may still get it, the plan has it [to get](Plan::to_get).
    pub(super) fn lacks_for(
        &self,
        at: &CheckoutAt,
        store: &StoreAt,
        sides: [Files; 2],
        paths: &BTreeMap<TreePath, [Place; 2]>,
    ) -> Result<Option<String>, Unread> {
        let (wanted, lacks) = self.lacking_of(store, sides, paths)?;
        if self.gets(store, &lacks) {
            return Ok(None);
        }
        Ok(self.why_lacking((&at.0, store), &wanted, Some(paths), &lacks))
    }

    /// That what leads `it` back is there to be read.
    pub(super) fn has_the_texts_of(&self, it: &super::OfCheckout) -> Result<(), Unread> {
        let sides = [&it.head.to, &it.head.from].map(|on| Files::Of(on.commit.clone()));
        let (wanted, lacks) = self.lacking_of(it.store(), sides, &it.paths)?;
        match self.why_lacking((&it.at.0, it.store()), &wanted, Some(&it.paths), &lacks) {
            None => Ok(()),
            Some(why) => Err(unread::<Stood>(&it.at, WhyUnread::CouldNotRead(why))),
        }
    }

    /// As [`lacks_for`](Self::lacks_for), of a checkout that is made of `commit`.
    pub(super) fn lacks_to_make(
        &self,
        store: &StoreAt,
        commit: &CommitId,
    ) -> Result<Option<String>, Unread> {
        let wanted = Wanted::Made(commit.clone());
        let lacks = self.lacking(store, &wanted)?;
        match self.gets(store, &lacks) {
            true => Ok(None),
            false => Ok(self.why_lacking((&store.0, store), &wanted, None, &lacks)),
        }
    }

    fn lacking_of(
        &self,
        store: &StoreAt,
        sides: [Files; 2],
        paths: &BTreeMap<TreePath, [Place; 2]>,
    ) -> Result<(Wanted, Lacks), Unread> {
        // One that comes and goes in the index alone needs no text.
        let has_a_file = |sides: &[Place; 2]| sides.iter().any(|side| side.file().is_some());
        let of_plan = paths.iter().filter(|(_, sides)| has_a_file(sides));
        let of_plan: BTreeSet<_> = of_plan.map(|(path, _)| path.clone()).collect();
        let is_empty = of_plan.is_empty();
        let wanted = Wanted::Led(sides, of_plan);
        let lacks = match is_empty {
            true => Lacks::new(),
            false => self.lacking(store, &wanted)?,
        };
        Ok((wanted, lacks))
    }

    /// Whether `store` may still get what it `lacks`, which is noted then.
    fn gets(&self, store: &StoreAt, lacks: &Lacks) -> bool {
        let texts = || lacks.values().flatten();
        let may_come = match self.fetched.get(store) {
            None => true,
            Some(Fetched { asked, failed }) => {
                failed.is_none() && !texts().any(|text| asked.contains(text))
            }
        };
        if may_come && !lacks.is_empty() {
            let mut to_get = self.to_get.borrow_mut();
            to_get
                .entry(store.clone())
                .or_default()
                .extend(texts().cloned());
        }
        may_come
    }

    fn why_lacking(
        &self,
        (dir, store): (&Path, &StoreAt),
        wanted: &Wanted,
        paths: Option<&BTreeMap<TreePath, [Place; 2]>>,
        lacks: &Lacks,
    ) -> Option<String> {
        let (first, _) = lacks.first_key_value()?;
        let more = match lacks.len() - 1 {
            0 => String::new(),
            more => format!(", nor {more} more"),
        };
        let fetched = self.fetched.get(store);
        let failed = fetched.and_then(|fetched| fetched.failed.as_ref());
        let why = match failed {
            Some(why) => format!(", and git couldn't fetch it: {why}"),
            None => String::new(),
        };
        let sides = paths.and_then(|paths| paths.get(first));
        let changes = sides.is_some_and(|[from, to]| from.index() != to.index());
        let fetches = match wanted {
            Wanted::Led([from, to], _) if changes => {
                format!("diff --shortstat {} {}", from.as_str(), to.as_str())
            }
            // One that doesn't change is in no diff.
            Wanted::Led([_, to], _) => {
                let text = format!("{}:{}", to.as_str(), first.to_lossy());
                format!("cat-file -e {}", quoted(Path::new(&text)))
            }
            Wanted::Made(commit) => format!("diff --shortstat {NO_FILES} {commit}"),
        };
        Some(format!(
            "{first}: its text isn't in this partial clone{more}{why}. This has git fetch it: git \
             -C {} {fetches}",
            quoted(dir)
        ))
    }

    /// The texts that what was planned of this so far can't be written without.
    pub(super) fn to_get(&self) -> ToGet {
        self.to_get.borrow().clone()
    }

    /// What `judge` answers, with no text noted as one to get for it.
    pub(super) fn getting_nothing<T>(&self, judge: impl FnOnce() -> T) -> T {
        let before = self.to_get();
        let judged = judge();
        self.to_get.replace(before);
        judged
    }

    /// The same with what was `fetched` before it was read.
    pub(crate) fn once_fetched(self, fetched: &Arc<BTreeMap<StoreAt, Fetched>>) -> Self {
        let fetched = Arc::clone(fetched);
        Self { fetched, ..self }
    }

    /// It's noted as asked of a partial clone alone, for no other is to lack any.
    fn lacking(&self, store: &StoreAt, wanted: &Wanted) -> Result<Lacks, Unread> {
        let files = self.sources.files;
        let is_partial = files.is_partial(store);
        let is_partial = is_partial
            .map_err(|e| unread::<Brings>(store, WhyUnread::CouldNotRead(format!("{e:#}"))))?;
        if !is_partial {
            return Ok(Lacks::new());
        }
        let lacks = self.known_or(
            |relied| match relied {
                Relied::Texts(of, of_them, answer) => {
                    (of == store && of_them == wanted).then_some(answer)
                }
                _ => None,
            },
            || {
                let lacks = files.lacks_for(store, wanted);
                lacks.map_err(|e| why_unread(&self.cannot_list(store, &wanted.sides(), &e)))
            },
        );
        let answer = Answer(lacks.clone());
        self.keep_and_note(Relied::Texts(store.clone(), wanted.clone(), answer));
        lacks.map_err(|why| unread::<Brings>(store, WhyUnread::CouldNotRead(why)))
    }

    /// That the files of `sides` can't be listed, for `why`: a clone may lack folders
    /// too, and for those rwv has nothing but the line that gets them.
    fn cannot_list(&self, store: &StoreAt, sides: &[Files], why: &dyn fmt::Display) -> Unread {
        let gets = self.sources.files.gets_folders(store, sides);
        let why = match gets {
            Ok(Some(line)) => format!(
                "this partial clone lacks folders, and not only texts, which rwv doesn't fetch. \
                 This has git fetch them: {line}"
            ),
            _ => format!("{why:#}"),
        };
        unread::<Brings>(store, WhyUnread::CouldNotRead(why))
    }

    /// `paths` as `of` has them, which no one can change.
    pub(super) fn has(
        &self,
        store: &StoreAt,
        of: &Files,
        paths: &BTreeSet<&TreePath>,
    ) -> Result<Paths, Unread> {
        let has = self.sources.files.has(store, of, paths);
        has.map_err(|e| unread::<Brings>(store, WhyUnread::CouldNotRead(format!("{e:#}"))))
    }

    /// Each path that `from` and `to` have otherwise, which no one can change.
    pub(super) fn brings(
        &self,
        store: &StoreAt,
        from: &Files,
        to: &Files,
    ) -> Result<BTreeMap<TreePath, [Option<Tracked>; 2]>, Unread> {
        let brings = self.sources.files.brings(store, from, to);
        brings.map_err(|e| self.cannot_list(store, &[from.clone(), to.clone()], &e))
    }

    /// The clone in a folder, or the checkout, whole, or that nothing stands there.
    pub(super) fn clone_at(&self, at: &LookedAt) -> Result<AtPlace, Unread> {
        let known = match self.goes_with(&at.at.0) {
            Some(why) => Err(unread::<Whole>(at, why)),
            None => self.read.borrow().clones.of(at).cloned(),
        };
        let answer = known.or_else(|unread| {
            not_asked(unread)?;
            let mut kept = self.read.borrow_mut();
            let untouched = self.sources.untouched;
            let read = match &at.is {
                Is::Clone => untouched.clone_at(&at.at.0, at.look, &at.outputs, &at.beside),
                Is::CheckoutOf(store) => untouched.moving_checkout_at(&at.at, store, &at.beside),
                Is::AtRoot(held_by) => untouched.entry_at(&at.at.0, *held_by),
            };
            let read = read.map_err(|e| format!("{e:#}"));
            kept.clones.take(at.clone(), read.map(Whole));
            kept.clones.of(at).cloned()
        });
        let answer = answer.map(|Whole(found)| found);
        self.note(Relied::Clone(at.clone(), noted(&answer)));
        answer
    }

    /// Of every tracked file, so nobody asks it for a checkout whose files are
    /// to stay as they are.
    pub(super) fn bits(&self, at: &CheckoutAt, store: &StoreAt) -> Result<Bits, Unread> {
        let known = self.read.borrow().bits.get(at).cloned();
        let read = || self.sources.files.bits(at).map_err(|e| format!("{e:#}"));
        let bits = match self.by_plan.contains(&Thing::Checkout(at.clone())) {
            true => Err("a plan before this one changes its files".to_owned()),
            false => known.unwrap_or_else(read),
        };
        self.read.borrow_mut().bits.insert(at.clone(), bits.clone());
        self.note(Relied::Bits(
            at.clone(),
            store.clone(),
            Answer(bits.clone()),
        ));
        bits.map_err(|e| unread::<WriteBits>(at, WhyUnread::CouldNotRead(e)))
    }

    /// The checkout in a folder, whole, or that nothing stands there.
    pub(super) fn checkout_at(
        &self,
        at: &CheckoutAt,
        store: &StoreAt,
        outputs: &BTreeSet<String>,
    ) -> Result<AtCheckout, Unread> {
        let of = (at.clone(), store.clone(), outputs.clone());
        let known = self.read.borrow().linked.get(&of).cloned();
        let read = || {
            let read = self.sources.untouched.checkout_at(at, store, outputs);
            read.map_err(|e| format!("{e:#}"))
        };
        let found = match self.goes_with(&at.0) {
            Some(_) => Err("a plan before this one changes it".to_owned()),
            None => known.unwrap_or_else(read),
        };
        self.read.borrow_mut().linked.insert(of, found.clone());
        let (of, in_store) = (at.clone(), store.clone());
        let answer = Answer(found.clone());
        self.note(Relied::Linked(of, in_store, outputs.clone(), answer));
        found.map_err(|e| unread::<WholeCheckout>(at, WhyUnread::CouldNotRead(e)))
    }

    /// What somebody is in the middle of in the checkout at `at`, which going
    /// elsewhere would take from under them.
    pub(super) fn keeps_from_switching(
        &self,
        at: &CheckoutAt,
        store: &StoreAt,
    ) -> Result<Option<String>, Unread> {
        let known = self.read.borrow().kept.get(at).cloned();
        let read = || {
            let read = self.sources.files.keeps_from_switching(at);
            read.map_err(|e| format!("{e:#}"))
        };
        let keeps = known.unwrap_or_else(read);
        let mut kept = self.read.borrow_mut();
        kept.kept.insert(at.clone(), keeps.clone());
        drop(kept);
        let answer = Answer(keeps.clone());
        self.note(Relied::Kept(at.clone(), store.clone(), answer));
        keeps.map_err(|e| unread::<Stood>(at, WhyUnread::CouldNotRead(e)))
    }

    /// The paths that `commit` changes. No one can change those.
    pub(super) fn changed_by(
        &self,
        store: &StoreAt,
        commit: &CommitId,
    ) -> Result<BTreeSet<TreePath>, Unread> {
        let changed = self.sources.files.changed_by(store, commit);
        changed.map_err(|e| unread::<Brings>(store, WhyUnread::CouldNotRead(format!("{e:#}"))))
    }

    /// `paths`, and what is in conflict, as [`KeepsTexts::name_as_it_stands`] has
    /// them. A plan that names one relies on it.
    pub(super) fn named_as_it_stands(
        &self,
        keeps: &dyn KeepsTexts,
        at: &CheckoutAt,
        paths: &BTreeSet<TreePath>,
    ) -> Result<InTheMiddle, Unread> {
        let kept = keeps.name_as_it_stands(at, paths);
        kept.map_err(|e| unread::<Stood>(at, WhyUnread::CouldNotRead(format!("{e:#}"))))
    }

    /// How the checkout at `at` stands in the middle of whatever is done there.
    pub fn midst(&self, at: &CheckoutAt, looks: &Looks) -> Result<Midst, Unread> {
        let asked = (checkout_named(at), looks.clone());
        let known = self.read.borrow().midst.get(&asked).cloned();
        let read = || {
            let read = self.sources.files.midst(&asked.0, looks);
            read.map_err(|e| format!("{e:#}"))
        };
        let midst = known.unwrap_or_else(read);
        let mut kept = self.read.borrow_mut();
        kept.midst.insert(asked.clone(), midst.clone());
        drop(kept);
        let (at, looks) = asked;
        let unread = |why| unread::<Stood>(&at, WhyUnread::CouldNotRead(why));
        let answer = midst.clone().map_err(unread);
        self.note(Relied::Midst(at.clone(), looks, Answer(midst)));
        answer
    }

    /// Whether a branch, a tag or a remote's branch has `commit`. It isn't noted as
    /// asked.
    pub(super) fn is_named(&self, store: &StoreAt, commit: &CommitId) -> Result<bool, String> {
        let is_named = self.sources.refs.is_named(store, commit);
        is_named.map_err(|e| format!("{e:#}"))
    }

    /// Two commits never change their answer, so it isn't noted as asked.
    pub(super) fn is_built_on(
        &self,
        store: &StoreAt,
        commit: &CommitId,
        on: &CommitId,
    ) -> Result<bool, String> {
        let is_built_on = self.sources.refs.is_built_on(store, commit, on);
        is_built_on.map_err(|e| format!("{e:#}"))
    }

    pub(super) fn untouched(&self) -> &'w dyn Untouched {
        self.sources.untouched
    }

    fn goes_with(&self, at: &Path) -> Option<WhyUnread> {
        let why = if self.clones_by_plan.iter().any(|it| it.has(at)) {
            "a plan before this one changes the clone it's in"
        } else if self.linked_by_plan.iter().any(|own| is_in(at, own)) {
            "a plan before this one makes the checkout it's in, or takes it away"
        } else {
            return None;
        };
        Some(WhyUnread::CouldNotRead(why.to_owned()))
    }

    /// How the submodule at `path` stands to being recorded at `to`. It isn't noted as asked.
    pub(super) fn submodule_at(
        &self,
        at: &CheckoutAt,
        path: &TreePath,
        to: Option<&Tracked>,
    ) -> SubmoduleAt {
        let of = (at.clone(), path.clone());
        let mut read = self.read.borrow_mut();
        if let Some((_, known)) = read
            .submodules
            .get(&of)
            .filter(|known| known.0.as_ref() == to)
        {
            return known.clone();
        }
        let stands = self.sources.files.submodule_at(at, path, to);
        let stands = stands.unwrap_or_else(|e| {
            SubmoduleAt::Apart(format!("where the submodule stands can't be read: {e:#}"))
        });
        read.submodules.insert(of, (to.cloned(), stands.clone()));
        stands
    }

    /// The store of the checkout at `at`, which is on no branch and which a plan
    /// before this one brings along.
    pub(super) fn is_brought_alone(&self, at: &CheckoutAt) -> Option<&StoreAt> {
        self.by_plan.iter().find_map(|thing| match thing {
            Thing::Ref(RefAt::Head { store, checkout }) if checkout == at => Some(store),
            _ => None,
        })
    }

    /// The mode of what [`content_of`](Self::content_of) found at `at`.
    pub(super) fn mode_of(&self, at: &FileAt) -> Option<u32> {
        let read = self.read.borrow();
        let Found(found) = read.files.of(at).ok()?;
        found.as_ref()?.1
    }

    /// What stands of `at` in its own file: every value of a key, a line where
    /// there is one, and the side a region is at. One that somebody changed is
    /// theirs, and is an error here.
    pub fn part_of(&self, at: &PartAt) -> Result<Vec<Bytes>, Unread> {
        let of = at.clone().named();
        let named = match &of {
            PartAt::Region(it) => it.at.file.path.on_disk().map(drop),
            PartAt::Config(_) | PartAt::Excluded(_) => Ok(()),
        };
        let why = match named {
            Err(why) => Some(WhyUnread::CouldNotRead(why.to_string())),
            Ok(()) if of.is_a_secret() => Some(WhyUnread::CouldNotRead(
                "rwv doesn't touch a setting that holds a secret".to_owned(),
            )),
            Ok(()) => self.goes_with(&of.file()),
        };
        let known = match why {
            Some(why) => Err(unread::<Part>(&of, why)),
            None => self.read.borrow().parts.of(&of).cloned(),
        };
        let answer = known.or_else(|unread| {
            not_asked(unread)?;
            let mut kept = self.read.borrow_mut();
            let file = of.file();
            let then = match file.exists() {
                true => FileThen::Stood,
                false => FileThen::WasNone,
            };
            let read = part_in(self.sources.config, &file, &of);
            let read = read.and_then(|it| it.ok_or_else(|| "somebody changed it".to_owned()));
            kept.parts
                .take(of.clone(), read.map(|texts| Part(texts, then)));
            kept.parts.of(&of).cloned()
        });
        let answer = answer.map(|Part(texts, _)| texts);
        self.note(Relied::Part(of, noted(&answer)));
        answer
    }

    /// Of what [`part_of`](Self::part_of) was asked, and answered.
    pub(super) fn file_then(&self, at: &PartAt) -> FileThen {
        let read = self.read.borrow();
        let part = read.parts.of(at);
        part.map_or(FileThen::Stood, |Part(_, then)| *then)
    }

    /// [`tip`](Self::tip), for a plan that has nothing to say of a commit that
    /// isn't made yet.
    pub(crate) fn tip_as<C: LeadsTo>(&self, at: &RefAt) -> Result<Option<C>, Unread> {
        let Some(tip) = self.tip(at)? else {
            return Ok(None);
        };
        let open = format!("{tip} isn't made yet");
        C::of(tip)
            .map(Some)
            .ok_or_else(|| unread::<Tip>(at, WhyUnread::CouldNotRead(open)))
    }

    pub(super) fn full_name(&self, at: &RefAt) -> Result<String, Unread> {
        let name = self.sources.refs.full_name(at);
        name.map_err(|e| unread::<Tip>(at, WhyUnread::CouldNotRead(format!("{e:#}"))))
    }

    pub fn after<C: LeadsTo>(&self, plan: &Plan<C>) -> After<'w> {
        let mut after = self.asked_anew();
        let read = after.read.get_mut();
        for change in plan.changes() {
            match change {
                Change::Ref(it) => {
                    let tip = it.to.clone().map(Into::into);
                    read.tips.read(it.at.clone(), Tip(tip));
                }
                Change::File(it) => {
                    let to = it.sides.to.clone().map(Content::once_it_stands);
                    let found = to.map(|content| (content, it.mode));
                    read.files.read(it.sides.at.clone(), Found(found));
                }
                Change::Checkout(it) if it.switches() => {
                    for on in [&it.head.from, &it.head.to] {
                        let why = "a plan before this one has a checkout leave it, or come to it";
                        read.in_use.could_not_read(it.led_by(on), why);
                    }
                    let brought = read.brought.entry(it.at.clone()).or_default();
                    brought.extend(it.side(1));
                }
                Change::Checkout(it) => {
                    let head = it.moves();
                    let tip = Tip(Some(it.head.to.commit.clone().into()));
                    read.tips.read(head.clone(), tip);
                    after.by_plan.insert(Thing::Ref(head));
                    let brought = read.brought.entry(it.at.clone()).or_default();
                    brought.extend(it.side(1));
                }
                Change::Part(it) => {
                    let part = Part(it.sides.to.clone(), it.file);
                    read.parts.read(it.sides.at.clone(), part);
                }
                Change::Clone(it) => after.clones_by_plan.push(it.clone()),
                Change::Linked(it) => after.linked_by_plan.push(it.sides.at.0.clone()),
                Change::Record(it) => after.linked_by_plan.push(it.at.0.clone()),
                Change::Bits(_) => {}
            }
            after.by_plan.insert(change.thing());
        }
        after.to_make = plan.new_commits().clone();
        After(after)
    }

    pub(super) fn to_make(&self) -> &NewCommits {
        &self.to_make
    }

    /// The same reading, with nothing asked of it.
    pub(super) fn asked_anew(&self) -> Snapshot<'w> {
        Snapshot {
            sources: self.sources.clone(),
            read: RefCell::new(self.read.borrow().clone()),
            asked: RefCell::default(),
            to_get: RefCell::default(),
            fetched: Arc::clone(&self.fetched),
            by_plan: self.by_plan.clone(),
            clones_by_plan: self.clones_by_plan.clone(),
            linked_by_plan: self.linked_by_plan.clone(),
            to_make: self.to_make.clone(),
        }
    }

    /// What was asked: first what the weave answered, then what is so only by
    /// the plans before.
    pub(super) fn relied_on(&self) -> (Vec<Relied>, Vec<Relied>) {
        let of_the_weave = |relied: &Relied| match relied {
            Relied::Tip(at, _) => !self.by_plan.contains(&Thing::Ref(at.clone())),
            Relied::File(at, _) => !self.by_plan.contains(&at.thing()),
            Relied::InUse(..) | Relied::Paths(..) | Relied::Clone(..) => true,
            Relied::Texts(..) | Relied::LeftOut(..) | Relied::Outside(..) => true,
            Relied::Bits(..) | Relied::Linked(..) | Relied::Kept(..) | Relied::Midst(..) => true,
            Relied::Part(at, _) => !self.by_plan.contains(&at.thing()),
        };
        self.asked.borrow().iter().cloned().partition(of_the_weave)
    }

    /// Whether it's known how the checkout at `at` stands.
    pub(super) fn was_asked_of(&self, at: &CheckoutAt) -> bool {
        let (at, read) = (checkout_named(at), self.read.borrow());
        read.stood.contains_key(&at) || read.linked.keys().any(|(of, ..)| *of == at)
    }

    /// Have `asks` ask each of `all`, those of one store one after the other and the
    /// stores side by side, so that whoever asks the same here after it finds the answer.
    pub(super) fn asks_ahead<T: Sync>(
        &self,
        all: impl IntoIterator<Item = (StoreAt, T)>,
        asks: impl Fn(&Snapshot<'_>, &[T]) + Send + Sync,
    ) {
        let mut by_store: BTreeMap<StoreAt, Vec<T>> = BTreeMap::new();
        for (store, one) in all {
            by_store.entry(store).or_default().push(one);
        }
        let of_its_own = |all| (Mutex::new(Some(self.asked_anew())), all);
        let each: Vec<_> = by_store.into_values().map(of_its_own).collect();
        let jobs = crate::parallel::resolve_jobs(None);
        let read = crate::parallel::run_in_parallel(&each, jobs, |_, (asking, all)| {
            let asking = asking.lock().unwrap_or_else(|e| e.into_inner()).take();
            let asking = asking.expect("each is taken once");
            asks(&asking, all);
            asking.read.into_inner()
        });
        let mut kept = self.read.borrow_mut();
        read.into_iter().for_each(|read| kept.take_in(read));
    }

    /// Ask side by side what [`again`](Self::again) asks a store or a checkout for
    /// `asked`.
    pub(crate) fn read_ahead(&self, asked: &[Relied]) {
        let of_a_store = asked
            .iter()
            .filter_map(|relied| Some((relied.store()?.clone(), relied)));
        self.asks_ahead(of_a_store, |asking, asked| {
            for relied in asked {
                let Relied::Kept(at, ..) = relied else {
                    continue;
                };
                let paths = asked.iter().find_map(|relied| match relied {
                    Relied::Paths(of, _, paths, _) => (of == at).then_some(paths),
                    _ => None,
                });
                if let Some(paths) = paths {
                    asking.reads_to_switch(at, paths);
                }
            }
            asked.iter().for_each(|relied| drop(asking.again(relied)));
        });
    }

    /// The answer this gives to what was asked before.
    pub(crate) fn again(&self, relied: &Relied) -> Relied {
        match relied {
            Relied::Tip(at, _) => Relied::Tip(at.clone(), noted(&self.tip(at))),
            Relied::InUse(at, _) => Relied::InUse(at.clone(), noted(&self.in_use(at))),
            Relied::File(at, _) => Relied::File(at.clone(), noted(&self.content_of(at))),
            Relied::Texts(store, wanted, _) => {
                let lacks = noted(&self.lacking(store, wanted));
                Relied::Texts(store.clone(), wanted.clone(), lacks)
            }
            Relied::Outside(at, store, _) => {
                let stand = noted(&self.stand_outside(at, store));
                Relied::Outside(at.clone(), store.clone(), stand)
            }
            Relied::LeftOut(at, store, paths, _) => {
                let left_out = noted(&self.left_out(at, store, paths.clone()));
                Relied::LeftOut(at.clone(), store.clone(), paths.clone(), left_out)
            }
            Relied::Paths(at, store, paths, _) => {
                let stand = noted(&self.stand(at, store, paths));
                Relied::Paths(at.clone(), store.clone(), paths.clone(), stand)
            }
            Relied::Part(at, _) => Relied::Part(at.clone(), noted(&self.part_of(at))),
            Relied::Clone(at, _) => Relied::Clone(at.clone(), noted(&self.clone_at(at))),
            Relied::Bits(at, store, _) => {
                Relied::Bits(at.clone(), store.clone(), noted(&self.bits(at, store)))
            }
            Relied::Linked(at, store, outputs, _) => {
                let found = noted(&self.checkout_at(at, store, outputs));
                Relied::Linked(at.clone(), store.clone(), outputs.clone(), found)
            }
            Relied::Kept(at, store, _) => {
                let keeps = noted(&self.keeps_from_switching(at, store));
                Relied::Kept(at.clone(), store.clone(), keeps)
            }
            Relied::Midst(at, looks, _) => {
                let midst = noted(&self.midst(at, looks));
                Relied::Midst(at.clone(), looks.clone(), midst)
            }
        }
    }

    fn note(&self, relied: Relied) {
        let mut asked = self.asked.borrow_mut();
        if !asked.contains(&relied) {
            asked.push(relied);
        }
    }

    fn read_in_use(&self, kept: &mut Read, at: &RefAt) -> Result<Vec<CheckoutAt>, String> {
        let branch = match at {
            RefAt::Branch(branch) => branch,
            RefAt::Head { checkout, .. } => {
                let stands = self.sources.refs.stands(at);
                let stands = stands.map_err(|e| format!("{e:#}"))?;
                return Ok(stands.map(|_| checkout.clone()).into_iter().collect());
            }
            _ => return Ok(Vec::new()),
        };
        let checkouts = kept
            .checkouts
            .entry(branch.store.clone())
            .or_insert_with(|| self.on_branches(&branch.store));
        let mut on_it = Vec::new();
        for (checkout, branches) in checkouts.as_ref().map_err(String::clone)? {
            let branches = branches
                .as_ref()
                .map_err(|why| format!("{checkout}: {why}"))?;
            if branches.contains(&branch.branch) {
                on_it.push(checkout.clone());
            }
        }
        Ok(on_it)
    }

    fn on_branches(&self, store: &StoreAt) -> OnBranches {
        let held = self.sources.untouched.branches_held(store);
        let held = held.map_err(|e| format!("{e:#}"))?.into_iter();
        Ok(held
            .map(|(dir, branches)| (CheckoutAt(dir), branches))
            .collect())
    }
}

fn not_asked(unread: Unread) -> Result<(), Unread> {
    match unread.why {
        WhyUnread::NotAsked => Ok(()),
        WhyUnread::CouldNotRead(_) | WhyUnread::AskedWithout(_) => Err(unread),
    }
}

fn noted<T: Clone>(answer: &Result<T, Unread>) -> Answer<T> {
    Answer(answer.clone().map_err(|unread| why_unread(&unread)))
}

fn why_unread(unread: &Unread) -> String {
    match &unread.why {
        WhyUnread::CouldNotRead(why) => why.clone(),
        WhyUnread::NotAsked | WhyUnread::AskedWithout(_) => "it wasn't asked".to_owned(),
    }
}

pub(crate) fn said(unread: &Unread) -> String {
    format!("{} can't be read: {}", unread.of, why_unread(unread))
}

pub(crate) fn content_at(at: &Path) -> Result<Option<Content>, String> {
    let said = |e: std::io::Error| format!("{e:#}");
    let text = |bytes| Some(Content::Text(Bytes(bytes)));
    match at.symlink_metadata() {
        Ok(meta) if meta.is_file() => std::fs::read(at).map(text).map_err(said),
        Ok(meta) if meta.is_symlink() => {
            let to = std::fs::read_link(at).map_err(said)?;
            Ok(Some(Content::Link(to)))
        }
        Ok(_) => Err("what stands there is neither a file nor a link".to_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(said(e)),
    }
}

/// `None` for a link, and where the platform has no modes.
fn mode_at(at: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = at.symlink_metadata().ok().filter(|meta| meta.is_file())?;
        Some(meta.permissions().mode() & 0o7777)
    }
    #[cfg(not(unix))]
    {
        let _ = at;
        None
    }
}

impl Relied {
    pub(crate) fn bits(&self) -> Option<(&CheckoutAt, &Bits)> {
        match self {
            Self::Bits(at, _, Answer(Ok(bits))) => Some((at, bits)),
            _ => None,
        }
    }

    /// The store it was asked of, `None` for what lies in none.
    pub(crate) fn store(&self) -> Option<&StoreAt> {
        match self {
            Self::Tip(at, _) | Self::InUse(at, _) => Some(at.store()),
            Self::Paths(_, store, ..)
            | Self::LeftOut(_, store, ..)
            | Self::Outside(_, store, _)
            | Self::Texts(store, ..)
            | Self::Bits(_, store, _)
            | Self::Linked(_, store, ..)
            | Self::Kept(_, store, _)
            | Self::Midst(_, _, Answer(Ok(Midst { store, .. }))) => Some(store),
            Self::Clone(at, _) => at.store.as_ref(),
            Self::File(..) | Self::Midst(..) => None,
            Self::Part(at, _) => at.store(),
        }
    }

    pub(super) fn once_made(self, made: &[CommitId]) -> Self {
        match self {
            Self::Tip(at, Answer(tip)) => {
                let is = |commit: Commit| Commit::There(commit.once_made(made));
                Self::Tip(at, Answer(tip.map(|tip| tip.map(is))))
            }
            Self::InUse(..)
            | Self::File(..)
            | Self::Texts(..)
            | Self::LeftOut(..)
            | Self::Outside(..)
            | Self::Paths(..)
            | Self::Part(..)
            | Self::Clone(..)
            | Self::Bits(..)
            | Self::Linked(..)
            | Self::Kept(..)
            | Self::Midst(..) => self,
        }
    }
}

impl fmt::Display for Relied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn say<T>(
            f: &mut fmt::Formatter<'_>,
            of: &dyn fmt::Display,
            answer: &Answer<T>,
            told: impl FnOnce(&T) -> String,
        ) -> fmt::Result {
            match &answer.0 {
                Ok(answer) => write!(f, "{of}: {}", told(answer)),
                Err(why) => write!(f, "{of} can't be read: {why}"),
            }
        }
        match self {
            Self::Tip(at, tip) => say(f, at, tip, |tip| match tip {
                Some(tip) => format!("at {tip}"),
                None => isnt_there(at).to_owned(),
            }),
            Self::InUse(at, checkouts) => say(f, at, checkouts, |checkouts| {
                let named: Vec<_> = checkouts.iter().map(ToString::to_string).collect();
                match named.is_empty() {
                    true => "in no checkout".to_owned(),
                    false => format!("in {}", named.join(", ")),
                }
            }),
            Self::File(at, content) => say(f, at, content, |it| super::side(it.as_ref())),
            Self::Texts(store, wanted, lacks) => say(f, store, lacks, |lacks| {
                let lacks: Vec<_> = lacks.keys().map(ToString::to_string).collect();
                match (lacks.is_empty(), wanted) {
                    (true, Wanted::Led(_, paths)) => {
                        format!("the texts of {} paths are there", paths.len())
                    }
                    (true, Wanted::Made(commit)) => {
                        format!("the texts of {} are there", commit.short())
                    }
                    (false, _) => format!("the texts of {} aren't there", lacks.join(", ")),
                }
            }),
            Self::Outside(at, _, stand) => say(f, &Thing::Checkout(at.clone()), stand, |stand| {
                let stand: Vec<_> = stand.keys().map(ToString::to_string).collect();
                match stand.is_empty() {
                    true => "no unchanged file stands where it leaves them out".to_owned(),
                    false => format!("{} stand though it leaves them out", stand.join(", ")),
                }
            }),
            Self::LeftOut(at, _, paths, left_out) => {
                say(f, &Thing::Checkout(at.clone()), left_out, |left_out| {
                    let left_out: Vec<_> = left_out.iter().map(ToString::to_string).collect();
                    match left_out.is_empty() {
                        true => format!("it leaves out none of {} paths", paths.len()),
                        false => format!("it leaves out {}", left_out.join(", ")),
                    }
                })
            }
            Self::Paths(at, _, paths, stand) => {
                say(f, &Thing::Checkout(at.clone()), stand, |stand| {
                    let differ = stand
                        .differ
                        .iter()
                        .map(|(path, why)| format!("{path}: {why}"));
                    let conflicts = stand.conflicts.keys();
                    let conflicts = conflicts.map(|path| format!("{path} in conflict still"));
                    let closed = stand.closed.iter().cloned();
                    let left_out = stand.left_out.iter();
                    let left_out = left_out.map(|path| format!("{path} left out"));
                    let differ = closed.chain(differ).chain(conflicts).chain(left_out);
                    let differ: Vec<_> = differ.collect();
                    match differ.is_empty() {
                        true => format!("{} paths as the plan has them", paths.len()),
                        false => differ.join(", "),
                    }
                })
            }
            Self::Part(at, texts) => say(f, at, texts, |it| super::texts(it)),
            Self::Bits(at, _, bits) => say(f, &Thing::Checkout(at.clone()), bits, |bits| {
                let is_read_only = |bit: &&crate::vcs::Bit| bit.holds(WriteBit::ReadOnly);
                let read_only = bits.files.values().filter(is_read_only).count();
                let edited = bits.files.values().filter(|bit| bit.edited).count();
                let all = bits.files.len();
                format!("{read_only} of {all} files read-only, {edited} edited")
            }),
            Self::Linked(at, _, _, found) => {
                say(
                    f,
                    &Thing::Checkout(at.clone()),
                    found,
                    |found| match found {
                        AtCheckout::Nothing(None) => "not there".to_owned(),
                        AtCheckout::Nothing(Some(_)) => {
                            "gone, with its record as it was read".to_owned()
                        }
                        AtCheckout::Linked(seen) => {
                            format!("at {}, as it was read", seen.on.commit.short())
                        }
                        AtCheckout::Stays(why) => why.clone(),
                    },
                )
            }
            Self::Kept(at, _, keeps) => {
                say(
                    f,
                    &Thing::Checkout(at.clone()),
                    keeps,
                    |keeps| match keeps {
                        None => "nothing keeps it on what it's on".to_owned(),
                        Some(why) => why.clone(),
                    },
                )
            }
            Self::Midst(at, _, midst) => say(f, &Thing::Checkout(at.clone()), midst, |midst| {
                let stop = midst.stop.as_ref();
                let stop =
                    stop.map_or_else(|| "nothing".to_owned(), |it| format!("a {}", it.name()));
                let (unresolved, marked) = (midst.unresolved.len(), midst.staged.len());
                format!("{stop} stopped in it, {unresolved} in conflict and {marked} marked for the next commit")
            }),
            Self::Clone(at, found) => say(f, at, found, |found| match found {
                AtPlace::Nothing => "not there".to_owned(),
                AtPlace::Clone(_) => "there, as it was read".to_owned(),
                AtPlace::Stays(why) => why.clone(),
            }),
        }
    }
}
