//! A checkout linked to a store as a whole: its folder with the record the store
//! keeps of it, which lead to each other by path.

use super::{
    AllInIt, BackupName, CommitId, LinkText, Outputs, RawRefName, Still, StoreSeen, VcsError,
    WriteBit,
};
use crate::share::FilePlacement;
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::writer::effects::Numbered;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Which checkout it is, wherever its folder lies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Which {
    /// The name the store has for it.
    pub(crate) id: String,
    /// `None` where its place alone says so.
    pub(crate) folder: Option<StoreSeen>,
}

/// What a checkout is on: a commit by itself, or as where its branch stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnCommit<C = CommitId> {
    pub(crate) branch: Option<RawRefName>,
    pub(crate) commit: C,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtCheckout {
    /// No folder, and what the store still records of one that stood there.
    Nothing(Option<GoneRecord>),
    Linked(CheckoutSeen),
    /// Something rwv leaves as it is, and why.
    Stays(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckoutSeen {
    pub(crate) which: Which,
    pub(crate) on: OnCommit,
    pub(crate) bit: WriteBit,
    /// Whether any of its submodules has a store.
    pub(crate) submodules: bool,
    pub(crate) holds: AllInIt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoneRecord {
    pub(crate) id: String,
    /// What only it leads to: what is ready to commit there, or a commit that is
    /// on no branch.
    pub(crate) keeps: Option<String>,
    /// Why no new checkout takes its place, though it can go by itself.
    pub(crate) has_more: Option<String>,
    pub(crate) holds: AllInIt,
}

/// A restore point that is still to be made of a commit that is there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToKeep {
    pub(crate) name: BackupName,
    pub(crate) commit: CommitId,
}

/// Reads of linked checkouts as wholes, each of which leaves every byte as it
/// was.
pub trait WholeCheckouts {
    /// What the VCS ignores in it is an output where its name is one of `outputs`.
    fn checkout_at(
        &self,
        at: &CheckoutAt,
        store: &StoreAt,
        outputs: &BTreeSet<String>,
    ) -> Result<AtCheckout, VcsError>;

    /// Whether the folder at `lies` and the record `id` have in them what they had,
    /// but for what leads the two to each other.
    fn checkout_still_holds(
        &self,
        lies: &Path,
        store: &StoreAt,
        id: &str,
        was: &AllInIt,
        outputs: Outputs,
    ) -> Result<Still, VcsError>;

    /// The branch that the checkout whose folder is `folder` is on, be it there or not.
    fn branch_on(&self, folder: &Path) -> Result<Option<RawRefName>, VcsError>;

    /// Whether the record `id` of a checkout whose folder is gone has in it what it
    /// had, and nobody locked it.
    fn record_still_holds(
        &self,
        store: &StoreAt,
        id: &str,
        was: &AllInIt,
    ) -> Result<Still, VcsError>;

    /// What the checkout whose folder is `folder` is on; of a branch that isn't
    /// there yet no commit.
    fn head_in(&self, folder: &Path) -> Result<(Option<RawRefName>, Option<CommitId>), VcsError>;

    /// What is to be written for the record `id` and the checkout at `folder` to
    /// lead to each other.
    fn to_lead(&self, store: &StoreAt, id: &str, folder: &Path) -> Result<Vec<LinkText>, VcsError>;

    /// The file that keeps every VCS command from clearing the record `id` away.
    fn lock_of(&self, store: &StoreAt, id: &str) -> PathBuf;

    /// Whether the record `id` alone keeps `commit`, whatever branch it's on.
    fn keeps(&self, store: &StoreAt, id: &str, commit: &CommitId) -> bool;

    /// The record of the checkout at `lies`, by what each says of the other.
    fn record_of(&self, lies: &Path) -> Result<Option<PathBuf>, VcsError>;

    /// The record that the checkout in `folder` leads to, in whichever store.
    fn leads_to(&self, folder: &Path) -> Result<Option<PathBuf>, VcsError>;

    /// The folder that the record `id` in `store` leads to.
    fn recorded_at(&self, store: &StoreAt, id: &str) -> Result<Option<PathBuf>, VcsError>;

    /// Every record in `store` of a checkout in the folder of some run, with that
    /// place.
    fn waiting_in(&self, store: &StoreAt) -> Result<Vec<(PathBuf, PathBuf)>, VcsError>;

    /// Every record in `store` that a power cut left without a word of where its
    /// checkout is and of what that is at.
    fn blank_in(&self, store: &StoreAt) -> Result<Vec<PathBuf>, VcsError>;
}

/// Makes linked checkouts in folders of a run's own and leads them on. Which of
/// what stands in the way may go is for the caller to know.
pub trait WritesWholeCheckouts {
    /// Have `store` keep a locked record of a checkout at `lies`, which is on no
    /// branch and has no files yet. `why` it's locked is for a person to read.
    fn add_checkout(
        &self,
        by: &Numbered,
        store: &StoreAt,
        lies: &Path,
        commit: &CommitId,
        why: &str,
    ) -> Result<Which, VcsError>;

    /// Have the files of its commit in it, those that another checkout of the
    /// store has shared with that where the disk can. The answer is how each came,
    /// but for submodules, and `None` where a name isn't text.
    fn fill_checkout(
        &self,
        by: &Numbered,
        store: &StoreAt,
        lies: &Path,
        commit: &CommitId,
        bit: WriteBit,
    ) -> Result<Option<FilePlacement>, VcsError>;

    /// Have the HEAD of the checkout at `folder` be `on` that, whether its branch
    /// is there yet or not. Files and index stay.
    fn put_on(
        &self,
        by: &Numbered,
        folder: &Path,
        on: &OnCommit,
        why: &str,
    ) -> Result<(), VcsError>;

    /// Have one commit lead to all that only the record of the checkout at `at` leads
    /// to, whose folder is gone. No ref names it yet. What is in the stores of its
    /// submodules isn't in it. `None` where there is nothing to keep.
    fn commit_of_gone(
        &self,
        by: &Numbered,
        store: &StoreAt,
        at: &CheckoutAt,
    ) -> Result<Option<ToKeep>, VcsError>;

    /// Make the restore point, unless it's there.
    fn keep(&self, by: &Numbered, store: &StoreAt, it: &ToKeep) -> Result<(), VcsError>;

    /// Fill the submodules of the checkout at `at` from what its clone has, and
    /// answer which are left, and which have a hook that failed there, each with that.
    /// No remote is asked.
    fn fill_submodules(
        &self,
        by: &Numbered,
        at: &CheckoutAt,
        bit: WriteBit,
    ) -> Vec<(String, String)>;
}
