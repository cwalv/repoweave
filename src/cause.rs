//! What a step of a verb failed on: the backend's failure, or a reading of
//! core's own of what the backend reported, which no backend makes.

use crate::path_spelling::WirePath;
use crate::vcs::{CommitId, ConflictOp, VcsError, VcsErrorKind, VcsErrorOutput};
use std::fmt;
use std::path::PathBuf;

#[derive(Debug)]
pub enum Cause {
    Vcs(VcsError),
    /// An integration stopped on conflicts, leaving `repo` stopped in `op`
    /// for the operator to resolve and continue.
    Conflicted {
        repo: PathBuf,
        op: ConflictOp,
        /// What the VCS said as it stopped, beyond its own account of the
        /// conflicts.
        vcs_said: Option<String>,
    },
    /// The checkout holds no record of where it last stood, so a move of its
    /// branch cannot be told from edits. `turn_on` is the backend's line that
    /// turns its recording on, where the VCS is set never to record it.
    Unrecorded {
        repo: PathBuf,
        turn_on: Option<String>,
    },
    /// The checkout's branch was moved from where the checkout last stood to
    /// a commit that does not contain it, by a move the checkout did not
    /// make, so what it holds cannot be told from edits.
    Rewritten {
        repo: PathBuf,
        stood_at: CommitId,
        head: CommitId,
    },
    /// The checkout took part of its branch's move by something its history
    /// does not show, and `paths` still hold the commit it moved from, which
    /// cannot be told from a return to that commit.
    TakenInPart {
        repo: PathBuf,
        paths: Vec<String>,
    },
}

impl From<VcsError> for Cause {
    fn from(e: VcsError) -> Self {
        Self::Vcs(e)
    }
}

impl Cause {
    pub fn kind(&self) -> VcsErrorKind {
        match self {
            Self::Vcs(e) => e.kind(),
            Self::Conflicted { .. } => VcsErrorKind::RebaseConflict,
            Self::Unrecorded { .. } => VcsErrorKind::CheckoutUnrecorded,
            Self::Rewritten { .. } => VcsErrorKind::BranchRewritten,
            Self::TakenInPart { .. } => VcsErrorKind::MoveTakenInPart,
        }
    }

    /// The backend's failure this is, where it is one.
    pub fn vcs(&self) -> Option<&VcsError> {
        match self {
            Self::Vcs(e) => Some(e),
            _ => None,
        }
    }
}

impl From<&Cause> for VcsErrorOutput {
    fn from(c: &Cause) -> Self {
        match c {
            Cause::Vcs(e) => e.into(),
            Cause::Conflicted { repo, op, .. } => Self::RebaseConflict {
                repo: WirePath::of(repo),
                op: *op,
            },
            Cause::Unrecorded { repo, turn_on } => Self::CheckoutUnrecorded {
                repo: WirePath::of(repo),
                recording_off: turn_on.is_some(),
            },
            Cause::Rewritten {
                repo,
                stood_at,
                head,
            } => Self::BranchRewritten {
                repo: WirePath::of(repo),
                stood_at: stood_at.to_string(),
                head: head.to_string(),
            },
            Cause::TakenInPart { repo, paths } => Self::MoveTakenInPart {
                repo: WirePath::of(repo),
                paths: paths.clone(),
            },
        }
    }
}

impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Vcs(e) => e.fmt(f),
            Self::Conflicted { repo, op, vcs_said } => write!(
                f,
                "{op:?} in {} hit a conflict{}; resolve and continue, or abort to roll back",
                repo.display(),
                vcs_said
                    .as_ref()
                    .map(|said| format!(" (the merge said: {said})"))
                    .unwrap_or_default()
            ),
            Self::Unrecorded {
                repo,
                turn_on: None,
            } => write!(
                f,
                "the VCS holds no record of where this checkout of {} last stood, so rwv \
                 cannot tell drift from edits; where none of the differences is the branch's \
                 move reversed, `rwv doctor --fix --take-files-as-edits` records that the files \
                 stand on the branch's tip, so every difference reads as an edit; otherwise \
                 setting every difference aside makes the VCS record where the checkout stands \
                 and ends this, and where every difference is yours, taking back what was set \
                 aside brings them back as edits",
                repo.display()
            ),
            Self::Unrecorded {
                repo,
                turn_on: Some(turn_on),
            } => write!(
                f,
                "the VCS is set never to record where this checkout of {} stands, so rwv \
                 cannot tell drift from edits; run the {turn_on} to let it record it, after which \
                 `rwv doctor --fix --take-files-as-edits` records that the files stand on the \
                 branch's tip where none of the differences is the branch's move reversed, and \
                 otherwise setting every difference aside ends this, and taking back what was \
                 set aside brings the differences back as edits",
                repo.display()
            ),
            Self::Rewritten {
                repo,
                stood_at,
                head,
            } => write!(
                f,
                "the branch of {} was moved from {} to {}, a commit that does not contain {}, \
                 by a move this checkout did not make, so rwv cannot tell what it holds from \
                 edits; where none of the differences is yours, setting them aside leaves it at \
                 {} and ends this",
                repo.display(),
                stood_at.short(),
                head.short(),
                stood_at.short(),
                head.short()
            ),
            Self::TakenInPart { repo, paths } => write!(
                f,
                "{} took part of its branch's move by something its history does not show, and \
                 these files still hold the commit it moved from, which rwv cannot tell from a \
                 return to it: {}; setting the differences aside leaves its files matching what it stands on \
                 and ends this",
                repo.display(),
                paths.join(", ")
            ),
        }
    }
}

impl std::error::Error for Cause {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Vcs(e) => Some(e),
            _ => None,
        }
    }
}
