//! A checkout linked to a store, made or taken away: its folder and the store's
//! record of it, which come and go together.

use super::back::{Judged, WhyNotBack};
use super::clones::{missing_above, Goes};
use super::snapshot::{checkout_named, folder_named, place_of, Snapshot};
use super::{Between, Change, Commit, HeadAt, Left};
use crate::git::store_path_in;
use crate::vcs::{
    AllInIt, AtCheckout, CheckoutSeen, CommitId, OnCommit, ToKeep, Untouched, VcsError, Which,
    WriteBit,
};
use crate::whose::change::{BranchAt, CheckoutAt, RefAt, StoreAt, Thing};
use crate::whose::facts::{Folder, PathTexts, Stands, Unread};
use std::collections::BTreeSet;
use std::path::PathBuf;

/// What a checkout comes to be on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum On {
    /// A branch that the same plan makes there.
    New(BranchAt, CommitId),
    /// A branch that is there, where it stands.
    Standing(BranchAt),
    /// A branch that is there, which the same plan has go forward to the commit.
    Forward(BranchAt, CommitId),
    /// No branch.
    None(StoreAt, CommitId),
}

impl On {
    pub(super) fn store(&self) -> &StoreAt {
        match self {
            Self::New(at, _) | Self::Standing(at) | Self::Forward(at, _) => &at.store,
            Self::None(store, _) => store,
        }
    }

    fn branch(&self) -> Option<&BranchAt> {
        match self {
            Self::New(at, _) | Self::Standing(at) | Self::Forward(at, _) => Some(at),
            Self::None(..) => None,
        }
    }

    pub(crate) fn head(&self) -> HeadAt {
        match self.branch() {
            Some(branch) => HeadAt::Branch(branch.clone()),
            None => HeadAt::Lone(self.store().clone()),
        }
    }

    /// The commit that the checkout at `at` is on then, or why it can't be. Until
    /// its clone comes, its store `waits_in` that.
    pub(super) fn commit(
        &self,
        weave: &Snapshot<'_>,
        at: &CheckoutAt,
        waits_in: Option<&StoreAt>,
    ) -> Result<Result<CommitId, String>, Unread> {
        let in_store = |branch: &BranchAt| {
            RefAt::Branch(BranchAt {
                store: waits_in.unwrap_or(&branch.store).clone(),
                branch: branch.branch.clone(),
            })
        };
        Ok(Ok(match self {
            Self::None(_, commit) => commit.clone(),
            Self::New(branch, commit) => match weave.tip(&in_store(branch))? {
                None => commit.clone(),
                // What an earlier run got ready in a clone that is nobody's yet.
                Some(Commit::There(tip)) if waits_in.is_some() && tip == *commit => tip,
                Some(tip) => return Ok(Err(format!("{branch} is there already, at {tip}"))),
            },
            Self::Standing(branch) | Self::Forward(branch, _) => {
                let on = in_store(branch);
                let Some(Commit::There(tip)) = weave.tip(&on)? else {
                    return Ok(Err(format!("{branch} isn't there")));
                };
                let in_use = weave.in_use(&on)?;
                if let Some(other) = in_use.iter().find(|other| checkout_named(other) != *at) {
                    return Ok(Err(format!("{branch} is in use in {other}")));
                }
                let Self::Forward(_, commit) = self else {
                    return Ok(Ok(tip));
                };
                match weave.is_built_on(on.store(), commit, &tip) {
                    Ok(true) => commit.clone(),
                    Ok(false) => {
                        return Ok(Err(format!(
                            "{branch} is at {}, which {} isn't built on",
                            tip.short(),
                            commit.short()
                        )))
                    }
                    Err(why) => return Ok(Err(why)),
                }
            }
        }))
    }
}

/// A checkout to be made where nothing stands. Its store may be of a clone that
/// comes in the same plan, and is named as it is then.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCheckout {
    pub at: CheckoutAt,
    pub on: On,
    pub bit: WriteBit,
    /// Whether its submodules are filled once the plan is written, from what the
    /// clone has of them.
    pub submodules: bool,
}

/// A checkout as it stood when [`Snapshot::checkout_that_goes`] was asked, so
/// that whatever is judged of it after that is judged of no older one.
#[derive(Debug, Clone)]
pub struct Going {
    at: CheckoutAt,
    store: StoreAt,
    outputs: BTreeSet<String>,
}

impl Going {
    pub(super) fn place(&self) -> PathBuf {
        self.at.0.clone()
    }

    pub(super) fn at_and_store(&self) -> (&CheckoutAt, &StoreAt) {
        (&self.at, &self.store)
    }
}

#[derive(Debug, Clone)]
pub(super) enum Linking {
    Makes(NewCheckout),
    Takes(Going),
}

impl Linking {
    pub(super) fn at(&self) -> PathBuf {
        let (Self::Makes(NewCheckout { at, .. }) | Self::Takes(Going { at, .. })) = self;
        checkout_named(at).0
    }
}

/// One side is what it's on, the other that there is none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfLinked {
    pub(crate) sides: Between<CheckoutAt, Option<OnCommit>>,
    /// Where its store is once all is written.
    pub(crate) store: StoreAt,
    /// Where that is until its clone comes.
    pub(crate) waits_in: Option<StoreAt>,
    pub(crate) bit: WriteBit,
    pub(crate) submodules: bool,
    /// The folders above it that aren't there, the outermost first. Of one that is
    /// taken away, those that go along with it.
    pub(crate) makes: Vec<PathBuf>,
    /// How many of the folders above it, from the nearest on, came with it. Only the
    /// writer can tell.
    pub(crate) folders: Option<usize>,
    /// Which one it is, `None` until one that is made is laid.
    pub(crate) which: Option<Which>,
    /// All that is in one that goes.
    pub(crate) holds: Option<AllInIt>,
    /// What the store calls the one that stood there before and has no folder.
    pub(crate) gone: Option<String>,
    /// What only the record of that leads to. Only the writer can tell.
    pub(crate) kept: Option<ToKeep>,
}

impl OfLinked {
    pub(super) fn reversed(self) -> Self {
        Self {
            sides: self.sides.reversed(),
            ..self
        }
    }

    pub(crate) fn is_taken_away(&self) -> bool {
        self.sides.to.is_none()
    }

    /// What it's on where it stands.
    pub(crate) fn on(&self) -> &OnCommit {
        let either = self.sides.to.as_ref().or(self.sides.from.as_ref());
        either.expect("it stands on one side")
    }

    pub(crate) fn branch(&self) -> Option<BranchAt> {
        let branch = self.on().branch.clone()?;
        let store = self.store.clone();
        Some(BranchAt { store, branch })
    }

    /// How many of the folders above it go once it does, if nothing else is in them.
    pub(crate) fn clears(&self) -> usize {
        self.folders.unwrap_or(match self.is_taken_away() {
            true => self.makes.len(),
            false => 0,
        })
    }

    pub(crate) fn thing(&self) -> Thing {
        Thing::Checkout(self.sides.at.clone())
    }

    pub(crate) fn said(&self) -> (String, String) {
        let side = |side: &Option<OnCommit>| match side {
            None => "nothing".to_owned(),
            Some(OnCommit { branch, commit }) => {
                let on = branch
                    .as_ref()
                    .map_or("no branch", |branch| branch.as_str());
                format!("a checkout at {}, on {on}", commit.short())
            }
        };
        (side(&self.sides.from), side(&self.sides.to))
    }
}

pub(super) type Made = Result<(OfLinked, Vec<Left>), String>;

/// `clones` are those that the same plan has go anywhere.
pub(super) fn made(
    weave: &Snapshot<'_>,
    linking: &Linking,
    clones: &[Goes],
) -> Result<Made, Unread> {
    let new = match linking {
        Linking::Makes(new) => new,
        Linking::Takes(goes) => {
            let seen = match weave.checkout_at(&goes.at, &goes.store, &goes.outputs)? {
                AtCheckout::Linked(seen) => seen,
                AtCheckout::Nothing(_) => return Ok(Err(format!("no checkout is at {}", goes.at))),
                AtCheckout::Stays(why) => return Ok(Err(format!("{}: {why}", goes.at))),
            };
            return Ok(Ok((taken(&goes.at, &goes.store, seen), Vec::new())));
        }
    };
    let (at, store) = (
        checkout_named(&new.at),
        StoreAt(folder_named(&new.on.store().0)),
    );
    if let On::Forward(branch, _) = &new.on {
        return Ok(Err(format!(
            "{at} can't be made in one go with {branch} going forward"
        )));
    }
    let is_its = |goes: &&Goes| {
        let to = goes.to.as_deref().map(place_of);
        to.is_some_and(|to| store_path_in(&to) == store.0)
    };
    let waits_in = match clones.iter().find(is_its) {
        Some(goes) if !goes.is_new => {
            return Ok(Err(format!(
                "{at} can't be made in one go with the move of its clone"
            )));
        }
        goes => goes.map(|goes| StoreAt(store_path_in(&place_of(&goes.stands)))),
    };
    let commit = match new.on.commit(weave, &at, waits_in.as_ref())? {
        Ok(commit) => commit,
        Err(why) => return Ok(Err(why)),
    };
    // One that comes in the same plan was cloned for it, with all it has.
    if waits_in.is_none() {
        if let Some(why) = weave.lacks_to_make(&store, &commit)? {
            return Ok(Err(format!("{at}: {why}")));
        }
    }
    let gone = match weave.checkout_at(&at, &store, &BTreeSet::new())? {
        AtCheckout::Nothing(gone) => gone,
        AtCheckout::Linked(_) => return Ok(Err(format!("a checkout is at {at} already"))),
        AtCheckout::Stays(why) => return Ok(Err(format!("{at}: {why}"))),
    };
    if let Some(why) = gone.as_ref().and_then(|gone| gone.has_more.as_ref()) {
        return Ok(Err(format!("its folder is gone, and of {at}: {why}")));
    }
    let left = gone.iter();
    let left = left.filter_map(|gone| super::records::said_of(&at, gone));
    let left = left.collect();
    let to = OnCommit {
        branch: new.on.branch().map(|at| at.branch.clone()),
        commit,
    };
    let makes = missing_above(&at.0);
    let change = OfLinked {
        sides: Between {
            at,
            from: None,
            to: Some(to),
        },
        store,
        waits_in,
        bit: new.bit,
        submodules: new.submodules,
        makes,
        folders: None,
        which: None,
        holds: None,
        gone: gone.map(|gone| gone.id),
        kept: None,
    };
    Ok(Ok((change, left)))
}

fn taken(at: &CheckoutAt, store: &StoreAt, seen: CheckoutSeen) -> OfLinked {
    OfLinked {
        sides: Between {
            at: at.clone(),
            from: Some(seen.on),
            to: None,
        },
        store: store.clone(),
        waits_in: None,
        bit: seen.bit,
        submodules: seen.submodules,
        makes: Vec::new(),
        folders: None,
        which: Some(seen.which),
        holds: Some(seen.holds),
        gone: None,
        kept: None,
    }
}

/// What takes `was` back, by how all of it stands now. `moves` are where the refs go
/// that are taken back with it.
pub(super) fn back<C>(
    weave: &Snapshot<'_>,
    was: &OfLinked,
    moves: &[Between<RefAt, Option<CommitId>>],
) -> Judged<C> {
    let at = &was.sides.at;
    if was.is_taken_away() {
        let on = was.on();
        let comes = |branch: &BranchAt| {
            let mut of = moves.iter();
            of.any(|it| it.from.is_none() && it.at == RefAt::Branch(branch.clone()))
        };
        let on = match was.branch() {
            Some(branch) if comes(&branch) => On::New(branch, on.commit.clone()),
            Some(branch) if weave.tip(&RefAt::Branch(branch.clone()))?.is_some() => {
                On::Standing(branch)
            }
            _ => On::None(was.store.clone(), on.commit.clone()),
        };
        let new = NewCheckout {
            at: at.clone(),
            on,
            bit: was.bit,
            submodules: was.submodules,
        };
        let made = made(weave, &Linking::Makes(new), &[])?;
        let (comes, named) = made.map_err(WhyNotBack::Stays)?;
        return Ok(Some((Change::Linked(comes), named)));
    }
    let seen = match weave.checkout_at(at, &was.store, &BTreeSet::new())? {
        AtCheckout::Linked(seen) => seen,
        AtCheckout::Nothing(None) => return Ok(None),
        AtCheckout::Nothing(Some(_)) => return Err(WhyNotBack::Gone),
        AtCheckout::Stays(why) => return Err(WhyNotBack::Stays(why)),
    };
    if was.which.as_ref().is_some_and(|which| *which != seen.which) {
        return Err(WhyNotBack::Another);
    }
    match weave.own_in(at, was.on()) {
        Ok(None) => {
            let goes = OfLinked {
                makes: was.makes.clone(),
                folders: was.folders,
                ..taken(at, &was.store, seen)
            };
            Ok(Some((Change::Linked(goes), Vec::new())))
        }
        Ok(Some(why)) => Err(WhyNotBack::Stays(why)),
        Err(why) => Err(WhyNotBack::Unread(format!(
            "what is in it can't be read: {why}"
        ))),
    }
}

/// What somebody has in the checkout whose folder is `at`, which was made on
/// `was`. Its files were written from `files_at`, where that's another commit.
pub(crate) fn own_in(
    untouched: &dyn Untouched,
    at: &CheckoutAt,
    was: &OnCommit,
    files_at: Option<&CommitId>,
) -> Result<Option<String>, VcsError> {
    let (on, head) = untouched.head_in(&at.0)?;
    if on != was.branch || head.as_ref() != Some(&was.commit) {
        let on = on.map_or_else(|| "no branch".to_owned(), |on| on.to_string());
        let head = head.map_or_else(|| "nothing".to_owned(), |head| head.short().to_owned());
        return Ok(Some(format!(
            "somebody went on in it, and it's at {head} now, on {on}"
        )));
    }
    let (state, _) = untouched.checkout_state(at, None)?;
    if state.stopped.is_some() {
        return Ok(Some("an operation of git's is stopped in it".to_owned()));
    }
    let differs = |at: &CheckoutAt, files_at| {
        let mut all = untouched.every_difference(at, files_at)?.into_iter();
        let of_somebody = all.find(|(_, texts)| *texts != PathTexts::Sparse);
        Ok::<_, VcsError>(of_somebody.map(|(path, _)| path))
    };
    if let Some(path) = differs(at, files_at)? {
        return Ok(Some(format!(
            "somebody has {path} in it as no commit has it"
        )));
    }
    let inside = untouched.repositories_inside(&Folder(at.0.clone()), false)?;
    for (at, inside) in inside.0 {
        let is_worked_in = matches!(inside.work, crate::whose::facts::WorkInside::Possible);
        let is_its_own = !inside.submodule
            || !matches!(
                untouched.checkout_state(&at, None)?.0.stands,
                Stands::Linked { .. } | Stands::HomeOf { .. }
            );
        if is_its_own || is_worked_in || differs(&at, None)?.is_some() {
            return Ok(Some(format!("somebody works in {at}")));
        }
    }
    Ok(None)
}

impl Snapshot<'_> {
    /// The checkout at `at` of `store` as it is now, to be asked before anything
    /// in it is judged. [`Draft::takes_checkout_away`](super::Draft) wants it. What
    /// the VCS ignores in it under one of the names in `outputs` may change as it goes.
    pub fn checkout_that_goes(
        &self,
        at: &CheckoutAt,
        store: &StoreAt,
        outputs: &BTreeSet<String>,
    ) -> Result<Going, Unread> {
        let (at, store) = (checkout_named(at), StoreAt(folder_named(&store.0)));
        self.checkout_at(&at, &store, outputs)?;
        Ok(Going {
            at,
            store,
            outputs: outputs.clone(),
        })
    }

    fn own_in(&self, at: &CheckoutAt, was: &OnCommit) -> Result<Option<String>, String> {
        own_in(self.untouched(), at, was, None).map_err(|e| format!("{e:#}"))
    }
}
