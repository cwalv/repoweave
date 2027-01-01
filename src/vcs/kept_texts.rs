//! Texts and trees a plan names before anything of it is written.

use super::{
    Annotation, BackupName, BackupRestore, CheckoutView, CommitId, LeftWhy, Paths, Place, Stages,
    Stands, Tracked, TreeId, VcsError,
};
use crate::tree_path::TreePath;
use crate::whose::change::{CheckoutAt, StoreAt};
use std::collections::{BTreeMap, BTreeSet};

/// How paths stand, and apart from them those in conflict, with what their files hold.
pub type InTheMiddle = (
    BTreeMap<TreePath, Stands>,
    BTreeMap<TreePath, (Stages, Option<Tracked>)>,
);

#[derive(Debug, Clone, Copy)]
pub enum Keeps<'k> {
    /// All that differs from the commit a checkout has its files at.
    Edits(&'k CheckoutView),
    /// Generated files alone, in one that is marked as one that may be pruned.
    Generated(&'k CheckoutView, &'k [String]),
    /// All that writing at these paths would take, edits the VCS is told not to look at
    /// and files it ignores among it, and where there is no edit the commits that none
    /// of `had` has.
    Before {
        writing: &'k BTreeSet<TreePath>,
        had: &'k [&'k CommitId],
    },
}

/// What a restore point brings to a checkout.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToRestore {
    /// Each path that may be to change, as it stands and as it comes to stand.
    pub paths: BTreeMap<TreePath, [Place; 2]>,
    /// The commit that holds all that stands, and the name it's to be kept by.
    /// `None` where nothing is to change.
    pub kept: Option<(BackupName, CommitId)>,
    /// The name of a set-aside once every edit it holds is back.
    pub renamed: Option<BackupName>,
    /// The paths that stay as they are, though the restore was asked for them.
    pub left: BTreeMap<TreePath, LeftWhy>,
    /// The files that come back without a mark they had for the next commit, and the
    /// command of the VCS that sets it again.
    pub unmarked: Option<(BTreeSet<TreePath>, String)>,
    /// Where all of the checkout is to be as it was.
    pub whole: Option<WholeAt>,
}

/// Where a checkout stands, on no branch, once it is back whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WholeAt {
    pub commit: CommitId,
    /// What the checkout's record is to say of the branch it was on, if on one.
    pub record: Option<Vec<u8>>,
}

/// Puts objects into a store that nothing leads to, so that no one sees them
/// and the VCS lets them go by itself where no plan is written.
pub trait KeepsTexts {
    /// The id of `text`, kept to the byte in the store of the checkout at `at`.
    fn keep(&self, at: &CheckoutAt, text: &[u8]) -> Result<String, VcsError>;

    /// The text that the VCS has of a file at `path` that holds `text`: with other
    /// line ends, or whatever else it's told to do with it. It's kept, by the id
    /// beside it.
    fn taken_in(
        &self,
        at: &CheckoutAt,
        path: &str,
        text: &[u8],
    ) -> Result<(String, Vec<u8>), VcsError>;

    /// The tree of all that is in `of`, with `paths` as they say, whose texts the
    /// store has.
    fn keep_tree(&self, store: &StoreAt, of: &Paths, paths: &Paths) -> Result<TreeId, VcsError>;

    /// Each path below one of `folders` that `of` or the index of the checkout at
    /// `at` has, as it stands there, with the text of its file kept.
    fn keep_below(
        &self,
        at: &CheckoutAt,
        of: &CommitId,
        folders: &BTreeSet<TreePath>,
    ) -> Result<BTreeMap<TreePath, Stands>, VcsError>;

    /// Each of `paths` as it stands in the checkout at `at`, with the text of its
    /// file kept.
    fn keep_each(
        &self,
        at: &CheckoutAt,
        paths: &BTreeSet<TreePath>,
    ) -> Result<BTreeMap<TreePath, Stands>, VcsError>;

    /// [`keep_each`](Self::keep_each), and no text is kept.
    fn name_each(
        &self,
        at: &CheckoutAt,
        paths: &BTreeSet<TreePath>,
    ) -> Result<BTreeMap<TreePath, Stands>, VcsError>;

    /// How each of `paths` stands in the checkout at `at`, and whatever is in conflict
    /// there. No text of a file is kept, for the state they are in was before. A folder
    /// is no file.
    fn name_as_it_stands(
        &self,
        at: &CheckoutAt,
        paths: &BTreeSet<TreePath>,
    ) -> Result<InTheMiddle, VcsError>;

    /// The commit a restore point of `what` stands in the checkout leads to, and the
    /// name it is to have; `None` where that is nothing.
    fn keep_state(
        &self,
        at: &CheckoutAt,
        what: Keeps<'_>,
    ) -> Result<Option<(BackupName, CommitId)>, VcsError>;

    /// What the restore point of that name, which stands at the commit, brings to the
    /// checkout where that is as `seen`.
    fn to_restore(
        &self,
        at: &CheckoutAt,
        seen: &CheckoutView,
        of: (&BackupName, &CommitId),
        what: &BackupRestore,
    ) -> Result<ToRestore, VcsError>;

    /// Whether the VCS is told to pass over a file at `path` that it doesn't
    /// track, be one there or not.
    fn passes_over(&self, at: &CheckoutAt, path: &str) -> Result<bool, VcsError>;

    /// `message` as the message of a commit that carries `notes`.
    fn annotated(&self, message: &str, notes: &[Annotation]) -> String;
}
