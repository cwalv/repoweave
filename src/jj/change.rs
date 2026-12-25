//! One store's whole change, as a value: for each ref, each checkout and each
//! commit copied, where it was and where it goes. [`super::write`] makes it,
//! and a caller that writes several stores plans one of these for each.

use super::present::head::RefMove;
use super::present::{index, merges};
use super::OrFailed;
use crate::vcs::{CommitId, Held, HeldWhy, On, RawRefName, VcsError, Why};
use gix::index::entry::Mode;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StoreChange {
    pub(super) refs: Vec<RefMove>,
    pub(super) checkouts: Vec<CheckoutChange>,
    /// Each commit rewritten, with the copy made of it.
    pub(super) copies: Vec<(CommitId, Option<CommitId>)>,
    /// Commits left behind, hidden from jj where nothing holds them.
    pub(super) hides: Vec<CommitId>,
    /// Commits on no branch that jj goes on listing.
    pub(super) lists: Vec<CommitId>,
    /// No verb's change: a user's own move followed, or one whose writer tells
    /// the log itself.
    pub(super) unlogged: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckoutChange {
    pub(super) dir: PathBuf,
    pub(super) from: Stand,
    pub(super) to: Stand,
    pub(super) edits: Edits,
    pub(super) stop: Stop,
    /// Files that stand in the way and go, which a restore point holds.
    pub(super) clears: Vec<String>,
    /// What a stop shows git, where jj's own reading of the files is not
    /// git's.
    pub(super) shows: Option<Shown>,
    /// The commit all it holds is kept as, where the change takes that away.
    pub(super) takes: Option<CommitId>,
    /// The commit all it comes to hold is kept as, where its commit does not
    /// say that.
    pub(super) leaves: Option<CommitId>,
}

/// A file or link by its mode and git id; `None` for nothing.
type Version = Option<(u32, String)>;

/// What git's index holds in a stop, and the files a merge leaves there in
/// place of those jj writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Shown {
    /// The tree of what merged.
    tree: String,
    stages: BTreeMap<String, [Version; 3]>,
    left: BTreeMap<String, Version>,
}

impl Shown {
    pub(super) fn of(stop: &merges::Stop) -> Self {
        let version =
            |held: &index::Version| held.map(|(mode, id)| (mode.bits(), id.to_hex().to_string()));
        let stages = stop.stages.iter();
        let left = stop.left.iter();
        Self {
            tree: stop.tree.to_hex().to_string(),
            stages: stages
                .map(|(path, held)| (path.clone(), held.each_ref().map(version)))
                .collect(),
            left: left
                .map(|(path, left)| (path.clone(), version(&left.file)))
                .collect(),
        }
    }

    pub(super) fn tree(&self) -> Result<gix::ObjectId, VcsError> {
        id(&self.tree)
    }

    pub(super) fn stages(&self) -> Result<BTreeMap<String, index::Stages>, VcsError> {
        let held = |[base, ours, theirs]: &[Version; 3]| -> Result<index::Stages, VcsError> {
            Ok([entry(base)?, entry(ours)?, entry(theirs)?])
        };
        self.stages
            .iter()
            .map(|(path, stages)| Ok((path.clone(), held(stages)?)))
            .collect()
    }

    pub(super) fn left(&self) -> Result<index::Changes, VcsError> {
        self.left
            .iter()
            .map(|(path, file)| Ok((path.clone(), entry(file)?)))
            .collect()
    }
}

fn id(hex: &str) -> Result<gix::ObjectId, VcsError> {
    gix::ObjectId::from_hex(hex.as_bytes()).or_failed("read a change")
}

fn entry(version: &Version) -> Result<index::Version, VcsError> {
    let held = version.as_ref();
    held.map(|(mode, hex)| Ok((Mode::from_bits_retain(*mode), id(hex)?)))
        .transpose()
}

/// Where a checkout stands: what HEAD names, and the commit its files are of
/// where that is another, which they are behind a branch that moved without
/// them, and in a stop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stand {
    pub(super) branch: Option<RawRefName>,
    pub(super) at: Option<CommitId>,
    pub(super) files: Option<CommitId>,
    /// No file was ever written, as after `git clone --no-checkout`: one that
    /// is missing is no deletion.
    pub(super) unfilled: bool,
}

/// What becomes of the edits in a checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Edits {
    /// They go along, on the new files. One in conflict with them refuses the
    /// change.
    Carried,
    /// They go along, and a file in conflict with them holds both versions,
    /// unmerged in the index.
    Along,
    Dropped,
    /// The files and the index come to hold what `leaves` keeps, from what
    /// `takes` does.
    Whole,
    /// No file and no index entry is written: HEAD moves under them.
    Stay,
    /// They stay, and the files a `jj` command left as git stores them are
    /// written as git writes them.
    Converted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Stop {
    Stays,
    Begins,
    Ends,
}

impl Stand {
    pub(super) fn of(on: &On) -> Self {
        Self {
            branch: on.branch().cloned(),
            at: on.commit().cloned(),
            files: None,
            unfilled: false,
        }
    }

    pub(super) fn on(&self) -> Option<On> {
        Some(match (&self.branch, &self.at) {
            (Some(name), tip) => On::Branch {
                name: name.clone(),
                tip: tip.clone(),
            },
            (None, Some(at)) => On::Detached { at: at.clone() },
            (None, None) => return None,
        })
    }

    /// The commit the files are of.
    pub(super) fn files(&self) -> Option<&CommitId> {
        match self.unfilled {
            true => None,
            false => self.files.as_ref().or(self.at.as_ref()),
        }
    }
}

impl StoreChange {
    pub(super) fn of_refs(moves: &[RefMove], hides: &[CommitId]) -> Self {
        Self {
            refs: moves.to_vec(),
            hides: hides.to_vec(),
            ..Self::default()
        }
    }
}

/// Why a change was not made. The store is as it was but after `NotPutBack`.
#[derive(Debug)]
pub(super) enum NotWritten {
    /// Something the change names stands elsewhere now.
    Moved {
        dir: PathBuf,
        what: What,
    },
    Held(Holding),
    /// A step failed, and what came before it was taken back.
    PutBack(VcsError),
    /// A step failed and so did taking the rest back. The note stays, and the
    /// next call on the store tries again.
    NotPutBack {
        failed: VcsError,
        left: Box<VcsError>,
    },
}

/// What stands elsewhere than a change says.
#[derive(Debug)]
pub(super) enum What {
    Head,
    Ref,
    Staged,
    File(String),
}

/// What keeps a change from being made.
#[derive(Debug)]
pub(super) enum Holding {
    /// Git, by the checkout's `index.lock`.
    Git { dir: PathBuf },
    /// A `jj` command, by its lock on the checkout's files.
    Jj { dir: PathBuf },
    /// A file that cannot be replaced.
    File { at: PathBuf, why: String },
    /// Files no commit holds, or edits, where the change writes.
    Edits { dir: PathBuf, held: Vec<Held> },
}

impl Holding {
    /// Whether another try a moment later may find it gone.
    pub(super) fn passes(&self) -> bool {
        !matches!(self, Self::Edits { .. })
    }
}

impl NotWritten {
    pub(super) fn moved(dir: &Path, what: What) -> Self {
        let dir = dir.to_path_buf();
        Self::Moved { dir, what }
    }
}

impl From<VcsError> for NotWritten {
    /// An error met before anything was written.
    fn from(error: VcsError) -> Self {
        Self::PutBack(error)
    }
}

impl From<NotWritten> for VcsError {
    fn from(why: NotWritten) -> Self {
        match why {
            NotWritten::Moved { dir, what } => {
                let why = match what {
                    What::Head | What::Ref | What::Staged => Why::Moved,
                    What::File(path) => Why::EditsHeld(vec![Held {
                        path,
                        why: HeldWhy::EditedAndMoved,
                    }]),
                };
                VcsError::refused(dir, why)
            }
            NotWritten::Held(Holding::Git { dir }) => {
                VcsError::refused(dir, Why::Busy(crate::vcs::BusyBy::VcsMark))
            }
            NotWritten::Held(Holding::Jj { dir }) => super::failed(
                format!("write the files of {}", dir.display()),
                "a jj command is running there",
            ),
            NotWritten::Held(Holding::File { at, why }) => {
                super::failed(format!("replace {}", at.display()), why)
            }
            NotWritten::Held(Holding::Edits { dir, held }) => {
                VcsError::refused(dir, Why::EditsHeld(held))
            }
            NotWritten::PutBack(error) => error,
            NotWritten::NotPutBack { failed, left } => super::failed(
                "write to the store",
                format!(
                    "{failed:#}; and what was written of it is left for the next rwv command \
                     here to settle: {left:#}"
                ),
            ),
        }
    }
}
