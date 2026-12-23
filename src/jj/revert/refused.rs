//! Why an entry is not taken back.

use crate::vcs::{CommitId, Held, RawRefName, VcsError, Why};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::jj) enum Refused {
    RefMoved {
        name: String,
        at: Option<CommitId>,
    },
    /// Commits made since do not go on the branch's earlier tip.
    LaterOverlaps {
        name: String,
        commit: CommitId,
    },
    RecordChanged {
        branch: String,
    },
    CheckoutMoved {
        dir: PathBuf,
    },
    /// A checkout the entry moved is there no more.
    CheckoutRemoved {
        name: String,
    },
    /// The entry made the checkout, and it is still there.
    CheckoutMade {
        dir: PathBuf,
    },
    /// The entry removed the checkout, and one of its name was made since.
    CheckoutRemade {
        name: String,
    },
    /// The checkout is on a branch that would be deleted, or that another is
    /// to go back to.
    BranchHeld {
        branch: RawRefName,
        dir: PathBuf,
    },
    Stopped {
        dir: PathBuf,
    },
    EditsHeld {
        dir: PathBuf,
        held: Vec<Held>,
    },
    /// Files to put back, or index entries, hold something newer.
    FilesChanged {
        dir: PathBuf,
        paths: Vec<String>,
    },
    CommitGone {
        commit: CommitId,
    },
    /// The entry's own ref is gone, and the files it kept with it.
    CaptureGone {
        entry: String,
    },
    AlreadyUndone,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RefMoved { name, at: Some(at) } => write!(f, "{name} moved since, to {at}"),
            Self::RefMoved { name, at: None } => write!(f, "{name} was deleted since"),
            Self::LaterOverlaps { name, commit } => write!(
                f,
                "{name} holds {commit}, made since on what this would undo"
            ),
            Self::RecordChanged { branch } => {
                write!(f, "the record of {branch} was changed since")
            }
            Self::CheckoutMoved { dir } => {
                write!(f, "the checkout at {} moved since", dir.display())
            }
            Self::CheckoutRemoved { name } => write!(f, "checkout {name} was removed since"),
            Self::CheckoutMade { dir } => write!(
                f,
                "it made the checkout at {}, which is still there",
                dir.display()
            ),
            Self::CheckoutRemade { name } => write!(
                f,
                "it removed checkout {name}, and another of that name was made since"
            ),
            Self::BranchHeld { branch, dir } => {
                write!(f, "the checkout at {} is on {branch}", dir.display())
            }
            Self::Stopped { dir } => {
                write!(f, "an operation is stopped in {}", dir.display())
            }
            Self::EditsHeld { dir, held } => {
                write!(f, "in {}, {}", dir.display(), Why::EditsHeld(held.clone()))
            }
            Self::FilesChanged { dir, paths } => write!(
                f,
                "in {}, changed since: {}",
                dir.display(),
                paths.join(", ")
            ),
            Self::CommitGone { commit } => write!(f, "commit {commit} is not here any more"),
            Self::CaptureGone { entry } => {
                write!(f, "the files that entry {entry} kept are not here any more")
            }
            Self::AlreadyUndone => f.write_str("it is undone already"),
        }
    }
}

#[derive(Debug)]
pub(in crate::jj) enum NotReverted {
    /// Nothing was written.
    Refused(Refused),
    Failed(VcsError),
}

impl std::fmt::Display for NotReverted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(why) => write!(f, "{why}"),
            Self::Failed(e) => write!(f, "{e:#}"),
        }
    }
}

impl From<VcsError> for NotReverted {
    fn from(e: VcsError) -> Self {
        Self::Failed(e)
    }
}

impl From<Refused> for NotReverted {
    fn from(why: Refused) -> Self {
        Self::Refused(why)
    }
}
