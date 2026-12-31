//! What the VCS has stopped in a checkout until a person answers, by its own state
//! and nothing of rwv's.

use super::{CommitId, RawRefName};
use serde::{Deserialize, Serialize};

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
