//! What one checkout holds at the moment it is read.

use super::{
    CommitId, ConflictOp, Holds, MidOperation, PathStanding, RawRefName, RecordKey,
    ResolvedRevisionId, VcsError,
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
    /// Where the checkout stands [`Standing::Behind`]: each path whose
    /// next-commit version or file differs from the commit it stands on, or
    /// that the move under it changed, with what each holds against that
    /// commit and against the one its files were last brought to; or why
    /// they could not be read.
    pub behind: Option<Result<Vec<PathStanding>, String>>,
    /// Where the next write there first brings the checkout, with the edits
    /// it holds: after a move made elsewhere, or a write of rwv's own that a
    /// kill cut short. Read by a verb that writes nothing, from a backend that
    /// does this itself as it opens a checkout to write; `None` from one that
    /// leaves it to the verb.
    pub waits: Option<On>,
    /// What the next write there first meets in the store, in words: something
    /// it puts back or makes again, or refuses over. Read as `waits` is.
    pub store_waits: Option<String>,
    /// The branch the checkout last switched away from.
    pub left: Option<RawRefName>,
    /// Where its store records the checkout, when that is not where it
    /// stands: a checkout whose directory was moved without the VCS.
    pub recorded_elsewhere: Option<std::path::PathBuf>,
    /// The restore points a stop or interrupted write of the checkout names whose
    /// name the store no longer holds, while what they kept is still in it.
    pub unanchored: Vec<super::BackupName>,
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
    /// move that wrote none of them: one made from another checkout, or a
    /// bare ref write in this one.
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
    /// The lines of the version recorded for the next commit that are
    /// conflict markers. Read only while an operation is stopped.
    pub marker_lines: Vec<u32>,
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
    NotCompared(NotCompared),
}

impl Edit {
    /// An entry only intended for adding: the next commit records no version
    /// of it yet.
    pub fn intended_only(&self) -> bool {
        self.kind == EditKind::Added && !self.next_commit
    }

    pub fn is_tracked(&self) -> bool {
        self.kind != EditKind::Untracked
    }
}

/// Why the VCS does not compare a path with what it records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotCompared {
    /// It is told to assume the file unchanged.
    Assumed,
    /// It is told the path lies outside the working copy.
    Skipped,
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
    /// The path's content does not merge line by line.
    Binary,
    /// Both sides removed the path, one of them by renaming it.
    DeletedBoth,
    /// The checkout's side added the path where the incoming side renamed
    /// or removed what stood there.
    AddedByYou,
    /// The incoming side added the path where the checkout's side renamed
    /// or removed what stood there.
    AddedByIncoming,
    /// One side renamed the path and the other changed, renamed or removed
    /// it.
    Renamed,
    /// The two sides hold different kinds of thing at the path: a file, a
    /// directory, a link.
    KindChanged,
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
    /// What the VCS wrote, verbatim, as rwv's integration last stopped
    /// there: a merge driver's or hook's error beside its own account.
    pub vcs_said: String,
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
    /// The restore point an interrupted restore-point restore was putting back: that
    /// restore, run again, finishes it.
    pub restoring: Option<super::BackupName>,
    /// Whether whoever settles it puts back what it wrote, rather than do the
    /// rest.
    pub put_back: bool,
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
    /// Where the VCS's own mark stands, for the operator; `None` for a hold
    /// of rwv's.
    pub mark: Option<PathBuf>,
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
    #[serde(rename = "restore-restore-point")]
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
    /// The commit the checkout stands on, refused on a branch with no commit
    /// yet since nothing can be pinned or moved from there.
    pub fn head(&self, dir: &Path) -> Result<ResolvedRevisionId, VcsError> {
        match self {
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

    /// The branch the checkout is on, where that branch has a commit.
    pub fn attached(&self) -> Option<&RawRefName> {
        match self {
            Self::Branch { name, tip: Some(_) } => Some(name),
            _ => None,
        }
    }
}

impl std::fmt::Display for On {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Branch { name, tip: Some(_) } => write!(f, "on branch '{name}'"),
            Self::Branch { name, tip: None } => {
                write!(f, "on unborn branch '{name}' (no commits yet)")
            }
            Self::Detached { at } => write!(
                f,
                "detached at {}",
                ResolvedRevisionId::from(at.clone()).display_str()
            ),
        }
    }
}

impl CheckoutView {
    /// What a restore point of where the checkout stands is a restore point of: the branch
    /// it stands on, or the one a stopped operation moves when it ends.
    pub fn backup_source(&self) -> super::BackupSource {
        match &self.on {
            On::Branch { name, .. } => super::BackupSource::Branch(name.clone()),
            On::Detached { .. } => self
                .stopped
                .as_ref()
                .and_then(|s| s.moves_when_done.clone())
                .map_or(
                    super::BackupSource::DetachedHead,
                    super::BackupSource::Branch,
                ),
        }
    }

    /// The commit the checkout stands on, refused on a branch with no commit
    /// yet since nothing can be pinned or moved from there.
    pub fn head(&self, dir: &Path) -> Result<ResolvedRevisionId, VcsError> {
        self.on.head(dir)
    }

    /// The VCS operation the checkout is stopped in.
    pub fn mid_operation(&self) -> Option<MidOperation> {
        self.stopped.as_ref()?.kind.mid_operation()
    }

    /// [`CheckoutView::mid_operation`] where it has a conflict-resume path.
    pub fn stopped_in_conflict(&self) -> Option<ConflictOp> {
        self.mid_operation().and_then(MidOperation::conflict)
    }

    /// Whether a write of a carry was cut short here.
    pub fn carry_cut_short(&self) -> bool {
        self.interrupted
            .as_ref()
            .is_some_and(|i| i.operation == Operation::Carry)
    }

    /// Whether a carry holds the checkout off its branch: set back, or cut
    /// short part-way.
    pub fn carry_holds(&self) -> bool {
        super::SetBack::of(self).is_some() || self.carry_cut_short()
    }

    /// Whether a carry stopped on a hold its `resume` carries on from: the
    /// branch moved again with conflicts standing, gone, or checked out
    /// elsewhere.
    pub fn carry_resumes(&self) -> bool {
        self.stopped.as_ref().is_some_and(|s| {
            s.kind == StoppedKind::Carry && !matches!(s.hold, None | Some(Hold::SetBack))
        })
    }

    /// Every edit the VCS compares and reports: a path it is told not to
    /// compare is left out, since nothing says whether it differs.
    pub fn reported(&self) -> impl Iterator<Item = &Edit> {
        self.edits
            .iter()
            .filter(|edit| !matches!(edit.kind, EditKind::NotCompared(_)))
    }

    /// The paths marked for the next commit: those whose version recorded
    /// for it differs from the commit, an entry only intended for adding
    /// included.
    pub fn marked_for_next_commit(&self) -> Vec<String> {
        self.edits
            .iter()
            .filter(|edit| edit.next_commit || edit.intended_only())
            .map(|edit| edit.path.clone())
            .collect()
    }

    /// The paths marked to be added with no version recorded for the next
    /// commit.
    pub fn marked_to_add(&self) -> Vec<String> {
        self.edits
            .iter()
            .filter(|edit| edit.intended_only())
            .map(|edit| edit.path.clone())
            .collect()
    }

    /// Each path that differs from the commit the checkout stands on, with
    /// what its next-commit version and its file hold; with `behind`, where it
    /// stands behind, against the commit its files were last brought to too,
    /// and each path the move under it changed.
    pub fn path_standings(&self, behind: bool) -> Result<Vec<PathStanding>, VcsError> {
        match self.behind.as_ref().filter(|_| behind) {
            Some(Ok(behind)) => return Ok(behind.clone()),
            Some(Err(why)) => {
                return Err(VcsError::io(
                    why.clone(),
                    std::io::Error::new(std::io::ErrorKind::InvalidData, "unreadable"),
                ))
            }
            None => {}
        }
        Ok(self
            .reported()
            .filter(|edit| edit.is_tracked())
            .map(|edit| {
                let index = match edit.next_commit || edit.intended_only() {
                    true => Holds::Other,
                    false => Holds::Head,
                };
                PathStanding {
                    path: edit.path.clone(),
                    moved: false,
                    index,
                    file: match (index, edit.file) {
                        (Holds::Head, false) => Holds::Head,
                        _ => Holds::Other,
                    },
                    compared: true,
                    in_the_way: Vec::new(),
                }
            })
            .collect())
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
            .filter(|edit| edit.is_tracked())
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

#[cfg(test)]
mod model_link {
    use super::{CommitId, Hold, Operation};
    use rwv_model::carry::Stop;
    use rwv_model::tables::Operation as ModelOperation;

    fn model_operation(o: Operation) -> ModelOperation {
        match o {
            Operation::BringUp => ModelOperation::BringUp,
            Operation::Advance => ModelOperation::Advance,
            Operation::Rewritten => ModelOperation::Rewritten,
            Operation::Switch => ModelOperation::Switch,
            Operation::Detach => ModelOperation::Detach,
            Operation::Carry => ModelOperation::Carry,
            Operation::SetAside => ModelOperation::SetAside,
            Operation::Commit => ModelOperation::Commit,
            Operation::Replay => ModelOperation::Replay,
            Operation::Merge => ModelOperation::Merge,
            Operation::Copy => ModelOperation::Copy,
            Operation::Resume => ModelOperation::Resume,
            Operation::Restore => ModelOperation::Restore,
            Operation::RestoreBackup => ModelOperation::RestoreBackup,
            Operation::CreateCheckout => ModelOperation::CreateCheckout,
            Operation::RemoveCheckout => ModelOperation::RemoveCheckout,
        }
    }

    fn code_operation(o: ModelOperation) -> Operation {
        match o {
            ModelOperation::BringUp => Operation::BringUp,
            ModelOperation::Advance => Operation::Advance,
            ModelOperation::Rewritten => Operation::Rewritten,
            ModelOperation::Switch => Operation::Switch,
            ModelOperation::Detach => Operation::Detach,
            ModelOperation::Carry => Operation::Carry,
            ModelOperation::SetAside => Operation::SetAside,
            ModelOperation::Commit => Operation::Commit,
            ModelOperation::Replay => Operation::Replay,
            ModelOperation::Merge => Operation::Merge,
            ModelOperation::Copy => Operation::Copy,
            ModelOperation::Resume => Operation::Resume,
            ModelOperation::Restore => Operation::Restore,
            ModelOperation::RestoreBackup => Operation::RestoreBackup,
            ModelOperation::CreateCheckout => Operation::CreateCheckout,
            ModelOperation::RemoveCheckout => Operation::RemoveCheckout,
        }
    }

    /// The model's stop a hold waits in; `Done` waits in none.
    fn model_stop(h: &Hold) -> Stop {
        match h {
            Hold::ConflictsBeforeMovingOn { .. } => Stop::ConflictsBeforeMovingOn,
            Hold::BranchGone => Stop::BranchGone,
            Hold::BranchElsewhere(_) => Stop::BranchElsewhere,
            Hold::SetBack => Stop::SetBack,
        }
    }

    fn code_hold(s: Stop) -> Option<Hold> {
        Some(match s {
            Stop::Done => return None,
            Stop::ConflictsBeforeMovingOn => Hold::ConflictsBeforeMovingOn {
                to: CommitId::parse(&"a".repeat(40)).unwrap(),
            },
            Stop::BranchGone => Hold::BranchGone,
            Stop::BranchElsewhere => Hold::BranchElsewhere(Default::default()),
            Stop::SetBack => Hold::SetBack,
        })
    }

    #[test]
    fn every_operation_and_hold_maps_one_to_one_onto_the_models() {
        for o in ModelOperation::ALL {
            assert_eq!(model_operation(code_operation(o)), o);
        }
        for o in Operation::ALL {
            assert_eq!(code_operation(model_operation(o)), o);
        }
        for s in [
            Stop::Done,
            Stop::ConflictsBeforeMovingOn,
            Stop::BranchGone,
            Stop::BranchElsewhere,
            Stop::SetBack,
        ] {
            assert_eq!(
                code_hold(s).map(|h| model_stop(&h)),
                Some(s).filter(|s| *s != Stop::Done)
            );
        }
    }
}
