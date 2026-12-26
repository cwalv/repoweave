//! Reading a repository so that nothing of it changes.

use super::{CommitId, HeldAlone, StoreView, VcsError};
use crate::op_state::OpId;
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::whose::facts::{CheckoutState, PathTexts};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Reads that write no file, take no lock, ask no remote and start nothing
/// that stays. What can't be read whole is an error, never an answer with a
/// part left out.
pub trait Untouched {
    /// How the checkout at `at` stands. Where no checkout of its own stands
    /// there, what is locked, stopped and checked out is told from the record
    /// `store` keeps of it. Whether more than its own folder is missing is not
    /// looked at. With it, the operation of rwv's that started what is stopped
    /// there, where rwv noted one beside it: whether that still stands is its
    /// own record's to say.
    fn checkout_state(
        &self,
        at: &CheckoutAt,
        store: Option<&StoreAt>,
    ) -> Result<(CheckoutState, Option<OpId>), VcsError>;

    /// Every path of the whole checkout at `at` that isn't simply as its commit
    /// has it, those the VCS is told not to look at included. No setting
    /// narrows it.
    fn every_difference(&self, at: &CheckoutAt) -> Result<BTreeMap<String, PathTexts>, VcsError>;

    /// The texts recorded of one file of the checkout at `at`, as they are.
    fn recorded(&self, at: &CheckoutAt, path: &str) -> Result<Recorded, VcsError>;

    /// Everything in `store` that names a commit.
    fn store_holds(&self, store: &StoreAt) -> Result<StoreHolds, VcsError>;
}

/// The commit checked out, `None` before the first, and a file as that commit
/// and the next one have it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recorded {
    pub commit: Option<CommitId>,
    pub committed: Option<Vec<u8>>,
    pub next: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct StoreHolds {
    /// Without the refs of a single checkout.
    pub view: StoreView,
    /// Every entry of edits set aside, not only the newest.
    pub set_aside: Vec<CommitId>,
    pub checkouts: Vec<CheckoutHolds>,
}

/// What one checkout holds beside the branch it's on.
#[derive(Debug, Clone)]
pub struct CheckoutHolds {
    pub dir: PathBuf,
    pub tips: Result<Vec<(HeldAlone, CommitId)>, String>,
}
