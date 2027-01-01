//! What a command would change, as a value: each thing with what stands there
//! and what is to stand there, what that rests on, and what is left out. It
//! prints and compares, and one in which nothing is open reverses.

pub mod afterwards;
pub mod back;
pub mod bits;
pub mod clones;
pub mod led_back;
pub mod linked;
pub mod operation;
pub mod part;
pub mod records;
pub mod region;
mod roots;
pub mod snapshot;

use crate::address;
use crate::state_file::OwnFile;
use crate::tree_path::TreePath;
use crate::vcs::{
    CommitId, Files, FilesOnDisk, Looks, OnCommit, OnDisk, Place, Places, RawRefName, Stages,
    Stands, Start, Stop, SubmoduleAt, Tracked, TreeId, WriteBit,
};
use crate::whose::change::{
    BranchAt, CheckoutAt, ConfigAt, EntryAt, LineAt, PathAt, RecordAt, RefAt, RegionAt,
    RemoteBranchAt, RootAt, StoreAt, Thing,
};
use crate::whose::facts::Unread;
use crate::writer::Reached;
use afterwards::{Act, Afterwards, AtRemote, By, Does, Ground, Sent, Tool};
use back::NotBack;
use bits::OfBits;
use clones::{Goes, GoingWhole, Is, OfClone};
use linked::{Going, Linking, NewCheckout, OfLinked, On};
use part::{OfPart, PartAt};
use region::EitherOf;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use snapshot::{After, Moved, Relied, Snapshot, ToGet};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// One thing with its two sides, which differ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Between<T, S> {
    pub(crate) at: T,
    pub(crate) from: S,
    pub(crate) to: S,
}

impl<T, S> Between<T, S> {
    pub(crate) fn reversed(self) -> Self {
        Self {
            at: self.at,
            from: self.to,
            to: self.from,
        }
    }
}

/// What a plan leads refs to: commits that are there, or, as [`Commit`], some
/// that are made between the plan and the writing.
pub trait LeadsTo: Clone + Eq + Sync + fmt::Debug + fmt::Display + Into<Commit> {
    type ToMake: Clone + Eq + fmt::Debug;
    fn of(commit: Commit) -> Option<Self>;
    fn there(commit: CommitId) -> Self {
        Self::of(Commit::There(commit)).expect("a commit that is there is one in every plan")
    }
    /// What a plan has to make at the least that is made after others.
    fn to_make_after(before: &NewCommits) -> Self::ToMake;
    fn listed(to_make: &Self::ToMake) -> &NewCommits;
    /// `plan` once what it has to make is `made`.
    fn settled(
        plan: Plan<Self>,
        asking: &Snapshot<'_>,
        made: &[CommitId],
    ) -> Result<Planned<Plan>, Unread>;
}

impl LeadsTo for CommitId {
    type ToMake = ();

    fn of(commit: Commit) -> Option<Self> {
        match commit {
            Commit::There(id) => Some(id),
            Commit::New(_) => None,
        }
    }

    fn to_make_after(_: &NewCommits) {}

    fn listed((): &()) -> &NewCommits {
        static NONE: NewCommits = NewCommits {
            of: Vec::new(),
            unsigned: BTreeSet::new(),
        };
        &NONE
    }

    fn settled(plan: Plan, _: &Snapshot<'_>, _: &[CommitId]) -> Result<Planned<Plan>, Unread> {
        Ok(Planned::Plan(plan))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Commit {
    There(CommitId),
    New(New),
}

/// The commits a plan has yet to be made, and the places among them of those that
/// git is not to sign, whatever is set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewCommits {
    of: Vec<NewCommit>,
    unsigned: BTreeSet<usize>,
}

impl NewCommits {
    /// Each with whether it stays unsigned.
    pub(crate) fn each(&self) -> impl Iterator<Item = (&NewCommit, bool)> {
        let all = self.of.iter().enumerate();
        all.map(|(n, commit)| (commit, self.unsigned.contains(&n)))
    }
}

/// One of the commits a plan has yet to be made, which only
/// [`Draft::commit`] hands out. A plan made on top of another goes on counting
/// where that one ends, so in both it's the same commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct New {
    n: usize,
    tree: TreeId,
}

impl LeadsTo for Commit {
    type ToMake = NewCommits;

    fn of(commit: Commit) -> Option<Self> {
        Some(commit)
    }

    fn to_make_after(before: &NewCommits) -> NewCommits {
        before.clone()
    }

    fn listed(to_make: &NewCommits) -> &NewCommits {
        to_make
    }

    fn settled(
        plan: Plan<Self>,
        asking: &Snapshot<'_>,
        made: &[CommitId],
    ) -> Result<Planned<Plan>, Unread> {
        plan.settled(asking, made)
    }
}

impl Commit {
    pub(crate) fn once_made(self, made: &[CommitId]) -> CommitId {
        match self {
            Self::There(id) => id,
            Self::New(new) => made[new.n].clone(),
        }
    }

    fn files(&self) -> Files {
        match self {
            Self::There(id) => Files::Of(id.clone()),
            Self::New(new) => Files::Planned(new.tree.clone()),
        }
    }
}

impl From<CommitId> for Commit {
    fn from(id: CommitId) -> Self {
        Self::There(id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCommit {
    pub store: StoreAt,
    pub parents: Vec<Commit>,
    pub message: String,
    pub tree: PlannedTree,
}

/// The tree of a commit as it is planned: a hook may still change it, and what
/// it says of commits not made yet stands in it once they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedTree {
    pub planned: TreeId,
    pub pins: Vec<(RegionAt, Commit)>,
}

/// A thing a command changes. A kind has a variant here once the writer makes
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change<C = CommitId> {
    /// A ref that no checkout is on and no stopped operation will move.
    Ref(Between<RefAt, Option<C>>),
    File(OfFile),
    Checkout(OfCheckout<C>),
    Part(OfPart),
    Clone(OfClone),
    /// A checkout linked to a store that is made or taken away.
    Linked(OfLinked),
    /// What a store has of a checkout whose folder is gone, which goes.
    Record(records::OfRecord),
    Bits(OfBits),
}

/// What leads a checkout to its commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadAt {
    /// The branch it's on, which moves.
    Branch(BranchAt),
    /// It's on none, and its own HEAD moves.
    Lone(StoreAt),
}

impl From<BranchAt> for HeadAt {
    fn from(branch: BranchAt) -> Self {
        Self::Branch(branch)
    }
}

impl HeadAt {
    pub(crate) fn store(&self) -> &StoreAt {
        match self {
            Self::Branch(branch) => &branch.store,
            Self::Lone(store) => store,
        }
    }

    pub(crate) fn in_store(self, store: StoreAt) -> Self {
        match self {
            Self::Branch(BranchAt { branch, .. }) => Self::Branch(BranchAt { store, branch }),
            Self::Lone(_) => Self::Lone(store),
        }
    }

    fn with<C>(&self, commit: C) -> OnCommit<C> {
        let branch = match self {
            Self::Branch(at) => Some(at.branch.clone()),
            Self::Lone(_) => None,
        };
        OnCommit { branch, commit }
    }

    pub(crate) fn of(&self, at: &CheckoutAt) -> RefAt {
        match self.clone() {
            Self::Branch(branch) => RefAt::Branch(branch),
            Self::Lone(store) => RefAt::Head {
                store,
                checkout: at.clone(),
            },
        }
    }
}

/// A checkout that stays where it is, whose head moves with its files and index:
/// the branch it's on, its own HEAD where it's on none, or, where it
/// switches, its HEAD from the one to the other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfCheckout<C = CommitId> {
    pub(crate) at: CheckoutAt,
    /// Its store, and what it's on there.
    pub(crate) head: Between<StoreAt, OnCommit<C>>,
    /// Every path that changes, in its file or in the index. There can be many, and
    /// whoever writes the plan hands it on often.
    pub(crate) paths: Arc<BTreeMap<TreePath, [Place; 2]>>,
    /// How the files are that it brings. One that comes back from aside in the
    /// same run is as it was.
    pub(crate) bit: WriteBit,
    /// What the VCS has stopped in it, which is gone once all else is written. No plan
    /// brings that back.
    pub(crate) ends: Option<Stop>,
    /// Who else was on a branch as it left that, by the branch. They don't keep it from
    /// coming back there.
    pub(crate) others: BTreeMap<CheckoutAt, RawRefName>,
}

impl<C> OfCheckout<C> {
    fn reversed(self) -> Self {
        let turned = |(path, [from, to]): (TreePath, [Place; 2])| (path, [to, from]);
        Self {
            at: self.at,
            head: self.head.reversed(),
            paths: Arc::new(
                Arc::unwrap_or_clone(self.paths)
                    .into_iter()
                    .map(turned)
                    .collect(),
            ),
            bit: self.bit,
            ends: None,
            others: self.others,
        }
    }

    /// Whether `by` was on `branch` too as it left that.
    pub(crate) fn shared(&self, branch: Option<&RawRefName>, by: &CheckoutAt) -> bool {
        let with = self.others.get(&snapshot::checkout_named(by));
        with.is_some() && with == branch
    }

    pub(crate) fn store(&self) -> &StoreAt {
        &self.head.at
    }

    /// Whether it goes from a branch to another, or to none, or comes to one. The
    /// branches stay where they are.
    pub(crate) fn switches(&self) -> bool {
        self.head.from.branch != self.head.to.branch
    }

    /// The ref that moves with it.
    pub(crate) fn moves(&self) -> RefAt {
        match self.switches() {
            true => self.its_head(),
            false => self.led_by(&self.head.to),
        }
    }

    pub(crate) fn its_head(&self) -> RefAt {
        RefAt::Head {
            store: self.store().clone(),
            checkout: self.at.clone(),
        }
    }

    /// The ref that leads it to its commit where it's `on` that.
    pub(crate) fn led_by(&self, on: &OnCommit<C>) -> RefAt {
        match &on.branch {
            Some(branch) => RefAt::Branch(BranchAt {
                store: self.store().clone(),
                branch: branch.clone(),
            }),
            None => self.its_head(),
        }
    }

    /// Its paths as they were, or as they are to be.
    pub(crate) fn side(&self, n: usize) -> Places {
        let of = |(path, sides): (&TreePath, &[Place; 2])| (path.clone(), sides[n].clone());
        self.paths.iter().map(of).collect()
    }

    /// The files that are written or go, as they are to be.
    pub(crate) fn files(&self) -> FilesOnDisk {
        let changes = |(_, [from, to]): &(&TreePath, &[Place; 2])| from.on_disk() != to.on_disk();
        let changed = self.paths.iter().filter(changes);
        changed
            .map(|(path, [_, to])| (path.clone(), to.on_disk()))
            .collect()
    }

    /// The files that are brought read-only, but for one that is
    /// [`named`](Self::named): that has to be laid for the VCS to say whether a
    /// person's part is in it, which is theirs to write in, as one in conflict is.
    pub(crate) fn read_only(&self) -> BTreeSet<&TreePath> {
        let is_brought = |(_, [from, to]): &(&TreePath, &[Place; 2])| {
            let is_committed = matches!(to, Place::Committed(Some(_)));
            is_committed && from.on_disk() != to.on_disk()
        };
        let paths = self.paths.iter().filter(is_brought);
        let paths = paths.filter(|_| self.bit == WriteBit::ReadOnly);
        paths.map(|(path, _)| path).collect()
    }

    /// The files that are brought to a text of their own, each with what the index
    /// is to have there.
    pub(crate) fn named(&self) -> BTreeMap<&TreePath, &Tracked> {
        let named = self.paths.iter().filter_map(|(path, [from, to])| match to {
            Place::Named(Stands {
                index: Some(index),
                file: Some(file),
            }) if from.on_disk() != to.on_disk() && file.text().mode == index.mode => {
                Some((path, index))
            }
            _ => None,
        });
        named.collect()
    }

    /// The texts that neither of its commits need have and that an entry is to hold. A
    /// file the VCS doesn't have is its person's, so its text is none of them, but where
    /// this very change has the VCS take it in.
    pub(crate) fn texts_beside(&self) -> impl Iterator<Item = &Tracked> {
        let places = self.paths.values().flat_map(|[from, to]| {
            let from = Some(from).filter(|from| is_tracked(from) || is_tracked(to));
            [from, Some(to).filter(|to| is_tracked(to))]
        });
        let places = places.flatten();
        let beside = places.filter(|place| match place {
            Place::Committed(_) | Place::Submodule(_) | Place::LeftOut(_) => false,
            Place::Named(_) | Place::InConflict { .. } => true,
        });
        let texts = beside.flat_map(Place::texts);
        texts.filter(|text| !text.is_submodule())
    }

    /// The files whose texts as they were no entry holds. Restore points alone do, so
    /// once those are dropped the store lets them go.
    pub(crate) fn kept_out(&self) -> impl Iterator<Item = (&TreePath, &Tracked)> {
        let is_kept_out = |sides: &[Place; 2]| !sides.iter().any(is_tracked);
        let paths = self
            .paths
            .iter()
            .filter(move |(_, sides)| is_kept_out(sides));
        paths.filter_map(|(path, [was, _])| Some((path, was.file()?)))
    }
}

fn is_tracked(at: &Place) -> bool {
    at.index().is_some() || at.stages().is_some()
}

/// Where paths of a checkout stand or come to stand otherwise than the two
/// commits have them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Otherwise {
    /// What comes to be in conflict in the index, with the text its file comes to have.
    pub conflicts: BTreeMap<TreePath, (Stages, Option<Tracked>)>,
    /// What stands there now. Nothing in it has to be in a commit. A submodule is
    /// named by its entry in the index alone, here and in what comes.
    pub taken_up: BTreeMap<TreePath, Stands>,
    /// What comes to stand there, whatever the new commit has: a person's part
    /// is in the file, and in the index too where it's staged. Both texts are
    /// whole, and nothing is merged into them.
    pub comes_to: BTreeMap<TreePath, Stands>,
    /// What stands there now and is in conflict in the index, with the text of its
    /// file.
    pub in_conflict: BTreeMap<TreePath, (Stages, Option<Tracked>)>,
    /// What the VCS has stopped in the checkout, which is to be gone in the end.
    pub ends: Option<Stop>,
}

impl Otherwise {
    /// Have `path` come from the one place to the other, whatever a commit has there.
    pub(crate) fn takes(&mut self, path: &TreePath, [from, to]: &[Place; 2]) {
        let sides = [
            (from, &mut self.in_conflict, &mut self.taken_up),
            (to, &mut self.conflicts, &mut self.comes_to),
        ];
        for (place, in_conflict, stand) in sides {
            if let Place::InConflict { file, stages } = place {
                in_conflict.insert(path.clone(), (stages.clone(), file.clone()));
                continue;
            }
            let (index, file) = (place.index().cloned(), place.on_disk());
            stand.insert(path.clone(), Stands { index, file });
        }
    }

    /// How `path` stands and is to stand, where the two commits have `sides`.
    fn places(
        &self,
        path: &TreePath,
        sides: [Option<Tracked>; 2],
        lacks: &[String],
    ) -> Result<[Place; 2], String> {
        let is_submodule = Tracked::is_submodule;
        let is_named = self.names(path);
        if let Err(why) = path.on_disk() {
            let has_a_submodule = sides.iter().flatten().any(is_submodule);
            // Git goes on without such a file, but not without its folder.
            let has_no_folder = path.above().any(|folder| folder.on_disk().is_err());
            let comes_to_none = has_no_folder && sides[1].is_some();
            return match is_named || has_a_submodule || comes_to_none {
                true => Err(why.to_string()),
                false => Ok(sides.map(|index| Place::Named(Stands { index, file: None }))),
            };
        }
        // Of one that git took in and that isn't committed the folder stays as it is.
        let staged = self.taken_up.get(path).and_then(|is| is.index.as_ref());
        let is_staged = !self.comes_to.contains_key(path) && staged.is_some_and(is_submodule);
        let (sides, is_named) = match is_staged {
            true => ([staged.cloned(), sides[1].clone()], false),
            false => (sides, is_named),
        };
        if sides.iter().flatten().any(is_submodule) && !is_named {
            let placed = |side| match side {
                Some(file) if !is_submodule(&file) => Place::Committed(Some(file)),
                side => Place::Submodule(side),
            };
            return Ok(sides.map(placed));
        }
        let [from, to] = sides;
        let named = |is: Option<Stands>, committed| match is {
            Some(is) => Place::Named(is),
            None => Place::Committed(committed),
        };
        let comes_to_be_in_conflict_alone =
            !self.taken_up.contains_key(path) && !self.in_conflict.contains_key(path);
        let sides = [
            (&self.in_conflict, &self.taken_up, from),
            (&self.conflicts, &self.comes_to, to),
        ];
        let places =
            sides.map(
                |(in_conflict, stand, committed)| match in_conflict.get(path).cloned() {
                    Some((stages, file)) => Place::InConflict { file, stages },
                    None => named(stand.get(path).cloned(), committed),
                },
            );
        let texts = || places.iter().flat_map(Place::texts);
        if comes_to_be_in_conflict_alone && texts().all(Tracked::is_submodule) {
            let [from, to] = places;
            return Ok([Place::Submodule(from.index().cloned()), to]);
        }
        let has_no_file = |of: &Place| matches!(of, Place::Named(Stands { file: None, .. }));
        let is_a_submodules = texts().next().is_some() && texts().all(Tracked::is_submodule);
        if is_a_submodules && places.iter().all(has_no_file) {
            return Ok(places.map(|of| Place::Submodule(of.index().cloned())));
        }
        if texts().any(Tracked::is_submodule) {
            let why = "rwv can't take up a submodule that is ready to commit or in conflict, nor \
                       leave one so, yet";
            return Err(why.to_owned());
        }
        if let Some(text) = texts().find(|text| lacks.contains(&text.id)) {
            return Err(format!("its text {} isn't in the store", text.id));
        }
        Ok(places)
    }

    /// Whether it's for a checkout that a person is led back from the middle of
    /// something in.
    fn leads_back(&self) -> bool {
        self.ends.is_some() || !self.in_conflict.is_empty()
    }

    fn names(&self, path: &TreePath) -> bool {
        self.conflicts.contains_key(path)
            || self.taken_up.contains_key(path)
            || self.comes_to.contains_key(path)
            || self.in_conflict.contains_key(path)
    }

    /// Every text it names.
    fn texts(&self) -> impl Iterator<Item = &Tracked> {
        let named = self.taken_up.values().chain(self.comes_to.values());
        let named = named.flat_map(|is| [is.index.as_ref(), is.file.as_ref().map(OnDisk::text)]);
        let in_conflict = self.in_conflict.values().chain(self.conflicts.values());
        let in_conflict = in_conflict.flat_map(|(stages, file)| stages.iter().chain([file]));
        named.chain(in_conflict.map(Option::as_ref)).flatten()
    }

    /// Every path it names, or why no checkout can stand so.
    fn paths(&self) -> Result<BTreeSet<&TreePath>, String> {
        for (path, (stages, _)) in &self.conflicts {
            if self.comes_to.contains_key(path) {
                return Err(format!(
                    "{path} can't be in conflict and come to a text of its own at once"
                ));
            }
            if stages.iter().all(Option::is_none) {
                return Err(format!(
                    "{path} is in conflict, and no side has a file there"
                ));
            }
        }
        let named = self.conflicts.keys().chain(self.taken_up.keys());
        let named = named.chain(self.comes_to.keys());
        Ok(named.chain(self.in_conflict.keys()).collect())
    }
}

/// Why a submodule in `paths` can't change: the folder that stays the submodule's
/// own would have to make room for files, or files for it.
fn changes_places_with_a_submodule(paths: &BTreeMap<TreePath, [Place; 2]>) -> Option<String> {
    let is = Place::is_a_submodules;
    paths.iter().find_map(|(path, sides)| {
        if !sides.iter().any(is) {
            return None;
        }
        let below = || {
            let mut after = paths.range(path.join("")..);
            after
                .next()
                .map(|(next, _)| next)
                .filter(|next| next.is_below(path))
        };
        let mut above = path.above().filter_map(|above| paths.get_key_value(&above));
        let above = above.next();
        let other = match sides.iter().all(is) {
            true => above.map(|(above, _)| above).or_else(below)?,
            false => path,
        };
        Some(format!(
            "{path}: rwv can't have a submodule and the file or folder at {other} change places yet"
        ))
    })
}

/// A submodule whose recorded commit changes, by what becomes of its checkout.
enum OfSubmodule<C> {
    Nothing,
    Comes(OfCheckout<C>),
    Stays(Option<String>, Lacking),
}

/// What becomes of the submodule at `path` of what `it` changes. One that a person
/// is at work in stays, and no plan relies on that, for it keeps no entry from
/// moving. Where a plan before this one brings it along, it's judged by where it stands
/// till then, for it leaves that by both.
fn submodule<C: LeadsTo>(
    asking: &Snapshot<'_>,
    it: &OfCheckout<C>,
    path: &TreePath,
    to: Option<&Tracked>,
) -> Result<OfSubmodule<C>, Unread> {
    let Some(at) = folder_of(it, path) else {
        return Ok(OfSubmodule::Nothing);
    };
    let recorded = |id: &str| CommitId::parse(id).ok();
    let brought = asking.is_brought_alone(&at).zip(to);
    let (store, commit) = match (asking.submodule_at(&it.at, path, to), brought) {
        (SubmoduleAt::Behind(it_is), _) => {
            let stays = it_is.stays.map(|why| match it.bit {
                WriteBit::Writable => format!(
                    "{why}\nUntil then git commit --all in {} records the commit it stands on",
                    it.at
                ),
                WriteBit::ReadOnly => why,
            });
            let mut lacking = Lacking::default();
            if let Some(lacks) = it_is.lacks {
                let of = match lacks.is_there {
                    true => &mut lacking.to_bring,
                    false => &mut lacking.to_fetch,
                };
                of.push(ToBring {
                    at: at.clone(),
                    store: it_is.store.clone(),
                    commit: it_is.commit.clone(),
                    from: lacks.from,
                    follows: !lacks.is_kept,
                });
            }
            if stays.is_some() || lacking != Lacking::default() {
                return Ok(OfSubmodule::Stays(stays, lacking));
            }
            (it_is.store, Some(it_is.commit))
        }
        (_, Some((store, to))) => (store.clone(), recorded(&to.id)),
        (SubmoduleAt::Nothing, None) => return Ok(OfSubmodule::Nothing),
        (SubmoduleAt::Apart(why), None) => {
            return Ok(OfSubmodule::Stays(Some(why), Lacking::default()));
        }
    };
    let Some(to) = commit.and_then(|commit| C::of(Commit::There(commit))) else {
        return Ok(OfSubmodule::Nothing);
    };
    let stays = |why| {
        OfSubmodule::Stays(
            Some(format!("the submodule stays: {why}")),
            Lacking::default(),
        )
    };
    let head = snapshot::head_named(&HeadAt::Lone(store));
    let from = match alone_on::<C>(asking, &at, &head)? {
        Ok(from) if from == to => return Ok(OfSubmodule::Nothing),
        Ok(from) => from,
        Err(why) => return Ok(stays(why)),
    };
    if let Some(why) = asking.keeps_from_switching(&at, head.store())? {
        return Ok(stays(why));
    }
    let ends = [head.with(from), head.with(to)];
    let brought = taken_there(asking, at, head.store(), ends, &Otherwise::default(), false)?;
    Ok(match brought {
        Ok(brought) => OfSubmodule::Comes(OfCheckout {
            bit: it.bit,
            ..brought
        }),
        Err(why) => stays(why),
    })
}

fn folder_of<C>(it: &OfCheckout<C>, path: &TreePath) -> Option<CheckoutAt> {
    let at = it.at.0.join(path.on_disk().ok()?);
    Some(snapshot::checkout_named(&CheckoutAt(at)))
}

fn checkouts_in<C>(changes: &[Change<C>]) -> BTreeSet<CheckoutAt> {
    let checkouts = changes.iter().filter_map(|change| match change {
        Change::Checkout(it) => Some(it.at.clone()),
        _ => None,
    });
    checkouts.collect()
}

/// Have the submodules of the checkouts in `changes` come along, and those in them, but
/// for the checkouts that `keep` theirs where they are.
fn with_submodules<C: LeadsTo>(
    asking: &Snapshot<'_>,
    changes: &mut Vec<Change<C>>,
    keep: &BTreeSet<CheckoutAt>,
) -> Result<(), Unread> {
    let mut given = checkouts_in(changes);
    let mut next = 0;
    while next < changes.len() {
        let mut come = Vec::new();
        let it = match &changes[next] {
            Change::Checkout(it) if !keep.contains(&it.at) => Some(it),
            _ => None,
        };
        if let Some(it) = it {
            for (path, sides) in &*it.paths {
                let [Place::Submodule(_), Place::Submodule(to)] = sides else {
                    continue;
                };
                if folder_of(it, path).is_none_or(|at| given.contains(&at)) {
                    continue;
                }
                let comes = submodule(asking, it, path, to.as_ref())?;
                if let OfSubmodule::Comes(brought) = comes {
                    given.insert(brought.at.clone());
                    come.push(Change::Checkout(brought));
                }
            }
        }
        changes.extend(come);
        next += 1;
    }
    Ok(())
}

/// What the files won't be as `changes` have the commit: submodules that don't come
/// along though their checkout doesn't `keep` them, and names no file here can have,
/// which git then calls deleted.
fn left_beside<C: LeadsTo>(
    weave: &Snapshot<'_>,
    changes: &[Change<C>],
    keep: &BTreeSet<CheckoutAt>,
) -> Result<(Vec<Left>, Lacking), Unread> {
    let comes_to = |at: &CheckoutAt, to: &Tracked| {
        changes.iter().any(|change| match change {
            Change::Checkout(it) => {
                let commit = CommitId::parse(&to.id).ok();
                let commit = commit.and_then(|commit| C::of(Commit::There(commit)));
                it.at == *at && commit.as_ref() == Some(&it.head.to.commit)
            }
            _ => false,
        })
    };
    let (mut left, mut lacking) = (Vec::new(), Lacking::default());
    for change in changes {
        let Change::Checkout(it) = change else {
            continue;
        };
        for (path, [_, to]) in &*it.paths {
            let why = match (to, path.on_disk()) {
                (Place::Submodule(_), _) if keep.contains(&it.at) => None,
                (Place::Submodule(to), _) => {
                    let at = folder_of(it, path).zip(to.as_ref());
                    if at.is_some_and(|(at, to)| comes_to(&at, to)) {
                        continue;
                    }
                    match submodule(weave, it, path, to.as_ref())? {
                        OfSubmodule::Nothing | OfSubmodule::Comes(_) => None,
                        OfSubmodule::Stays(why, lacks) => {
                            lacking.to_bring.extend(lacks.to_bring);
                            lacking.to_fetch.extend(lacks.to_fetch);
                            why
                        }
                    }
                }
                (to, Err(why)) if to.index().is_some() => Some(why.to_string()),
                _ => None,
            };
            let thing = Thing::Path(PathAt {
                checkout: it.at.clone(),
                path: path.clone(),
            });
            left.extend(why.map(|why| Left { thing, why }));
        }
    }
    Ok((left, lacking))
}

/// Where a file or a link stands that no commit has, by who writes it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FileAt {
    Own(OwnFile),
    AtRoot(EntryAt),
    InCheckout(PathAt),
}

impl FileAt {
    pub(crate) fn path(&self) -> PathBuf {
        match self {
            Self::Own(at) => at.path(),
            Self::AtRoot(at) => at.root.0.join(&at.name),
            Self::InCheckout(at) => at.on_disk(),
        }
    }

    /// As a file of the checkout or the root that a person has it in.
    pub(crate) fn in_its_root(&self) -> Option<PathAt> {
        match self.clone() {
            Self::Own(_) => None,
            Self::AtRoot(EntryAt { root, name }) => Some(PathAt {
                checkout: CheckoutAt(root.0),
                path: TreePath::of_text(&name),
            }),
            Self::InCheckout(at) => Some(at),
        }
    }

    pub(crate) fn thing(&self) -> Thing {
        match self.clone() {
            Self::Own(at) => Thing::Record(RecordAt::Note(at.path())),
            Self::AtRoot(at) => Thing::Entry(at),
            Self::InCheckout(at) => Thing::Path(at),
        }
    }
}

impl fmt::Display for FileAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.thing().fmt(f)
    }
}

/// A file or a link outside every commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfFile {
    pub(crate) sides: Between<FileAt, Option<Content>>,
    /// The mode of the one that stands, for a side put where none does. One
    /// that is replaced gives its own, as it is by then, to what comes.
    pub(crate) mode: Option<u32>,
    /// Where its root isn't there, that and the folders above it that aren't, the
    /// outermost first. Of one that goes, those that go along with it.
    pub(crate) makes: Vec<PathBuf>,
    /// How many of the folders above it, from the nearest on, came with it, or
    /// `None` where that isn't known. Only the writer can tell.
    pub(crate) folders: Option<usize>,
}

impl OfFile {
    /// The folders that are to come for one at `at`. A checkout comes by a change of
    /// its own.
    fn makes(at: &FileAt) -> Vec<PathBuf> {
        match at {
            FileAt::Own(at) => clones::missing_above(&at.path()),
            FileAt::AtRoot(at) => clones::missing_above(&at.root.0.join("in")),
            FileAt::InCheckout(_) => Vec::new(),
        }
    }

    fn reversed(self) -> Self {
        Self {
            sides: self.sides.reversed(),
            ..self
        }
    }
}

/// What stands under a name. How it may be read and written isn't part of it.
#[derive(Debug, Clone, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Content {
    Text(Bytes),
    /// A link, by where it says it leads.
    Link(PathBuf),
    /// The text of a file that its person keeps out of the VCS. Only a change says it
    /// so, never what is read.
    Digest(ByDigest),
}

/// A text by its SHA-256, and itself for as long as the process that read it lives:
/// it's in nothing that is written down.
#[derive(Clone, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub struct ByDigest {
    sum: String,
    text: Option<Bytes>,
}

impl ByDigest {
    fn of(text: Bytes) -> Self {
        Self {
            sum: sum_of(&text),
            text: Some(text),
        }
    }

    pub(crate) fn text(&self) -> Option<&Bytes> {
        self.text.as_ref()
    }
}

fn sum_of(Bytes(text): &Bytes) -> String {
    format!("{:x}", Sha256::digest(text))
}

impl From<String> for ByDigest {
    fn from(sum: String) -> Self {
        Self { sum, text: None }
    }
}

impl From<ByDigest> for String {
    fn from(it: ByDigest) -> Self {
        it.sum
    }
}

impl PartialEq for ByDigest {
    fn eq(&self, other: &Self) -> bool {
        self.sum == other.sum
    }
}

impl fmt::Debug for ByDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ByDigest({})", self.sum)
    }
}

/// A text and its digest are the same content.
impl PartialEq for Content {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Text(one), Self::Text(other)) => one == other,
            (Self::Link(one), Self::Link(other)) => one == other,
            (Self::Digest(one), Self::Digest(other)) => one == other,
            (Self::Text(text), Self::Digest(it)) | (Self::Digest(it), Self::Text(text)) => {
                it.sum == sum_of(text)
            }
            (Self::Link(_), _) | (_, Self::Link(_)) => false,
        }
    }
}

impl Content {
    fn by_digest(self) -> Self {
        match self {
            Self::Text(text) => Self::Digest(ByDigest::of(text)),
            Self::Digest(_) | Self::Link(_) => self,
        }
    }

    pub(crate) fn is_by_digest(&self) -> bool {
        matches!(self, Self::Digest(_))
    }

    /// As a look at it finds it then.
    fn once_it_stands(self) -> Self {
        match self {
            Self::Digest(ByDigest {
                text: Some(text), ..
            }) => Self::Text(text),
            other => other,
        }
    }

    /// Whether it can be laid, which a text that was only told by its digest can't.
    pub(crate) fn is_at_hand(&self) -> bool {
        !matches!(self, Self::Digest(ByDigest { text: None, .. }))
    }
}

impl<C> Change<C> {
    pub fn thing(&self) -> Thing {
        match self {
            Self::Ref(it) => Thing::Ref(it.at.clone()),
            Self::File(it) => it.sides.at.thing(),
            Self::Checkout(it) => Thing::Checkout(it.at.clone()),
            Self::Part(it) => it.sides.at.thing(),
            Self::Clone(it) => it.thing(),
            Self::Linked(it) => it.thing(),
            Self::Record(it) => it.thing(),
            Self::Bits(it) => it.thing(),
        }
    }
}

impl<C: LeadsTo> Change<C> {
    /// This and then `next`, which is of the same thing and goes on from where
    /// this leads: `None` where that is where this began.
    fn and(self, next: Self) -> Option<Self> {
        fn joined<T, S: PartialEq>(one: Between<T, S>, to: S) -> Option<Between<T, S>> {
            (one.from != to).then_some(Between { to, ..one })
        }
        match (self, next) {
            (Self::Ref(one), Self::Ref(next)) => joined(one, next.to).map(Self::Ref),
            (Self::File(one), Self::File(next)) => {
                let sides = joined(one.sides, next.sides.to);
                sides.map(|sides| Self::File(OfFile { sides, ..one }))
            }
            (Self::Checkout(one), Self::Checkout(next)) => {
                let mut paths = Arc::unwrap_or_clone(one.paths);
                for (path, [from, to]) in Arc::unwrap_or_clone(next.paths) {
                    let [_, now] = paths.entry(path).or_insert_with(|| [from.clone(), from]);
                    *now = to;
                }
                paths.retain(|_, [from, to]| !from.is_as(to));
                let head = Between {
                    to: next.head.to,
                    ..one.head
                };
                let ends = one.ends.or(next.ends);
                let stays = head.from == head.to && paths.is_empty() && ends.is_none();
                let others = one.others.into_iter().chain(next.others).collect();
                (!stays).then_some(Self::Checkout(OfCheckout {
                    at: next.at,
                    head,
                    paths: Arc::new(paths),
                    bit: next.bit,
                    ends,
                    others,
                }))
            }
            (Self::Part(OfPart { sides, file }), Self::Part(next)) => {
                let sides = joined(sides, next.sides.to);
                sides.map(|sides| Self::Part(OfPart { sides, file }))
            }
            (Self::Bits(one), Self::Bits(next)) => {
                let sides = joined(one.sides.clone(), next.sides.to);
                sides.map(|sides| Self::Bits(OfBits { sides, ..one }))
            }
            (_, next) => Some(next),
        }
    }
}

impl Change {
    pub fn reversed(self) -> Self {
        match self {
            Self::Ref(it) => Self::Ref(it.reversed()),
            Self::File(it) => Self::File(it.reversed()),
            Self::Checkout(it) => Self::Checkout(it.reversed()),
            Self::Part(it) => Self::Part(it.reversed()),
            Self::Clone(it) => Self::Clone(it.reversed()),
            Self::Linked(it) => Self::Linked(it.reversed()),
            Self::Record(it) => Self::Record(it),
            Self::Bits(it) => Self::Bits(it.reversed()),
        }
    }
}

/// What takes `changes` back: each reversed, last first.
pub fn reversed(changes: Vec<Change>) -> Vec<Change> {
    changes.into_iter().rev().map(Change::reversed).collect()
}

/// A file's bytes, written as text where they are text.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(from = "Spelled", into = "Spelled")]
pub struct Bytes(pub Vec<u8>);

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Spelled {
    Text(String),
    Bytes(Vec<u8>),
}

impl Bytes {
    /// As a store keeps it and a person is shown it, where it is a setting's value.
    fn hidden(&self) -> Self {
        match std::str::from_utf8(&self.0) {
            Ok(text) => Self(address::hidden(text).into_owned().into_bytes()),
            Err(_) => self.clone(),
        }
    }

    fn has_hidden(&self) -> bool {
        std::str::from_utf8(&self.0).is_ok_and(address::has_hidden)
    }
}

impl From<Spelled> for Bytes {
    fn from(spelled: Spelled) -> Self {
        match spelled {
            Spelled::Text(text) => Self(text.into_bytes()),
            Spelled::Bytes(bytes) => Self(bytes),
        }
    }
}

impl From<Bytes> for Spelled {
    fn from(Bytes(bytes): Bytes) -> Self {
        String::from_utf8(bytes).map_or_else(|e| Self::Bytes(e.into_bytes()), Self::Text)
    }
}

impl fmt::Debug for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Bytes({:?})", String::from_utf8_lossy(&self.0))
    }
}

/// What the plan does without: it stays where it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    pub thing: Thing,
    pub why: String,
}

/// A submodule whose store hasn't the commit it's to be recorded at, and its
/// clone's copy on this disk, which that comes `from`. It's the store itself where
/// there is no copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToBring {
    pub at: CheckoutAt,
    pub store: StoreAt,
    pub commit: CommitId,
    pub from: StoreAt,
    /// Whether a plan made once it's brought has the submodule come along. One that
    /// wouldn't is among what is [`left`](Plan::left), with why.
    pub follows: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Lacking {
    to_bring: Vec<ToBring>,
    to_fetch: Vec<ToBring>,
    to_get: ToGet,
}

/// What only the person can say, with what they can type or do to say it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForThePerson {
    pub about: Thing,
    pub why: String,
    pub answers: Vec<String>,
}

/// What isn't on this disk and has to be brought before a plan can be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lack {
    pub of: Thing,
    pub what: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Planned<P> {
    Plan(P),
    Questions(Vec<ForThePerson>),
    Lacks(Vec<Lack>),
    /// What was put together can't be made so in one go.
    Refused(String),
}

/// What a planner puts together, given to it empty. Where a thing stands now
/// isn't the planner's to say, nor what it asked: both are added to it.
#[derive(Debug, Clone)]
pub struct Draft<C: LeadsTo = CommitId> {
    to_make: C::ToMake,
    leads: Vec<Leads<C>>,
    pub left: Vec<Left>,
    acts: Vec<(Asked<C>, String, Vec<Ground<C>>)>,
    keep_their_submodules: BTreeSet<CheckoutAt>,
    goes_back_where_cut_short: bool,
}

#[derive(Debug, Clone)]
enum Leads<C> {
    Ref(RefAt, Option<C>),
    File(FileAt, Option<Content>),
    Checkout(CheckoutAt, HeadAt, C, WriteBit, Otherwise, Vec<By<C>>),
    Switch(CheckoutAt, HeadAt, On, WriteBit, Otherwise),
    Part(PartAt, Vec<Bytes>),
    Clone(Goes),
    Linked(Linking),
    Bits(CheckoutAt, StoreAt, WriteBit),
    Root(RootAt),
    Record(records::GoingRecord),
    Back(Reached),
}

/// An act without where the branch it is of stands.
#[derive(Debug, Clone)]
enum Asked<C> {
    Tool(Tool),
    Remote(RemoteBranchAt, Sent<C>, Option<CheckoutAt>),
    Start(Start),
    GoesOn,
}

impl<C: LeadsTo> Draft<C> {
    /// One with nothing in it yet, of a plan after those that `asking` knows of.
    pub(crate) fn after(asking: &Snapshot<'_>) -> Self {
        Self {
            to_make: C::to_make_after(asking.to_make()),
            leads: Vec::new(),
            left: Vec::new(),
            acts: Vec::new(),
            keep_their_submodules: BTreeSet::new(),
            goes_back_where_cut_short: false,
        }
    }

    pub fn moves(&mut self, at: RefAt, to: Option<C>) {
        self.leads.push(Leads::Ref(at, to));
    }

    pub fn writes(&mut self, file: FileAt, to: Option<Content>) {
        self.leads.push(Leads::File(file, to));
    }

    /// Have `tool` run once all is written, which a person has done by typing
    /// `by_hand`.
    pub fn runs(&mut self, tool: Tool, by_hand: &str, only_if: Vec<Ground<C>>) {
        let asked = Asked::Tool(tool);
        self.acts.push((asked, by_hand.to_owned(), only_if));
    }

    fn starts(&mut self, it: Start, by_hand: &str, only_if: Vec<Ground<C>>) {
        self.acts
            .push((Asked::Start(it), by_hand.to_owned(), only_if));
    }

    /// Have the command go on once the tools have run, with a plan it makes then
    /// and [names](crate::writer::Typed::goes_on_from) this one in. Where it's cut
    /// short before that is written, `by_hand` is what a person types.
    pub fn goes_on(&mut self, by_hand: &str) {
        let act = (Asked::GoesOn, by_hand.to_owned(), Vec::new());
        self.acts.push(act);
    }

    /// Have the remote's branch `at` led to `to`, as [`runs`](Self::runs). That
    /// it stands there already is for the planner to see, or for the remote. What
    /// the person has run before a push runs in the checkout `run_in`, or where they
    /// would type if none is named. One that depends on what a remote [has](Ground::Has)
    /// waits for what is sent there before it.
    pub fn sends(
        &mut self,
        at: RemoteBranchAt,
        to: Sent<C>,
        run_in: Option<CheckoutAt>,
        by_hand: &str,
        only_if: Vec<Ground<C>>,
    ) {
        let asked = Asked::Remote(at, to, run_in);
        self.acts.push((asked, by_hand.to_owned(), only_if));
    }

    /// Bring the checkout at `at` to `to` with its branch, or by itself where it's
    /// on none. Its role says whether the files it brings are read-only, and `by`
    /// what git would do for it, one after the other: nothing where that has no hook
    /// run.
    pub fn brings(
        &mut self,
        at: CheckoutAt,
        head: impl Into<HeadAt>,
        to: C,
        bit: WriteBit,
        by: &[By<C>],
    ) {
        self.brings_otherwise(at, head, to, bit, by, Otherwise::default());
    }

    /// As [`brings`](Self::brings), but for the paths that `otherwise` names.
    /// What it names is in the store already.
    pub fn brings_otherwise(
        &mut self,
        at: CheckoutAt,
        head: impl Into<HeadAt>,
        to: C,
        bit: WriteBit,
        by: &[By<C>],
        otherwise: Otherwise,
    ) {
        let head = head.into();
        let leads = Leads::Checkout(at, head, to, bit, otherwise, by.to_vec());
        self.leads.push(leads);
    }

    /// Have the checkout at `at`, which `leaves` that and lets it stand, be `on`
    /// this from then on, with its files. A branch it comes with needs no
    /// [`moves`](Self::moves) beside it. That it may leave a commit no branch has is
    /// for the planner to see, by [`why_not`](Snapshot::why_not).
    pub fn switches(&mut self, at: CheckoutAt, leaves: impl Into<HeadAt>, on: On, bit: WriteBit) {
        self.switches_otherwise(at, leaves, on, bit, Otherwise::default());
    }

    /// As [`switches`](Self::switches), but for the paths that `otherwise` names.
    /// What it names is in the store already.
    pub fn switches_otherwise(
        &mut self,
        at: CheckoutAt,
        leaves: impl Into<HeadAt>,
        on: On,
        bit: WriteBit,
        otherwise: Otherwise,
    ) {
        let leads = Leads::Switch(at, leaves.into(), on, bit, otherwise);
        self.leads.push(leads);
    }

    /// Have each submodule of the checkout at `at` stay where it is, whatever commit
    /// that comes to record for it. None is among what is [`left`](Plan::left).
    pub fn keeps_submodules(&mut self, at: &CheckoutAt) {
        self.keep_their_submodules
            .insert(snapshot::checkout_named(at));
    }

    /// Have a run of this that is cut short be taken back by whoever finds it, and
    /// not carried on.
    pub fn goes_back_where_cut_short(&mut self) {
        self.goes_back_where_cut_short = true;
    }

    /// Have the key say `to` in the store's own config, one value after the
    /// other, and nothing where that is empty. What a file it includes says, or
    /// a checkout's own config, stays and may still be what git goes by.
    pub fn sets(&mut self, at: ConfigAt, to: Vec<Bytes>) {
        self.leads.push(Leads::Part(PartAt::Config(at), to));
    }

    /// Have each stretch say its second text where it says its first, whole
    /// lines both. What comes or goes takes a line beside it along that stays,
    /// by which its place is found again; alone it comes to the file's end.
    pub fn region(&mut self, at: RegionAt, stretches: Vec<(Bytes, Bytes)>) {
        let (from, to): (Vec<_>, Vec<_>) = stretches.into_iter().unzip();
        let at = PartAt::Region(EitherOf::new(at, from, to.clone()));
        self.leads.push(Leads::Part(at, to));
    }

    /// Have every tracked file of the checkout at `at`, which is of `store`, be
    /// `to`. An edited one stays writable. Asked only where a role changes, for
    /// each file is looked at.
    pub fn has_files(&mut self, at: CheckoutAt, store: StoreAt, to: WriteBit) {
        self.leads.push(Leads::Bits(at, store, to));
    }

    pub fn excludes(&mut self, at: LineAt, stands: bool) {
        let to = part::line_where(stands, &at.line);
        self.leads.push(Leads::Part(PartAt::Excluded(at), to));
    }

    /// Have the clone that was brought to `waits` be the one at `to`, where its
    /// `post-checkout` runs.
    pub fn puts_clone(&mut self, waits: PathBuf, to: CheckoutAt) {
        self.puts(waits, to, true);
    }

    /// Have the repository that was made at `waits` be the one at `to`. No hook runs, as
    /// none does where git makes one.
    pub fn puts_new(&mut self, waits: PathBuf, to: CheckoutAt) {
        self.puts(waits, to, false);
    }

    fn puts(&mut self, waits: PathBuf, to: CheckoutAt, owes_its_hook: bool) {
        self.leads.push(Leads::Clone(Goes {
            stands: waits,
            is: Is::Clone,
            is_new: true,
            owes_its_hook,
            outputs: BTreeSet::new(),
            to: Some(to.0),
        }));
    }

    pub fn moves_clone(&mut self, from: CheckoutAt, to: CheckoutAt) {
        self.leads.push(Leads::Clone(Goes {
            stands: from.0,
            is: Is::Clone,
            is_new: false,
            owes_its_hook: false,
            outputs: BTreeSet::new(),
            to: Some(to.0),
        }));
    }

    /// Have the checkout of `store` at `from` stand at `to`, with all that is in it
    /// and every other checkout of that store in its folder.
    pub fn moves_checkout(&mut self, from: CheckoutAt, store: StoreAt, to: CheckoutAt) {
        self.leads.push(Leads::Clone(Goes {
            stands: from.0,
            is: Is::CheckoutOf(store),
            is_new: false,
            owes_its_hook: false,
            outputs: BTreeSet::new(),
            to: Some(to.0),
        }));
    }

    /// Have a store forget a checkout whose folder is gone.
    pub fn takes_record_away(&mut self, goes: records::GoingRecord) {
        self.leads.push(Leads::Record(goes));
    }

    /// Have the clone or the folder deleted, once [`judge`](crate::whose::judge) has
    /// said that it may go: nothing here asks whose anything in it is.
    pub fn takes_whole_away(&mut self, GoingWhole(goes): GoingWhole) {
        self.leads.push(Leads::Clone(goes));
    }

    /// Have the folder of a root go with the last of what the plan takes away in it.
    /// What else is in it by then stays, and so does the root.
    pub fn takes_root_away(&mut self, root: RootAt) {
        self.leads.push(Leads::Root(root));
    }

    /// Have a checkout stand where none does, also one whose folder is gone and
    /// that the store still has a record of. A branch it comes with needs no
    /// [`moves`](Self::moves) beside it.
    pub fn makes_checkout(&mut self, new: NewCheckout) {
        self.leads.push(Leads::Linked(Linking::Makes(new)));
    }

    /// Have the checkout go, once [`judge`](crate::whose::judge) has said that it
    /// may. Its commits stay in the store, and so does its branch, which
    /// [`moves`](Self::moves) deletes.
    pub fn takes_checkout_away(&mut self, goes: Going) {
        self.leads.push(Leads::Linked(Linking::Takes(goes)));
    }

    /// Have what `change` of a finished run changed be as it was before, as all of it
    /// stands now. What can't go back [`why_not_back`](Snapshot::why_not_back) tells;
    /// taken back all the same, it has the plan refused.
    pub fn takes_back(&mut self, change: Reached) {
        self.leads.push(Leads::Back(change));
    }
}

impl Draft<Commit> {
    /// A commit to be made after those it names, which are all here already.
    pub fn commit(&mut self, commit: NewCommit) -> Commit {
        let tree = commit.tree.planned.clone();
        self.to_make.of.push(commit);
        let n = self.to_make.of.len() - 1;
        Commit::New(New { n, tree })
    }

    /// As [`commit`](Self::commit), but one that git is not to sign: it is made anew
    /// before it can be published, and signed then.
    pub fn commit_unsigned(&mut self, commit: NewCommit) -> Commit {
        self.to_make.unsigned.insert(self.to_make.of.len());
        self.commit(commit)
    }
}

/// What a command would do. As `Plan<Commit>` it may lead to commits that
/// aren't made yet; the writer takes one in which nothing is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan<C: LeadsTo = CommitId> {
    to_make: C::ToMake,
    changes: Vec<Change<C>>,
    relies_on: Vec<Relied>,
    left: Vec<Left>,
    lacking: Lacking,
    afterwards: Vec<Afterwards<C>>,
    keep_their_submodules: BTreeSet<CheckoutAt>,
    pub(crate) goes_back_where_cut_short: bool,
}

/// A plan made on top of another, which holds only once that one is written.
/// It becomes a [`Plan`] as one with it, by [`Plan::and`], or after it, by
/// [`once_written`](Self::once_written).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Following<C: LeadsTo = CommitId> {
    plan: Plan<C>,
    /// What the plan before it makes so.
    by_the_one_before: Vec<Relied>,
}

pub type Planner<'p, C> = dyn Fn(&Snapshot<'_>, Draft<C>) -> Result<Planned<Draft<C>>, Unread> + 'p;

/// Have `planner` make a plan of `weave`, which it can see and nothing else.
pub fn planned<C: LeadsTo>(
    weave: &Snapshot<'_>,
    planner: &Planner<'_, C>,
) -> Result<Planned<Plan<C>>, Unread> {
    looked(weave, planner).planned
}

/// What came of planning, and all that was asked for it: a question of a
/// person's, or that there's nothing to do, rests on it as a plan does.
pub(crate) struct Looked<C: LeadsTo> {
    pub(crate) planned: Result<Planned<Plan<C>>, Unread>,
    pub(crate) asked: Vec<Relied>,
}

pub(crate) fn looked<C: LeadsTo>(weave: &Snapshot<'_>, planner: &Planner<'_, C>) -> Looked<C> {
    let asking = weave.asked_anew();
    let following = following(&asking, planner);
    Looked {
        planned: following.map(|it| it.map(|following| following.plan)),
        asked: asking.relied_on().0,
    }
}

/// [`planned`] of the weave as it would be after another plan.
pub fn planned_after<C: LeadsTo>(
    after: &After<'_>,
    planner: &Planner<'_, C>,
) -> Result<Planned<Following<C>>, Unread> {
    following(&after.0.asked_anew(), planner)
}

fn following<C: LeadsTo>(
    asking: &Snapshot<'_>,
    planner: &Planner<'_, C>,
) -> Result<Planned<Following<C>>, Unread> {
    worked_out(asking, planner, &mut Vec::new())
}

/// Where each thing is led that a plan changes, to find one that is led twice.
#[derive(Default)]
struct Ends {
    /// The branches that checkouts come with, each a change of its own.
    made_for: BTreeSet<RefAt>,
    has_a_checkout: BTreeSet<RefAt>,
    refs: BTreeSet<RefAt>,
    files: BTreeSet<PathBuf>,
    parts: BTreeSet<Thing>,
    with_parts: BTreeSet<PathBuf>,
}

impl Ends {
    fn is_the_first<C: LeadsTo>(&mut self, change: &Change<C>) -> bool {
        let Self {
            made_for,
            has_a_checkout,
            refs,
            files,
            parts,
            with_parts,
        } = self;
        let is_the_first = match change {
            Change::Ref(it) => refs.insert(it.at.clone()),
            Change::File(it) => files.insert(snapshot::place_of(&it.sides.at.path())),
            Change::Checkout(it) if it.switches() => {
                let [leaves, to] = [&it.head.from, &it.head.to].map(|on| it.led_by(on));
                has_a_checkout.insert(leaves) && (made_for.contains(&to) || refs.insert(to))
            }
            Change::Checkout(it) => has_a_checkout.insert(it.moves()) && refs.insert(it.moves()),
            Change::Part(it) => {
                with_parts.insert(snapshot::place_of(&it.sides.at.file()));
                parts.insert(it.sides.at.thing())
            }
            Change::Linked(it) => {
                let branch = it.branch().filter(|_| !it.is_taken_away());
                let branch = branch.map(RefAt::Branch);
                let is_free = branch.is_none_or(|at| made_for.contains(&at) || refs.insert(at));
                files.insert(it.sides.at.0.clone()) && is_free
            }
            Change::Record(it) => files.insert(it.at.0.clone()),
            Change::Bits(_) => unreachable!("it's made once all else is known"),
            Change::Clone(it) => {
                let mut places = it.places().map(snapshot::place_of);
                places.all(|place| files.insert(place))
            }
        };
        is_the_first && files.is_disjoint(with_parts)
    }
}

/// `not_back` comes to have what can't be taken back, for which the plan is refused.
fn worked_out<C: LeadsTo>(
    asking: &Snapshot<'_>,
    planner: &Planner<'_, C>,
    not_back: &mut Vec<NotBack>,
) -> Result<Planned<Following<C>>, Unread> {
    let draft = match planner(asking, Draft::after(asking))? {
        Planned::Plan(draft) => draft,
        Planned::Questions(questions) => return Ok(Planned::Questions(questions)),
        Planned::Lacks(lacks) => return Ok(Planned::Lacks(lacks)),
        Planned::Refused(why) => return Ok(Planned::Refused(why)),
    };
    let (mut changes, mut left) = (Vec::new(), draft.left);
    let (mut led, mut bits) = (BTreeSet::new(), BTreeMap::new());
    let (mut leads, mut taken) = (Vec::new(), Vec::new());
    for lead in draft.leads {
        match lead {
            Leads::Back(change) => taken.push(change),
            other => leads.push(other),
        }
    }
    let clones = leads.iter().filter_map(|leads| match leads {
        Leads::Clone(goes) => Some(goes.clone()),
        _ => None,
    });
    let clones: Vec<Goes> = clones.collect();
    let linked = leads.iter().filter_map(|leads| match leads {
        Leads::Linked(linking) => Some(linking.at()),
        _ => None,
    });
    let linked: BTreeSet<PathBuf> = linked.collect();
    let branches = branches_made_for(&leads, &clones);
    let made_for = branches.iter().filter_map(|leads| match leads {
        Leads::Ref(at, _) => Some(snapshot::named(at)),
        _ => None,
    });
    let mut ends = Ends {
        made_for: made_for.collect(),
        ..Ends::default()
    };
    let first = leads
        .iter()
        .position(|leads| matches!(leads, Leads::Linked(_) | Leads::Switch(..)));
    let first = first.unwrap_or(leads.len());
    leads.splice(first..first, branches);
    asking.looks_ahead(&leads, &clones);
    let (mut said, mut roots) = (BTreeMap::new(), BTreeSet::new());
    let mut afterwards = Vec::new();
    for leads in leads {
        let (change, stays) = match leads {
            Leads::Ref(at @ RefAt::Head { .. }, _) => {
                let why = format!("{at} moves only with the files there");
                return Ok(Planned::Refused(why));
            }
            Leads::Ref(at, to) => {
                let at = snapshot::named(&at);
                let from = asking.tip_as(&at)?;
                let stays = from == to;
                (Change::Ref(Between { at, from, to }), stays)
            }
            Leads::File(at, to) => {
                let at = snapshot::file_named(&at);
                let from = asking.content_of(&at)?;
                let mode = asking.mode_of(&at);
                let stays = from == to;
                let makes = from
                    .as_ref()
                    .map_or_else(|| OfFile::makes(&at), |_| Vec::new());
                let sides = Between { at, from, to };
                let it = OfFile {
                    sides,
                    mode,
                    makes,
                    folders: None,
                };
                (Change::File(it), stays)
            }
            Leads::Checkout(at, head, to, bit, otherwise, by) => {
                let it = match brought(asking, &at, &head, &to, &otherwise)? {
                    Ok(it) => OfCheckout { bit, ..it },
                    Err(why) => return Ok(Planned::Refused(why)),
                };
                let stays = it.head.from == it.head.to && it.paths.is_empty() && it.ends.is_none();
                said.insert(it.at.clone(), by);
                (Change::Checkout(it), stays)
            }
            Leads::Switch(at, leaves, on, bit, otherwise) => {
                match switched(asking, &at, &leaves, &on, &otherwise)? {
                    Ok(it) => (Change::Checkout(OfCheckout { bit, ..it }), false),
                    Err(why) => {
                        let at = snapshot::checkout_named(&at);
                        return Ok(Planned::Refused(format!("{at}: {why}")));
                    }
                }
            }
            Leads::Part(at, to) => {
                let at = at.named();
                let from = asking.part_of(&at)?;
                let stays = from == to;
                let file = asking.file_then(&at);
                let sides = Between { at, from, to };
                (Change::Part(OfPart { sides, file }), stays)
            }
            Leads::Bits(at, store, to) => {
                let at = snapshot::checkout_named(&at);
                if bits.insert(at.clone(), (store, to)).is_some() {
                    return Ok(Planned::Refused(format!("{at} was given two ends")));
                }
                continue;
            }
            Leads::Root(RootAt(root)) => {
                roots.insert(snapshot::folder_named(&root));
                continue;
            }
            Leads::Back(_) => unreachable!("what is taken back comes after the others"),
            Leads::Clone(goes) => match clones::made(asking, &goes, &linked)? {
                Ok((it, beside)) => {
                    left.extend(beside.missing.into_iter().map(not_led_there));
                    let on = beside.on.filter(|_| goes.owes_its_hook);
                    let hook = on.and_then(|on| Afterwards::once_it_came(&it, on));
                    afterwards.extend(hook);
                    (Change::Clone(it), false)
                }
                Err(why) => return Ok(Planned::Refused(why)),
            },
            Leads::Record(goes) => match records::made(asking, goes)? {
                Ok(it) => (Change::Record(it), false),
                Err(why) => return Ok(Planned::Refused(why)),
            },
            Leads::Linked(linking) => match linked::made(asking, &linking, &clones)? {
                Ok(it) => (Change::Linked(it), false),
                Err(why) => return Ok(Planned::Refused(why)),
            },
        };
        if !ends.is_the_first(&change) {
            let thing = change.thing();
            return Ok(Planned::Refused(format!("{thing} was given two ends")));
        }
        if let Change::Checkout(it) = &change {
            led.insert(Thing::Ref(it.moves()));
        }
        led.insert(change.thing());
        changes.extend((!stays).then_some(change));
    }
    // A way back leads to a commit that is there and has the file already.
    if let Some(why) = takes_in_what_is_passed_over(asking, &changes)? {
        return Ok(Planned::Refused(why));
    }
    let back = back::all(asking, taken, &changes);
    if !back.not_back.is_empty() {
        let said: Vec<_> = back.not_back.iter().map(ToString::to_string).collect();
        not_back.extend(back.not_back);
        return Ok(Planned::Refused(said.join("; ")));
    }
    left.extend(back.left);
    let refs = back.changes.iter().filter_map(|change| match change {
        Change::Ref(it) => Some(it.at.clone()),
        _ => None,
    });
    ends.made_for.extend(refs);
    for change in back.changes {
        if let Change::Bits(OfBits { sides, store }) = change {
            let Between { at, to, .. } = sides;
            for change in &mut changes {
                match change {
                    Change::Checkout(brings) if brings.at == at => brings.bit = to,
                    _ => {}
                }
            }
            if bits.insert(at.clone(), (store, to)).is_some() {
                return Ok(Planned::Refused(format!("{at} was given two ends")));
            }
            continue;
        }
        if !ends.is_the_first(&change) {
            let thing = change.thing();
            return Ok(Planned::Refused(format!("{thing} was given two ends")));
        }
        if let Change::Checkout(it) = &change {
            led.insert(Thing::Ref(it.moves()));
            if !it.switches() {
                said.insert(it.at.clone(), Vec::new());
            }
        }
        led.insert(change.thing());
        changes.push(change);
    }
    keep_out_what_the_person_does(asking, &mut changes);
    with_submodules(asking, &mut changes, &draft.keep_their_submodules)?;
    afterwards.extend(Afterwards::hooks_after(&changes, said));
    for (at, (store, to)) in bits {
        match bits::made(asking, &at, &store, to, &changes)? {
            Ok((it, named)) => {
                left.extend(named);
                led.extend(it.as_ref().map(OfBits::thing));
                changes.extend(it.map(Change::Bits));
            }
            Err(why) => return Ok(Planned::Refused(why)),
        }
    }
    if let Some(why) = clash(asking, &changes)? {
        return Ok(Planned::Refused(why));
    }
    in_order(&mut changes);
    for root in &roots {
        if let Err(why) = roots::goes_along(root, &mut changes) {
            return Ok(Planned::Refused(why));
        }
    }
    for (asked, by_hand, only_if) in draft.acts {
        match act(asking, asked, by_hand, only_if, &led)? {
            Ok(it) => afterwards.push(it),
            Err(why) => return Ok(Planned::Refused(why)),
        }
    }
    if let Err(why) = afterwards::in_order(&mut afterwards) {
        return Ok(Planned::Refused(why));
    }
    let (relies_on, by_the_one_before) = asking.relied_on();
    let (beside, mut lacking) = left_beside(asking, &changes, &draft.keep_their_submodules)?;
    left.extend(beside);
    lacking.to_get = asking.to_get();
    let plan = Plan {
        to_make: draft.to_make,
        changes,
        relies_on,
        left,
        lacking,
        afterwards,
        keep_their_submodules: draft.keep_their_submodules,
        goes_back_where_cut_short: draft.goes_back_where_cut_short,
    };
    Ok(Planned::Plan(Following {
        plan,
        by_the_one_before,
    }))
}

/// Have the change of a file that its person keeps out of the VCS say its texts by
/// their digests. One of which that can't be told is taken for such a file.
fn keep_out_what_the_person_does<C>(asking: &Snapshot<'_>, changes: &mut [Change<C>]) {
    let mut asked: BTreeMap<CheckoutAt, BTreeSet<TreePath>> = BTreeMap::new();
    for change in &*changes {
        let Change::File(OfFile { sides, .. }) = change else {
            continue;
        };
        let ends = [&sides.from, &sides.to];
        let has_a_text = ends.iter().any(|end| matches!(end, Some(Content::Text(_))));
        if let (FileAt::InCheckout(PathAt { checkout, path }), true) = (&sides.at, has_a_text) {
            asked
                .entry(checkout.clone())
                .or_default()
                .insert(path.clone());
        }
    }
    for (at, paths) in &mut asked {
        *paths = asking.tracked(at, paths);
    }
    for change in changes {
        let Change::File(OfFile { sides, .. }) = change else {
            continue;
        };
        let is_kept_out = match &sides.at {
            FileAt::Own(_) => false,
            FileAt::AtRoot(_) => true,
            FileAt::InCheckout(PathAt { checkout, path }) => {
                let tracked = asked.get(checkout);
                !tracked.is_some_and(|tracked| tracked.contains(path))
            }
        };
        if is_kept_out {
            sides.from = sides.from.take().map(Content::by_digest);
            sides.to = sides.to.take().map(Content::by_digest);
        }
    }
}

/// Why `changes` can't be made: one of them would have the VCS take in a file that a
/// person told it to pass over. One that has it already, to the byte, takes nothing in,
/// and the file stays as it stands.
fn takes_in_what_is_passed_over<C: LeadsTo>(
    asking: &Snapshot<'_>,
    changes: &[Change<C>],
) -> Result<Option<String>, Unread> {
    for change in changes {
        let Change::Checkout(it) = change else {
            continue;
        };
        let beside = it.paths.iter().filter(|(_, [from, to])| {
            let is_untracked = matches!(
                from,
                Place::Named(Stands {
                    index: None,
                    file: Some(_)
                })
            );
            is_untracked && to.index().is_some()
        });
        let beside: BTreeSet<TreePath> = beside.map(|(path, _)| path.clone()).collect();
        let to: Commit = it.head.to.commit.clone().into();
        let has_it = |path: &TreePath| match (&to, &it.paths[path]) {
            (Commit::There(to), [from, Place::Committed(Some(text))]) => {
                from.on_disk() == Some(OnDisk::Recorded(text.clone()))
                    && asking.is_as_written(&it.at, path, text, to)
            }
            _ => false,
        };
        let passed_over = asking.passed_over(&it.at, &beside)?;
        if let Some(path) = passed_over.iter().find(|path| !has_it(path)) {
            return Ok(Some(format!(
                "{}: git is told to ignore {path}, so rwv puts it into no commit. Take it out \
                 of what git ignores, or commit it yourself (git add -f)",
                it.at
            )));
        }
    }
    Ok(None)
}

/// The branches that checkouts come with, new or gone forward. One in a clone that
/// comes in the same plan is made there before.
fn branches_made_for<C: LeadsTo>(leads: &[Leads<C>], clones: &[Goes]) -> Vec<Leads<C>> {
    let comes = |store: &StoreAt| {
        let places = clones.iter().filter_map(|goes| goes.to.as_deref());
        let mut stores = places.map(|to| crate::git::store_path_in(&snapshot::place_of(to)));
        stores.any(|of| of == snapshot::folder_named(&store.0))
    };
    let made = leads.iter().filter_map(|leads| match leads {
        Leads::Switch(_, _, On::New(branch, commit) | On::Forward(branch, commit), _, _)
        | Leads::Linked(Linking::Makes(NewCheckout {
            on: On::New(branch, commit),
            ..
        })) if !comes(&branch.store) => {
            let to = C::of(Commit::There(commit.clone()));
            Some(Leads::Ref(RefAt::Branch(branch.clone()), to))
        }
        _ => None,
    });
    made.collect()
}

/// A clone comes before the checkouts linked to it, and goes after them.
fn in_order<C>(changes: &mut [Change<C>]) {
    changes.sort_by_key(|change| match change {
        Change::Clone(it) if it.is_taken_away() => 2,
        Change::Linked(_) => 1,
        _ => 0,
    });
}

/// The act that was `asked`, or why it can't be planned. What a remote may lose
/// by it has to be known here, or git has nothing to hold the remote to.
fn act<C: LeadsTo>(
    weave: &Snapshot<'_>,
    asked: Asked<C>,
    by_hand: String,
    only_if: Vec<Ground<C>>,
    led: &BTreeSet<Thing>,
) -> Result<Result<Afterwards<C>, String>, Unread> {
    let does = match asked {
        Asked::Tool(tool) => Does::Tool(Tool {
            dir: snapshot::folder_named(&tool.dir),
            ..tool
        }),
        Asked::Remote(at, to, run_in) => {
            let at = snapshot::remote_named(at);
            let from = weave.tip_as(&RefAt::RemoteCopy(at.clone()))?;
            if from.is_none() && !matches!(to, Sent::OnTop(_)) {
                return Ok(Err(format!(
                    "{at} can't be rewritten or deleted at the remote, for no copy here says \
                     where it stands (git keeps one of the branches that the remote's fetch \
                     refspec covers)"
                )));
            }
            Does::Remote(AtRemote {
                at,
                from,
                to,
                run_in: run_in.as_ref().map(snapshot::checkout_named),
            })
        }
        Asked::Start(it) => Does::Start(it),
        Asked::GoesOn => Does::GoesOn,
    };
    let mut grounds = Vec::new();
    for ground in only_if {
        grounds.push(match ground {
            Ground::Written(thing) => {
                let thing = match thing {
                    Thing::Ref(at) => Thing::Ref(snapshot::named(&at)),
                    Thing::Record(RecordAt::Note(at)) => {
                        Thing::Record(RecordAt::Note(snapshot::place_of(&at)))
                    }
                    Thing::Store(at) => Thing::Store(StoreAt(snapshot::folder_named(&at.0))),
                    Thing::Path(at) => snapshot::file_named(&FileAt::InCheckout(at)).thing(),
                    Thing::Entry(at) => snapshot::file_named(&FileAt::AtRoot(at)).thing(),
                    Thing::Checkout(at) => Thing::Checkout(snapshot::checkout_named(&at)),
                    other => other,
                };
                if !led.contains(&thing) {
                    return Ok(Err(format!(
                        "what comes afterwards depends on {thing}, which the plan doesn't write"
                    )));
                }
                Ground::Written(thing)
            }
            Ground::Has {
                store,
                remote,
                commit,
            } => Ground::Has {
                store: StoreAt(snapshot::folder_named(&store.0)),
                remote,
                commit,
            },
        });
    }
    let act = Act { does, by_hand };
    Ok(Ok(Afterwards {
        act,
        only_if: grounds,
    }))
}

/// What brings a checkout to `to`, or why nothing can. The checkout is on its
/// branch, alone, or on none as `head` says, and every path to be written stands as the commit has it, or
/// as `otherwise` says.
fn brought<C: LeadsTo>(
    asking: &Snapshot<'_>,
    at: &CheckoutAt,
    head: &HeadAt,
    to: &C,
    otherwise: &Otherwise,
) -> Result<Result<OfCheckout<C>, String>, Unread> {
    let at = snapshot::checkout_named(at);
    let head = snapshot::head_named(head);
    let from = match alone_on::<C>(asking, &at, &head)? {
        Ok(from) => head.with(from),
        Err(why) => return Ok(Err(why)),
    };
    let to = head.with(to.clone());
    match taken_there(
        asking,
        at.clone(),
        head.store(),
        [from, to],
        otherwise,
        false,
    )? {
        Ok(it) => Ok(Ok(it)),
        Err(why) => Ok(Err(format!("{at}: {why}"))),
    }
}

/// The commit that the checkout at `at` is on, as `head` says and with no other
/// on it.
fn alone_on<C: LeadsTo>(
    asking: &Snapshot<'_>,
    at: &CheckoutAt,
    head: &HeadAt,
) -> Result<Result<C, String>, Unread> {
    Ok(
        stands_on(asking, at, head)?.and_then(|(from, others)| match others.first() {
            Some(other) => Err(format!("{} is in use in {other}", head.of(at))),
            None => Ok(from),
        }),
    )
}

/// The commit that the checkout at `at` is on, as `head` says, and who else is on it.
fn stands_on<C: LeadsTo>(
    asking: &Snapshot<'_>,
    at: &CheckoutAt,
    head: &HeadAt,
) -> Result<Result<(C, Vec<CheckoutAt>), String>, Unread> {
    let of = head.of(at);
    let Some(from) = asking.tip_as::<C>(&of)? else {
        return Ok(Err(format!("{of} {}", snapshot::isnt_there(&of))));
    };
    let on_it = asking.in_use(&of)?.into_iter();
    let (own, others): (Vec<_>, _) = on_it.partition(|on| snapshot::checkout_named(on) == *at);
    Ok(match snapshot::isnt_there_alone(&of, &own, at) {
        Some(why) => Err(format!("{of} {why}")),
        None => Ok((from, others)),
    })
}

/// What has a checkout leave what it's on for another, or why nothing can.
fn switched<C: LeadsTo>(
    asking: &Snapshot<'_>,
    at: &CheckoutAt,
    leaves: &HeadAt,
    on: &On,
    otherwise: &Otherwise,
) -> Result<Result<OfCheckout<C>, String>, Unread> {
    let at = snapshot::checkout_named(at);
    let leaves = snapshot::head_named(leaves);
    let to = snapshot::head_named(&on.head());
    let store = leaves.store();
    if to.store() != store {
        return Ok(Err(format!("{} isn't its store", to.store())));
    }
    if to == leaves {
        return Ok(Err(format!("it's to leave {} for itself", leaves.of(&at))));
    }
    let (from, others) = match stands_on::<C>(asking, &at, &leaves)? {
        Ok(it) => it,
        Err(why) => return Ok(Err(why)),
    };
    let commit = match on.commit(asking, &at, None)? {
        Ok(commit) => commit,
        Err(why) => return Ok(Err(why)),
    };
    let ends = [leaves.with(from), to.with(C::there(commit))];
    let left = ends[0].branch.clone();
    let others = others.iter().map(snapshot::checkout_named);
    let others = others.filter_map(|by| Some((by, left.clone()?))).collect();
    let switched = taken_there(asking, at, store, ends, otherwise, true)?;
    Ok(switched.map(|it| OfCheckout { others, ..it }))
}

/// What takes the checkout from the one end to the other, where nothing in it is
/// in the way.
fn taken_there<C: LeadsTo>(
    asking: &Snapshot<'_>,
    at: CheckoutAt,
    store: &StoreAt,
    [from, to]: [OnCommit<C>; 2],
    otherwise: &Otherwise,
    switches: bool,
) -> Result<Result<OfCheckout<C>, String>, Unread> {
    let ends: [Commit; 2] = [&from, &to].map(|on| on.commit.clone().into());
    let mut paths = match asking.places(store, ends.each_ref().map(Commit::files), otherwise)? {
        Ok(places) => places,
        Err(why) => return Ok(Err(why)),
    };
    let leads_back = otherwise.leads_back();
    if leads_back && asking.midst(&at, &Looks::AT_NONE)?.stop != otherwise.ends {
        return Ok(Err("what is stopped in it isn't what it was".to_owned()));
    }
    // Git goes by the rules at every path as it comes to another commit, but not as
    // it makes one or writes a file by its name. A way back puts there what stood.
    let comes_on = matches!(&ends, [from, to @ Commit::There(_)] if from != to);
    if comes_on && !leads_back {
        for (path, is) in asking.stand_outside(&at, store)? {
            let is = Place::Committed(Some(is));
            paths.entry(path).or_insert_with(|| [is.clone(), is]);
        }
    }
    let paths = match as_they_stand(asking, &at, store, paths, [leads_back, switches])? {
        Ok(paths) => paths,
        Err(why) => return Ok(Err(why)),
    };
    let sides = ends.each_ref().map(Commit::files);
    if let Some(why) = asking.lacks_for(&at, store, sides, &paths)? {
        return Ok(Err(why));
    }
    let head = Between {
        at: store.clone(),
        from,
        to,
    };
    Ok(Ok(OfCheckout {
        at,
        head,
        paths: Arc::new(paths),
        bit: WriteBit::Writable,
        ends: otherwise.ends.clone(),
        others: BTreeMap::new(),
    }))
}

/// `paths` as the checkout at `at` has them now, where nothing is in the way of
/// bringing them on. What is stopped in it is in none that `leads_back` from that. Where
/// another `switches`, so is a file in conflict that it doesn't name.
fn as_they_stand(
    asking: &Snapshot<'_>,
    at: &CheckoutAt,
    store: &StoreAt,
    mut paths: BTreeMap<TreePath, [Place; 2]>,
    [leads_back, switches]: [bool; 2],
) -> Result<Result<BTreeMap<TreePath, [Place; 2]>, String>, Unread> {
    let from_there = |(path, [from, _]): (&TreePath, &[Place; 2])| (path.clone(), from.clone());
    let places = paths.iter().map(from_there).collect();
    if switches && !leads_back {
        asking.reads_to_switch(at, &places);
        if let Some(why) = asking.keeps_from_switching(at, store)? {
            return Ok(Err(why));
        }
    }
    let stand = asking.stand(at, store, &places)?;
    for (path, stages) in stand.conflicts {
        if let Some([from, _]) = paths.get_mut(&path) {
            if let Some(file) = from.file().cloned() {
                *from = Place::InConflict {
                    file: Some(file),
                    stages,
                };
            }
        }
    }
    let closed = stand.closed.filter(|_| !leads_back);
    let in_the_way = closed.or_else(|| {
        let (path, why) = stand.differ.into_iter().next()?;
        Some(format!("{path}: {why}"))
    });
    if let Some(why) = in_the_way {
        return Ok(Err(why));
    }
    for path in &stand.left_out {
        if let Some([from, _]) = paths.get_mut(path) {
            from.leave_out();
        }
    }
    if let Some(why) = by_the_rules(asking, at, store, &mut paths, &stand.left_out)? {
        return Ok(Err(why));
    }
    paths.retain(|_, [from, to]| !from.is_as(to));
    Ok(Ok(paths))
}

/// Have what comes to a path that the checkout's rules leave out come to the index
/// alone, as the VCS itself does it, or say why none of `paths` can come. `marked`
/// are those left out by now.
fn by_the_rules(
    asking: &Snapshot<'_>,
    at: &CheckoutAt,
    store: &StoreAt,
    paths: &mut BTreeMap<TreePath, [Place; 2]>,
    marked: &BTreeSet<TreePath>,
) -> Result<Option<String>, Unread> {
    let left_out = asking.left_out(at, store, paths.keys().cloned().collect())?;
    if let Some(path) = marked.difference(&left_out).next() {
        let why = asking.why_left_out(at, path, false);
        return Ok(Some(format!("{path}: {why}")));
    }
    for path in &left_out {
        let Some(sides) = paths.get_mut(path) else {
            continue;
        };
        if sides.iter().any(Place::is_a_submodules) {
            let why = asking.why_left_out(at, path, true);
            return Ok(Some(format!(
                "{path}: rwv moves no submodule that is left out yet, and {why}"
            )));
        }
        sides[1].leave_out();
    }
    Ok(None)
}

impl OfCheckout<Commit> {
    /// The same with its commits `made`. What a hook or a pin has changed in one
    /// since it was planned is looked at as the rest was.
    fn settled(
        self,
        asking: &Snapshot<'_>,
        made: &[CommitId],
    ) -> Result<Result<OfCheckout, String>, Unread> {
        let (at, bit, ends, others) = (self.at, self.bit, self.ends, self.others);
        let mut paths = Arc::unwrap_or_clone(self.paths);
        let store = &self.head.at;
        let mut news = BTreeMap::new();
        for (n, side) in [&self.head.from.commit, &self.head.to.commit]
            .into_iter()
            .enumerate()
        {
            let Commit::New(new) = side else {
                continue;
            };
            let is = Files::Of(made[new.n].clone());
            for (path, sides) in asking.brings(store, &side.files(), &is)? {
                let of_both = match Otherwise::default().places(&path, sides, &[]) {
                    Ok(of_both) => of_both,
                    Err(why) => return Ok(Err(format!("{at}: {path}: {why}"))),
                };
                let [planned, is] = of_both;
                let known = paths.remove(&path);
                let looked_at = n == 1 && known.is_some();
                let mut places = known
                    .or_else(|| news.remove(&path))
                    .unwrap_or_else(|| [planned.clone(), planned.clone()]);
                if let Err(why) = places[n].has_become(&planned, is) {
                    return Ok(Err(format!("{at}: {path}: {why}")));
                }
                match looked_at {
                    true => paths.insert(path, places),
                    false => news.insert(path, places),
                };
            }
        }
        if !news.is_empty() {
            match as_they_stand(asking, &at, store, news, [ends.is_some(), false])? {
                Ok(news) => paths.extend(news),
                Err(why) => return Ok(Err(format!("{at}: {why}"))),
            }
        }
        if let Some(why) = by_the_rules(asking, &at, store, &mut paths, &BTreeSet::new())? {
            return Ok(Err(format!("{at}: {why}")));
        }
        paths.retain(|_, [from, to]| !from.is_as(to));
        if let Some(why) = changes_places_with_a_submodule(&paths) {
            return Ok(Err(format!("{at}: {why}")));
        }
        let Between { at: of, from, to } = self.head;
        let once_made = |on: OnCommit<Commit>| OnCommit {
            branch: on.branch,
            commit: on.commit.once_made(made),
        };
        let head = Between {
            at: of,
            from: once_made(from),
            to: once_made(to),
        };
        Ok(Ok(OfCheckout {
            at,
            head,
            paths: Arc::new(paths),
            bit,
            ends,
            others,
        }))
    }
}

/// Why a checkout is better left as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WhyNot {
    /// The plan would be refused, and says this, but for the checkout's name where
    /// that comes first.
    Refused(String),
    /// It would be done, and leave a commit that no branch, tag or remote's branch
    /// has, and that the one it comes to isn't built on. Whether that is a person's
    /// or a pin, the planner knows.
    Leaves(CommitId),
}

impl fmt::Display for WhyNot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(why) => f.write_str(why),
            Self::Leaves(commit) => write!(
                f,
                "it's on no branch, and no branch, tag or remote's branch holds {}, which it's at",
                commit.short()
            ),
        }
    }
}

impl Snapshot<'_> {
    /// Ask side by side what a plan that leads checkouts as `draft` does asks of them.
    /// Each is asked about as in that plan, which finds the answers then.
    pub(crate) fn asks_ahead_of<C: LeadsTo>(&self, draft: &Draft<C>) {
        self.looks_ahead(&draft.leads, &[]);
    }

    fn looks_ahead<C: LeadsTo>(&self, leads: &[Leads<C>], clones: &[Goes]) {
        let of_a_checkout = leads.iter().filter_map(|leads| {
            let (at, store) = match leads {
                Leads::Checkout(at, head, ..) | Leads::Switch(at, head, ..) => (at, head.store()),
                Leads::Linked(Linking::Makes(new)) => (&new.at, new.on.store()),
                Leads::Linked(Linking::Takes(goes)) => goes.at_and_store(),
                _ => return None,
            };
            let store = StoreAt(snapshot::folder_named(&store.0));
            (!self.was_asked_of(at)).then_some((store, leads))
        });
        let of_checkouts: Vec<_> = of_a_checkout.collect();
        if of_checkouts.len() < 2 {
            return;
        }
        self.asks_ahead(of_checkouts, |asking, all| {
            for leads in all {
                match leads {
                    Leads::Checkout(at, head, to, _, otherwise, _) => {
                        drop(brought(asking, at, head, to, otherwise));
                    }
                    Leads::Switch(at, leaves, on, _, otherwise) => {
                        drop(switched::<C>(asking, at, leaves, on, otherwise));
                    }
                    Leads::Linked(linking) => drop(linked::made(asking, linking, clones)),
                    _ => {}
                }
            }
        });
    }

    /// What a plan of these `calls` alone, all of them for the checkout at `at`,
    /// would come to grief on, `None` where nothing speaks against them. What they
    /// come to beside others only the whole plan can tell. What this asks isn't
    /// asked again for that.
    pub fn why_not<C: LeadsTo>(
        &self,
        at: &CheckoutAt,
        calls: &dyn Fn(&mut Draft<C>),
    ) -> Option<WhyNot> {
        let at = snapshot::checkout_named(at);
        let alone = self.getting_nothing(|| {
            following(self, &|_, mut draft| {
                calls(&mut draft);
                Ok(Planned::Plan(draft))
            })
        });
        let why = match alone.map(|it| it.map(|it| it.plan.changes)) {
            Ok(Planned::Plan(changes)) => return self.leaves(&at, changes),
            Ok(Planned::Refused(why)) => why,
            Ok(Planned::Questions(_) | Planned::Lacks(_)) => unreachable!("calls ask nobody"),
            Err(unread) => snapshot::said(&unread),
        };
        let unnamed = why.strip_prefix(&format!("{at}: ")).map(str::to_owned);
        Some(WhyNot::Refused(unnamed.unwrap_or(why)))
    }

    /// The plan of these `calls`, `None` where none can be made of them. What this asks
    /// isn't asked again for that.
    pub fn plan_of<C: LeadsTo>(&self, calls: &dyn Fn(&mut Draft<C>)) -> Option<Plan<C>> {
        let planned = following(self, &|_, mut draft| {
            calls(&mut draft);
            Ok(Planned::Plan(draft))
        });
        match planned {
            Ok(Planned::Plan(following)) => Some(following.plan),
            _ => None,
        }
    }

    fn leaves<C: LeadsTo>(&self, at: &CheckoutAt, changes: Vec<Change<C>>) -> Option<WhyNot> {
        let head = changes.into_iter().find_map(|change| match change {
            Change::Checkout(it) if it.at == *at => Some(it.head),
            _ => None,
        })?;
        let (from, to) = (head.from.commit.into(), head.to.commit.into());
        let (None, Commit::There(from)) = (head.from.branch, from) else {
            return None;
        };
        let is_built_on_it = match to {
            Commit::There(to) => self.is_built_on(&head.at, &to, &from),
            Commit::New(_) => Ok(false),
        };
        match is_built_on_it.and_then(|is| Ok(is || self.is_named(&head.at, &from)?)) {
            Ok(true) => None,
            Ok(false) => Some(WhyNot::Leaves(from)),
            Err(why) => Some(WhyNot::Refused(why)),
        }
    }

    /// What in a plan of these `calls` can't be taken back, each asked about beside the
    /// others, or why the plan is refused for something else. What this asks isn't asked
    /// again for that.
    pub fn why_not_back<C: LeadsTo>(
        &self,
        calls: &dyn Fn(&mut Draft<C>),
    ) -> Result<Vec<NotBack>, String> {
        let mut not_back = Vec::new();
        let planner = |_: &Snapshot<'_>, mut draft: Draft<C>| {
            calls(&mut draft);
            Ok(Planned::Plan(draft))
        };
        match self.getting_nothing(|| worked_out(self, &planner, &mut not_back)) {
            Ok(Planned::Refused(why)) if not_back.is_empty() => Err(why),
            Ok(_) => Ok(not_back),
            Err(unread) => Err(snapshot::said(&unread)),
        }
    }

    /// Every path that changes between the two commits or that `otherwise`
    /// names, from how it stands to how it's to stand, or why that can't be.
    fn places(
        &self,
        store: &StoreAt,
        [first, last]: [Files; 2],
        otherwise: &Otherwise,
    ) -> Result<Result<BTreeMap<TreePath, [Place; 2]>, String>, Unread> {
        let of = (first.clone(), last.clone(), otherwise.clone());
        self.kept_places(store, of, || {
            let mut same = match otherwise.paths() {
                Ok(named) => named,
                Err(why) => return Ok(Err(why)),
            };
            let texts: BTreeSet<&str> = otherwise.texts().map(|text| text.id.as_str()).collect();
            let lacks = match texts.is_empty() {
                true => Vec::new(),
                false => self.lacks(store, &texts)?,
            };
            let mut paths = self.brings(store, &first, &last)?;
            same.retain(|path| !paths.contains_key(path));
            if !same.is_empty() {
                let has = self.has(store, &last, &same)?;
                paths.extend(has.into_iter().map(|(path, is)| (path, [is.clone(), is])));
            }
            let placed = paths.into_iter().map(|(path, sides)| {
                let places = otherwise.places(&path, sides, &lacks);
                let places = places.map_err(|why| format!("{path}: {why}"))?;
                Ok((path, places))
            });
            let placed: Moved = placed.collect();
            Ok(placed.and_then(|paths| {
                let turns = changes_places_with_a_submodule(&paths);
                turns.map_or(Ok(paths), Err)
            }))
        })
    }
}

fn not_led_there(checkout: CheckoutAt) -> Left {
    let why = "its folder isn't there, so what in it leads to its clone stays as it was";
    Left {
        thing: Thing::Checkout(checkout),
        why: why.to_owned(),
    }
}

/// Why `changes` can't be made together. A clone goes with all that's in it, so
/// nothing in it changes beside that. A store moves its refs all or none, so
/// one that goes doesn't make room for one that's made: not for a name below or
/// above its own, nor for one that a disk may take for the same.
fn clash<C: LeadsTo>(
    weave: &Snapshot<'_>,
    changes: &[Change<C>],
) -> Result<Option<String>, Unread> {
    if let Some(why) = beside_what_is_brought(changes).or_else(|| beside_bits(changes)) {
        return Ok(Some(why));
    }
    for (n, change) in changes.iter().enumerate() {
        let Change::Clone(it) = change else { continue };
        let others = changes.iter().enumerate().filter(|(other, _)| *other != n);
        let mut meets = others.filter(|(_, other)| match other {
            Change::Ref(other) => it.has(&other.at.store().0),
            Change::File(other) => it.has(&other.sides.at.path()),
            Change::Part(other) => it.has(&other.sides.at.file()),
            Change::Clone(other) => {
                let store = other.is.store();
                other.places().any(|at| it.meets(at)) || store.is_some_and(|store| it.has(&store.0))
            }
            // Its store may come with the clone, or go with it.
            Change::Linked(other) => {
                let moves = it.waits.is_none() && !it.is_taken_away();
                it.meets(&other.sides.at.0) || moves && it.has(&other.store.0)
            }
            Change::Checkout(other) => it.has(&other.at.0) || it.has(&other.store().0),
            Change::Bits(other) => it.meets(&other.sides.at.0) || it.has(&other.store.0),
            Change::Record(other) => it.meets(&other.at.0) || it.has(&other.store.0),
        });
        if let Some((_, other)) = meets.next() {
            let (one, other) = (change.thing(), other.thing());
            return Ok(Some(format!(
                "{one} and {other} can't be changed in one go, for one goes with the other's folder"
            )));
        }
    }
    for (n, change) in changes.iter().enumerate() {
        let own = match change {
            Change::Linked(it) => &it.sides.at.0,
            Change::Record(it) => &it.at.0,
            _ => continue,
        };
        let meets_it = |at: &Path| snapshot::meet(at, own);
        let others = changes.iter().enumerate().filter(|(other, _)| *other != n);
        let mut meets = others.filter(|(_, other)| match other {
            Change::Ref(_) | Change::Clone(_) => false,
            Change::File(other) => meets_it(&other.sides.at.path()),
            Change::Part(other) => meets_it(&other.sides.at.file()),
            Change::Checkout(other) => meets_it(&other.at.0),
            Change::Bits(other) => meets_it(&other.sides.at.0),
            Change::Linked(other) => meets_it(&other.sides.at.0),
            Change::Record(other) => meets_it(&other.at.0),
        });
        if let Some((_, other)) = meets.next() {
            let (one, other) = (change.thing(), other.thing());
            return Ok(Some(format!(
                "{other} can't be changed in one go with {one}, which is made or taken away whole"
            )));
        }
    }
    let mut refs = BTreeMap::new();
    for change in changes {
        match change {
            Change::Ref(it) => {
                refs.insert((it.at.store(), weave.full_name(&it.at)?), it);
            }
            Change::Checkout(it) => {
                if let Some(why) = changes_places_with_a_submodule(&it.paths) {
                    return Ok(Some(format!("{}: {why}", it.at)));
                }
            }
            Change::File(_)
            | Change::Part(_)
            | Change::Clone(_)
            | Change::Linked(_)
            | Change::Record(_)
            | Change::Bits(_) => {}
        }
    }
    let goes = refs.iter().filter(|(_, it)| it.to.is_none());
    let folded = |name: &str| name.to_lowercase();
    let goes: BTreeMap<_, _> = goes
        .map(|((store, name), it)| ((*store, folded(name)), *it))
        .collect();
    for ((store, name), it) in &refs {
        let made = it.from.is_none();
        let above = name.match_indices('/').map(|(n, _)| name[..n].to_owned());
        let above = above.filter_map(|above| refs.get(&(*store, above)).copied());
        let mut above = above.filter(|above| made || above.from.is_none());
        let by_case = || goes.get(&(*store, folded(name))).copied();
        let by_case = made.then(by_case).flatten();
        if let Some(other) = above.next().or(by_case) {
            let (one, other) = (&it.at, &other.at);
            return Ok(Some(format!(
                "{one} and {other} can't be changed in one go, for only one of them can stand"
            )));
        }
    }
    Ok(None)
}

/// Each would write the file from what stood before the other did, and of a file
/// and one below its name only one can stand.
fn beside_what_is_brought<C>(changes: &[Change<C>]) -> Option<String> {
    let brought = changes.iter().flat_map(|change| match change {
        Change::Checkout(it) => it.paths.keys().map(|path| (path, &it.at)).collect(),
        _ => Vec::new(),
    });
    let brought: BTreeMap<PathBuf, _> = brought
        .filter_map(|(path, at)| Some((at.0.join(path.on_disk().ok()?), (path, at))))
        .collect();
    changes.iter().find_map(|change| {
        let file = match change {
            Change::File(it) => it.sides.at.path(),
            Change::Part(it) => it.sides.at.file(),
            Change::Ref(_)
            | Change::Checkout(_)
            | Change::Clone(_)
            | Change::Linked(_)
            | Change::Record(_)
            | Change::Bits(_) => {
                return None;
            }
        };
        let above = file.ancestors().find_map(|above| brought.get(above));
        let below = || {
            let (at, brings) = brought.range(file.clone()..).next()?;
            at.strip_prefix(&file).is_ok().then_some(brings)
        };
        let (path, at) = above.or_else(below)?;
        let thing = change.thing();
        Some(format!(
            "{thing} can't be changed in one go with {at}, which brings {path} itself"
        ))
    })
}

/// What else changes in the files of a checkout whose write bits change, but for
/// what it brings itself with the bit they come to. What lies in its store does
/// not.
fn beside_bits<C>(changes: &[Change<C>]) -> Option<String> {
    let bits = changes.iter().filter_map(|change| match change {
        Change::Bits(it) => Some(it),
        _ => None,
    });
    bits.into_iter().find_map(|it| {
        let at = &it.sides.at.0;
        let in_store = |file: &Path| file.strip_prefix(&it.store.0).is_ok();
        let is_in = |file: PathBuf| file.strip_prefix(at).is_ok() && !in_store(&file);
        let meets = |change: &&Change<C>| match change {
            Change::File(it) => is_in(it.sides.at.path()),
            Change::Part(it) => is_in(it.sides.at.file()),
            Change::Checkout(other) => other.at.0 == *at && other.bit != it.sides.to,
            Change::Ref(_)
            | Change::Clone(_)
            | Change::Linked(_)
            | Change::Record(_)
            | Change::Bits(_) => false,
        };
        let other = changes.iter().find(meets)?.thing();
        Some(format!(
            "{other} can't be changed in one go with whether the files of {} are writable",
            it.sides.at
        ))
    })
}

/// Why nothing of a run is taken back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoneBack {
    /// These can't be, and the rest doesn't go without them.
    For(Vec<NotBack>),
    Refused(String),
}

/// The plan that takes the changes of a finished run back, but for what can stay by
/// itself and what is `out_of_reach`.
pub(crate) fn taking_back(
    weave: &Snapshot<'_>,
    changes: &[Reached],
    out_of_reach: &[NotBack],
) -> Result<Result<Plan, NoneBack>, Unread> {
    let asking = weave.asked_anew();
    let not_back = asking.why_not_back(&|draft: &mut Draft| {
        for change in changes {
            draft.takes_back(change.clone());
        }
    });
    let not_back = match not_back {
        Ok(not_back) => not_back,
        Err(why) => return Ok(Err(NoneBack::Refused(why))),
    };
    let (stay, keep): (Vec<_>, Vec<_>) = not_back.into_iter().partition(NotBack::lets_the_rest_go);
    if !keep.is_empty() {
        return Ok(Err(NoneBack::For(keep)));
    }
    let planned = planned(&asking, &|_, mut draft| {
        draft.left.extend(out_of_reach.iter().map(NotBack::left));
        draft.left.extend(stay.iter().map(NotBack::left));
        for change in changes {
            if !stay.iter().any(|it| it.change == *change.change()) {
                draft.takes_back(change.clone());
            }
        }
        Ok(Planned::Plan(draft))
    });
    Ok(match planned? {
        Planned::Plan(plan) => Ok(plan),
        Planned::Refused(why) => Err(NoneBack::Refused(why)),
        Planned::Questions(_) | Planned::Lacks(_) => unreachable!("it asks nobody"),
    })
}

impl<P> Planned<P> {
    pub(crate) fn map<Q>(self, plan: impl FnOnce(P) -> Q) -> Planned<Q> {
        match self {
            Self::Plan(it) => Planned::Plan(plan(it)),
            Self::Questions(questions) => Planned::Questions(questions),
            Self::Lacks(lacks) => Planned::Lacks(lacks),
            Self::Refused(why) => Planned::Refused(why),
        }
    }
}

impl<C: LeadsTo> Plan<C> {
    /// For each commit to be made, the checkout that comes to it or goes past
    /// it.
    pub(crate) fn made_in(&self) -> Vec<Option<&CheckoutAt>> {
        let to_make = self.to_make();
        let mut made_in = vec![None; to_make.len()];
        for change in &self.changes {
            let Change::Checkout(it) = change else {
                continue;
            };
            let mut comes: Vec<Commit> = vec![it.head.to.commit.clone().into()];
            while let Some(commit) = comes.pop() {
                if let Commit::New(new) = commit {
                    made_in[new.n].get_or_insert(&it.at);
                    comes.extend(to_make[new.n].parents.iter().cloned());
                }
            }
        }
        made_in
    }

    pub fn changes(&self) -> &[Change<C>] {
        &self.changes
    }

    pub fn relies_on(&self) -> &[Relied] {
        &self.relies_on
    }

    pub fn left(&self) -> &[Left] {
        &self.left
    }

    /// What the copy has, for [`bring_over`](crate::writer::Writer::bring_over). The
    /// plan after that needs a new snapshot, for this one keeps what it read.
    pub fn to_bring(&self) -> &[ToBring] {
        &self.lacking.to_bring
    }

    /// What is nowhere on this disk, and is among what is [`left`](Self::left).
    /// Once it's fetched into the copy, it can be brought over like the rest, and
    /// planned on a new snapshot.
    pub fn to_fetch(&self) -> &[ToBring] {
        &self.lacking.to_fetch
    }

    /// The texts it can't be written without that a partial clone hasn't got yet, by
    /// store. Once they are fetched, it's planned on a new snapshot.
    pub(crate) fn to_get(&self) -> &ToGet {
        &self.lacking.to_get
    }

    /// What is left where the plan is written as it is, with nothing brought.
    pub(crate) fn left_as_it_is(&self) -> Vec<Left> {
        let follow = self.lacking.to_bring.iter().filter(|it| it.follows);
        let follow = follow.map(|it| Left {
            thing: Thing::Checkout(it.at.clone()),
            why: format!(
                "the submodule stays, for its store hasn't the recorded commit {}, which {} has",
                it.commit.short(),
                it.from
            ),
        });
        self.left.iter().cloned().chain(follow).collect()
    }

    pub fn afterwards(&self) -> &[Afterwards<C>] {
        &self.afterwards
    }

    /// Whether nothing is written for it and nothing comes afterwards.
    pub fn does_nothing(&self) -> bool {
        self.changes.is_empty() && self.afterwards.is_empty()
    }

    /// Whether at most tools run for it, and the command goes on. What none of them
    /// did is told by the run itself, and by nobody after a kill.
    pub fn writes_no_entry(&self) -> bool {
        let mut acts = self.afterwards.iter().map(|it| &it.act.does);
        self.changes.is_empty() && acts.all(|does| matches!(does, Does::Tool(_) | Does::GoesOn))
    }

    /// Whether anything in a store stands otherwise after it, the store's copy of
    /// a remote's branch and what the VCS begins too.
    pub(crate) fn changes_a_store(&self) -> bool {
        self.in_stores().next().is_some()
    }

    /// Whether every store that it changes comes with it, in a clone that it puts.
    pub(crate) fn brings_the_stores_it_changes(&self) -> bool {
        let clones = self.changes.iter().filter_map(|change| match change {
            Change::Clone(it) if it.comes() => Some(it),
            _ => None,
        });
        let clones: Vec<_> = clones.collect();
        self.in_stores()
            .all(|at| clones.iter().any(|clone| clone.has(at)))
    }

    /// For each thing that changes in a store, that store or the checkout of it.
    fn in_stores(&self) -> impl Iterator<Item = &Path> {
        let changes = self.changes.iter().filter_map(|change| match change {
            Change::File(_) => None,
            Change::Part(it) => it.sides.at.store().map(|store| store.0.as_path()),
            Change::Ref(it) => Some(it.at.store().0.as_path()),
            Change::Checkout(it) => Some(it.at.0.as_path()),
            Change::Bits(it) => Some(it.store.0.as_path()),
            Change::Clone(it) => Some(it.place()),
            Change::Record(it) => Some(it.store.0.as_path()),
            Change::Linked(it) => Some(it.store.0.as_path()),
        });
        let acts = self.afterwards.iter().filter_map(|it| match &it.act.does {
            Does::Remote(it) => Some(it.at.store.0.as_path()),
            Does::Start(it) => Some(it.at.0.as_path()),
            Does::Hook(_) | Does::Tool(_) | Does::GoesOn => None,
        });
        changes.chain(acts)
    }

    /// Every commit to be made, those of the plans before it first.
    pub fn to_make(&self) -> &[NewCommit] {
        &self.new_commits().of
    }

    pub(crate) fn new_commits(&self) -> &NewCommits {
        C::listed(&self.to_make)
    }

    /// This and `next`, which was made on top of it, as one plan of `weave`. What
    /// `next` had from this one is no longer asked of anybody. Refused where the
    /// two could only be written one after the other.
    pub fn and(
        mut self,
        weave: &Snapshot<'_>,
        next: Following<C>,
    ) -> Result<Planned<Self>, Unread> {
        let next = next.plan;
        let (mut on_the_way, _) = left_beside(weave, &self.changes, &self.keep_their_submodules)?;
        on_the_way.extend(left_beside(weave, &next.changes, &next.keep_their_submodules)?.0);
        for change in next.changes {
            let kind = std::mem::discriminant::<Change<C>>;
            let same =
                |one: &Change<C>| one.thing() == change.thing() && kind(one) == kind(&change);
            match self.changes.iter().position(same) {
                Some(n) => {
                    let one = self.changes.remove(n);
                    if let Some(both) = one.and(change) {
                        self.changes.insert(n, both);
                    }
                }
                None => self.changes.push(change),
            }
        }
        for relied in next.relies_on {
            if !self.relies_on.contains(&relied) {
                self.relies_on.push(relied);
            }
        }
        self.to_make = next.to_make;
        self.left.extend(next.left);
        self.left.retain(|left| !on_the_way.contains(left));
        self.keep_their_submodules
            .extend(next.keep_their_submodules);
        self.goes_back_where_cut_short |= next.goes_back_where_cut_short;
        let (beside, lacking) = left_beside(weave, &self.changes, &self.keep_their_submodules)?;
        self.left.extend(beside);
        let mut to_get = std::mem::take(&mut self.lacking.to_get);
        for (store, texts) in next.lacking.to_get {
            to_get.entry(store).or_default().extend(texts);
        }
        self.lacking = Lacking { to_get, ..lacking };
        self.afterwards.extend(next.afterwards);
        afterwards::only_owed(&mut self.afterwards, &self.changes);
        if let Err(why) = afterwards::in_order(&mut self.afterwards) {
            return Ok(Planned::Refused(why));
        }
        Ok(match clash(weave, &self.changes)? {
            Some(why) => Planned::Refused(why),
            None => {
                in_order(&mut self.changes);
                Planned::Plan(self)
            }
        })
    }
}

impl<C: LeadsTo> Following<C> {
    pub fn plan(&self) -> &Plan<C> {
        &self.plan
    }

    /// The plan by itself, now that the one before it is written, which its
    /// writing asks about as about everything else.
    pub fn once_written(self, _: &crate::writer::Ended) -> Plan<C> {
        let mut plan = self.plan;
        plan.relies_on.extend(self.by_the_one_before);
        plan
    }
}

impl Plan<Commit> {
    /// The plan with the commits it led to, `made` in the order of
    /// [`to_make`](Self::to_make), and what they bring that wasn't planned.
    pub fn settled(self, weave: &Snapshot<'_>, made: &[CommitId]) -> Result<Planned<Plan>, Unread> {
        if made.len() != self.to_make().len() {
            let of = self.to_make().len();
            let why = format!("{} of {of} new commits are made", made.len());
            return Ok(Planned::Refused(why));
        }
        let asking = weave.asked_anew();
        let is = |side: Option<Commit>| side.map(|commit| commit.once_made(made));
        let mut changes = Vec::new();
        for change in self.changes {
            changes.push(match change {
                Change::Ref(it) => Change::Ref(Between {
                    at: it.at,
                    from: is(it.from),
                    to: is(it.to),
                }),
                Change::File(it) => Change::File(it),
                Change::Checkout(it) => match it.settled(&asking, made)? {
                    Ok(it) => Change::Checkout(it),
                    Err(why) => return Ok(Planned::Refused(why)),
                },
                Change::Part(it) => Change::Part(it),
                Change::Clone(it) => Change::Clone(it),
                Change::Linked(it) => Change::Linked(it),
                Change::Record(it) => Change::Record(it),
                Change::Bits(it) => Change::Bits(it),
            });
        }
        if let Some(why) = beside_what_is_brought(&changes) {
            return Ok(Planned::Refused(why));
        }
        let relies_on = self.relies_on.into_iter();
        let relies_on = relies_on.map(|relied| relied.once_made(made));
        let afterwards = self.afterwards.into_iter();
        Ok(Planned::Plan(Plan {
            to_make: (),
            changes,
            relies_on: relies_on.chain(asking.relied_on().0).collect(),
            left: self.left,
            lacking: self.lacking,
            afterwards: afterwards
                .map(|it| it.map(&|commit: Commit| commit.once_made(made)))
                .collect(),
            keep_their_submodules: self.keep_their_submodules,
            goes_back_where_cut_short: self.goes_back_where_cut_short,
        }))
    }
}

impl Following<Commit> {
    /// As [`Plan::settled`].
    pub fn settled(
        self,
        after: &After<'_>,
        made: &[CommitId],
    ) -> Result<Planned<Following>, Unread> {
        let by_the_one_before = self.by_the_one_before.into_iter();
        let by_the_one_before = by_the_one_before.map(|relied| relied.once_made(made));
        let by_the_one_before = by_the_one_before.collect();
        let plan = self.plan.settled(&after.0, made)?;
        Ok(plan.map(|plan| Following {
            plan,
            by_the_one_before,
        }))
    }
}

impl fmt::Display for New {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "new commit {}", self.n + 1)
    }
}

impl fmt::Display for Commit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::There(id) => f.write_str(id.short()),
            Self::New(new) => new.fmt(f),
        }
    }
}

impl fmt::Display for NewCommit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let subject = self.message.lines().next().unwrap_or_default();
        write!(f, "{subject:?} in {}, on ", self.store)?;
        for (n, parent) in self.parents.iter().enumerate() {
            write!(f, "{}{parent}", if n == 0 { "" } else { " and " })?;
        }
        if self.parents.is_empty() {
            f.write_str("nothing")?;
        }
        write!(f, ", with the tree {}", self.tree.planned.as_str())?;
        for (pin, commit) in &self.tree.pins {
            write!(f, ", {pin} at {commit}")?;
        }
        Ok(())
    }
}

impl fmt::Display for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(shown) = self.hidden();
        match std::str::from_utf8(&shown) {
            Ok(text) if text.len() <= 60 => write!(f, "{text:?}"),
            _ => write!(f, "{} bytes", shown.len()),
        }
    }
}

impl fmt::Display for Content {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(Bytes(text))
            | Self::Digest(ByDigest {
                text: Some(Bytes(text)),
                ..
            }) => write!(f, "{} bytes", text.len()),
            Self::Digest(it) => write!(f, "a text with the digest {:.12}", it.sum),
            Self::Link(to) => write!(f, "a link to {}", to.display()),
        }
    }
}

fn side(of: Option<&impl fmt::Display>) -> String {
    of.map_or_else(|| "nothing".to_owned(), ToString::to_string)
}

fn texts(of: &[Bytes]) -> String {
    let said: Vec<_> = of.iter().map(ToString::to_string).collect();
    match said.is_empty() {
        true => "nothing".to_owned(),
        false => said.join(", "),
    }
}

impl<C: LeadsTo> Change<C> {
    /// Where it comes from and where it leads, as they are printed.
    pub(crate) fn sides(&self) -> (String, String) {
        match self {
            Self::Ref(it) => {
                let tip = |of: &Option<C>| side(of.clone().map(Into::<Commit>::into).as_ref());
                (tip(&it.from), tip(&it.to))
            }
            Self::File(it) => {
                let (from, to) = (it.sides.from.as_ref(), it.sides.to.as_ref());
                let is_lost = from.is_some_and(Content::is_by_digest);
                let lost = if is_lost {
                    ", which no undo brings back,"
                } else {
                    ""
                };
                (side(from) + lost, side(to))
            }
            Self::Checkout(it) => {
                let side = |of: &C, places: Places| {
                    let tip = Into::<Commit>::into(of.clone()).to_string();
                    let otherwise = places.iter().filter_map(|(path, placed)| match placed {
                        Place::Committed(_) | Place::LeftOut(_) => None,
                        Place::Named(is) => {
                            let to_the_byte = match &is.file {
                                Some(OnDisk::Bytes(_)) => " to the byte",
                                _ => "",
                            };
                            let is = match (&is.index, placed.file()) {
                                (Some(index), Some(file)) if index == file => "ready to commit",
                                (Some(_), Some(_)) => "edited",
                                (Some(_), None) => "removed",
                                (None, Some(_)) => "not tracked",
                                (None, None) => "goes with the next commit",
                            };
                            Some(format!(", {path} {is}{to_the_byte}"))
                        }
                        Place::InConflict { .. } => Some(format!(", {path} in conflict")),
                        Place::Submodule(is) => {
                            let at = CommitId::parse(&is.as_ref()?.id).ok()?;
                            Some(format!(", {path} a submodule at {}", at.short()))
                        }
                    });
                    tip + &otherwise.collect::<String>()
                };
                let mut from = side(&it.head.from.commit, it.side(0));
                if let Some(stop) = &it.ends {
                    from += &format!(", in a stopped {}", stop.name());
                }
                let to = side(&it.head.to.commit, it.side(1));
                let on = |of: &OnCommit<C>| match &of.branch {
                    Some(branch) => format!(", on {branch}"),
                    None => ", on no branch".to_owned(),
                };
                if it.switches() {
                    from += &on(&it.head.from);
                }
                let to = to + &on(&it.head.to);
                (from, format!("{to}, with {} paths", it.paths.len()))
            }
            Self::Part(it) => {
                let (from, to) = (texts(&it.sides.from), texts(&it.sides.to));
                let is_lost = |of: &Bytes| of.hidden() != *of || of.has_hidden();
                match &it.sides.at {
                    PartAt::Config(_) if it.sides.from.iter().any(is_lost) => {
                        (from + ", whose password rwv doesn't keep,", to)
                    }
                    _ => (from, to),
                }
            }
            Self::Clone(it) => it.said(),
            Self::Record(it) => it.said(),
            Self::Linked(it) => it.said(),
            Self::Bits(it) => it.said(),
        }
    }
}

impl<C: LeadsTo> fmt::Display for Change<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (from, to) = self.sides();
        write!(f, "{}: from {from} to {to}", self.thing())
    }
}

impl fmt::Display for Left {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.thing, address::hidden(&self.why))
    }
}

impl<C: LeadsTo> fmt::Display for Plan<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (n, commit) in self.to_make().iter().enumerate() {
            let tree = commit.tree.planned.clone();
            writeln!(f, "{}: {commit}", New { n, tree })?;
        }
        for change in &self.changes {
            writeln!(f, "{change}")?;
        }
        for relied in &self.relies_on {
            writeln!(f, "relies on: {relied}")?;
        }
        for left in &self.left {
            writeln!(f, "left: {left}")?;
        }
        for it in self.lacking.to_bring.iter().filter(|it| it.follows) {
            writeln!(f, "{} follows once it has {}", it.at, it.commit.short())?;
        }
        for (store, texts) in &self.lacking.to_get {
            writeln!(f, "{store} is to get {} texts first", texts.len())?;
        }
        for afterwards in &self.afterwards {
            writeln!(f, "afterwards: {afterwards}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::RepoPath;
    use crate::whose::change::RootAt;
    use crate::whose::change::{CheckoutAt, PathAt, Region};
    use crate::writer::on_disk::sample::{git, plan_of, text, Kind, Weave};
    use snapshot::{Answer, Seen};
    use std::cell::Cell;

    fn weave() -> (tempfile::TempDir, Weave) {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        (dir, weave)
    }

    fn made<P: fmt::Debug>(planned: Result<Planned<P>, Unread>) -> P {
        match planned.unwrap() {
            Planned::Plan(plan) => plan,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn every_kind_reversed_twice_is_what_it_was_and_once_leads_the_other_way() {
        let (_dir, weave) = weave();
        for kind in Kind::ALL {
            let changes = weave.plan_of_all(&[*kind]).changes().to_vec();
            let back = reversed(changes.clone());
            // There is no other way for a record that goes.
            assert_eq!(back == changes, *kind == Kind::Record);
            assert_eq!(back[0].thing(), changes.last().unwrap().thing());
            assert_eq!(reversed(back), changes);
        }
    }

    type Deed<'c> = dyn Fn(&Path) + 'c;
    type Calls<'c> = dyn Fn(&Snapshot<'_>, &Weave, &mut Draft<CommitId>) + 'c;

    #[test]
    fn what_speaks_against_calls_is_what_a_plan_of_them_is_refused_with() {
        let new = |weave: &Weave, on| NewCheckout {
            at: CheckoutAt(weave.dir.join("new")),
            on,
            bit: WriteBit::Writable,
            submodules: false,
        };
        let of_b = |weave: &Weave, name: &str| BranchAt {
            store: weave.store("b"),
            branch: crate::vcs::RawRefName::new(name),
        };
        let cases: [(&str, &str, &Deed<'_>, &Calls<'_>); 6] = [
            (
                "seat/member",
                "changes: it was changed",
                &|at| std::fs::write(at.join("changes"), "theirs").unwrap(),
                &|_, weave, draft| {
                    let (on, to) = (weave.members_branch(), weave.commit("a", "after"));
                    draft.brings(weave.member(), on, to, WriteBit::Writable, &[]);
                },
            ),
            (
                "c",
                "a git operation is stopped there",
                &|at| std::fs::write(at.join(".git/MERGE_HEAD"), "0").unwrap(),
                &|_, weave, draft| {
                    let at = CheckoutAt(weave.dir.join("c"));
                    draft.has_files(at, weave.store("c"), WriteBit::ReadOnly);
                },
            ),
            (
                "b",
                "a bisect is stopped in it",
                &|at| drop(git(at, &["bisect", "start"])),
                &|_, weave, draft| {
                    let (at, store) = (CheckoutAt(weave.dir.join("b")), weave.store("b"));
                    let on = On::None(store.clone(), weave.commit("b", "one"));
                    let main = of_b(weave, "main");
                    draft.switches(at.clone(), main, on, WriteBit::ReadOnly);
                    draft.has_files(at, store, WriteBit::ReadOnly);
                },
            ),
            (
                "new",
                "a file stands there",
                &|at| std::fs::write(at, "theirs").unwrap(),
                &|_, weave, draft| {
                    let on = On::None(weave.store("b"), weave.commit("b", "one"));
                    draft.makes_checkout(new(weave, on));
                },
            ),
            (
                "new",
                "is in use in",
                &|at| {
                    let place = at.with_file_name("elsewhere");
                    let place = place.to_str().unwrap();
                    let b = at.with_file_name("b");
                    git(&b, &["worktree", "add", "-q", place, "joins"]);
                },
                &|_, weave, draft| {
                    draft.makes_checkout(new(weave, On::Standing(of_b(weave, "joins"))));
                },
            ),
            (
                "leaves",
                "it's locked",
                &|at| drop(git(at, &["worktree", "lock", at.to_str().unwrap()])),
                &|now, weave, draft| {
                    let at = CheckoutAt(weave.dir.join("leaves"));
                    let goes = now.checkout_that_goes(&at, &weave.store("b"), &BTreeSet::new());
                    draft.takes_checkout_away(goes.unwrap());
                },
            ),
        ];
        for (at, why, deed, calls) in cases {
            let (_dir, weave) = weave();
            let at = CheckoutAt(weave.dir.join(at));
            let against = |now: &Snapshot<'_>| {
                now.why_not(&at, &|draft: &mut Draft<CommitId>| {
                    calls(now, &weave, draft)
                })
            };
            assert_eq!(against(&weave.writer().snapshot()), None, "{why}");
            deed(&at.0);
            let alone = planned::<CommitId>(&weave.writer().snapshot(), &|now, mut draft| {
                calls(now, &weave, &mut draft);
                Ok(Planned::Plan(draft))
            });
            let Planned::Refused(refused) = alone.unwrap() else {
                panic!("{why}: it was planned");
            };
            let beside = made(planned::<CommitId>(
                &weave.writer().snapshot(),
                &|now, mut draft| {
                    let Some(WhyNot::Refused(said)) = against(now) else {
                        panic!("{why}: nothing speaks against it");
                    };
                    assert!(said.contains(why), "{why}: {said}");
                    assert!(
                        [format!("{at}: {said}"), said].contains(&refused),
                        "{refused}"
                    );
                    draft.moves(weave.branch("a", "goes"), None);
                    Ok(Planned::Plan(draft))
                },
            ));
            assert_eq!(beside.changes().len(), 1);
        }
    }

    #[test]
    fn what_a_planner_asks_is_in_its_own_plan_and_in_no_other() {
        let (_dir, weave) = weave();
        let writer = weave.writer();
        let now = writer.snapshot();
        let (goes, moves) = (weave.branch("a", "goes"), weave.branch("a", "moves"));
        let asks = |of: &RefAt| {
            let plan = planned::<CommitId>(&now, &|now, mut draft| {
                now.tip(of)?;
                now.in_use(of)?;
                draft.writes(weave.file("made"), text("x"));
                Ok(Planned::Plan(draft))
            });
            made(plan)
        };
        let about = |plan: &Plan, of: &RefAt| {
            let said = plan.relies_on().iter().map(ToString::to_string);
            said.filter(|said| said.contains(&of.to_string())).count()
        };
        now.tip(&moves).unwrap();
        let (first, second) = (asks(&goes), asks(&moves));
        assert_eq!((about(&first, &goes), about(&first, &moves)), (2, 0));
        assert_eq!((about(&second, &goes), about(&second, &moves)), (0, 2));
        assert_eq!(first.relies_on().len(), 3, "{first}");
    }

    #[test]
    fn one_place_is_given_one_end_whoever_it_is_said_to_be_written_by() {
        let (_dir, weave) = weave();
        let at_root = FileAt::AtRoot(EntryAt {
            root: RootAt(weave.seat()),
            name: ".rwv-workweave".to_owned(),
        });
        let twice = |leads: &dyn Fn(&mut Draft<CommitId>)| {
            planned(&weave.writer().snapshot(), &|_, mut draft| {
                leads(&mut draft);
                Ok(Planned::Plan(draft))
            })
        };
        let goes = weave.branch("a", "goes");
        for plan in [
            twice(&|draft| {
                draft.writes(weave.marker_file(), text("one"));
                draft.writes(at_root.clone(), text("two"));
            }),
            twice(&|draft| {
                draft.moves(goes.clone(), None);
                draft.moves(goes.clone(), Some(weave.commit("a", "one")));
            }),
        ] {
            let Planned::Refused(why) = plan.unwrap() else {
                panic!("it has two ends for one place");
            };
            assert!(why.contains("two ends"), "{why}");
        }
    }

    #[test]
    fn what_cannot_be_read_stops_only_a_plan_that_asks_for_it() {
        let (_dir, weave) = weave();
        std::fs::create_dir(weave.note("folder")).unwrap();
        let writer = weave.writer();
        let now = writer.snapshot();
        let asks = |of: &str| {
            let of = weave.file(of);
            planned::<CommitId>(&now, &move |now, draft| {
                now.content_of(&of)?;
                Ok(Planned::Plan(draft))
            })
        };
        assert!(asks("folder").is_err());
        made(asks("changes"));
        let goes_on = planned::<CommitId>(&now, &|now, draft| {
            assert!(now.content_of(&weave.file("folder")).is_err());
            Ok(Planned::Plan(draft))
        });
        let relies_on = made(goes_on);
        let said = relies_on.to_string();
        assert!(said.contains("folder is a folder"), "{said}");
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_plan_relies_on_that_no_file_here_can_have_a_name() {
        let (_dir, weave) = weave();
        let at = CheckoutAt(weave.dir.join("b"));
        let file = PathAt::new(&at, crate::tree_path::TreePath::of_bytes(*b"n\xff"));
        let own = RegionAt {
            file: file.clone(),
            region: Region::Managed("own".to_owned()),
        };
        let region = PartAt::Region(region::EitherOf::new(own, Vec::new(), Vec::new()));
        let writer = weave.writer();
        let asks = planned::<CommitId>(&writer.snapshot(), &|now, mut draft| {
            assert!(now.content_of(&FileAt::InCheckout(file.clone())).is_err());
            assert!(now.part_of(&region).is_err());
            draft.writes(weave.file("made"), text("made"));
            Ok(Planned::Plan(draft))
        });
        let plan = made(asks);
        let said = plan.relies_on().iter().map(ToString::to_string);
        let of_such = said.filter(|said| said.contains("can't be read: no file here"));
        assert_eq!(of_such.count(), 2, "{plan}");
        writer.write(&plan, &weave.typed("write")).this.unwrap();
    }

    #[test]
    fn what_a_judge_lacks_is_asked_for_and_judged_anew() {
        let (_dir, weave) = weave();
        let (file, rounds) = (weave.file("changes"), Cell::new(0));
        let plan = planned::<CommitId>(&weave.writer().snapshot(), &|now, draft| {
            let judged = now.judged(&|asked| {
                rounds.set(rounds.get() + 1);
                Ok(match asked.text(&file) {
                    Seen::Is(text) => text.map(<[u8]>::to_vec),
                    _ => None,
                })
            });
            assert_eq!(judged.unwrap().as_deref(), Some(&b"old"[..]));
            Ok(Planned::Plan(draft))
        });
        let relies_on = made(plan).to_string();
        assert!(relies_on.contains(&file.to_string()), "{relies_on}");
        assert_eq!(rounds.get(), 2);
    }

    #[test]
    fn a_judge_that_names_a_file_through_a_link_to_its_folder_gets_what_stands_there() {
        let (dir, weave) = weave();
        let link = dir.path().join("link");
        let kind = crate::symlink::LinkTarget::Directory;
        crate::symlink::create(&weave.dir.join("a"), &link, kind).unwrap();
        let file = FileAt::InCheckout(PathAt::new(&CheckoutAt(link), "f"));
        let judged = weave.writer().snapshot().judged(&|asked| {
            let is_file = matches!(asked.place(&file), Seen::Is(Some(Content::Text(_))));
            Ok((is_file, matches!(asked.text(&file), Seen::Is(Some(_)))))
        });
        assert_eq!(judged.unwrap(), (true, true));
    }

    #[test]
    fn a_judge_that_asks_for_something_new_each_time_is_an_error() {
        let (_dir, weave) = weave();
        let rounds = Cell::new(0);
        let judged = weave.writer().snapshot().judged(&|asked| {
            rounds.set(rounds.get() + 1);
            asked.place(&weave.file(&format!("new-{}", rounds.get())));
            Ok(())
        });
        let why = judged.unwrap_err().to_string();
        assert!(why.contains("never has all it asks for"), "{why}");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_has_a_place_and_no_text() {
        let (_dir, weave) = weave();
        let link = weave.file("link");
        let judged = weave.writer().snapshot().judged(&|asked| {
            let place = matches!(asked.place(&link), Seen::Is(Some(Content::Link(_))));
            Ok((place, matches!(asked.text(&link), Seen::Cannot(_))))
        });
        assert_eq!(judged.unwrap(), (true, true));
    }

    #[test]
    fn a_plan_prints_what_it_does_and_two_that_do_the_same_are_equal() {
        let (_dir, weave) = weave();
        let plan = || {
            weave.plan(|draft| {
                draft.moves(weave.branch("a", "moves"), Some(weave.commit("a", "two")));
                draft.writes(weave.file("goes"), None);
                draft.left.push(Left {
                    thing: Thing::Ref(weave.branch("a", "goes")),
                    why: "it was asked for".to_owned(),
                });
                let tool = Tool {
                    program: "a-tool".to_owned(),
                    args: vec!["--now".to_owned()],
                    dir: weave.dir.clone(),
                };
                let goes = Ground::Written(weave.file("goes").thing());
                draft.runs(tool, "by hand", vec![goes]);
            })
        };
        assert_eq!(plan(), plan());
        assert_ne!(plan(), weave.plan_of_all(&[Kind::Ref]));
        let (one, two) = (weave.commit("a", "one"), weave.commit("a", "two"));
        let (moves, goes) = (weave.branch("a", "moves"), weave.file("goes"));
        let expected = format!(
            "{moves}: from {} to {}\n{goes}: from 8 bytes to nothing\n\
             relies on: {moves}: at {}\nrelies on: {goes}: 8 bytes\n\
             left: {}: it was asked for\n\
             afterwards: run `a-tool --now` in {}, only if {goes} is written\n",
            one.short(),
            two.short(),
            one.short(),
            weave.branch("a", "goes"),
            weave.dir.display(),
        );
        assert_eq!(plan().to_string(), expected);
    }

    fn new_commit(weave: &Weave, clone: &str, message: &str, parents: Vec<Commit>) -> NewCommit {
        NewCommit {
            store: weave.store(clone),
            parents,
            message: message.to_owned(),
            tree: PlannedTree {
                planned: TreeId::from_object_name(&format!("of {message}")),
                pins: Vec::new(),
            },
        }
    }

    #[test]
    fn a_plan_that_leads_to_commits_not_made_yet_prints_compares_and_settles() {
        let (_dir, weave) = weave();
        let pin = RegionAt {
            file: PathAt {
                checkout: CheckoutAt(weave.dir.join("b")),
                path: "rwv.lock".into(),
            },
            region: Region::Pin(RepoPath::new("github/x/a").unwrap()),
        };
        let open = |message: &str| {
            plan_of::<Commit>(&weave, |draft| {
                let one = Commit::There(weave.commit("a", "one"));
                let first = draft.commit(new_commit(&weave, "a", message, vec![one]));
                let parents = vec![first.clone()];
                let second = draft.commit(new_commit(&weave, "a", "second", parents));
                let mut of_project = new_commit(&weave, "b", "pins", Vec::new());
                of_project.tree.pins.push((pin.clone(), second.clone()));
                let of_project = draft.commit(of_project);
                draft.moves(weave.branch("a", "moves"), Some(second.clone()));
                draft.moves(weave.branch("a", "made"), Some(second));
                draft.moves(weave.branch("a", "back"), Some(first));
                draft.moves(weave.branch("b", "moves"), Some(of_project));
            })
        };
        assert_eq!(open("first"), open("first"));
        assert_ne!(open("first"), open("another"));
        let said = open("first").to_string();
        for line in [
            format!(
                "new commit 1: \"first\" in {}, on {}, with the tree of first",
                weave.store("a"),
                weave.commit("a", "one").short()
            ),
            format!(
                "new commit 2: \"second\" in {}, on new commit 1, with the tree of second",
                weave.store("a")
            ),
            format!(
                "new commit 3: \"pins\" in {}, on nothing, with the tree of pins, {pin} at new commit 2",
                weave.store("b")
            ),
            format!("{}: from nothing to new commit 2", weave.branch("a", "made")),
        ] {
            assert!(said.contains(&line), "{line}\n{said}");
        }

        let made = ["two", "three"].map(|text| weave.commit("a", text));
        let made = [&made[..], &[weave.commit("b", "two")]].concat();
        let writer = weave.writer();
        let now = writer.snapshot();
        let too_few = open("first").settled(&now, &made[..2]).unwrap();
        assert!(matches!(too_few, Planned::Refused(_)), "{too_few:?}");
        let settled = open("first").settled(&now, &made).unwrap();
        let Planned::Plan(settled) = settled else {
            panic!("{settled:?}");
        };
        let to = |clone: &str, name: &str| {
            let at = weave.branch(clone, name);
            let of_it = |change: &&Change| change.thing() == Thing::Ref(at.clone());
            match settled.changes().iter().find(of_it) {
                Some(Change::Ref(it)) => it.to.clone(),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(to("a", "moves").as_ref(), Some(&made[1]));
        assert_eq!(to("a", "made").as_ref(), Some(&made[1]));
        assert_eq!(to("a", "back").as_ref(), Some(&made[0]));
        assert_eq!(to("b", "moves").as_ref(), Some(&made[2]));
    }

    /// The second takes from the first a commit that isn't made yet.
    fn two(weave: &Weave, now: &Snapshot<'_>) -> (Plan<Commit>, Following<Commit>) {
        let first = made(planned::<Commit>(now, &|_, mut draft| {
            let one = Commit::There(weave.commit("a", "one"));
            let new = draft.commit(new_commit(weave, "a", "first", vec![one]));
            draft.moves(weave.branch("a", "moves"), Some(new));
            Ok(Planned::Plan(draft))
        }));
        let after = now.after(&first);
        let second = planned_after::<Commit>(&after, &|now, mut draft| {
            let new = now.tip(&weave.branch("a", "moves"))?;
            assert!(matches!(new, Some(Commit::New(_))), "{new:?}");
            now.tip(&weave.branch("b", "goes"))?;
            let parents = vec![new.clone().unwrap()];
            let next = draft.commit(new_commit(weave, "a", "second", parents));
            draft.moves(weave.branch("a", "made"), new);
            draft.moves(weave.branch("a", "goes"), Some(next));
            Ok(Planned::Plan(draft))
        });
        (first, made(second))
    }

    #[test]
    fn a_commit_that_is_not_to_be_signed_stays_so_in_a_plan_on_top_and_in_both_as_one() {
        let (_dir, weave) = weave();
        let writer = weave.writer();
        let now = writer.snapshot();
        let words = |commits: &NewCommits| -> Vec<_> {
            let each = commits.each();
            each.map(|(commit, unsigned)| (commit.message.clone(), unsigned))
                .collect()
        };
        let planner = |name: &'static str, unsigned: bool| {
            let (weave, one) = (&weave, Commit::There(weave.commit("a", "one")));
            move |_: &Snapshot<'_>, mut draft: Draft<Commit>| {
                let new = new_commit(weave, "a", name, vec![one.clone()]);
                let new = match unsigned {
                    true => draft.commit_unsigned(new),
                    false => draft.commit(new),
                };
                draft.moves(weave.branch("a", name), Some(new));
                Ok(Planned::Plan(draft))
            }
        };
        for unsigned in [true, false] {
            let first = made(planned::<Commit>(&now, &planner("moves", unsigned)));
            let after = now.after(&first);
            let second = made(planned_after::<Commit>(&after, &planner("goes", !unsigned)));
            let are = [("moves", unsigned), ("goes", !unsigned)];
            let are = are.map(|(name, unsigned)| (name.to_owned(), unsigned));
            assert_eq!(words(first.new_commits()), are[..1]);
            assert_eq!(words(second.plan().new_commits()), are);
            let other = made(planned::<Commit>(&now, &planner("moves", !unsigned)));
            assert_eq!(first.to_make(), other.to_make());
            assert_ne!(first.new_commits(), other.new_commits(), "it is made anew");
            let both = made(first.and(&writer.snapshot(), second));
            assert_eq!(words(both.new_commits()), are);
        }
    }

    #[test]
    fn a_plan_on_top_of_another_leads_to_the_others_new_commit() {
        let (_dir, weave) = weave();
        let writer = weave.writer();
        let now = writer.snapshot();
        let (first, second) = two(&weave, &now);
        assert_eq!(second.plan().to_make().len(), 2);
        let are = ["two", "three"].map(|text| weave.commit("a", text));
        let led_to = |plan: &Plan, name: &str| {
            let at = Thing::Ref(weave.branch("a", name));
            match plan.changes().iter().find(|change| change.thing() == at) {
                Some(Change::Ref(it)) => it.to.clone().unwrap(),
                other => panic!("{other:?}"),
            }
        };
        let first_alone = made(first.clone().settled(&now, &are[..1]));
        let second_alone = made(second.clone().settled(&now.after(&first), &are));
        assert_eq!(led_to(&first_alone, "moves"), are[0]);
        assert_eq!(led_to(second_alone.plan(), "made"), are[0]);
        assert_eq!(led_to(second_alone.plan(), "goes"), are[1]);

        let both = first.and(&writer.snapshot(), second).unwrap();
        let Planned::Plan(both) = both else {
            panic!("{both:?}");
        };
        let both = made(both.settled(&now, &are));
        assert_eq!(led_to(&both, "moves"), are[0]);
        assert_eq!(led_to(&both, "made"), are[0]);
        let went = writer.write(&both, &weave.typed("both")).this;
        assert!(went.unwrap().is_some());
    }

    #[test]
    fn what_is_so_only_by_the_plan_before_is_asked_once_that_one_is_written() {
        let (_dir, weave) = weave();
        let writer = weave.writer();
        let are = ["two", "three"].map(|text| weave.commit("a", text));
        let now = writer.snapshot();
        let (first, second) = two(&weave, &now);
        let second = made(second.settled(&now.after(&first), &are));
        let by_the_first = Relied::Tip(
            weave.branch("a", "moves"),
            Answer::of(Some(Commit::There(are[0].clone()))),
        );
        let theirs = weave.branch("b", "goes").to_string();
        let asks = |plan: &Plan| {
            let relies_on = plan.relies_on();
            let foreign = relies_on.iter().any(|it| it.to_string().contains(&theirs));
            (foreign, relies_on.contains(&by_the_first))
        };
        assert_eq!(asks(second.plan()), (true, false));

        let first = made(first.settled(&now, &are[..1]));
        let ended = writer.write(&first, &weave.typed("first")).this;
        let second = second.once_written(&ended.unwrap().unwrap());
        assert_eq!(asks(&second), (true, true));

        let moved_on = ["update-ref", "refs/heads/moves", "refs/x/three"];
        crate::writer::on_disk::sample::git(&weave.dir.join("a"), &moved_on);
        let went = writer.write(&second, &weave.typed("second")).this;
        let why = went.unwrap_err().to_string();
        assert!(why.contains("branch moves"), "{why}");
    }

    #[test]
    fn two_plans_as_one_change_each_thing_once_and_what_comes_back_not_at_all() {
        let (_dir, weave) = weave();
        let writer = weave.writer();
        let now = writer.snapshot();
        let leads = |to: [&'static str; 2]| {
            let weave = &weave;
            move |_: &Snapshot<'_>, mut draft: Draft<CommitId>| {
                draft.writes(weave.file("changes"), text(to[0]));
                draft.writes(weave.file("made"), text(to[1]));
                Ok(Planned::Plan(draft))
            }
        };
        let first = made(planned(&now, &leads(["new", "a"])));
        let second = made(planned_after(&now.after(&first), &leads(["old", "b"])));
        let both = made(first.and(&now, second));
        let expected = Change::File(OfFile {
            sides: Between {
                at: weave.file("made"),
                from: None,
                to: text("b"),
            },
            mode: None,
            makes: Vec::new(),
            folders: None,
        });
        assert_eq!(both.changes(), [expected]);
        assert_eq!(both.relies_on().len(), 2, "{both}");
    }

    /// Each pair can be written one after the other, and not at once.
    #[test]
    fn two_plans_that_can_only_be_written_in_turn_are_refused_as_one() {
        let (_dir, weave) = weave();
        let writer = weave.writer();
        let now = writer.snapshot();
        let one = || Some(weave.commit("a", "one"));
        let leads = |name: &str, to: Option<CommitId>| {
            let at = weave.branch("a", name);
            move |_: &Snapshot<'_>, mut draft: Draft<CommitId>| {
                draft.moves(at.clone(), to.clone());
                Ok(Planned::Plan(draft))
            }
        };
        let joined = |first: (&str, Option<CommitId>), second: (&str, Option<CommitId>)| {
            let first = made(planned(&now, &leads(first.0, first.1)));
            let second = planned_after(&now.after(&first), &leads(second.0, second.1));
            first.and(&now, made(second)).unwrap()
        };
        for (goes, comes) in [("goes", "goes/on"), ("goes", "GOES")] {
            let Planned::Refused(why) = joined((goes, None), (comes, one())) else {
                panic!("{goes} makes room for {comes}");
            };
            let named = [goes, comes].map(|name| weave.branch("a", name).to_string());
            assert!(named.iter().all(|name| why.contains(name)), "{why}");
        }
        let apart = joined(("goes", None), ("other/on", one()));
        assert!(matches!(apart, Planned::Plan(_)), "{apart:?}");
        let made_and_gone = joined(("other", one()), ("other", None));
        assert!(matches!(made_and_gone, Planned::Plan(plan) if plan.changes().is_empty()));
    }
}
