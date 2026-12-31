//! Texts and trees a plan names before anything of it is written.

use super::{
    Annotation, BackupName, CheckoutView, CommitId, Paths, Stages, Stands, Tracked, TreeId,
    VcsError,
};
use crate::tree_path::TreePath;
use crate::whose::change::{CheckoutAt, StoreAt};
use std::collections::{BTreeMap, BTreeSet};

/// How paths stand, and apart from them those in conflict, with what their files hold.
pub type InTheMiddle = (
    BTreeMap<TreePath, Stands>,
    BTreeMap<TreePath, (Stages, Option<Tracked>)>,
);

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

    /// The tree of `of` with `paths` as they say, whose texts the store has.
    fn keep_tree(&self, store: &StoreAt, of: &CommitId, paths: &Paths) -> Result<TreeId, VcsError>;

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

    /// How each of `paths` stands in the checkout at `at`, and whatever is in conflict
    /// there, with the texts of their files kept. A folder is no file.
    fn keep_as_it_stands(
        &self,
        at: &CheckoutAt,
        paths: &BTreeSet<TreePath>,
    ) -> Result<InTheMiddle, VcsError>;

    /// The commit a restore point of all that the checkout at `at` has beyond `had`
    /// would have, committed or not, with the name it would have. `None` where that is
    /// nothing. What is in conflict is among it.
    fn keep_all(
        &self,
        at: &CheckoutAt,
        had: &[&CommitId],
    ) -> Result<Option<(BackupName, CommitId)>, VcsError>;

    /// The commit a restore point of all that stands in the checkout leads to,
    /// and the name it is to have; `None` where nothing differs from the commit
    /// `seen` has the files at. Where only generated files are of any worth to
    /// it, it holds those alone, and is marked as one that may be pruned.
    fn keep_state(
        &self,
        at: &CheckoutAt,
        seen: &CheckoutView,
        generated_only: Option<&[String]>,
    ) -> Result<Option<(BackupName, CommitId)>, VcsError>;

    /// Whether the VCS is told to pass over a file at `path` that it doesn't
    /// track, be one there or not.
    fn passes_over(&self, at: &CheckoutAt, path: &str) -> Result<bool, VcsError>;

    /// `message` as the message of a commit that carries `notes`.
    fn annotated(&self, message: &str, notes: &[Annotation]) -> String;
}
