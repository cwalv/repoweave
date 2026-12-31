//! What the VCS has stopped in a checkout until a person answers, by its own state
//! and nothing of rwv's.

use super::{CommitId, RawRefName};
use crate::tree_path::TreePath;
use crate::whose::change::{BranchAt, CheckoutAt, StoreAt};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

/// Of a stop that a kill took part of away, what is left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Stop {
    Rebase {
        /// The branch it moves in the end, and where that stood.
        branch: Option<RawRefName>,
        began: Option<CommitId>,
        onto: Option<CommitId>,
        /// The commit it can't go on with.
        at: Option<CommitId>,
    },
    Merge {
        with: Vec<CommitId>,
    },
    Pick {
        /// Where HEAD stood, for one of several commits.
        began: Option<CommitId>,
        at: Option<CommitId>,
    },
    /// By the name a person ends it by. rwv starts none, and ends none.
    Other(String),
}

/// One command that takes part of a stop away, in the order they run. What it's known
/// by goes last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forget {
    /// All that isn't a rebase's own.
    Picked,
    RebaseHead,
    Rebase,
}

impl Stop {
    pub fn name(&self) -> &str {
        match self {
            Self::Rebase { .. } => "rebase",
            Self::Merge { .. } => "merge",
            Self::Pick { .. } => "cherry-pick",
            Self::Other(name) => name,
        }
    }

    pub fn forget(&self) -> &'static [Forget] {
        match self {
            Self::Rebase { .. } => &[Forget::Picked, Forget::RebaseHead, Forget::Rebase],
            Self::Merge { .. } | Self::Pick { .. } => &[Forget::Picked],
            Self::Other(_) => &[],
        }
    }

    /// Whether it's `whole`, or what is left of that.
    pub fn is_of(&self, whole: &Self) -> bool {
        fn is<T: PartialEq>(rest: &Option<T>, whole: &Option<T>) -> bool {
            rest.is_none() || rest == whole
        }
        match (self, whole) {
            (
                Self::Rebase {
                    branch,
                    began,
                    onto,
                    at,
                },
                Self::Rebase {
                    branch: of_branch,
                    began: of_began,
                    onto: of_onto,
                    at: of_at,
                },
            ) => is(branch, of_branch) && is(began, of_began) && is(onto, of_onto) && is(at, of_at),
            (
                Self::Pick { began, at },
                Self::Pick {
                    began: of_began,
                    at: of_at,
                },
            ) => is(began, of_began) && is(at, of_at),
            _ => self == whole,
        }
    }
}

/// How a checkout stands beside its commit, whatever is stopped in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Midst {
    pub store: StoreAt,
    /// `None` where HEAD is on no branch.
    pub on: Option<RawRefName>,
    /// What HEAD is at, `None` where that is a branch that isn't there.
    pub at: Option<CommitId>,
    pub stop: Option<Stop>,
    pub unresolved: BTreeSet<TreePath>,
    pub staged: BTreeSet<TreePath>,
    /// The tracked files that aren't as the index has them.
    pub edited: BTreeSet<TreePath>,
    pub untracked: BTreeSet<TreePath>,
}

/// The paths at which files that aren't staged are looked at, all where it's `None`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Looks {
    pub edited: Option<BTreeSet<TreePath>>,
    pub untracked: Option<BTreeSet<TreePath>>,
}

impl Looks {
    pub const ALL: Self = Self {
        edited: None,
        untracked: None,
    };

    pub const AT_NONE: Self = Self {
        edited: Some(BTreeSet::new()),
        untracked: Some(BTreeSet::new()),
    };
}

/// What the VCS is to do in a checkout by itself, until it's through or a person has
/// to answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub at: CheckoutAt,
    pub store: StoreAt,
    pub branch: RawRefName,
    /// The branch's tip, which it's to begin at.
    pub from: CommitId,
    pub does: Work,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Work {
    /// Of what the branch has beyond `base`.
    Rebase {
        onto: CommitId,
        base: CommitId,
    },
    Merge {
        with: CommitId,
        message: String,
    },
    Pick {
        commits: Vec<CommitId>,
    },
}

impl Start {
    pub fn branch_at(&self) -> BranchAt {
        BranchAt {
            store: self.store.clone(),
            branch: self.branch.clone(),
        }
    }

    /// Whether `stop` is this one's, waiting for an answer.
    pub fn stops_as(&self, stop: &Stop) -> bool {
        match (stop, &self.does) {
            (
                Stop::Rebase {
                    branch,
                    began,
                    onto,
                    at: Some(_),
                },
                Work::Rebase { onto: to, .. },
            ) => {
                branch.as_ref() == Some(&self.branch)
                    && began.as_ref() == Some(&self.from)
                    && onto.as_ref() == Some(to)
            }
            (Stop::Merge { with }, Work::Merge { with: of, .. }) => with[..] == [of.clone()],
            (Stop::Pick { at: Some(at), .. }, Work::Pick { commits }) => commits.contains(at),
            _ => false,
        }
    }
}

impl fmt::Display for Start {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (branch, at) = (&self.branch, self.at.0.display());
        match &self.does {
            Work::Rebase { onto, .. } => {
                write!(f, "have git rebase {branch} onto {} in {at}", onto.short())
            }
            Work::Merge { with, .. } => {
                write!(f, "have git merge {} into {branch} in {at}", with.short())
            }
            Work::Pick { commits } => {
                let picked: Vec<_> = commits.iter().map(CommitId::short).collect();
                let picked = picked.join(" ");
                write!(f, "have git cherry-pick {picked} onto {branch} in {at}")
            }
        }
    }
}
