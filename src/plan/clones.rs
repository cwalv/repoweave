//! A clone made, moved or taken away: one folder with a store in it that goes
//! from where it stands to where nothing does. A linked checkout moves the same
//! way, and its store stays where it is. A folder or a file at a root that is no
//! repository is taken away so too.

use super::back::{Judged, WhyNotBack};
use super::linked::Going;
use super::snapshot::{folder_named, is_in, meet, place_of, LookedAt, Snapshot};
use super::{not_led_there, Between, Change};
use crate::vcs::{AllInIt, AtPlace, CommitId, HeldBy, Linked, Look, StoreSeen};
use crate::whose::change::{CheckoutAt, EntryAt, RootAt, StoreAt, Thing};
use crate::whose::facts::Unread;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

/// What it is that goes as one folder.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Is {
    Clone,
    /// A checkout of a store that stays where it is.
    CheckoutOf(StoreAt),
    /// A folder or a single file that stands at a root and is no repository.
    AtRoot(HeldBy),
}

impl Is {
    /// The store that stays.
    pub(crate) fn store(&self) -> Option<&StoreAt> {
        match self {
            Self::CheckoutOf(store) => Some(store),
            Self::Clone | Self::AtRoot(_) => None,
        }
    }

    fn named(&self) -> Self {
        match self {
            Self::CheckoutOf(store) => Self::CheckoutOf(StoreAt(folder_named(&store.0))),
            it => it.clone(),
        }
    }

    pub(crate) fn word(&self) -> &'static str {
        match self {
            Self::Clone => "the clone",
            Self::CheckoutOf(_) => "the checkout",
            Self::AtRoot(_) => "what stands at",
        }
    }
}

/// Where a planner has one go.
#[derive(Debug, Clone)]
pub(super) struct Goes {
    pub(super) stands: PathBuf,
    pub(super) is: Is,
    /// It was brought to where it stands and is no clone of the weave's yet.
    pub(super) is_new: bool,
    /// Git made it by a clone, so its `post-checkout` is owed once it stands there.
    pub(super) owes_its_hook: bool,
    /// The names of what tools write in it.
    pub(super) outputs: BTreeSet<String>,
    pub(super) to: Option<PathBuf>,
}

impl Goes {
    fn looked_at(&self, look: Look, beside: &BTreeSet<PathBuf>) -> LookedAt {
        let at = place_of(&self.stands);
        LookedAt::new(at, self.is.named(), look, &self.outputs, beside)
    }
}

/// A clone, or what stands at a root, as it stood when it was asked for, so that
/// whatever is judged of it after that is judged of no older one.
#[derive(Debug, Clone)]
pub struct GoingWhole(pub(super) Goes);

impl Snapshot<'_> {
    /// The clone at `at` as it is now, to be asked before anything in it is judged.
    /// [`Draft::takes_whole_away`](super::Draft) wants it. What the VCS ignores in it
    /// under one of the names in `outputs` may change as it goes. `beside` are the
    /// checkouts linked to it that the same plan takes away.
    pub fn clone_that_goes(
        &self,
        at: &CheckoutAt,
        outputs: &BTreeSet<String>,
        beside: &[&Going],
    ) -> Result<GoingWhole, Unread> {
        let beside = beside.iter().map(|goes| goes.place()).collect();
        self.goes_whole(at.0.clone(), Is::Clone, outputs, &beside)
    }

    /// The folder or the single file `at`, which is no repository, in the same way. No
    /// file is read. A link goes as a file with [`Draft::writes`](super::Draft).
    pub fn entry_that_goes(&self, at: &EntryAt, held_by: HeldBy) -> Result<GoingWhole, Unread> {
        let none = (&BTreeSet::new(), &BTreeSet::new());
        self.goes_whole(
            at.root.0.join(&at.name),
            Is::AtRoot(held_by),
            none.0,
            none.1,
        )
    }

    fn goes_whole(
        &self,
        stands: PathBuf,
        is: Is,
        outputs: &BTreeSet<String>,
        beside: &BTreeSet<PathBuf>,
    ) -> Result<GoingWhole, Unread> {
        let goes = Goes {
            stands,
            is,
            is_new: false,
            owes_its_hook: false,
            outputs: outputs.clone(),
            to: None,
        };
        self.clone_at(&goes.looked_at(Look::TakesAway, beside))?;
        Ok(GoingWhole(goes))
    }
}

/// The same clone on both sides, each the folder it stands in. On a side that
/// is `None` it's no clone of the weave's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfClone {
    /// Which one it is, `None` where the folders alone say so.
    pub(crate) sides: Between<Option<StoreSeen>, Option<CheckoutAt>>,
    pub(crate) is: Is,
    /// Where one that is made was brought, and goes back to.
    pub(crate) waits: Option<PathBuf>,
    pub(crate) holds: Option<AllInIt>,
    pub(crate) linked: Vec<Linked>,
    /// The folders above its new place that aren't there, the outermost first. Of one
    /// that is taken away, those that go along with it.
    pub(crate) makes: Vec<PathBuf>,
    /// How many of the folders above its new place, from the nearest on, came with
    /// it. Only the writer can tell.
    pub(crate) folders: Option<usize>,
    /// How many folders above the place it leaves came with it when it was moved
    /// there.
    pub(crate) leaves: usize,
}

impl OfClone {
    pub(super) fn reversed(self) -> Self {
        Self {
            sides: self.sides.reversed(),
            ..self
        }
    }

    pub(crate) fn is_taken_away(&self) -> bool {
        self.sides.to.is_none()
    }

    /// Whether the weave has it only from this change on.
    pub(crate) fn comes(&self) -> bool {
        self.sides.from.is_none()
    }

    /// How many of the folders above the place it leaves go once it does, if nothing
    /// else is in them.
    pub(crate) fn clears(&self) -> usize {
        match self.is_taken_away() {
            true => self.makes.len(),
            false => self.leaves,
        }
    }

    /// Where a person finds it, before or after.
    pub(super) fn place(&self) -> &Path {
        let either = self.sides.to.as_ref().or(self.sides.from.as_ref());
        either.map_or(Path::new(""), |at| &at.0)
    }

    pub(crate) fn thing(&self) -> Thing {
        let place = self.place();
        match &self.is {
            Is::Clone => Thing::Store(StoreAt(crate::git::store_path_in(place))),
            Is::CheckoutOf(_) => Thing::Checkout(CheckoutAt(place.to_path_buf())),
            Is::AtRoot(_) => Thing::Entry(EntryAt {
                root: RootAt(place.parent().unwrap_or(Path::new("")).to_path_buf()),
                name: place
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into(),
            }),
        }
    }

    /// Every folder that it leaves or comes to.
    pub(crate) fn places(&self) -> impl Iterator<Item = &Path> {
        let sides = [&self.sides.from, &self.sides.to].into_iter().flatten();
        let waits = self.waits.as_deref();
        sides.map(|at| at.0.as_path()).chain(waits)
    }

    /// The stores a command would look for it by, but for one that stays.
    pub(crate) fn stores(&self) -> impl Iterator<Item = PathBuf> + '_ {
        let places = self.places().filter(|_| self.is == Is::Clone);
        places.map(crate::git::store_path_in)
    }

    pub(crate) fn said(&self) -> (String, String) {
        let at = |side: &Option<CheckoutAt>| side.as_ref().map(ToString::to_string);
        let waits = self.waits.as_ref().filter(|_| self.sides.from.is_none());
        let waits = waits.map(|at| format!("nothing, brought to {}", at.display()));
        let from = at(&self.sides.from).or(waits);
        let nothing = || "nothing".to_owned();
        (
            from.unwrap_or_else(nothing),
            at(&self.sides.to).unwrap_or_else(nothing),
        )
    }

    /// Whether `at` is one of its folders, in one or around one.
    pub(super) fn meets(&self, at: &Path) -> bool {
        self.places().any(|place| meet(at, place))
    }

    /// Whether what stands at `at` goes along with it.
    pub(super) fn has(&self, at: &Path) -> bool {
        self.places().any(|place| is_in(at, place))
    }
}

pub(super) fn missing_above(to: &Path) -> Vec<PathBuf> {
    let above = to.ancestors().skip(1);
    let missing = above.take_while(|at| at.symlink_metadata().is_err());
    let mut missing: Vec<_> = missing.map(Path::to_path_buf).collect();
    missing.reverse();
    missing
}

/// What a plan says of a clone that changes, beside the change.
pub(super) struct Beside {
    /// The checkouts linked to it that can't be led to its new place.
    pub(super) missing: Vec<CheckoutAt>,
    /// The commit that one that comes has checked out.
    pub(super) on: Option<CommitId>,
}

/// A change of a clone, or why there is none.
pub(super) type Made = Result<(OfClone, Beside), String>;

/// `beside` are the checkouts that come or go in the same plan.
pub(super) fn made(
    weave: &Snapshot<'_>,
    goes: &Goes,
    beside: &BTreeSet<PathBuf>,
) -> Result<Made, Unread> {
    let stands = place_of(&goes.stands);
    let is = goes.is.named();
    let to = goes.to.as_deref().map(place_of);
    let look = match (&to, goes.is_new) {
        (None, _) => Look::TakesAway,
        (Some(_), true) => Look::Puts,
        (Some(_), false) => Look::Moves,
    };
    let seen = match weave.clone_at(&goes.looked_at(look, beside))? {
        AtPlace::Clone(seen) => *seen,
        AtPlace::Nothing => {
            let nothing = match is {
                Is::Clone => "no clone",
                Is::CheckoutOf(_) => "no checkout",
                Is::AtRoot(_) => "nothing",
            };
            return Ok(Err(format!("{nothing} stands at {}", stands.display())));
        }
        AtPlace::Stays(why) => return Ok(Err(format!("{}: {why}", stands.display()))),
    };
    let mut makes = Vec::new();
    if let Some(to) = &to {
        let at = LookedAt::new(to.clone(), Is::Clone, Look::Moves, &BTreeSet::new(), beside);
        if !matches!(weave.clone_at(&at)?, AtPlace::Nothing) {
            return Ok(Err(format!("something stands at {}", to.display())));
        }
        if is_in(to, &stands) {
            let (stands, to) = (stands.display(), to.display());
            return Ok(Err(format!("{to} lies in {stands} itself")));
        }
        makes = missing_above(to);
    }
    let beside = to.as_ref().unwrap_or(&stands).ancestors();
    let beside = beside.skip(1).find(|at| at.exists());
    let disk = |at: &Path| crate::liveness::identity_at(at).map(|it| it.map(|(disk, _)| disk));
    let one_disk = beside.map_or(Ok(false), |beside| Ok(disk(beside)? == disk(&stands)?));
    match one_disk.map_err(|e: std::io::Error| format!("{e:#}")) {
        Ok(true) => {}
        Ok(false) => {
            let stands = stands.display();
            return Ok(Err(format!(
                "{stands} would go to another disk, which no single move does"
            )));
        }
        Err(why) => return Ok(Err(format!("{}: {why}", stands.display()))),
    }
    let missing = match look {
        Look::TakesAway => Vec::new(),
        Look::Puts | Look::Moves => seen.missing.into_iter().map(CheckoutAt).collect(),
    };
    let (from, waits) = match goes.is_new {
        true => (None, Some(stands)),
        false => (Some(CheckoutAt(stands)), None),
    };
    let sides = Between {
        at: Some(seen.store),
        from,
        to: to.map(CheckoutAt),
    };
    let change = OfClone {
        sides,
        is,
        waits,
        holds: seen.holds,
        linked: seen.linked,
        makes,
        folders: None,
        leaves: 0,
    };
    let on = seen.on;
    Ok(Ok((change, Beside { missing, on })))
}

/// Whether nothing of `was` stands where it was led, and it where it came from.
fn is_back(
    weave: &Snapshot<'_>,
    was: &OfClone,
    beside: &BTreeSet<PathBuf>,
) -> Result<bool, Unread> {
    let at = |at: &CheckoutAt| {
        let at = LookedAt::new(
            at.0.clone(),
            was.is.clone(),
            Look::Moves,
            &BTreeSet::new(),
            beside,
        );
        weave.clone_at(&at)
    };
    let left = was.sides.to.as_ref().map(at).transpose()?;
    if !matches!(left, Some(AtPlace::Nothing)) {
        return Ok(false);
    }
    Ok(match was.sides.from.as_ref().map(at).transpose()? {
        Some(AtPlace::Clone(seen)) => was.sides.at == Some(seen.store),
        Some(AtPlace::Nothing | AtPlace::Stays(_)) => false,
        None => true,
    })
}

/// What takes `was` back, by how all of it stands now.
pub(super) fn back<C>(
    weave: &Snapshot<'_>,
    was: &OfClone,
    beside: &BTreeSet<PathBuf>,
) -> Judged<C> {
    let Some(stands) = &was.sides.to else {
        return Err(WhyNotBack::NotKept);
    };
    if is_back(weave, was, beside)? {
        return Ok(None);
    }
    let goes = Goes {
        stands: stands.0.clone(),
        is: was.is.clone(),
        is_new: false,
        owes_its_hook: false,
        outputs: BTreeSet::new(),
        to: was.sides.from.as_ref().map(|at| at.0.clone()),
    };
    let (now, Beside { missing, .. }) = made(weave, &goes, beside)?.map_err(WhyNotBack::Stays)?;
    if was.sides.at.is_some() && was.sides.at != now.sides.at {
        return Err(WhyNotBack::Another);
    }
    if now.is_taken_away() && now.holds != was.holds {
        return Err(WhyNotBack::Changed);
    }
    let now = OfClone {
        leaves: was.folders.unwrap_or(0),
        ..now
    };
    let missing = missing.into_iter().map(not_led_there);
    Ok(Some((Change::Clone(now), missing.collect())))
}

impl fmt::Display for LookedAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.is.word(), self.at)
    }
}
