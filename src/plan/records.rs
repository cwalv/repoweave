//! What a store still has of a checkout whose folder somebody removed by hand. It goes
//! by itself, once a restore point has what nothing else leads to.

use super::snapshot::{checkout_named, folder_named, Snapshot};
use super::Left;
use crate::path_spelling::CanonicalPath;
use crate::vcs::{AtCheckout, GoneRecord};
use crate::whose::change::{CheckoutAt, StoreAt, Thing};
use crate::whose::facts::Unread;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// A record as it was when [`Snapshot::record_that_goes`] was asked.
#[derive(Debug, Clone)]
pub struct GoingRecord {
    at: CheckoutAt,
    store: StoreAt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfRecord {
    /// Where the checkout stood.
    pub(crate) at: CheckoutAt,
    pub(crate) store: StoreAt,
    /// What the store calls it.
    pub(crate) id: String,
    /// The folders above it that go along, the outermost first.
    pub(crate) makes: Vec<PathBuf>,
}

impl OfRecord {
    pub(crate) fn thing(&self) -> Thing {
        Thing::Checkout(self.at.clone())
    }

    pub(crate) fn said(&self) -> (String, String) {
        let was = "the record of a checkout whose folder is gone";
        (was.to_owned(), "nothing".to_owned())
    }

    /// Whether `at` is where the checkout stood, in it or around it.
    pub(super) fn meets(&self, at: &Path) -> bool {
        let (at, own) = (CanonicalPath::of(at), CanonicalPath::of(&self.at.0));
        own.contains(&at) || at.contains(&own)
    }
}

/// What to say of `gone`, whose checkout stood at `at`, once it goes, or why it stays.
pub(super) fn said_of(at: &CheckoutAt, gone: &GoneRecord) -> Result<Option<Left>, String> {
    if let Some(why) = &gone.stays {
        return Err(format!("its folder is gone, and of {at}: {why}"));
    }
    Ok(gone.keeps.as_ref().map(|keeps| Left {
        thing: Thing::Checkout(at.clone()),
        why: format!(
            "its folder was gone, and only its old record led to {keeps}; that is in a restore \
             point now, which `rwv restore-point list` shows"
        ),
    }))
}

impl Snapshot<'_> {
    /// What `store` has of the checkout that stood at `at`, to be asked before anything
    /// is judged of it. [`Draft::takes_record_away`](super::Draft) wants it.
    pub fn record_that_goes(
        &self,
        at: &CheckoutAt,
        store: &StoreAt,
    ) -> Result<GoingRecord, Unread> {
        let (at, store) = (checkout_named(at), StoreAt(folder_named(&store.0)));
        self.checkout_at(&at, &store, &BTreeSet::new())?;
        Ok(GoingRecord { at, store })
    }
}

pub(super) fn made(
    weave: &Snapshot<'_>,
    GoingRecord { at, store }: GoingRecord,
) -> Result<Result<(OfRecord, Option<Left>), String>, Unread> {
    let gone = match weave.checkout_at(&at, &store, &BTreeSet::new())? {
        AtCheckout::Nothing(Some(gone)) => gone,
        AtCheckout::Nothing(None) => {
            return Ok(Err(format!("{store} has no record of a checkout at {at}")));
        }
        AtCheckout::Linked(_) => return Ok(Err(format!("a checkout is at {at}"))),
        AtCheckout::Stays(why) => return Ok(Err(format!("{at}: {why}"))),
    };
    let left = match said_of(&at, &gone) {
        Ok(left) => left,
        Err(why) => return Ok(Err(why)),
    };
    let record = OfRecord {
        at,
        store,
        id: gone.id,
        makes: Vec::new(),
    };
    Ok(Ok((record, left)))
}
