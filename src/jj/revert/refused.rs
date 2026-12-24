//! Why an entry is not taken back.

use super::{HEADS, REMOTES};
use crate::vcs::{CommitId, Held, RawRefName, VcsError, Why};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refused {
    RefMoved {
        name: String,
        at: Option<CommitId>,
    },
    /// Commits made since do not go on the branch's earlier tip.
    LaterOverlaps {
        name: String,
        commit: CommitId,
    },
    /// A commit made since, which would go along as a copy, is on another
    /// branch too.
    LaterShared {
        name: String,
        commit: CommitId,
        by: String,
    },
    Published {
        name: String,
        remote: String,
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
    /// The checkout is to go, and what no commit has would go with it.
    HoldsEdits {
        dir: PathBuf,
        paths: Vec<String>,
    },
    /// The checkout is to go. Its making was cut short, and files were put
    /// there since.
    NotFinished {
        dir: PathBuf,
        paths: Vec<String>,
    },
    CommitGone {
        commit: CommitId,
    },
    AlreadyUndone,
    /// Commits made on a branch since, each with its subject, on top of what
    /// the entry left it at.
    BuiltOn {
        name: String,
        commits: Vec<String>,
    },
}

fn branch(name: &str) -> &str {
    name.strip_prefix(HEADS).unwrap_or(name)
}

impl Refused {
    /// What clears it, where that is not plain from what it says.
    pub(in crate::jj) fn way(&self) -> Option<String> {
        let at = |dir: &PathBuf| crate::workspace::quoted(dir);
        Some(match self {
            Self::RefMoved { at: Some(_), .. }
            | Self::RecordChanged { .. }
            | Self::BuiltOn { .. } => {
                "undo first what changed it: `rwv undo --list` names each verb that has an entry"
                    .to_owned()
            }
            Self::CheckoutMoved { .. } => "put it back on the branch it was on, or undo first \
                                           the verb that moved it, where `rwv undo --list` has it"
                .to_owned(),
            Self::RefMoved { name, at: None } => {
                format!("make the branch {} again where it was", branch(name))
            }
            Self::LaterOverlaps { commit, .. } | Self::LaterShared { commit, .. } => format!(
                "undo first what put {} there: `rwv undo --list` names each verb that has an \
                 entry",
                commit.short()
            ),
            Self::Published { .. } => {
                "what others have is taken out by a new commit: git's own `git revert` makes one"
                    .to_owned()
            }
            Self::BranchHeld { dir, .. } => {
                format!("switch {} to another branch", at(dir))
            }
            Self::Stopped { dir } => format!(
                "finish or abort the operation there: `git -C {} status` names it",
                at(dir)
            ),
            Self::EditsHeld { dir, .. } | Self::HoldsEdits { dir, .. } => {
                format!("commit those files in {}, or move them away", at(dir))
            }
            Self::NotFinished { .. }
            | Self::CheckoutRemoved { .. }
            | Self::CheckoutMade { .. }
            | Self::CheckoutRemade { .. }
            | Self::CommitGone { .. }
            | Self::AlreadyUndone => return None,
        })
    }
}

impl Refused {
    pub(in crate::jj) fn is_built_since(&self) -> bool {
        matches!(self, Self::RecordChanged { .. } | Self::BuiltOn { .. })
    }

    /// Whether this is what somebody else moved or made since, which an undo
    /// that was never finished leaves where it stands, and not something of
    /// the undo's own that it cannot put back.
    pub(in crate::jj) fn is_somebody_elses(&self) -> bool {
        match self {
            Self::RefMoved { .. }
            | Self::LaterOverlaps { .. }
            | Self::LaterShared { .. }
            | Self::CheckoutMoved { .. }
            | Self::CheckoutRemoved { .. }
            | Self::CheckoutRemade { .. } => true,
            Self::Published { .. }
            | Self::RecordChanged { .. }
            | Self::CheckoutMade { .. }
            | Self::BranchHeld { .. }
            | Self::Stopped { .. }
            | Self::EditsHeld { .. }
            | Self::HoldsEdits { .. }
            | Self::NotFinished { .. }
            | Self::CommitGone { .. }
            | Self::BuiltOn { .. }
            | Self::AlreadyUndone => false,
        }
    }

    /// What an undo that was never finished says of what it left where
    /// somebody else moved it.
    pub(in crate::jj) fn left_standing(&self) -> String {
        match self {
            Self::RefMoved { name, at: Some(at) } => {
                format!(
                    "{} was moved since, to {}, and stays there",
                    branch(name),
                    at.short()
                )
            }
            Self::RefMoved { name, at: None } => {
                format!("{} was deleted since, and stays so", branch(name))
            }
            other => format!("{other}, and stays there"),
        }
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RefMoved { name, at: Some(at) } => {
                write!(f, "{} moved since, to {}", branch(name), at.short())
            }
            Self::RefMoved { name, at: None } => {
                write!(f, "{} was deleted since", branch(name))
            }
            Self::LaterOverlaps { name, commit } => write!(
                f,
                "{} holds {}, made since on what this would undo, and it does not apply without \
                 that",
                branch(name),
                commit.short()
            ),
            Self::LaterShared { name, commit, by } => write!(
                f,
                "{} holds {}, made since, and {} holds it too",
                branch(name),
                commit.short(),
                branch(by)
            ),
            Self::Published {
                name,
                remote,
                commit,
            } => write!(
                f,
                "{} holds {}, which {} has too, so the next pull would bring it back",
                branch(name),
                commit.short(),
                remote.strip_prefix(REMOTES).unwrap_or(remote)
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
            Self::HoldsEdits { dir, paths } => write!(
                f,
                "it made the checkout at {}, which now holds edits: {}",
                dir.display(),
                paths.join(", ")
            ),
            Self::NotFinished { dir, paths } => write!(
                f,
                "the checkout at {}, whose making was cut short, holds what was put there since: \
                 {}. Move that out of it, and run the command again",
                dir.display(),
                paths.join(", ")
            ),
            Self::CommitGone { commit } => {
                write!(f, "commit {} is not here any more", commit.short())
            }
            Self::AlreadyUndone => f.write_str("it is undone already"),
            Self::BuiltOn { name, commits } => {
                let count = match commits.len() {
                    1 => "1 commit".to_owned(),
                    n => format!("{n} commits"),
                };
                let (name, commits) = (branch(name), commits.join(", "));
                write!(f, "{name} has {count} made since on top of it: {commits}")
            }
        }
    }
}

#[derive(Debug)]
pub(in crate::jj) enum NotReverted {
    /// Nothing was written.
    Refused(Vec<Refused>),
    Failed(VcsError),
}

impl std::fmt::Display for NotReverted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(why) => {
                let why: Vec<_> = why.iter().map(Refused::to_string).collect();
                f.write_str(&why.join("; "))
            }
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
        Self::Refused(vec![why])
    }
}
