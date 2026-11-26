//! What one checkout holds at the moment it is read.

use super::{
    AttachedRef, CommitId, ConflictOp, DetachedHead, HeadAttachment, MidOperation, RawRefName,
    RecordKey, ResolvedRevisionId, UnbornRef, Vcs, VcsError,
};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// One checkout's own state, read at one moment. Every field is always
/// read; an empty list means none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckoutView {
    pub on: On,
    pub standing: Standing,
    pub edits: Vec<Edit>,
    pub stopped: Option<Stopped>,
    pub interrupted: Option<Interrupted>,
    pub busy: Option<Busy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum On {
    /// `tip` is `None` while the branch has no commit yet.
    Branch {
        name: RawRefName,
        tip: Option<CommitId>,
    },
    Detached {
        at: CommitId,
    },
}

/// Where the checkout's files were last brought, against the commit [`On`]
/// names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// The files were last brought to the commit `on` names. `recorded` is
    /// false where the VCS holds no entry saying so and no tracked edit
    /// stands, so the files provably equal that commit.
    Current { recorded: bool },
    /// The files were last brought to `files_at`; the branch moved since by a
    /// move the checkout did not make.
    Behind { files_at: CommitId },
    /// No entry, and tracked edits stand: they cannot be told from a past
    /// move's residue.
    Unknown(Unknown),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unknown {
    RecordLost,
    RecordingOff,
}

/// A path whose content differs from the commit [`On`] names, in the files
/// or in any second record the VCS keeps of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub path: String,
    pub kind: EditKind,
    /// The version recorded for the next commit differs from the commit.
    pub next_commit: bool,
    /// The file differs from the version recorded for the next commit.
    pub file: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditKind {
    Changed,
    Added,
    Removed,
    Untracked,
    Unresolved(ConflictKind),
    /// The VCS is told not to compare this path with what it records, so it
    /// may hold anything.
    NotCompared,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictKind {
    Content,
    AddedBoth,
    /// The checkout's side deleted the path, the incoming side changed it.
    DeletedByYou,
    /// The incoming side deleted the path, the checkout's side changed it.
    DeletedByIncoming,
    /// Only the version recorded for the next commit conflicts.
    NextCommitOnly,
    /// A nested repository's pointer both sides moved.
    Nested,
    ChangedAfterStop,
    /// The backend's own word for any other kind, for display only.
    Other(String),
}

/// An operation stopped for the operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped {
    pub kind: StoppedKind,
    /// The backend's word, for display.
    pub label: String,
    /// The branch the operation moves when it ends.
    pub moves_when_done: Option<RawRefName>,
    pub record: Option<RecordKey>,
    pub hold: Option<Hold>,
    pub cut_short: bool,
    /// The commit the operation stopped while taking in, where the VCS
    /// names one.
    pub at: Option<CommitId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StoppedKind {
    Replay,
    Merge,
    Copy,
    Undo,
    Carry,
    Search,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hold {
    ConflictsBeforeMovingOn { to: CommitId },
    BranchGone,
    BranchElsewhere(PathBuf),
    SetBack,
}

/// One of rwv's own operations whose marker stands with no live holder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interrupted {
    pub operation: Operation,
    pub key: Option<RecordKey>,
    pub since: Option<SystemTime>,
    pub progress: Option<Progress>,
    pub failed: Option<StepFailed>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Progress {
    pub written: u32,
    pub planned: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StepFailed {
    pub paths: Vec<String>,
    /// Shown to the operator as the VCS's own words, never matched.
    pub vcs_said: String,
}

/// The checkout is in use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Busy {
    pub by: BusyBy,
    pub since: Option<SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BusyBy {
    Rwv {
        operation: Operation,
        holder: Holder,
    },
    LeftRunning {
        operation: Operation,
        process: u32,
    },
    /// The VCS's own in-use mark.
    VcsMark,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    pub pid: u32,
    pub host: String,
    pub reachable: bool,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum Operation {
    BringUp,
    Advance,
    Rewritten,
    Switch,
    Detach,
    Carry,
    SetAside,
    Commit,
    Replay,
    Merge,
    Copy,
    Resume,
    Restore,
    RestoreBackup,
    CreateCheckout,
    RemoveCheckout,
}

impl Operation {
    pub const ALL: [Self; 16] = [
        Self::BringUp,
        Self::Advance,
        Self::Rewritten,
        Self::Switch,
        Self::Detach,
        Self::Carry,
        Self::SetAside,
        Self::Commit,
        Self::Replay,
        Self::Merge,
        Self::Copy,
        Self::Resume,
        Self::Restore,
        Self::RestoreBackup,
        Self::CreateCheckout,
        Self::RemoveCheckout,
    ];
}

impl On {
    /// The commit the checkout stands on; `None` on a branch with no commit
    /// yet.
    pub fn commit(&self) -> Option<&CommitId> {
        match self {
            Self::Branch { tip, .. } => tip.as_ref(),
            Self::Detached { at } => Some(at),
        }
    }

    pub fn branch(&self) -> Option<&RawRefName> {
        match self {
            Self::Branch { name, .. } => Some(name),
            Self::Detached { .. } => None,
        }
    }
}

impl CheckoutView {
    /// The commit the checkout stands on, refused on a branch with no commit
    /// yet since nothing can be pinned or moved from there.
    pub fn head(&self, dir: &Path) -> Result<ResolvedRevisionId, VcsError> {
        match &self.on {
            On::Branch { name, tip: None } => Err(VcsError::command_failed(
                Vec::new(),
                dir,
                format!(
                    "unborn HEAD (no commits yet, on branch '{name}'): \
                     make an initial commit, then pin it with `rwv member pin`"
                ),
            )),
            on => Ok(ResolvedRevisionId::from(
                on.commit()
                    .cloned()
                    .expect("only an unborn branch names no commit"),
            )),
        }
    }

    /// Every edit the VCS compares and reports: a path it is told not to
    /// compare is left out, since nothing says whether it differs.
    pub fn reported(&self) -> impl Iterator<Item = &Edit> {
        self.edits
            .iter()
            .filter(|edit| edit.kind != EditKind::NotCompared)
    }

    pub fn reports_edits(&self) -> bool {
        self.reported().next().is_some()
    }

    pub fn reported_paths(&self) -> Vec<String> {
        self.reported().map(|edit| edit.path.clone()).collect()
    }

    /// [`CheckoutView::reported_paths`] less untracked files.
    pub fn tracked_paths(&self) -> Vec<String> {
        self.reported()
            .filter(|edit| edit.kind != EditKind::Untracked)
            .map(|edit| edit.path.clone())
            .collect()
    }

    pub fn unresolved_paths(&self) -> Vec<String> {
        self.edits
            .iter()
            .filter(|edit| matches!(edit.kind, EditKind::Unresolved(_)))
            .map(|edit| edit.path.clone())
            .collect()
    }

    /// The witness of what the checkout at `dir` stands on. Built only from a
    /// view this module's readers took, so a witness stays the proof of an
    /// observation.
    pub(super) fn attachment(&self, dir: &Path) -> HeadAttachment {
        let repo = dir.to_path_buf();
        match &self.on {
            On::Branch { name, tip: Some(_) } => HeadAttachment::Attached(AttachedRef {
                repo,
                name: name.clone(),
            }),
            On::Branch { name, tip: None } => HeadAttachment::Unborn(UnbornRef {
                repo,
                name: name.clone(),
            }),
            On::Detached { at } => HeadAttachment::Detached(DetachedHead {
                repo,
                at: ResolvedRevisionId::from(at.clone()),
            }),
        }
    }
}

impl StoppedKind {
    /// The operation as rwv's stopped-operation wording names it; `None` for
    /// a stop of rwv's own or one the VCS names no other way.
    pub fn mid_operation(self) -> Option<MidOperation> {
        Some(match self {
            StoppedKind::Replay => MidOperation::Conflict(ConflictOp::Rebase),
            StoppedKind::Merge => MidOperation::Conflict(ConflictOp::Merge),
            StoppedKind::Copy => MidOperation::Conflict(ConflictOp::CherryPick),
            StoppedKind::Undo => MidOperation::Conflict(ConflictOp::Revert),
            StoppedKind::Search => MidOperation::Bisect,
            StoppedKind::Carry | StoppedKind::Other => return None,
        })
    }
}

/// A fresh view of the checkout at `dir`: opened and read now.
pub fn read_view(vcs: &dyn Vcs, dir: &Path) -> Result<CheckoutView, VcsError> {
    vcs.open(dir)?.view()
}

/// The commit the checkout at `dir` stands on, read now.
pub fn head_commit(vcs: &dyn Vcs, dir: &Path) -> Result<ResolvedRevisionId, VcsError> {
    read_view(vcs, dir)?.head(dir)
}

/// [`head_commit`], carrying the name display text shows for it where its
/// store has one. For printing only: a name can move, the id cannot.
pub fn named_head(vcs: &dyn Vcs, dir: &Path) -> Result<ResolvedRevisionId, VcsError> {
    let checkout = vcs.open(dir)?;
    let head = checkout.view()?.head(dir)?;
    let name = checkout
        .store()
        .display_names(std::slice::from_ref(head.id()))?
        .remove(head.id());
    Ok(ResolvedRevisionId::from_canonical(head.id().clone(), name))
}

/// What the checkout at `dir` stands on, read now, as a witness.
pub fn head_attachment(vcs: &dyn Vcs, dir: &Path) -> Result<HeadAttachment, VcsError> {
    Ok(read_view(vcs, dir)?.attachment(dir))
}

/// The operation the checkout at `dir` is stopped in, read now; `None` too
/// where no checkout reads there.
pub fn mid_operation(vcs: &dyn Vcs, dir: &Path) -> Option<MidOperation> {
    read_view(vcs, dir).ok()?.stopped?.kind.mid_operation()
}

/// [`mid_operation`] where it has a conflict-resume path.
pub fn mid_op(vcs: &dyn Vcs, dir: &Path) -> Option<ConflictOp> {
    mid_operation(vcs, dir).and_then(MidOperation::conflict)
}

#[cfg(test)]
mod operation_tests {
    use super::Operation;

    #[test]
    fn every_operation_is_listed() {
        for op in Operation::ALL {
            let listed = match op {
                Operation::BringUp
                | Operation::Advance
                | Operation::Rewritten
                | Operation::Switch
                | Operation::Detach
                | Operation::Carry
                | Operation::SetAside
                | Operation::Commit
                | Operation::Replay
                | Operation::Merge
                | Operation::Copy
                | Operation::Resume
                | Operation::Restore
                | Operation::RestoreBackup
                | Operation::CreateCheckout
                | Operation::RemoveCheckout => 16,
            };
            assert_eq!(Operation::ALL.len(), listed);
        }
    }
}
