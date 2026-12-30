//! Reading a repository so that nothing of it changes.

use super::{CommitId, HeldAlone, MadeFrom, RawRefName, StoreView, VcsError};
use crate::op_state::OpId;
use crate::tree_path::TreePath;
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::whose::facts::{
    BranchMoved, CheckoutState, Folder, OwnInStore, PathTexts, RepositoriesInside, Standing,
    Stands, WorkInside, Writes,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// Reads that write no file, take no lock, ask no remote and start nothing
/// that stays. What can't be read whole is an error, never an answer with a
/// part left out.
pub trait Untouched: super::WholeClones + super::WholeCheckouts {
    /// What stands at `at`, of which [`checkout_state`](Self::checkout_state) tells
    /// all. It asks the VCS nothing.
    fn stands(&self, at: &CheckoutAt) -> Result<Stands, VcsError>;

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
    /// narrows it. Where the branch was moved and left the files behind at
    /// `files_at`, that is the commit they are compared with, and a path with
    /// what the branch has now is no difference either.
    fn every_difference(
        &self,
        at: &CheckoutAt,
        files_at: Option<&CommitId>,
    ) -> Result<BTreeMap<TreePath, PathTexts>, VcsError>;

    /// The texts recorded of each of `paths` in the checkout at `at`, as they
    /// are, with that of `files_at` for its commit's where one is given.
    fn recorded_of_each(
        &self,
        at: &CheckoutAt,
        paths: &[&str],
        files_at: Option<&CommitId>,
    ) -> Result<Vec<Recorded>, VcsError>;

    fn recorded(
        &self,
        at: &CheckoutAt,
        path: &str,
        files_at: Option<&CommitId>,
    ) -> Result<Recorded, VcsError> {
        let of_each = self.recorded_of_each(at, &[path], files_at)?;
        Ok(of_each.into_iter().next().expect("one for each path"))
    }

    /// What a move of the checkout at `at` from one commit to another writes,
    /// by the two commits alone.
    fn move_writes(
        &self,
        at: &CheckoutAt,
        from: &CommitId,
        to: &CommitId,
    ) -> Result<Writes, VcsError>;

    /// What stands at each path of `writes` in the checkout at `at`: a
    /// repository only where it would lose something with its folder.
    fn standing(
        &self,
        at: &CheckoutAt,
        writes: &Writes,
    ) -> Result<BTreeMap<TreePath, Standing>, VcsError>;

    /// [`every_difference`](Self::every_difference) at `paths` alone, whose
    /// texts are the only ones read, for files brought to `files_at`.
    fn differences_at(
        &self,
        at: &CheckoutAt,
        files_at: &CommitId,
        paths: &BTreeSet<TreePath>,
    ) -> Result<BTreeMap<TreePath, PathTexts>, VcsError>;

    /// Everything in `store` that names a commit.
    fn store_holds(&self, store: &StoreAt) -> Result<StoreHolds, VcsError>;

    /// The checkouts of `store`, each with every branch
    /// [`store_holds`](Self::store_holds) has it hold, and nothing else read.
    fn branches_held(&self, store: &StoreAt) -> Result<BranchesHeld, VcsError>;

    /// Every repository in the files of `folder`, ignored parts too, and every
    /// submodule's store that goes with it and has no checkout there, with
    /// `itself_too` the one whose files they are. A link is not followed.
    fn repositories_inside(
        &self,
        folder: &Folder,
        itself_too: bool,
    ) -> Result<RepositoriesInside, VcsError>;

    /// Whether anybody worked in the clone whose store is `store`.
    fn work_in(&self, store: &StoreAt) -> WorkInside;

    /// Every commit the logs of where the checkouts of `store` stood name.
    fn logged(&self, store: &StoreAt) -> Result<Vec<CommitId>, VcsError>;

    /// Where the repository whose store is `store` came from.
    fn made_from(&self, store: &StoreAt) -> MadeFrom;

    /// What `store` keeps of the checkout at `at` beside the commits: `None`
    /// where it has no record of one.
    fn record_holds(
        &self,
        at: &CheckoutAt,
        store: &StoreAt,
    ) -> Result<Option<RecordHolds>, VcsError>;

    /// What was set up in `store`, less what the VCS and rwv's own drivers and
    /// remotes put there. The lines it leaves files out by are all told.
    fn own_in_store(&self, store: &StoreAt) -> Result<OwnInStore, VcsError>;

    /// Whether the store of the checkout at `at` reads objects out of
    /// `lender`, itself or through others.
    fn borrows_from(&self, at: &CheckoutAt, lender: &StoreAt) -> Result<bool, VcsError>;

    /// Whether the branch the checkout at `at` is on was moved without its
    /// files. A move with a message is one its files are taken to be at.
    fn branch_moved(&self, at: &CheckoutAt) -> Result<BranchMoved, VcsError>;

    /// The commits the checkout at `at` records of the submodule at `path`, in
    /// its commit and in the next.
    fn submodule_recorded(&self, at: &CheckoutAt, path: &str) -> Result<Vec<CommitId>, VcsError>;

    /// The file at `path` as each of `commits` has it, `None` where one has
    /// none. A text the store lacks is an error.
    fn texts_at(
        &self,
        store: &StoreAt,
        commits: &[CommitId],
        path: &str,
    ) -> Result<Vec<Option<Vec<u8>>>, VcsError>;

    /// Who made the file at `path` one that `is_it` is true of, as `commit` has
    /// it: `commit` or commits before it whose parents all have another, or
    /// none, with the values each records under `key`.
    fn who_set(
        &self,
        at: &CheckoutAt,
        commit: &CommitId,
        path: &str,
        key: &str,
        is_it: &dyn Fn(&[u8]) -> bool,
    ) -> Result<SetBy, VcsError>;

    /// What `commit` and every commit before it record under `key`.
    fn recorded_under(
        &self,
        at: &CheckoutAt,
        commit: &CommitId,
        key: &str,
    ) -> Result<SetBy, VcsError>;

    /// Those of `ids` that `store` has now.
    fn held(&self, store: &StoreAt, ids: &[CommitId]) -> Result<Vec<CommitId>, VcsError>;
}

/// What a store keeps of one checkout beside commits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordHolds {
    /// The paths its next commit has otherwise than its commit.
    pub staged: Vec<String>,
    /// The stores of its submodules, which go with the record.
    pub submodule_stores: Vec<StoreAt>,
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
    /// The branch it's on, and those that what is stopped in it moves in the
    /// end.
    pub branches: Result<Vec<RawRefName>, String>,
    /// The branch a bisect in it goes back to, and git keeps for it.
    pub bisects: Result<Option<RawRefName>, String>,
}

/// Each checkout's folder with its [`branches`](CheckoutHolds::branches) and
/// the one it [`bisects`](CheckoutHolds::bisects).
pub type BranchesHeld = Vec<(PathBuf, Result<Vec<RawRefName>, String>)>;

/// See [`Untouched::who_set`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetBy {
    pub values: Vec<String>,
    /// Where the search came to an end that isn't the history's: a commit
    /// further back may have set it, and not the one it ended at.
    pub not_all_here: Option<String>,
}
