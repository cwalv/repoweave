//! The files of a checkout and what its VCS notes of them, read and made for a
//! writer that puts both in place by itself.

use super::{CommitId, VcsError};
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::writer::effects::Numbered;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A file as a commit has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tracked {
    pub mode: String,
    pub id: String,
}

/// Paths of a checkout, `None` where there is to be no file.
pub type Paths = BTreeMap<String, Option<Tracked>>;

pub trait ReadsCheckouts {
    /// Each path that two commits have otherwise, as the first and as the
    /// second has it. An error where one of them is no file, or has a name
    /// that can't be written here.
    fn brings(
        &self,
        store: &StoreAt,
        from: &CommitId,
        to: &CommitId,
    ) -> Result<BTreeMap<String, [Option<Tracked>; 2]>, VcsError>;

    /// How `paths` stand in the checkout at `at`, in its files and in its index.
    /// Whether a file is the one that is recorded is the VCS's to say: line ends
    /// and filters are no edit.
    fn stand(&self, at: &CheckoutAt, paths: &Paths) -> Result<Stand, VcsError>;

    /// What of a person's a file at `path` would be written into or over that
    /// is no file: a link or a repository above it, a folder in its place.
    fn in_the_way(&self, at: &CheckoutAt, path: &str) -> Option<String>;
}

/// How a checkout stands beside what a plan has of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stand {
    /// What keeps rwv from writing in the checkout at all.
    pub closed: Option<String>,
    /// The paths that aren't as the plan has them, each with why.
    pub differ: BTreeMap<String, String>,
}

pub trait WritesCheckouts: ReadsCheckouts {
    /// Where the index of the checkout at `at` stands.
    fn index_of(&self, at: &CheckoutAt) -> Result<PathBuf, VcsError>;

    /// Lay the files of `paths` in `folder`, which is inside the checkout,
    /// each as `to` has it and as the VCS would write it at its own place.
    fn lay(
        &self,
        by: &Numbered,
        at: &CheckoutAt,
        to: &CommitId,
        paths: &Paths,
        folder: &Path,
    ) -> Result<(), VcsError>;

    /// Bring `paths` into `index`, a copy of that of the checkout at `at`. All
    /// else in it stays, and so does what the person had marked.
    fn note_in(
        &self,
        by: &Numbered,
        at: &CheckoutAt,
        paths: &Paths,
        index: &Path,
    ) -> Result<(), VcsError>;

    /// Have `index` know the files as they stand at `at` now, so that none
    /// that is as recorded counts as changed.
    fn refresh(&self, by: &Numbered, at: &CheckoutAt, index: &Path) -> Result<(), VcsError>;
}
