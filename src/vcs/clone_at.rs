//! A clone as a whole: which one it is, what lies in it, and what elsewhere
//! leads to it by path.

use super::VcsError;
use crate::whose::change::{CheckoutAt, StoreAt};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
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
        let is_absent =
            |e: &std::io::Error| matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory);
        let meta = match at.symlink_metadata() {
            Ok(meta) if meta.is_dir() => meta,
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
    Clone(CloneSeen),
    /// Something rwv leaves where it is, and why.
    Stays(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloneSeen {
    pub(crate) store: StoreSeen,
    /// Tells every file in it, those the VCS leaves out and its own too, as it
    /// stood. `None` for one that only [moves](Look::Moves), which loses nothing
    /// by what comes into it.
    pub(crate) holds: Option<String>,
    pub(crate) linked: Vec<Linked>,
    /// The folders of checkouts linked to it that aren't there.
    pub(crate) missing: Vec<PathBuf>,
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
    /// are no part of the answer.
    fn clone_at(
        &self,
        at: &Path,
        look: Look,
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

    /// What all that is in the folder at `at` comes to now, by which a change in
    /// any of it is seen, but for the records of the checkouts in `beside`.
    fn holds(&self, at: &Path, beside: &BTreeSet<PathBuf>) -> Result<String, VcsError>;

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
