//! A clone made, moved or taken away: one folder with a store in it that goes
//! from where it stands to where nothing does. A linked checkout moves the same
//! way, and its store stays where it is.

use super::snapshot::{folder_named, place_of, LookedAt, Snapshot};
use super::Between;
use crate::path_spelling::CanonicalPath;
use crate::vcs::{AllInIt, AtPlace, Linked, Look, StoreSeen};
use crate::whose::change::{CheckoutAt, StoreAt, Thing};
use crate::whose::facts::Unread;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

/// Where a planner has a clone go, or a checkout of a store that stays.
#[derive(Debug, Clone)]
pub(super) struct Goes {
    pub(super) stands: PathBuf,
    pub(super) store: Option<StoreAt>,
    /// It was brought to where it stands and is no clone of the weave's yet.
    pub(super) is_new: bool,
    /// The names of what tools write in it.
    pub(super) outputs: BTreeSet<String>,
    pub(super) to: Option<PathBuf>,
}

/// The same clone on both sides, each the folder it stands in. On a side that
/// is `None` it's no clone of the weave's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfClone {
    /// Which one it is, `None` where the folders alone say so.
    pub(crate) sides: Between<Option<StoreSeen>, Option<CheckoutAt>>,
    /// Of one that is no clone but a checkout, the store, which stays.
    pub(crate) store: Option<StoreAt>,
    /// Where one that is made was brought, and goes back to.
    pub(crate) waits: Option<PathBuf>,
    pub(crate) holds: Option<AllInIt>,
    pub(crate) linked: Vec<Linked>,
    /// The folders above its new place that aren't there, the outermost first.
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

    /// Where a person finds it, before or after.
    fn place(&self) -> &Path {
        let either = self.sides.to.as_ref().or(self.sides.from.as_ref());
        either.map_or(Path::new(""), |at| &at.0)
    }

    pub(crate) fn thing(&self) -> Thing {
        match &self.store {
            Some(_) => Thing::Checkout(CheckoutAt(self.place().to_path_buf())),
            None => Thing::Store(StoreAt(crate::git::store_path_in(self.place()))),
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
        let places = self.places().filter(|_| self.store.is_none());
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
        let at = CanonicalPath::of(at);
        self.places().any(|place| {
            let place = CanonicalPath::of(place);
            place.contains(&at) || at.contains(&place)
        })
    }

    /// Whether what stands at `at` goes along with it.
    pub(super) fn has(&self, at: &Path) -> bool {
        let at = CanonicalPath::of(at);
        self.places()
            .any(|place| CanonicalPath::of(place).contains(&at))
    }
}

pub(super) fn missing_above(to: &Path) -> Vec<PathBuf> {
    let above = to.ancestors().skip(1);
    let missing = above.take_while(|at| at.symlink_metadata().is_err());
    let mut missing: Vec<_> = missing.map(Path::to_path_buf).collect();
    missing.reverse();
    missing
}

/// A change of a clone, with the checkouts linked to it that can't be led to
/// its new place, or why there is none.
pub(super) type Made = Result<(OfClone, Vec<CheckoutAt>), String>;

/// `beside` are the checkouts that come or go in the same plan.
pub(super) fn made(
    weave: &Snapshot<'_>,
    goes: &Goes,
    beside: &BTreeSet<PathBuf>,
) -> Result<Made, Unread> {
    let stands = place_of(&goes.stands);
    let to = goes.to.as_deref().map(place_of);
    let look = match (&to, goes.is_new) {
        (None, _) => Look::TakesAway,
        (Some(_), true) => Look::Puts,
        (Some(_), false) => Look::Moves,
    };
    let store = goes
        .store
        .as_ref()
        .map(|store| StoreAt(folder_named(&store.0)));
    let at = LookedAt::new(stands.clone(), store.clone(), look, &goes.outputs, beside);
    let none = match store {
        Some(_) => "no checkout stands at",
        None => "no clone stands at",
    };
    let seen = match weave.clone_at(&at)? {
        AtPlace::Clone(seen) => seen,
        AtPlace::Nothing => return Ok(Err(format!("{none} {}", stands.display()))),
        AtPlace::Stays(why) => return Ok(Err(format!("{}: {why}", stands.display()))),
    };
    let mut makes = Vec::new();
    if let Some(to) = &to {
        let at = LookedAt::new(to.clone(), None, Look::Moves, &BTreeSet::new(), beside);
        if !matches!(weave.clone_at(&at)?, AtPlace::Nothing) {
            return Ok(Err(format!("something stands at {}", to.display())));
        }
        if CanonicalPath::of(&stands).contains(&CanonicalPath::of(to)) {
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
        store,
        waits,
        holds: seen.holds,
        linked: seen.linked,
        makes,
        folders: None,
        leaves: 0,
    };
    Ok(Ok((change, missing)))
}

/// What takes `was` back, by how all of it stands now, or why it's left.
pub(super) fn back(
    weave: &Snapshot<'_>,
    was: &OfClone,
    beside: &BTreeSet<PathBuf>,
) -> Result<Made, Unread> {
    let Some(stands) = &was.sides.to else {
        return Ok(Err("it was taken away for good".to_owned()));
    };
    let goes = Goes {
        stands: stands.0.clone(),
        store: was.store.clone(),
        is_new: false,
        outputs: BTreeSet::new(),
        to: was.sides.from.as_ref().map(|at| at.0.clone()),
    };
    Ok(made(weave, &goes, beside)?.and_then(|(now, missing)| {
        if was.sides.at.is_some() && was.sides.at != now.sides.at {
            return Err("another one stands there".to_owned());
        }
        if now.is_taken_away() && now.holds != was.holds {
            return Err("something in it changed since it was made".to_owned());
        }
        let now = OfClone {
            leaves: was.folders.unwrap_or(0),
            ..now
        };
        Ok((now, missing))
    }))
}

impl fmt::Display for LookedAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.store_stays {
            true => write!(f, "the checkout {}", self.at),
            false => write!(f, "the clone {}", self.at),
        }
    }
}
