//! Moving a checkout, committing in it, and recovering one of rwv's own
//! writes that a kill or a failed step cut short.

use super::{
    BackupName, BackupWitness, BusyBy, CheckoutView, CommitId, Effect, FoundBranch, Hold,
    RawRefName, RecordKey, Spelled, StoreView, Unknown,
};
use crate::alignment::Departure;
use crate::tree_path::TreePath;
use std::path::PathBuf;

/// Where a bring puts the checkout.
#[derive(Debug, Clone)]
pub enum BringTo {
    /// A `Behind` checkout, a set-back one, or under `SetAside` an `Unknown`
    /// one: onto its branch's tip.
    BranchTip { edits: EditsPolicy },
    /// The branch the checkout is on, and its files, moved to `to`, as
    /// `warrant` allows: a fast-forward, or a move off a tip a restore point in this
    /// store holds.
    Advance {
        to: CommitId,
        warrant: super::MoveWarrant,
    },
    /// Stand on another branch, created at its start where it is absent.
    Switch {
        branch: FoundBranch,
        departure: Departure,
    },
    /// Stand on `at`, off any branch.
    Detach { at: CommitId, departure: Departure },
    /// Record that the files stand on the tip, so every difference reads as
    /// an edit.
    TakeFilesAsEdits,
    /// The branch the checkout is on, moved to `to`, a rewrite of its tip
    /// that the record under `key` names, with the files brought along in
    /// the same step.
    Rewritten { to: CommitId, key: super::RecordKey },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditsPolicy {
    Refuse,
    Carry,
    SetAside,
}

/// What a bring would write, read without writing. Only
/// [`CheckoutOps::plan_bring`](super::CheckoutOps::plan_bring) makes one.
#[derive(Debug, Clone)]
pub struct BringPlan {
    pub(crate) seen: CheckoutView,
    pub(crate) to: BringTo,
    pub(crate) from: Option<CommitId>,
    pub(crate) target: Option<CommitId>,
    /// The branch a set-back checkout's record names, which the bring
    /// attaches it to.
    pub(crate) set_back: Option<RawRefName>,
    pub writes: Vec<String>,
    /// Paths the bring would not write as planned; under
    /// [`EditsPolicy::Refuse`] a plan holding any is refused by the bring.
    pub held: Vec<Held>,
    /// New files with the very bytes the move brings.
    pub(crate) same: Vec<String>,
}

impl BringPlan {
    pub fn to(&self) -> &BringTo {
        &self.to
    }

    /// The commit the files stand on now, as the plan read it.
    pub fn from(&self) -> Option<&CommitId> {
        self.from.as_ref()
    }

    /// The commit the files stand on after the bring.
    pub fn target(&self) -> Option<&CommitId> {
        self.target.as_ref()
    }
}

/// What stands on the paths a move of a checkout writes, and isn't simply as
/// the commit it stands on has it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OnTheWay {
    /// The move is refused over these.
    pub held: Vec<Held>,
    /// Unmerged paths whose file is byte for byte as the commit the move starts
    /// from has it. The move loses nothing there, but an engine may not move
    /// over them.
    pub unmerged: Vec<String>,
    /// Files rwv generates, changed since, which are kept and then written.
    pub generated: Vec<String>,
    /// Files as rwv itself left them, in no commit yet, which are written
    /// unasked.
    pub rwvs: Vec<String>,
    /// New files with the very bytes the move brings.
    pub same: Vec<TreePath>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub path: String,
    pub why: HeldWhy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldWhy {
    EditedAndMoved,
    InTheWay,
    /// Something ignored is in the way.
    Ignored,
    /// A repository is, which would lose something.
    Repository,
    NotCompared,
    Unresolved,
    TakenInPart,
}

#[derive(Debug, Clone)]
pub struct Brought {
    pub view: CheckoutView,
    pub effect: Effect,
    pub wrote: Vec<String>,
    pub edits: EditsOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditsOutcome {
    None,
    /// One entry per carry; several when the branch moved on.
    Carried {
        carries: Vec<Carried>,
        held: Option<Hold>,
    },
    SetAside {
        backup: BackupName,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carried {
    pub branch: RawRefName,
    /// The commit the edits were made on.
    pub from: CommitId,
    /// The commit they were carried onto.
    pub stands_on: CommitId,
    pub conflicts: Vec<super::Conflict>,
    pub kept_in_backup: Vec<KeptVersion>,
    /// The whole state before this carry.
    pub backup: BackupName,
    /// What a finish replaced.
    pub finish_backup: Option<BackupName>,
    /// What the VCS wrote as it merged the edits, beside its own record of
    /// the merge, verbatim: a merge driver's error, for one. Empty where it
    /// wrote nothing.
    pub vcs_said: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptVersion {
    pub path: String,
    pub version: Version,
    pub derived: bool,
}

/// The file, or the version recorded for the next commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    Working,
    NextCommit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitWhat {
    Paths(Vec<String>),
    AllEdits,
    /// Conclude the [`Conclude::ByCore`](super::Conclude::ByCore) merge or
    /// copy standing under the same key, with what stands in the
    /// next-commit record.
    Composed,
}

#[derive(Debug, Clone)]
pub struct Committed {
    /// The commit made; `None` only where `CommitWhat::Composed` concluded
    /// a copy that held no change: no commit is made and the record reads
    /// the copy as dropped.
    pub id: Option<CommitId>,
    pub view: CheckoutView,
    pub effect: Effect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecoverHow {
    /// Finish the interrupted write, or put it back where it cannot finish.
    Resolve,
    /// Leave the checkout as it stands, keeping what the marker names.
    Abandon,
}

#[derive(Debug, Clone)]
pub enum Recovered {
    Finished {
        view: CheckoutView,
        effect: Effect,
        outcome: Option<EditsOutcome>,
        kept: Vec<BackupWitness>,
    },
    /// Nothing of the write stood; the verb plans again.
    NothingWritten { view: CheckoutView },
    /// A stop recorded, or the VCS's own step cut short and left for the
    /// operator.
    LeftStopped { view: CheckoutView, effect: Effect },
    Abandoned {
        view: CheckoutView,
        effect: Effect,
        kept: Vec<BackupWitness>,
    },
}

impl Recovered {
    pub fn view(&self) -> &CheckoutView {
        match self {
            Self::Finished { view, .. }
            | Self::NothingWritten { view }
            | Self::LeftStopped { view, .. }
            | Self::Abandoned { view, .. } => view,
        }
    }
}

/// A conflict in rwv's terms: `yours` the branch the checkout is on,
/// `incoming` the side taken in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub path: String,
    pub kind: super::ConflictKind,
    /// Each side's content where it has one: the merge base, the checkout's
    /// branch, and what is taken in.
    pub base: Option<Vec<u8>>,
    pub yours: Option<Vec<u8>>,
    pub incoming: Option<Vec<u8>>,
}

/// What one of this seam's writes left under a [`RecordKey`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpRecord {
    pub key: RecordKey,
    pub done: Option<Outcome>,
    pub stop: Option<Hold>,
    pub vcs_stop: Option<super::VcsStop>,
}

/// What a finished write did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Brought {
        stands_on: CommitId,
        wrote: Vec<String>,
        edits: EditsOutcome,
    },
    Committed {
        id: CommitId,
    },
    Integrated {
        tip: CommitId,
        rewrites: super::Rewrites,
        /// Paths of derived content the integration resolved to the
        /// incoming side, dropping the branch's own version.
        derived_resolved: Vec<String>,
    },
}

/// A write that refused. Nothing was written unless `effect` says what was.
#[derive(Debug, Clone)]
pub struct Refusal {
    pub why: Why,
    /// What the backend read when it refused, for core to use in place of
    /// its own view.
    pub now: Option<Now>,
    pub effect: Option<Effect>,
}

#[derive(Debug, Clone)]
pub enum Now {
    Checkout(Box<CheckoutView>),
    Store(Box<StoreView>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// What the write depends on is not what the caller saw.
    Moved,
    HeldBy(PathBuf),
    Stopped,
    Interrupted,
    Busy(BusyBy),
    EditsHeld(Vec<Held>),
    NotFastForward,
    /// A hook the VCS runs refused it, saying `said`.
    HookRefused {
        said: String,
    },
    StandingUnknown(Unknown),
    Rewritten {
        files_at: CommitId,
        tip: CommitId,
    },
    Replaced,
    Unsupported,
    /// The VCS is told to leave this path out of the checkout.
    LeftOut {
        path: crate::tree_path::TreePath,
    },
    /// The write is done, and a step after it failed: what the VCS said. The
    /// refusal's effect is what the write did.
    Unfinished(String),
    /// Removing the checkout would remove what these stores in it hold.
    HoldsNested(Vec<super::NestedHolds>),
    /// The spelling names different commits by different meanings.
    Ambiguous {
        spelled: Spelled,
        meanings: Vec<Meaning>,
    },
}

/// One thing a spelling can mean: a name the VCS spells in full, and the
/// commit it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meaning {
    pub spelling: String,
    pub commit: CommitId,
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Moved => f.write_str("it moved since it was read"),
            Self::HeldBy(dir) => write!(f, "the checkout at {} holds the branch", dir.display()),
            Self::Stopped => f.write_str("an operation is stopped there"),
            Self::Interrupted => f.write_str("an rwv write there was interrupted"),
            Self::Busy(BusyBy::Rwv { holder, .. }) if holder.pid == 0 => {
                f.write_str("another rwv call is writing it")
            }
            Self::Busy(BusyBy::Rwv { operation, holder }) => write!(
                f,
                "another rwv call ({operation:?}, pid {} on {}) is writing it",
                holder.pid, holder.host
            ),
            Self::Busy(BusyBy::LeftRunning { process, .. }) => write!(
                f,
                "the VCS process {process}, which a killed rwv command started, still runs there; \
                 wait until it has ended, or end it (`kill {process}`), and run this again"
            ),
            Self::Busy(BusyBy::VcsMark) => f.write_str("the VCS marks it in use"),
            Self::Busy(BusyBy::Run {
                cut_short: true, ..
            }) => f.write_str("an rwv call was cut short as it wrote there"),
            Self::Busy(BusyBy::Run { holder, .. }) => write!(
                f,
                "another rwv call (pid {} on {}) is writing it",
                holder.pid, holder.host
            ),
            Self::EditsHeld(held) => {
                let paths: Vec<&str> = held.iter().map(|h| h.path.as_str()).collect();
                write!(
                    f,
                    "edits stand on paths it would write: {}",
                    paths.join(", ")
                )
            }
            Self::NotFastForward => f.write_str("the move is not a fast-forward"),
            Self::LeftOut { path, .. } => write!(f, "the VCS is told to leave {path} out"),
            Self::HookRefused { said } => write!(f, "a hook refused it: {}", said.trim()),
            Self::StandingUnknown(_) => {
                f.write_str("edits there cannot be told from a past move's residue")
            }
            Self::Rewritten { files_at, tip } => write!(
                f,
                "its branch moved from {} to {}, which does not contain it",
                files_at.short(),
                tip.short()
            ),
            Self::Replaced => f.write_str("the checkout was replaced"),
            Self::Unfinished(said) => {
                write!(f, "it was written, and a step after it failed: {said}")
            }
            Self::HoldsNested(held) => {
                write!(
                    f,
                    "a repository in it holds what no remote is known to have:{}\nPush it, or \
                     move the repository out of the checkout",
                    super::nested_lines(held)
                )
            }
            Self::Unsupported => f.write_str("the VCS has no such move"),
            Self::Ambiguous { spelled, meanings } => write!(
                f,
                "{} revision '{spelled}' names more than one commit: {}; spell the one you mean \
                 in full",
                spelled.by(),
                meanings
                    .iter()
                    .map(|m| format!("{} ({})", m.spelling, m.commit.short()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}
