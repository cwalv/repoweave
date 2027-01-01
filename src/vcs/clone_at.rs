//! A clone as a whole: which one it is, what lies in it, and what elsewhere
//! leads to it by path.

use super::{CommitId, VcsError};
use crate::tree_path::TreePath;
use crate::whose::change::{CheckoutAt, StoreAt};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// A store told from any other that may come to stand under its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreSeen {
    pub(crate) inode: String,
    /// `None` where the file system doesn't say when a folder was made.
    pub(crate) born_ns: Option<u64>,
}

impl StoreSeen {
    /// The folder at `at`, `None` where none stands or nothing here tells it from
    /// another.
    pub(crate) fn at(at: &Path) -> std::io::Result<Option<Self>> {
        Self::of(at, Metadata::is_dir)
    }

    /// The folder or the file at `at`, and of a link none.
    pub(crate) fn at_root(at: &Path) -> std::io::Result<Option<Self>> {
        Self::of(at, |meta| !meta.is_symlink())
    }

    fn of(at: &Path, is_one: impl Fn(&Metadata) -> bool) -> std::io::Result<Option<Self>> {
        let is_absent =
            |e: &std::io::Error| matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory);
        let meta = match at.symlink_metadata() {
            Ok(meta) if is_one(&meta) => meta,
            Ok(_) => return Ok(None),
            Err(e) if is_absent(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        let identity = match crate::liveness::identity_at(at) {
            Ok(identity) => identity,
            Err(e) if is_absent(&e) => None,
            Err(e) => return Err(e),
        };
        let born = meta.created().ok();
        let born = born.and_then(|at| at.duration_since(UNIX_EPOCH).ok());
        Ok(identity.map(|(_, inode)| Self {
            inode: inode.to_string(),
            born_ns: born.and_then(|since| u64::try_from(since.as_nanos()).ok()),
        }))
    }
}

/// A folder with all in it that goes, where it lies by now and where it stood.
#[derive(Debug, Clone, Copy)]
pub struct Goes<'a> {
    pub(crate) lies: &'a Path,
    pub(crate) stood: &'a Path,
}

impl<'a> Goes<'a> {
    pub(crate) fn in_place(at: &'a Path) -> Self {
        let (lies, stood) = (at, at);
        Self { lies, stood }
    }
}

/// All that is in a clone or a checkout with what the VCS has of it, as it stood,
/// by which a change in any of it is seen. Two are the same whenever the files and
/// what the index lists are.
#[derive(Debug, Clone, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllInIt {
    /// Of every file but the index, what a fetch notes, and what is in `outputs` or in
    /// another repository.
    pub(crate) files: String,
    /// Each other repository in it with all that is in that, in `outputs` too.
    pub(crate) inside: BTreeSet<(TreePath, String)>,
    /// `None` of a folder that is neither.
    pub(crate) index: Option<IndexAsRead>,
    /// What tools write there again, each told by its name alone.
    pub(crate) outputs: BTreeSet<TreePath>,
}

impl PartialEq for AllInIt {
    fn eq(&self, other: &Self) -> bool {
        let lists = |it: &Self| it.index.as_ref().map(|index| index.lists.clone());
        self.files == other.files
            && self.inside == other.inside
            && lists(self) == lists(other)
            && self.outputs == other.outputs
    }
}

/// The VCS writes an index anew that lists the same, whenever it's asked how the
/// files stand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexAsRead {
    /// Its length and when it was written, `None` where none stands.
    pub(crate) stood: Option<String>,
    pub(crate) lists: String,
}

/// What in a folder that is no clone has it stay where it changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HeldBy {
    AnythingInIt,
    /// It was declared to go, whatever is in it but these.
    Repositories,
}

/// Whether what tools write is gone through for a repository that somebody has in
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outputs {
    PassedOver,
    Searched,
}

/// How a clone, a checkout or what stands at a root is to what was seen of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Still {
    AsItWas,
    /// With the repository in it that changed, where it's that.
    Changed(Option<TreePath>),
}

/// What is to be done with a clone, which decides what has to be known of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Look {
    /// It was brought aside and goes to its place.
    Puts,
    Moves,
    TakesAway,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtPlace {
    Nothing,
    Clone(Box<CloneSeen>),
    /// Something rwv leaves where it is, and why.
    Stays(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloneSeen {
    pub(crate) store: StoreSeen,
    /// `None` for one that only [moves](Look::Moves), which loses nothing
    /// by what comes into it.
    pub(crate) holds: Option<AllInIt>,
    pub(crate) linked: Vec<Linked>,
    /// The folders of checkouts linked to it that aren't there.
    pub(crate) missing: Vec<PathBuf>,
    /// What HEAD is at in one that [comes](Look::Puts), `None` where that is no commit.
    pub(crate) on: Option<CommitId>,
}

/// A checkout linked to a store, which leads to it by path and is led to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Linked {
    /// The name the store has for it.
    pub(crate) id: String,
    pub(crate) at: LinkedAt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LinkedAt {
    /// In the folder that is looked at, and written from there. Empty where it's
    /// that one itself.
    Inside(PathBuf),
    Elsewhere(PathBuf),
}

/// A file by which one of the two leads to the other, with what it has to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkText {
    pub(crate) file: PathBuf,
    pub(crate) text: String,
}

/// Reads of clones as wholes, each of which leaves every byte as it was.
pub trait WholeClones {
    /// The checkouts in `beside`, by their folders, come or go in the same plan and
    /// are no part of the answer. What the VCS ignores is an output where its name is
    /// one of `outputs`.
    fn clone_at(
        &self,
        at: &Path,
        look: Look,
        outputs: &BTreeSet<String>,
        beside: &BTreeSet<PathBuf>,
    ) -> Result<AtPlace, VcsError>;

    /// The checkout at `at` of `store`, with all the others of it that lie in its
    /// folder, to be moved there and not the store.
    fn moving_checkout_at(
        &self,
        at: &CheckoutAt,
        store: &StoreAt,
        beside: &BTreeSet<PathBuf>,
    ) -> Result<AtPlace, VcsError>;

    /// The store of the clone at `at`, `None` where none stands there.
    fn store_at(&self, at: &Path) -> Result<Option<StoreSeen>, VcsError>;

    /// What the clone at `at` has in it now.
    fn holds(&self, at: &Path) -> Result<AllInIt, VcsError>;

    /// Whether the clone has in it what it had.
    fn still_holds(
        &self,
        goes: Goes<'_>,
        was: &AllInIt,
        outputs: Outputs,
    ) -> Result<Still, VcsError>;

    /// The folder at `at`, which isn't a repository itself.
    fn entry_at(&self, at: &Path, held_by: HeldBy) -> Result<AtPlace, VcsError>;

    /// Whether the folder has in it what it had.
    fn entry_still_holds(
        &self,
        goes: Goes<'_>,
        was: &AllInIt,
        held_by: HeldBy,
    ) -> Result<Still, VcsError>;

    /// What is still to be written once a folder that stood at `stood` stands at
    /// `stands`: that of a clone, or, where the `store` stays elsewhere, that of a
    /// checkout. One that somebody has led elsewhere since is theirs.
    fn links_to_write(
        &self,
        linked: &[Linked],
        store: Option<&StoreAt>,
        stood: &Path,
        stands: &Path,
    ) -> Result<Vec<LinkText>, VcsError>;
}
