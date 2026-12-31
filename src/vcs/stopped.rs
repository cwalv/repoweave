//! What the VCS has stopped in a checkout until a person answers, by its own state
//! and nothing of rwv's.

use super::{CommitId, RawRefName};
use crate::tree_path::TreePath;
use crate::whose::change::{BranchAt, CheckoutAt, StoreAt};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

/// Of one that is being taken away what is left of it: that still has to be told from
/// one a person began since, for a pick that turns out empty stops with the index as it
/// was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stop {
    pub kind: Kind,
    /// The branch that a rebase moves in the end.
    pub branch: Option<RawRefName>,
    /// Where that, or HEAD at the first of several picks, stood.
    pub began: Option<CommitId>,
    /// What a rebase goes onto.
    pub onto: Option<CommitId>,
    /// The commits it can't go on with.
    pub at: Vec<CommitId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Rebase,
    Merge,
    Pick,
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
        match &self.kind {
            Kind::Rebase => "rebase",
            Kind::Merge => "merge",
            Kind::Pick => "cherry-pick",
            Kind::Other(name) => name,
        }
    }

    pub fn forget(&self) -> &'static [Forget] {
        match self.kind {
            Kind::Rebase => &[Forget::Picked, Forget::RebaseHead, Forget::Rebase],
            Kind::Merge | Kind::Pick => &[Forget::Picked],
            Kind::Other(_) => &[],
        }
    }

    /// Whether it's `whole`, or what is left of that.
    pub fn is_of(&self, whole: &Self) -> bool {
        self.kind == whole.kind
            && (self.branch.is_none() || self.branch == whole.branch)
            && (self.began.is_none() || self.began == whole.began)
            && (self.onto.is_none() || self.onto == whole.onto)
            && (self.at.is_empty() || self.at == whole.at)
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
        match (&stop.kind, &self.does) {
            (Kind::Rebase, Work::Rebase { onto, .. }) => {
                stop.branch.as_ref() == Some(&self.branch)
                    && stop.began.as_ref() == Some(&self.from)
                    && stop.onto.as_ref() == Some(onto)
                    && !stop.at.is_empty()
            }
            (Kind::Merge, Work::Merge { with, .. }) => stop.at[..] == [with.clone()],
            (Kind::Pick, Work::Pick { commits }) => {
                stop.at.first().is_some_and(|at| commits.contains(at))
            }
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
