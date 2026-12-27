//! Abort's write: every checkout and branch an operation moved, put back
//! to the starting state it filed, keeping first whatever that discards.

use super::{
    first_few, BackupWitness, BusyBy, Checkout, CheckoutView, CommitId, Effect, Operation,
    RawRefName, RecordKey, StoppedKind,
};
use crate::op_state::SavepointKey;
use std::path::PathBuf;

/// One thing abort puts back, with what the operation's journal and records
/// say it wrote there.
#[derive(Debug, Clone)]
pub struct RestoreTarget {
    pub what: RestoreWhat,
    /// The key its starting state is filed under. One plan may hold targets of
    /// several keys, so a checkout switched off a branch under one frees
    /// that branch for a move filed under another.
    pub key: SavepointKey,
    /// Every tip the journal's intents and the records name as this
    /// operation's: a target standing at one of them is the operation's to
    /// move back, at any other it is foreign.
    pub wrote: Vec<CommitId>,
    /// A stop standing here is the operation's own when its record key is
    /// this one; only such a stop is canceled.
    pub own_stop: Option<RecordKey>,
}

#[derive(Debug, Clone)]
pub enum RestoreWhat {
    Checkout {
        checkout: Checkout,
        seen: Box<CheckoutView>,
        /// Where the operation's own recorded move left the checkout
        /// attached; `None` where it recorded none. A checkout attached as
        /// neither this nor its starting state was attached by someone else, and
        /// is left where it stands.
        left: Option<Attached>,
    },
    Branch(RawRefName),
}

/// How a checkout is attached: on a branch, or detached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attached {
    Branch(RawRefName),
    Detached,
}

impl Attached {
    pub fn of(view: &CheckoutView) -> Self {
        match view.on.branch() {
            Some(branch) => Self::Branch(branch.clone()),
            None => Self::Detached,
        }
    }
}

/// What restoring each target would do, read without writing. Only
/// [`StoreOps::plan_restore`](super::StoreOps::plan_restore) makes one.
#[derive(Debug, Clone)]
pub struct RestorePlan {
    pub lines: Vec<(RestoreWhat, RestoreLine)>,
    pub(crate) steps: Vec<RestoreStep>,
}

/// What the backend carries out for one line.
#[derive(Debug, Clone)]
pub(crate) enum RestoreStep {
    Checkout {
        key: SavepointKey,
        plan: super::CheckoutRestorePlan,
        wrote: Vec<CommitId>,
    },
    Branch(SavepointKey, super::RefSavepoint, super::RefRestorePlan),
    Nothing,
}

/// A repository that stands where files would be written, and what would be lost
/// with its folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryInTheWay {
    pub at: PathBuf,
    pub lost: LostWithIt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LostWithIt {
    Commits,
    /// No commit is in it yet.
    Files,
    /// The edits and new files in a submodule whose commits stay, and the
    /// ignored files beside them.
    Edits {
        paths: Vec<String>,
        ignored: Vec<String>,
    },
    /// The ignored files in a submodule whose commits stay, which has no edits;
    /// the command `deleted_by` deletes them.
    Ignored {
        paths: Vec<String>,
        deleted_by: String,
    },
    /// The commits of a submodule that lie in its folder; the command `moved_by`
    /// moves them into the repository around it.
    SubmodulesCommits {
        moved_by: String,
    },
}

impl RepositoryInTheWay {
    /// What clears the way.
    pub fn way_out(&self) -> String {
        let at = self.at.display();
        match &self.lost {
            LostWithIt::Commits | LostWithIt::Files => format!("move {at} out of the way"),
            LostWithIt::Edits { paths, ignored } => {
                let beside = match &ignored[..] {
                    [] => String::new(),
                    some => format!(
                        "; move away what you need of its ignored files ({})",
                        first_few(some)
                    ),
                };
                format!(
                    "commit the edits and new files in {at} ({}), or move them away{beside}",
                    first_few(paths)
                )
            }
            LostWithIt::Ignored { deleted_by, .. } => format!(
                "move away what you need of the ignored files in {at}; this deletes the rest: \
                 {deleted_by}"
            ),
            LostWithIt::SubmodulesCommits { moved_by } => {
                format!("move its commits into the repository around it: {moved_by}")
            }
        }
    }
}

impl std::fmt::Display for RepositoryInTheWay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let at = self.at.display();
        let lost = match &self.lost {
            LostWithIt::Commits => "commits",
            LostWithIt::Files => "files",
            LostWithIt::Edits { paths, ignored } => {
                write!(
                    f,
                    "the submodule at {at} has edits or new files that no commit holds ({}), and \
                     they would be lost; commit them there or move them away first",
                    first_few(paths)
                )?;
                return match &ignored[..] {
                    [] => Ok(()),
                    some => write!(
                        f,
                        "; its ignored files ({}) would be lost too: move away what you need",
                        first_few(some)
                    ),
                };
            }
            LostWithIt::Ignored { paths, deleted_by } => {
                return write!(
                    f,
                    "the submodule at {at} has files that no commit holds, ignored ones only: {} \
                     ({}), and they would be lost; move away what you need first; this deletes the \
                     rest: {deleted_by}",
                    paths.len(),
                    first_few(paths)
                )
            }
            LostWithIt::SubmodulesCommits { moved_by } => {
                return write!(
                    f,
                    "the commits of the submodule at {at} lie in its own folder and would be lost \
                     with it; this moves them into the repository around it: {moved_by}"
                )
            }
        };
        write!(
            f,
            "a repository of its own stands at {at}, and its {lost} would be lost; it has to be moved \
             out of the way first"
        )
    }
}

impl From<RepositoryInTheWay> for super::VcsError {
    fn from(repository: RepositoryInTheWay) -> Self {
        Self::Failed {
            what: format!("write over {}", repository.at.display()),
            detail: repository.to_string(),
            ran: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreLine {
    /// At its starting state already.
    Untouched,
    NoSavepoint,
    CheckoutGone,
    /// At a tip the operation wrote: moved back, the tip it leaves kept.
    MoveBack {
        from: CommitId,
        to: CommitId,
    },
    /// On another branch, or detached where it was attached or the reverse:
    /// put back where the starting state was taken, the branch it leaves
    /// unmoved; `then` is that checkout's own line.
    SwitchBack {
        off: Option<RawRefName>,
        then: Box<RestoreLine>,
    },
    /// The operation's own stop: the operation's tip and edits kept, then
    /// the VCS's cancel; `then` is the line of where it returns.
    Cancel {
        stopped: StoppedKind,
        then: Box<RestoreLine>,
    },
    /// A stop that is not the operation's, where the checkout needs no
    /// move: left as it is, standing at `at`.
    LeaveStopped {
        stopped: StoppedKind,
        at: Option<CommitId>,
    },
    /// A stop that is not the operation's, standing on a tip the operation
    /// wrote: the checkout cannot be moved back while it stands, so abort
    /// moves nothing until it is ended.
    StoppedInTheWay {
        stopped: StoppedKind,
    },
    /// Abort moves nothing until the repository stands elsewhere.
    RepositoryInTheWay(RepositoryInTheWay),
    /// At a tip neither the starting state nor the operation names: left.
    Foreign {
        at: Option<CommitId>,
    },
    /// Off the branch its starting state names, which is gone or held by another
    /// checkout: left.
    CannotSwitchBack {
        branch: RawRefName,
        held_at: Vec<PathBuf>,
    },
    /// An rwv write there was cut short: `recover` first. `key` is the
    /// operation record it was a step of, if any.
    Interrupted {
        operation: Operation,
        key: Option<crate::vcs::RecordKey>,
    },
    /// A live call or the VCS holds it: abort refuses this target.
    Busy(BusyBy),
}

/// What abort may destroy beyond the plan's own lines.
#[derive(Debug, Clone, Default)]
pub struct RestoreConsent {
    /// Checkouts whose stop, not the operation's own, the operator gave up
    /// by name: canceled as an own stop is.
    pub cancel_stopped: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct Restored {
    pub lines: Vec<(RestoreWhat, LineOutcome)>,
    /// Each restored checkout's view after.
    pub views: Vec<(PathBuf, CheckoutView)>,
    pub effect: Effect,
    pub kept: Vec<BackupWitness>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineOutcome {
    /// Carried out as planned.
    Done(RestoreLine),
    /// The target no longer held what its line expected: nothing written.
    Changed { now: Option<CommitId> },
    /// The VCS refused its own cancel, saying `why`; what was kept first is
    /// in `kept`.
    CancelRefused { why: String },
}
