//! A clone as a whole: which one it is, what lies in it, and what elsewhere
//! leads to it by path.

use super::VcsError;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// A store told from any other that may come to stand under its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreSeen {
    pub(crate) inode: String,
    /// `None` where the file system doesn't say when a folder was made.
    pub(crate) born_ns: Option<u64>,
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

/// A checkout linked to a clone, which leads to it by path and is led to.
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
    /// In the clone's own folder, and written from there.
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
    fn clone_at(&self, at: &Path, look: Look) -> Result<AtPlace, VcsError>;

    /// The store of the clone at `at`, `None` where none stands there.
    fn store_at(&self, at: &Path) -> Result<Option<StoreSeen>, VcsError>;

    /// What all that is in the folder at `at` comes to now, by which a change in
    /// any of it is seen.
    fn holds(&self, at: &Path) -> Result<String, VcsError>;

    /// What is still to be written once a clone that stood at `stood` stands at
    /// `stands`. A checkout that somebody has led elsewhere since is theirs.
    fn links_to_write(
        &self,
        linked: &[Linked],
        stood: &Path,
        stands: &Path,
    ) -> Result<Vec<LinkText>, VcsError>;
}
