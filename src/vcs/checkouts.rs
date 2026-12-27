//! The files of a checkout and what its VCS notes of them, read and made for a
//! writer that puts both in place by itself.

use super::{CommitId, VcsError};
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::writer::effects::Numbered;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// A file as a commit has it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tracked {
    pub mode: String,
    pub id: String,
}

impl Tracked {
    pub fn is_submodule(&self) -> bool {
        self.mode == "160000"
    }
}

/// Paths of a checkout, `None` where there is to be no file.
pub type Paths = BTreeMap<String, Option<Tracked>>;

/// What is recorded of a path in conflict: base, ours and theirs, each `None`
/// where that side has no file.
pub type Stages = [Option<Tracked>; 3];

/// What the index has of a path, and what its file is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stands {
    pub index: Option<Tracked>,
    pub file: Option<Tracked>,
}

impl Stands {
    pub fn alike(is: Option<Tracked>) -> Self {
        let index = is.clone();
        Self { index, file: is }
    }
}

/// How a path stands in a checkout, in its file and in the index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Place {
    /// In both as the commit has it.
    Committed(Option<Tracked>),
    /// As it's named, whatever the commit has.
    Named(Stands),
    /// In the file as the commit has it, and in conflict in the index.
    InConflict { file: Tracked, stages: Stages },
}

pub type Places = BTreeMap<String, Place>;

impl Place {
    pub fn file(&self) -> Option<&Tracked> {
        match self {
            Self::Committed(is) => is.as_ref(),
            Self::Named(is) => is.file.as_ref(),
            Self::InConflict { file, .. } => Some(file),
        }
    }

    /// Its one entry in the index, which one in conflict hasn't.
    pub fn index(&self) -> Option<&Tracked> {
        match self {
            Self::Committed(is) => is.as_ref(),
            Self::Named(is) => is.index.as_ref(),
            Self::InConflict { .. } => None,
        }
    }

    pub fn stages(&self) -> Option<&Stages> {
        match self {
            Self::Committed(_) | Self::Named(_) => None,
            Self::InConflict { stages, .. } => Some(stages),
        }
    }

    /// Every text it has, in the file and in the index.
    pub fn texts(&self) -> impl Iterator<Item = &Tracked> {
        let of_stages = self.stages().into_iter().flatten().flatten();
        let of_both = self.index().into_iter().chain(self.file());
        of_both.chain(of_stages)
    }

    /// Whether nothing on the disk tells the two apart.
    pub fn is_as(&self, other: &Self) -> bool {
        let all = |of: &Self| {
            (
                of.file().cloned(),
                of.index().cloned(),
                of.stages().cloned(),
            )
        };
        all(self) == all(other)
    }
}

pub trait ReadsCheckouts {
    /// Each path that two commits have otherwise, as the first and as the
    /// second has it. What isn't UTF-8 in its name is replaced.
    fn brings(
        &self,
        store: &StoreAt,
        from: &CommitId,
        to: &CommitId,
    ) -> Result<BTreeMap<String, [Option<Tracked>; 2]>, VcsError>;

    /// `paths` as `commit` has them, each `None` where it has no file.
    fn has(
        &self,
        store: &StoreAt,
        commit: &CommitId,
        paths: &BTreeSet<&str>,
    ) -> Result<Paths, VcsError>;

    /// Those of `texts` that `store` hasn't.
    fn lacks(&self, store: &StoreAt, texts: &BTreeSet<&str>) -> Result<Vec<String>, VcsError>;

    /// Whether `paths` stand so in the checkout at `at`. Whether a file is the
    /// one that is recorded is the VCS's to say: line ends and filters are no
    /// edit.
    fn stand(&self, at: &CheckoutAt, paths: &Places) -> Result<Stand, VcsError>;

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
    /// Those whose file is as committed and which are in conflict still: a
    /// conflict that was left alone is no edit.
    pub conflicts: BTreeMap<String, Stages>,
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
        paths: &Places,
        index: &Path,
    ) -> Result<(), VcsError>;

    /// Have `index` know the files as they stand at `at` now, so that none
    /// that is as recorded counts as changed.
    fn refresh(&self, by: &Numbered, at: &CheckoutAt, index: &Path) -> Result<(), VcsError>;
}
