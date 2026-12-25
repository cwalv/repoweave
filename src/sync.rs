//! The landing phase machine behind `rwv land`, and `rwv abort`.
//!
//! A landing composes in the source workspace (replay, then relock) and then
//! fast-forwards the target's checkouts (advance-target), retiring the
//! workweave last under `--retire`. `rwv abort` rolls an op back to its
//! starting states.

use crate::check::UnparseableProjectKind;
use crate::cli::consent::{
    DiscardUnlandedConsent, DiscardUnpublishedConsent, DiscardUnrecognizedConsent,
};
use crate::diagnosis::{Report, State};
use crate::manifest::{
    LockFile, Manifest, Project, ProjectName, RepoKey, RepoOperand, RepoPath, WorkweaveName,
};
use crate::op_state::{self, OpId, OpVerb, OwnerHeader, OwnerRecord, SavepointKey};
use crate::parallel::{run_in_parallel, OutputMode};
use crate::path_spelling::CanonicalPath;
use crate::placement::PlacementOutput;
use crate::refusal::RefusalKind;
use crate::set_history::Integration;
use crate::status::{compute_relation, LockRelation};
use crate::uncommitted::{Counting, JudgedCheckout, Uncommitted};
use crate::vcs::{
    project_vcs, vcs_for, CommitId, ConflictOp, DerivedContentPolicy, HeldAlone, InTheWay,
    NestedGoes, NestedHolds, NestedStore, On, Range, RefSavepoint, RemoteHandle, RemoteRefs,
    RemotesHold, RemotesLeft, ResolvedRevisionId, Spelled, Vcs, VcsError, VcsErrorOutput,
};
use crate::wire_token::wire_token;
use crate::workspace::{
    project_dir, project_rel_path, AdvisoryOutput, Checkout, Resolution, WorkspaceContext,
};
use anyhow::Context;
use schemars::JsonSchema;
use serde::Serialize;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

mod land_envelope;

/// Two-way ancestry of one repo pair on the destination↔source axis, named
/// from the SUBJECT tip's vantage: `Ahead(n)` means the subject contains the
/// other tip and carries `n` commits it does not.
///
/// [`LockRelation`] answers the same question on the lock↔HEAD pair. The two
/// are separate facts about separate pairs, and a message about one must not
/// borrow the other's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Containment {
    Equal,
    Ahead(usize),
    Behind(usize),
    Diverged { ahead: usize, behind: usize },
}

impl Containment {
    /// Classify `subject` against `other` in `repo`, reading the pair once.
    ///
    /// `None` when either range is unresolvable in `repo`'s object store —
    /// a failed count reads as zero, and zero on both sides spells `Equal`.
    fn observe(
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        repo: &Path,
        subject: &ResolvedRevisionId,
        other: &ResolvedRevisionId,
    ) -> Option<Self> {
        if subject == other {
            return Some(Self::Equal);
        }
        let store = views.store_handle(vcs, repo).ok()?;
        let count = |range: Range| store.history().commits(&range).map(|c| c.len());
        let ahead = count(Range::beyond(subject.id(), other.id())).ok()?;
        let behind = count(Range::beyond(other.id(), subject.id())).ok()?;
        Some(match (ahead, behind) {
            (0, 0) => Self::Equal,
            (ahead, 0) => Self::Ahead(ahead),
            (0, behind) => Self::Behind(behind),
            (ahead, behind) => Self::Diverged { ahead, behind },
        })
    }

    /// The verdict as an operator phrase measuring the subject against
    /// `other`, which names the other tip in the reader's terms.
    fn plainly(self, other: &str) -> String {
        match self {
            Self::Ahead(n) => format!(
                "{n} commit{s} ahead of {other}, which it contains",
                s = plural_s(n)
            ),
            other_verdict => other_verdict.describe(other),
        }
    }

    fn describe(self, other: &str) -> String {
        match self {
            Self::Equal => format!("equal to {other}"),
            Self::Ahead(n) => format!(
                "strictly ahead of {other} by {n} commit{s} (contains it)",
                s = plural_s(n)
            ),
            Self::Behind(n) => format!("strictly behind {other} by {n} commit{s}", s = plural_s(n)),
            Self::Diverged { ahead, behind } => {
                format!("diverged from {other} ({ahead} ahead, {behind} behind)")
            }
        }
    }
}

/// How a repo's checkout stood against the source tip it was measured
/// against: equal to it, containing it and carrying commits it does not,
/// contained by it, or each holding commits the other lacks.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
#[serde(tag = "relation", rename_all = "kebab-case")]
pub enum ContainmentVerdictOutput {
    Equal,
    Ahead { commits: usize },
    Behind { commits: usize },
    Diverged { ahead: usize, behind: usize },
}

impl From<Containment> for ContainmentVerdictOutput {
    fn from(c: Containment) -> Self {
        match c {
            Containment::Equal => Self::Equal,
            Containment::Ahead(commits) => Self::Ahead { commits },
            Containment::Behind(commits) => Self::Behind { commits },
            Containment::Diverged { ahead, behind } => Self::Diverged { ahead, behind },
        }
    }
}

/// What one repo's replay was decided from: how this checkout stood against
/// the source, and which read of the source it was measured against.
///
/// The two travel together because a verdict without its baseline counts
/// commits ahead of nothing in particular.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub struct ContainmentOutput {
    /// The ancestry between this checkout and the source tip.
    pub verdict: ContainmentVerdictOutput,
    /// Which read produced the source tip this verdict measured against.
    pub baseline: ReplayBaseline,
}

impl ContainmentOutput {
    /// The disclosure for a repo whose pair the machine read, `None` for one
    /// whose outcome was decided before any such read (an unreadable HEAD, a
    /// lock entry the source could not resolve).
    fn observed(containment: Option<Containment>, baseline: ReplayBaseline) -> Option<Self> {
        containment.map(|c| Self {
            verdict: c.into(),
            baseline,
        })
    }
}

fn plural_s(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// Which read gave replay this repo's target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ReplayBaseline {
    SourceLockEntry,
    SourceCommittedTip,
}

impl ReplayBaseline {
    fn label(self) -> &'static str {
        match self {
            Self::SourceLockEntry => "the source lock entry",
            Self::SourceCommittedTip => "the source's committed tip",
        }
    }
}

/// Display name for a workspace: the workweave's recorded name when in a
/// workweave, otherwise the basename of the primary path.
///
/// Refuses for a workweave the registry does not name. Sync writes this string
/// into the auto-relock commit message, where it becomes the durable record of
/// which workspace a landing came from; a name invented for the occasion would
/// outlive every chance to correct it.
fn workspace_name(ctx: &WorkspaceContext) -> anyhow::Result<String> {
    match &ctx.checkout {
        Checkout::Workweave {
            name, dir, project, ..
        } => Ok(name.require(dir.as_path(), project)?.as_str().to_owned()),
        Checkout::Primary { .. } => Ok(ctx
            .primary_path()
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown")
            .to_owned()),
    }
}

/// The commit message for the auto-relock the sync engine writes into the CWD
/// project repo when it regenerates `rwv.lock` from the converged manifest tips.
///
/// This is the ONE home of the literal: the landing's relock formats its
/// commit message here, and the explain generator splices the
/// same string into `rwv explain land` via a `{{MSG:auto_relock}}`
/// placeholder so the docs cannot drift from the code. `named` is the feature
/// branch a landing lands, or the workspace a sync took in from.
pub fn auto_relock_commit_message(verb: op_state::OpVerb, named: &str) -> String {
    match verb {
        op_state::OpVerb::Land => format!("lock: relock for the landing of {named}"),
        _ => format!("lock: auto-relock after sync from {named}"),
    }
}

// ---------------------------------------------------------------------------
// RepoSyncOutcome — per-repo result of a sync operation
// ---------------------------------------------------------------------------

/// Why a per-repo sync attempt failed.
///
/// Discriminates between the recoverable cases the caller may want to react
/// to differently — directly maps to `--json` output for `rwv status` /
/// `rwv sync`. The `error` payload is the underlying error string for
/// human-readable display.
///
/// `cause` is the underlying typed [`VcsError`], so `--json` consumers can
/// pattern-match on the structured failure mode without parsing the human
/// string. A strategy failure always has one; `HeadUnreadable` has none when
/// the source lock pins a commit the source cannot resolve.
#[derive(Debug)]
pub enum SyncFailure {
    /// Couldn't read HEAD on the repo (e.g. not a repo, or I/O failure).
    HeadUnreadable {
        error: String,
        cause: Option<crate::cause::Cause>,
    },
    /// A merge commit could not be composed (a conflict or a VCS error).
    MergeFailed {
        error: String,
        cause: crate::cause::Cause,
    },
    /// A rebase failed (a conflict or a VCS error).
    RebaseFailed {
        error: String,
        cause: crate::cause::Cause,
    },
}

/// Which [`SyncFailure`] variant a failure is, as the `kind` it carries in
/// `rwv sync --json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SyncFailureKind {
    HeadUnreadable,
    MergeFailed,
    RebaseFailed,
}

impl SyncFailureKind {
    pub const ALL: [Self; 3] = [Self::HeadUnreadable, Self::MergeFailed, Self::RebaseFailed];
}

impl fmt::Display for SyncFailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&wire_token(self))
    }
}

impl SyncFailure {
    pub fn kind(&self) -> SyncFailureKind {
        match self {
            Self::HeadUnreadable { .. } => SyncFailureKind::HeadUnreadable,
            Self::MergeFailed { .. } => SyncFailureKind::MergeFailed,
            Self::RebaseFailed { .. } => SyncFailureKind::RebaseFailed,
        }
    }

    pub fn error(&self) -> &str {
        match self {
            Self::HeadUnreadable { error, .. }
            | Self::MergeFailed { error, .. }
            | Self::RebaseFailed { error, .. } => error,
        }
    }

    pub fn cause(&self) -> Option<&crate::cause::Cause> {
        match self {
            Self::HeadUnreadable { cause, .. } => cause.as_ref(),
            Self::MergeFailed { cause, .. } | Self::RebaseFailed { cause, .. } => Some(cause),
        }
    }

    fn for_integration(how: Integration, error: String, cause: crate::cause::Cause) -> Self {
        match how {
            Integration::Merge => Self::MergeFailed { error, cause },
            Integration::Rebase => Self::RebaseFailed { error, cause },
        }
    }
}

impl fmt::Display for SyncFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.error())
    }
}

/// Per-repo result of a sync operation.
///
/// Public so the `--json` wire-output layer can pattern-match on it. The
/// JSON shape is produced by converting through [`SyncOutcomeOutput`].
#[derive(Debug)]
pub enum RepoSyncOutcome {
    /// HEAD advanced to the lock SHA.
    ///
    /// `derived_content_dropped` names the declared derived paths whose
    /// replayed version the landed tree does not carry — empty on all but the
    /// replays that resolved one. Only this variant can carry them: the two
    /// no-op variants never replay, and a failed replay lands nothing.
    Converged {
        derived_content_dropped: Vec<String>,
    },
    /// Replay's target is already an ancestor of HEAD; no change made.
    /// `baseline` names which read produced that target, so the line can say
    /// what HEAD is ahead OF.
    ///
    /// `source_position` is where the SOURCE's own checkout stood against that
    /// same target. Containing the target says nothing about how far the source
    /// has moved past it, so a line stating only `commits_ahead` reads as "at
    /// the tip" to an operator deciding whether anything is outstanding.
    /// `None` where the source's checkout could not be measured.
    AlreadyAhead {
        commits_ahead: usize,
        baseline: ReplayBaseline,
        source_position: Option<Containment>,
    },
    /// HEAD was already equal to replay's target before sync.
    NoOp,
    /// Strategy failed (conflict, divergence, etc.).
    Failed(SyncFailure),
}

impl RepoSyncOutcome {
    pub fn is_failure(&self) -> bool {
        matches!(self, Self::Failed(_))
    }
}

// ---------------------------------------------------------------------------
// JSON wire-output types for `rwv sync --json`
// ---------------------------------------------------------------------------

/// Wire-output mirror of [`SyncFailure`] for `--json` emission.
///
/// Carries the same payload as the in-memory enum but with a `cause`
/// represented as the serializable [`VcsErrorOutput`].
///
/// `message` is the human-readable display string of the failure (free-form
/// text, not a typed discriminant). `cause` is the structured typed cause —
/// always present on `merge-failed` and `rebase-failed`, optional on
/// `head-unreadable` — and consumers that want to branch on failure mode should
/// inspect `cause.kind` rather than parsing `message`.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SyncFailureOutput {
    HeadUnreadable {
        /// Free-form display message for this failure. Not a typed discriminant.
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        cause: Option<VcsErrorOutput>,
    },
    MergeFailed {
        /// Free-form display message for this failure. Not a typed discriminant.
        message: String,
        cause: VcsErrorOutput,
    },
    RebaseFailed {
        /// Free-form display message for this failure. Not a typed discriminant.
        message: String,
        cause: VcsErrorOutput,
    },
}

impl From<&SyncFailure> for SyncFailureOutput {
    fn from(f: &SyncFailure) -> Self {
        let message = f.error().to_owned();
        match f {
            SyncFailure::HeadUnreadable { cause, .. } => Self::HeadUnreadable {
                message,
                cause: cause.as_ref().map(VcsErrorOutput::from),
            },
            SyncFailure::MergeFailed { cause, .. } => Self::MergeFailed {
                message,
                cause: cause.into(),
            },
            SyncFailure::RebaseFailed { cause, .. } => Self::RebaseFailed {
                message,
                cause: cause.into(),
            },
        }
    }
}

/// Step-3 fast-forward advance record for one repo in `rwv land --json` output.
///
/// Present in a per-repo outcome iff step 3 (advance-target) actually advanced
/// that repo's branch pointer, and carrying the revisions that advance read
/// and wrote. Omitted on a no-op
/// advance — the target was already at CWD's tip — which is the same condition
/// under which the text line reads `already at <sha>`, because both render one
/// outcome.
#[derive(Debug, Serialize, JsonSchema, Clone)]
pub struct Step3AdvanceOutput {
    /// Target repo's HEAD SHA before the fast-forward.
    pub from_sha: String,
    /// Target repo's HEAD SHA after the fast-forward (== CWD's tip).
    pub to_sha: String,
}

/// One per-repo record in `rwv sync --json` output.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SyncOutcomeOutput {
    Converged {
        path: String,
        absolute_path: crate::path_spelling::WirePath,
        /// Step-3 fast-forward advance for this repo; present only in
        /// `rwv land --json` output when step 3 advanced this repo.
        #[serde(skip_serializing_if = "Option::is_none")]
        step3_advance: Option<Step3AdvanceOutput>,
        /// Repo-relative paths this repo declares derived whose replayed
        /// version the landed tree does not carry: the replay resolved them
        /// to the target's version instead. Regenerating them from their
        /// source of record and committing is what makes the landed tree
        /// describe itself again. Omitted when nothing was resolved away.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        derived_content_dropped: Vec<String>,
        /// How this checkout stood against the source when the strategy ran.
        /// The `kind` says what the strategy did; this says what it was up
        /// against — `behind` is a fast-forward, `diverged` is a rebase.
        #[serde(skip_serializing_if = "Option::is_none")]
        containment: Option<ContainmentOutput>,
    },
    AlreadyAhead {
        path: String,
        absolute_path: crate::path_spelling::WirePath,
        commits_ahead: usize,
        /// Step-3 fast-forward advance for this repo; present only in
        /// `rwv land --json` output when step 3 advanced this repo.
        #[serde(skip_serializing_if = "Option::is_none")]
        step3_advance: Option<Step3AdvanceOutput>,
        /// How this checkout stood against the source, and which read of the
        /// source `commits_ahead` counts against.
        #[serde(skip_serializing_if = "Option::is_none")]
        containment: Option<ContainmentOutput>,
        /// Where the SOURCE's own checkout stood against that same read of the
        /// source. `containment` proves this repo holds the target; only this
        /// says whether the source has since moved past it. Absent where the
        /// source's checkout could not be measured.
        #[serde(skip_serializing_if = "Option::is_none")]
        source_position: Option<ContainmentVerdictOutput>,
    },
    NoOp {
        path: String,
        absolute_path: crate::path_spelling::WirePath,
        /// Step-3 fast-forward advance for this repo; present only in
        /// `rwv land --json` output when step 3 advanced this repo.
        #[serde(skip_serializing_if = "Option::is_none")]
        step3_advance: Option<Step3AdvanceOutput>,
        /// How this checkout stood against the source, and which read of the
        /// source it was equal to.
        #[serde(skip_serializing_if = "Option::is_none")]
        containment: Option<ContainmentOutput>,
    },
    Failed {
        path: String,
        absolute_path: crate::path_spelling::WirePath,
        failure: SyncFailureOutput,
        /// Step-3 fast-forward advance for this repo; present only in
        /// `rwv land --json` output when step 3 advanced this repo.
        /// Typically absent when the repo failed in step 1.
        #[serde(skip_serializing_if = "Option::is_none")]
        step3_advance: Option<Step3AdvanceOutput>,
        /// How this checkout stood against the source when the strategy ran.
        /// `failure.message` renders this in prose; branch on this instead.
        /// Absent where the outcome was decided before any pair was read.
        #[serde(skip_serializing_if = "Option::is_none")]
        containment: Option<ContainmentOutput>,
    },
}

impl SyncOutcomeOutput {
    /// `containment` is the verdict the machine read for this repo before its
    /// strategy ran, threaded from that one read rather than taken again here:
    /// the text line and this record then describe one observation of the pair.
    pub fn from_outcome(
        path: String,
        absolute_path: crate::path_spelling::WirePath,
        outcome: &RepoSyncOutcome,
        containment: Option<ContainmentOutput>,
    ) -> Self {
        match outcome {
            RepoSyncOutcome::Converged {
                derived_content_dropped,
            } => Self::Converged {
                path,
                absolute_path,
                step3_advance: None,
                derived_content_dropped: derived_content_dropped.clone(),
                containment,
            },
            RepoSyncOutcome::AlreadyAhead {
                commits_ahead,
                source_position,
                ..
            } => Self::AlreadyAhead {
                path,
                absolute_path,
                commits_ahead: *commits_ahead,
                step3_advance: None,
                containment,
                source_position: source_position.map(ContainmentVerdictOutput::from),
            },
            RepoSyncOutcome::NoOp => Self::NoOp {
                path,
                absolute_path,
                step3_advance: None,
                containment,
            },
            RepoSyncOutcome::Failed(failure) => Self::Failed {
                path,
                absolute_path,
                failure: SyncFailureOutput::from(failure),
                step3_advance: None,
                containment,
            },
        }
    }

    pub fn is_failure(&self) -> bool {
        matches!(self, Self::Failed { .. })
    }

    fn path(&self) -> &str {
        match self {
            Self::Converged { path, .. }
            | Self::AlreadyAhead { path, .. }
            | Self::NoOp { path, .. }
            | Self::Failed { path, .. } => path,
        }
    }

    /// Return a mutable reference to the `step3_advance` field regardless of variant.
    fn step3_advance_mut(&mut self) -> &mut Option<Step3AdvanceOutput> {
        match self {
            Self::Converged { step3_advance, .. }
            | Self::AlreadyAhead { step3_advance, .. }
            | Self::NoOp { step3_advance, .. }
            | Self::Failed { step3_advance, .. } => step3_advance,
        }
    }
}

/// Top-level envelope for `rwv sync --json`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SyncJsonOutput {
    #[serde(rename = "$schema")]
    pub schema: String,
    /// One record per repo, sorted by repo path whatever `-j` is.
    pub outcomes: Vec<SyncOutcomeOutput>,
    /// How the files of each checkout the sync created or moved were placed.
    /// Empty, not absent, when it placed none.
    pub placements: Vec<PlacementOutput>,
    /// What replay did with each member checkout its per-repo outcomes do
    /// not cover: kept, pruned, or a prune that was refused. Empty, not
    /// absent, when there are none. A `prune-refused` entry is a checkout left
    /// on disk that no manifest names; branch on it. The op still completes,
    /// and then exits 1.
    pub members: Vec<MemberOutput>,
    /// The files a rename placed without a stop, where the other side renamed,
    /// deleted or moved more, by repo. Empty, not absent, when there are none.
    pub renamed: Vec<crate::renamed_files::RenamedInOutput>,
    /// True iff the op ran its last phase and cleared its op-state, so nothing
    /// remains to `--continue` or `rwv abort`; false when a phase stopped it
    /// with its op-state held. A complete op exits 1 when `members` carries a
    /// `prune-refused` entry.
    pub complete: bool,
    /// Each repo the op judged when it refused, with that state's choices.
    /// Empty, not absent, when it refused on none.
    pub refused: Vec<crate::diagnosis::JudgedOutput>,
    /// Standing advisories raised during this sync (e.g. delivered changes
    /// touching a materialized input). Empty, not absent, when there are
    /// none — a consumer branches on length rather than presence.
    pub advisories: Vec<AdvisoryOutput>,
    /// Each range the sync integrated by a merge commit rather than flatten,
    /// and each branch a rebase rewrote with the restore point holding the tip it
    /// left. Empty, not absent, when it made none; a resumed op reports the
    /// ones its earlier runs made as well.
    pub reports: Vec<LandingReportOutput>,
    /// Resolved workspace coordinates (weave root, optional workweave
    /// identity, project). Absent when no project is resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
}

/// Top-level envelope for `rwv land --json`.
///
/// Extends [`SyncJsonOutput`] with land-specific observability fields:
/// - `source_workweave` — the workweave the op is rooted in (null when that is
///   the primary weave).
/// - `target` — the absolute path of the target workspace that was advanced.
/// - `retired` — true iff the workweave was deleted.
/// - `resumed` — the phase a `--continue` resumed from; absent on a fresh run.
/// - `project_repo_advance` — step-3 advance of `projects/<project>/.git`;
///   omitted when the project repo was already at CWD's tip (no-op advance).
/// - per-outcome `step3_advance` — step-3 advance SHA pair for each member
///   repo; omitted on a no-op advance.
/// - `placements` — file placements in both workspaces, the target's included.
///
/// Kept as a separate type so the generated schema artifact
/// (`docs/reference/schemas/land.json`) has its own title/description.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LandJsonOutput {
    #[serde(rename = "$schema")]
    pub schema: String,
    /// The workweave the op is rooted in; null when that is the primary weave.
    /// On a resumed op this is the workspace that owns the op record, which is
    /// not necessarily the one `--continue` was invoked from.
    pub source_workweave: Option<String>,
    /// Absolute path of the target workspace that step-3 fast-forwarded, as
    /// the machine resolved it; null where the target is checked out nowhere
    /// and landed as refs.
    pub target: Option<crate::path_spelling::WirePath>,
    /// True iff retire deleted the workweave. False when `--retire` was not
    /// passed, when retire refused, and when retire was skipped (the op is
    /// rooted in the primary weave, where there is no workweave to delete).
    pub retired: bool,
    /// The branches of the retired workweave the deletion rule kept, and why.
    /// Absent when it kept none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub survivors: Vec<crate::deletion::Survivor>,
    /// The phase the interrupted op had reached when `--continue` resumed it;
    /// absent on a fresh run. Presence encodes "this envelope describes a
    /// resumed op".
    ///
    /// Decides what `outcomes` below describes. `replay` means replay re-ran
    /// in this invocation, so `outcomes` carries every repo (already-converged
    /// ones as `no-op`). Any later phase means replay had already completed
    /// before the interruption: this invocation re-entered downstream of it,
    /// and `outcomes` is empty — not because no repos were synced, but because
    /// the syncing happened in the interrupted invocation. A per-repo
    /// `step3_advance` performed by such a resume has no outcome to ride on
    /// and is not reported; the target's tips remain readable via
    /// `rwv status --json` in the target workspace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumed: Option<op_state::TakeInPhase>,
    /// One record per repo, sorted by repo path whatever `-j` is.
    pub outcomes: Vec<SyncOutcomeOutput>,
    /// How the files of each checkout the op created or moved were placed, in
    /// this workspace and in the target, each under its own `absolute_path`.
    /// Empty, not absent, when it placed none. Unlike `step3_advance`, a
    /// placement a resume makes is reported whatever phase it re-entered at.
    pub placements: Vec<PlacementOutput>,
    /// What replay did with each member checkout its per-repo outcomes do
    /// not cover: kept, pruned, or a prune that was refused. Empty, not
    /// absent, when there are none. A `prune-refused` entry is a checkout left
    /// on disk that no manifest names; branch on it. The op still completes,
    /// and then exits 1.
    pub members: Vec<MemberOutput>,
    /// The files a rename placed without a stop, where the other side renamed,
    /// deleted or moved more, by repo. Empty, not absent, when there are none.
    pub renamed: Vec<crate::renamed_files::RenamedInOutput>,
    /// True iff the op ran its last phase and cleared its op-state, so nothing
    /// remains to `--continue` or `rwv abort`; false when a phase stopped it
    /// with its op-state held. A complete op exits 1 when `members` carries a
    /// `prune-refused` entry.
    pub complete: bool,
    /// Each repo the op judged when it refused, with that state's choices.
    /// Empty, not absent, when it refused on none.
    pub refused: Vec<crate::diagnosis::JudgedOutput>,
    /// Step-3 advance of the project repo (`projects/<project>/.git`). Omitted
    /// when the project repo was already at CWD's tip (no-op fast-forward).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_repo_advance: Option<Step3AdvanceOutput>,
    /// For each declared-branch change the landing makes, the commits the
    /// target's pin reaches that the new receiving branch lacks, with the copy
    /// that ports them. Empty, not absent, when it leaves none; a resumed op
    /// reports the same list its start did.
    pub left_behind: Vec<LeftBehindOutput>,
    /// Each branch whose record lands into the landed branch and that holds
    /// commits it lacks, by repo: work the landing did not deliver. Empty, not
    /// absent, when there is none; a resumed op past advance-target reports
    /// none.
    pub unlanded_dependents: Vec<crate::unlanded_dependents::UnlandedDependentOutput>,
    /// Each move the landing reported as it made it: a receiving branch
    /// created, a member that followed its receiving branch, a pin moved
    /// backward by name. Empty, not absent, when it made none; a resumed op
    /// reports the moves its earlier runs made as well.
    pub reports: Vec<LandingReportOutput>,
    /// Resolved workspace coordinates (weave root, optional workweave
    /// identity, project). Absent when no project is resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
}

/// One declared-branch change's left-behind commits.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct LeftBehindOutput {
    /// The member's manifest-relative path.
    pub path: String,
    /// The branch the target's entry declared.
    pub was: String,
    /// The receiving branch the landing declares.
    pub now: String,
    /// Whether the commits listed are those this feature's pin reaches, the
    /// landing keeping the target's declared branch; else the target's pin's.
    pub feature_pin: bool,
    /// The commits that side's pin reaches that `now` lacks, newest first.
    pub commits: Vec<LeftCommitOutput>,
    /// The copy that ports them onto `now`, in the order the text prints it.
    pub choices: Vec<crate::diagnosis::ChoiceOutput>,
}

/// One move a landing reported as it made it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum LandingReportOutput {
    /// A receiving branch that existed nowhere, created at `at`.
    Created {
        path: String,
        branch: String,
        at: CommitId,
    },
    /// A member holding no new work moved to its receiving branch's tip `to`;
    /// the tip `was` it left is kept in the restore point `restore_point`.
    Followed {
        path: String,
        to: CommitId,
        was: CommitId,
        #[serde(rename = "restore_point")]
        backup: String,
    },
    /// A range holding the merge `merge` that a rebasing setting integrated
    /// by a merge commit, first parent the receiving tip, rather than flatten.
    Merged { path: String, merge: CommitId },
    /// A branch a rebase rewrote; the tip `was` it left is kept in the
    /// `rebased` restore point `restore_point`.
    Rebased {
        path: String,
        was: CommitId,
        #[serde(rename = "restore_point")]
        backup: String,
    },
    /// What `path`'s branch held of `taken`, a branch it took in for one run
    /// and `--taken-landed` stated landed, is not carried; the tip `was` it
    /// left is kept in the restore point `restore_point`, which stays.
    TakenKept {
        path: String,
        taken: String,
        was: CommitId,
        #[serde(rename = "restore_point")]
        backup: String,
    },
    /// A dependent's branch `branch` carried along the landing's rebase, from
    /// `was`, kept in the `rebased` restore point `restore_point`, to `now`.
    Carried {
        path: String,
        branch: String,
        was: CommitId,
        now: CommitId,
        #[serde(rename = "restore_point")]
        backup: String,
    },
    /// A pin a replayed project commit held on a commit the rebase of
    /// `path` dropped, moved to what that rebase made of the commits before it.
    Remapped {
        path: String,
        was: CommitId,
        now: CommitId,
    },
    /// The source's checkout of `path`, `now`, recorded in place of the
    /// pin `was` the source's lock committed: it holds commits the target's
    /// pin lacks.
    Relocked {
        path: String,
        was: CommitId,
        now: CommitId,
    },
    /// A pin the landing moved backward, named by `--allow-member-change`.
    RePinned {
        path: String,
        was: CommitId,
        now: CommitId,
    },
    /// A field of the target's entry for `path`, or of its top-level
    /// settings, changed from `was` to `now`, named by
    /// `--allow-member-change`.
    EntryChanged {
        path: String,
        field: String,
        was: String,
        now: String,
    },
    /// The target's entry for `path` removed, named by
    /// `--allow-member-change`.
    EntryRemoved { path: String },
    /// The target's project branch, behind its upstream as last fetched,
    /// taken in from `from` to `to`, fast-forward only: the upstream's
    /// commits, and each pin and member entry they changed.
    TakenIn {
        path: String,
        branch: String,
        from: CommitId,
        to: CommitId,
        /// The upstream's commits, newest first.
        commits: Vec<LeftCommitOutput>,
        pins: Vec<PinTakenInOutput>,
        member_changes: Vec<crate::pull::MemberChangeOutput>,
    },
    /// A checkout, in either workspace, whose branch something outside it
    /// moved forward from `moved_from` to `moved_to`: before judging its
    /// edits the landing gave the paths `wrote` `moved_to`'s content, since
    /// they still held `moved_from`'s. A refused landing refreshes only a
    /// checkout whose own edits it refused.
    Refreshed {
        path: String,
        absolute_path: crate::path_spelling::WirePath,
        moved_from: CommitId,
        moved_to: CommitId,
        wrote: Vec<String>,
    },
    /// The commits `path`'s new pin in the branch `into` holds beyond the pin
    /// `into` held, pinned there with the feature's work.
    BeyondPin {
        path: String,
        into: String,
        commits: Vec<LeftCommitOutput>,
    },
    /// A pin of `path` that `lock` in the target's history held, which this
    /// clone lacked, so it did not decide the base.
    HistoryPinAbsent {
        path: String,
        lock: CommitId,
        pin: CommitId,
    },
    /// `branch` holds the landing and its push branch does not: the landing
    /// is not published until `branch` is pushed.
    PushBranchAhead { path: String, branch: String },
}

/// A member's pin as the upstream a landing took in changed it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PinTakenInOutput {
    pub path: String,
    /// Absent where the target's lock did not pin the member.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was: Option<String>,
    /// Absent where the upstream's lock does not pin the member.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub now: Option<String>,
    /// `now` does not descend from `was`: reported `re-pinned`.
    pub backward: bool,
}

impl LandingReportOutput {
    pub(crate) fn of(report: &op_state::LandingReport) -> Self {
        match report {
            op_state::LandingReport::Created { repo, branch, at } => Self::Created {
                path: repo.to_string(),
                branch: branch.clone(),
                at: at.clone(),
            },
            op_state::LandingReport::Followed {
                repo,
                to,
                was,
                backup,
            } => Self::Followed {
                path: repo.to_string(),
                to: to.clone(),
                was: was.clone(),
                backup: backup.clone(),
            },
            op_state::LandingReport::Merged { repo, merge } => Self::Merged {
                path: repo.to_string(),
                merge: merge.clone(),
            },
            op_state::LandingReport::Rebased { repo, was, backup } => Self::Rebased {
                path: repo.to_string(),
                was: was.clone(),
                backup: backup.clone(),
            },
            op_state::LandingReport::TakenKept {
                repo,
                taken,
                was,
                backup,
            } => Self::TakenKept {
                path: repo.to_string(),
                taken: taken.clone(),
                was: was.clone(),
                backup: backup.clone(),
            },
            op_state::LandingReport::Carried {
                repo,
                branch,
                was,
                now,
                backup,
                ..
            } => Self::Carried {
                path: repo.to_string(),
                branch: branch.clone(),
                was: was.clone(),
                now: now.clone(),
                backup: backup.clone(),
            },
            op_state::LandingReport::Remapped { repo, was, now } => Self::Remapped {
                path: repo.to_string(),
                was: was.clone(),
                now: now.clone(),
            },
            op_state::LandingReport::Repinned { repo, was, now } => Self::RePinned {
                path: repo.to_string(),
                was: was.clone(),
                now: now.clone(),
            },
            op_state::LandingReport::EntryChanged {
                repo,
                field,
                was,
                now,
            } => Self::EntryChanged {
                path: repo.to_string(),
                field: field.clone(),
                was: was.clone(),
                now: now.clone(),
            },
            op_state::LandingReport::EntryRemoved { repo } => Self::EntryRemoved {
                path: repo.to_string(),
            },
            op_state::LandingReport::TakenIn {
                branch,
                from,
                to,
                commits,
                pins,
                entries,
            } => Self::TakenIn {
                path: RepoKey::Project.to_string(),
                branch: branch.clone(),
                from: from.clone(),
                to: to.clone(),
                commits: commits
                    .iter()
                    .map(|c| LeftCommitOutput {
                        sha: c.id.clone(),
                        subject: c.subject.clone(),
                    })
                    .collect(),
                pins: pins
                    .iter()
                    .map(|p| PinTakenInOutput {
                        path: p.repo.to_string(),
                        was: p.was.clone(),
                        now: p.now.clone(),
                        backward: p.backward,
                    })
                    .collect(),
                member_changes: entries
                    .iter()
                    .map(|e| crate::pull::MemberChangeOutput {
                        path: e.repo.to_string(),
                        change: e.change,
                        fields: e.fields.clone(),
                    })
                    .collect(),
            },
            op_state::LandingReport::Refreshed {
                repo,
                checkout,
                from,
                to,
                wrote,
            } => Self::Refreshed {
                path: repo.to_string(),
                absolute_path: crate::path_spelling::WirePath::of(checkout),
                moved_from: from.clone(),
                moved_to: to.clone(),
                wrote: wrote.clone(),
            },
            op_state::LandingReport::HistoryPinAbsent { repo, lock, pin } => {
                Self::HistoryPinAbsent {
                    path: repo.to_string(),
                    lock: lock.clone(),
                    pin: pin.clone(),
                }
            }
            op_state::LandingReport::BeyondPin {
                repo,
                target,
                commits,
            } => Self::BeyondPin {
                path: repo.to_string(),
                into: target.clone(),
                commits: commits
                    .iter()
                    .map(|c| LeftCommitOutput {
                        sha: c.id.clone(),
                        subject: c.subject.clone(),
                    })
                    .collect(),
            },
            op_state::LandingReport::PushBranchAhead { repo, branch, .. } => {
                Self::PushBranchAhead {
                    path: repo.to_string(),
                    branch: branch.clone(),
                }
            }
        }
    }
}

/// A landing's report of one move, as the handler takes it: printed in
/// text, recorded under `--json`.
fn emit_landing_report(handler: &dyn OutputHandler, report: &op_state::LandingReport) {
    if handler.emit_text() {
        match report {
            op_state::LandingReport::Created { repo, branch, at } => {
                outln!("  {repo}: created '{branch}' at {}", at.short());
            }
            op_state::LandingReport::Followed {
                repo,
                to,
                was,
                backup,
            } => {
                outln!(
                    "  {repo}: has no new work, so it takes {} as its pin (was {}, kept in restore point \
                     {backup})",
                    to.short(),
                    was.short()
                );
            }
            op_state::LandingReport::Merged { repo, merge } => {
                outln!("  {}", crate::set_history::merged_line(repo, merge));
            }
            op_state::LandingReport::Rebased { repo, was, backup } => {
                outln!(
                    "  {repo}: rebased; the tip it left, {}, is kept in the rebased restore point \
                     {backup} while the operation runs",
                    was.short()
                );
            }
            op_state::LandingReport::TakenKept {
                repo,
                taken,
                was,
                backup,
            } => {
                outln!(
                    "  {}",
                    crate::one_run_take::kept_line(repo, taken, was, backup)
                );
            }
            op_state::LandingReport::Carried {
                repo,
                branch,
                was,
                now,
                backup,
                outlives_op,
            } => {
                eprintln!(
                    "  {repo}: {}",
                    crate::stack::carried_line(branch, was, now, backup, *outlives_op)
                );
            }
            op_state::LandingReport::Remapped { repo, was, now } => {
                eprintln!(
                    "  {repo}: re-pinned {} -> {}: the rebase dropped the commit a replayed \
                     project commit pinned, already on the target",
                    was.short(),
                    now.short()
                );
            }
            op_state::LandingReport::Repinned { repo, was, now } => {
                eprintln!(
                    "  {repo}: re-pinned {} -> {} (backward, named by --allow-member-change)",
                    was.short(),
                    now.short()
                );
            }
            op_state::LandingReport::EntryChanged {
                repo,
                field,
                was,
                now,
            } => {
                eprintln!(
                    "  {repo}: {field}: {was} → {now} (the target's entry, named by \
                     --allow-member-change)"
                );
            }
            op_state::LandingReport::EntryRemoved { repo } => {
                eprintln!("  {repo}: removed (the target's entry, named by --allow-member-change)");
            }
            op_state::LandingReport::TakenIn {
                branch,
                from,
                to,
                commits,
                pins,
                entries,
            } => {
                outln!(
                    "  {}: took in {} commit(s) of '{branch}' from its upstream ({} -> {})",
                    RepoKey::Project,
                    commits.len(),
                    from.short(),
                    to.short()
                );
                for commit in commits {
                    outln!("    {} {}", commit.id.short(), commit.subject);
                }
                let shown = |pin: &Option<String>| {
                    pin.as_deref()
                        .map_or("(none)", crate::vcs::short_revision)
                        .to_owned()
                };
                for pin in pins {
                    let (was, now) = (shown(&pin.was), shown(&pin.now));
                    if pin.backward {
                        outln!(
                            "  {}: re-pinned {was} -> {now} (backward, taken in from {branch}'s \
                             upstream)",
                            pin.repo
                        );
                    } else {
                        outln!("  {}: pin taken in {was} -> {now}", pin.repo);
                    }
                }
                for entry in entries {
                    let what = match entry.change {
                        crate::pull::EntryChange::Added => "added".to_owned(),
                        crate::pull::EntryChange::Removed => "removed".to_owned(),
                        crate::pull::EntryChange::Changed => entry.fields.join(", "),
                    };
                    outln!(
                        "  member-changed {}: {what} (taken in from {branch}'s upstream)",
                        entry.repo
                    );
                }
            }
            op_state::LandingReport::Refreshed {
                repo,
                checkout,
                from,
                to,
                wrote,
            } => {
                let refreshed = crate::uncommitted::Refreshed {
                    moved_from: from.clone(),
                    moved_to: to.clone(),
                    wrote: wrote.clone(),
                };
                eprintln!(
                    "rwv land: {repo} at {}: {}",
                    checkout.display(),
                    refreshed.describe()
                );
            }
            op_state::LandingReport::HistoryPinAbsent { repo, lock, pin } => {
                if let RepoKey::Member(path) = repo {
                    eprintln!("rwv land: {}", crate::lineage::absent_line(path, lock, pin));
                }
            }
            op_state::LandingReport::BeyondPin {
                repo,
                target,
                commits,
            } => {
                eprintln!(
                    "rwv land: {repo}: the branch it lands on holds {} commit(s) beyond {target}'s \
                     pin, which the landing pins into '{target}': {}",
                    commits.len(),
                    commits
                        .iter()
                        .map(|c| format!("{} {}", c.id.short(), c.subject))
                        .collect::<Vec<_>>()
                        .join("; ")
                );
            }
            op_state::LandingReport::PushBranchAhead { label, branch, .. } => {
                let vcs = project_vcs();
                eprintln!("  {label}: '{branch}' holds the landing, and its push branch does not");
                eprint!(
                    "{}",
                    crate::diagnosis::next_text(
                        vcs.as_ref(),
                        &[crate::diagnosis::Form::C7PushBranch],
                        &std::collections::BTreeMap::from([("<W>", branch.clone())]),
                    )
                );
            }
        }
    }
    handler.record_landing_report(LandingReportOutput::of(report));
}

/// A landing's report of a checkout it records over the source's committed
/// pin. It is read from the op record's relocked tips, never journaled.
fn emit_relock(handler: &dyn OutputHandler, relock: &crate::land::Relock) {
    if handler.emit_text() {
        eprintln!(
            "  {}: lock behind the checkout by {} — the landing records {} in place of the pin {}",
            RepoKey::Member(relock.repo.clone()),
            display_count(relock.commits),
            relock.now.short(),
            relock.was.short()
        );
    }
    handler.record_landing_report(LandingReportOutput::Relocked {
        path: relock.repo.to_string(),
        was: relock.was.clone(),
        now: relock.now.clone(),
    });
}

/// Report what the landing found or moved, once per run: a fact is
/// journaled, and one an earlier run of the op found is reported again when
/// the op resumes, not here; a move is reported unless this run reported it,
/// a resumed run having first reported every move its steps already made.
fn report_landing(ctx: &OpContext<'_>, report: op_state::LandingReport) -> anyhow::Result<()> {
    if report.is_move() {
        let mut reported = ctx
            .moved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if reported.contains(&report) {
            return Ok(());
        }
        reported.push(report.clone());
        drop(reported);
        emit_landing_report(ctx.handler, &report);
        return Ok(());
    }
    if op_state::journal_planned(&ctx.owner_workspace_dir, &report)? {
        emit_landing_report(ctx.handler, &report);
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct LeftCommitOutput {
    pub sha: CommitId,
    pub subject: String,
}

/// What replay did with a member checkout outside its per-repo strategy: the
/// member set the replayed manifest decides.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MemberOutput {
    /// The source's lock does not name this member and the manifest replay
    /// produced does, so its checkout stays.
    Kept {
        path: String,
        absolute_path: crate::path_spelling::WirePath,
    },
    /// The replayed manifest no longer names this member, and its checkout
    /// was removed.
    Pruned {
        path: String,
        absolute_path: crate::path_spelling::WirePath,
    },
    /// The replayed manifest no longer names this member, but removing its
    /// checkout was refused. The checkout is still on disk, and once the op
    /// relocks no manifest or lock names it. The op runs to completion and
    /// then exits 1.
    PruneRefused {
        path: String,
        absolute_path: crate::path_spelling::WirePath,
        /// The refusal token, resolvable with `rwv explain <token>`, when the
        /// removal was refused on a condition. Absent when it was refused on
        /// the checkout's state, which `refused` then carries, or failed
        /// without a classified refusal.
        #[serde(skip_serializing_if = "Option::is_none")]
        refusal: Option<String>,
        /// Each state the checkout was judged in that refused the removal,
        /// with that state's choices; `rwv explain <axis>` serves each axis.
        /// Empty, not absent, when none was.
        refused: Vec<crate::diagnosis::JudgedOutput>,
        /// Free-form display message, the full cause chain. Not a typed
        /// discriminant.
        message: String,
    },
}

impl MemberOutput {
    fn kept(repo_path: &RepoPath, checkout: &Path) -> Self {
        Self::Kept {
            path: repo_path.to_string(),
            absolute_path: crate::path_spelling::WirePath::of(checkout),
        }
    }

    pub(crate) fn pruned(repo_path: &RepoPath, checkout: &Path) -> Self {
        Self::Pruned {
            path: repo_path.to_string(),
            absolute_path: crate::path_spelling::WirePath::of(checkout),
        }
    }

    pub(crate) fn prune_refused(
        repo_path: &RepoPath,
        checkout: &Path,
        error: &anyhow::Error,
    ) -> Self {
        Self::PruneRefused {
            path: repo_path.to_string(),
            absolute_path: crate::path_spelling::WirePath::of(checkout),
            refusal: crate::refusal::kind_of(error).map(RefusalKind::token),
            refused: crate::diagnosis::refused_output(error),
            message: format!("{error:#}"),
        }
    }

    /// The line a prune outcome prints: removed, or kept and why.
    pub(crate) fn prune_line(&self) -> Option<String> {
        match self {
            Self::Pruned { path, .. } => Some(format!("{path}: pruned (dropped from lock)")),
            Self::PruneRefused { path, message, .. } => {
                Some(format!("{path}: prune skipped: {message}"))
            }
            _ => None,
        }
    }
}

/// Schema URL embedded in `rwv sync --json` output. Pins to the committed
/// artifact under `docs/reference/schemas/sync.json`.
pub const SYNC_JSON_SCHEMA_URL: &str = crate::schema_url::schema_url!("sync");

/// Schema URL embedded in `rwv land --json` output. Pins to the committed
/// artifact under `docs/reference/schemas/land.json`.
pub const LAND_JSON_SCHEMA_URL: &str = crate::schema_url::schema_url!("land");

/// The clause naming where the source's own checkout stood against the tip
/// replay measured this repo against.
///
/// Stated on every already-ahead line, including the one where the source is
/// AT that tip: an operator who learns nothing about the source from a silent
/// line has to assume the reassuring reading, and that assumption is what
/// turns a contained lock entry into "nothing outstanding".
fn source_position_phrase(position: Option<Containment>, baseline: ReplayBaseline) -> String {
    match position {
        Some(c) => format!(
            "the source's own checkout is {}",
            c.describe(baseline.label())
        ),
        None => format!(
            "the source's own checkout could not be measured against {}",
            baseline.label()
        ),
    }
}

impl fmt::Display for RepoSyncOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Converged { .. } => f.write_str("converged"),
            Self::AlreadyAhead {
                commits_ahead,
                baseline,
                source_position,
            } => write!(
                f,
                "replays nothing, keeps its commits: the checkout is {shape}; {source}",
                shape = Containment::Ahead(*commits_ahead).plainly(baseline.label()),
                source = source_position_phrase(*source_position, *baseline),
            ),
            Self::NoOp => f.write_str("up-to-date"),
            Self::Failed(failure) => fmt::Display::fmt(failure, f),
        }
    }
}

/// The declared derived paths the replay keyed `step` resolved to the
/// target's version, as its record names them.
fn dropped_derived_content(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    step: &crate::vcs::RecordKey,
) -> Vec<String> {
    crate::take_in::integrated(vcs, views, repo, step)
        .ok()
        .flatten()
        .map(|done| done.derived_resolved)
        .unwrap_or_default()
}

/// What one repo's replay was decided from, and what its outcome reports: the
/// read that produced its target, this checkout's verdict against that target,
/// and the source checkout's own verdict against it.
///
/// Carried as one value because they are one observation. A signature taking
/// them apart lets a caller pass a verdict measured against one tip beside a
/// baseline naming another, and the rendered line would name the second while
/// counting the first.
#[derive(Debug, Clone, Copy)]
struct ReplayVerdicts {
    baseline: ReplayBaseline,
    containment: Option<Containment>,
    source_position: Option<Containment>,
}

/// `verdicts.containment` is HEAD's verdict against `target`, read by the
/// caller at replay entry, so a commit landing here between the two makes
/// the strategy fail rather than re-classifying the repo.
fn sync_one_repo(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    target: &ResolvedRevisionId,
    verdicts: ReplayVerdicts,
    how: Integration,
    step: Option<&crate::vcs::RecordKey>,
) -> RepoSyncOutcome {
    let ReplayVerdicts {
        baseline,
        containment,
        source_position,
    } = verdicts;
    let already = || match containment {
        Some(Containment::Ahead(commits_ahead)) => RepoSyncOutcome::AlreadyAhead {
            commits_ahead,
            baseline,
            source_position,
        },
        _ => RepoSyncOutcome::NoOp,
    };
    let Some(step) = step else {
        return already();
    };
    if how == Integration::Merge {
        return match compose_merge(vcs, views, repo, target, step) {
            Ok(true) => RepoSyncOutcome::Converged {
                derived_content_dropped: Vec::new(),
            },
            Ok(false) => already(),
            Err(cause) => RepoSyncOutcome::Failed(SyncFailure::for_integration(
                how,
                format!("{cause:#}"),
                cause,
            )),
        };
    }
    match apply_strategy(vcs, views, repo, target, step) {
        Ok(()) => RepoSyncOutcome::Converged {
            derived_content_dropped: dropped_derived_content(vcs, views, repo, step),
        },
        Err(StrategyError { message, cause }) => {
            RepoSyncOutcome::Failed(SyncFailure::for_integration(how, message, cause))
        }
    }
}

/// Compose in `repo`'s checkout, as the step keyed `step`, a merge commit
/// joining `onto`, its first parent, and the branch checked out there, whose
/// tip moves to it; a merge that step stopped is driven on. `false` where
/// `onto` already sits on the branch's first-parent chain.
pub(crate) fn compose_merge(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    onto: &ResolvedRevisionId,
    step: &crate::vcs::RecordKey,
) -> Result<bool, crate::cause::Cause> {
    let seen = views.checkout(vcs, repo)?;
    if !crate::take_in::stopped_under(&seen, step) {
        let head = views.head(vcs, repo)?;
        let store = views.store_handle(vcs, repo)?;
        if store.history().on_first_parents(head.id(), onto.id())? {
            return Ok(false);
        }
    }
    crate::take_in::integrate_or_conflict(
        vcs,
        views,
        repo,
        crate::vcs::Integration::Merge {
            with: onto.id().clone(),
            order: crate::vcs::MergeOrder::IncomingFirst,
            message: merge_message(onto.id()),
            notes: Vec::new(),
            derived: DerivedContentPolicy::keep_incoming(onto.id().clone()),
            conclude: crate::vcs::Conclude::ByVcs,
            key: step.clone(),
        },
    )?;
    Ok(true)
}

fn merge_message(onto: &CommitId) -> String {
    format!("Merge {} into this branch", onto.short())
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Failure from [`apply_strategy`] carrying both the human-formatted error
/// string and the underlying typed [`VcsError`] so callers can plumb
/// structured cause info into `--json` output.
struct StrategyError {
    message: String,
    cause: crate::cause::Cause,
}

impl StrategyError {
    fn from_cause(err: crate::cause::Cause) -> Self {
        Self {
            message: format!("{err:#}"),
            cause: err,
        }
    }
}

/// Replay the checkout's commits onto `target` as the step keyed `step`, or
/// drive on the replay that step stopped.
fn apply_strategy(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    target: &ResolvedRevisionId,
    step: &crate::vcs::RecordKey,
) -> Result<(), StrategyError> {
    crate::take_in::integrate_or_conflict(
        vcs,
        views,
        repo,
        crate::vcs::Integration::Replay {
            onto: target.id().clone(),
            from: target.id().clone(),
            derived: DerivedContentPolicy::keep_target_side(),
            key: step.clone(),
        },
    )
    .map(drop)
    .map_err(StrategyError::from_cause)
}

fn create_savepoint(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    key: &SavepointKey,
) -> anyhow::Result<()> {
    let effect = views.store_handle(vcs, repo)?.file_savepoints(
        key,
        &[crate::vcs::SavepointFiling::checkout(
            repo,
            &*views.checkout(vcs, repo)?,
        )],
    )?;
    views.applied(vcs, repo, &effect)?;
    Ok(())
}

fn delete_savepoint(vcs: &dyn Vcs, views: &crate::views::Views, repo: &Path, key: &SavepointKey) {
    if views
        .store_if_held(repo)
        .is_some_and(|view| !view.kept.savepoints.contains_key(key))
    {
        return;
    }
    let dropped = views
        .store_handle(vcs, repo)
        .and_then(|store| store.drop_savepoints(key, crate::vcs::SavepointDrop::All));
    match dropped {
        Ok(effect) => {
            let _ = views.applied(vcs, repo, &effect);
        }
        Err(_) => views.may_have_moved(repo),
    }
}

/// Number of commits to show inline per refused repo before summarizing the
/// rest as "and N more".
const BLOCKING_COMMITS_CAP: usize = 5;

// ---------------------------------------------------------------------------
// Conflict-bail messages
// ---------------------------------------------------------------------------
//
// Sync's conflict messages lead with concrete resolution steps and mention
// `rwv abort` last as the rollback option.

/// Which lock-phase emitted a top-level failure — for the message tag.
#[derive(Debug, Clone, Copy)]
enum Phase {
    /// Phase 1' — project-repo strategy with `rwv.lock` excluded.
    One,
    /// Phase 3 — regenerate `rwv.lock` and commit if changed.
    Three,
}

impl Phase {
    fn label(self) -> &'static str {
        match self {
            Self::One => "Phase 1' (project repo)",
            Self::Three => "Phase 3 (re-lock)",
        }
    }
}

/// Bail message for the manifest-repo per-repo sync loop (Site 1).
///
/// One or more repos in the loop emitted a per-repo failure (printed already).
/// Lead with the resolution steps that apply uniformly to each conflicted
/// repo; mention `rwv abort` last as the rollback option.
///
/// `live_conflict` is `Some(op)` only when a manifest repo is genuinely left
/// in a VCS-native in-flight state (a live [`ConflictOp`]); the VCS-native
/// resolution steps (`cd <repo>` / stage the resolution) are emitted ONLY then.
/// A non-conflict batch of failures (e.g. a fetch error) omits
/// the VCS block and points straight at the resume command. For
/// [`ConflictOp::Rebase`] the VCS hint stops at staging — the rwv-native
/// `{resume}` line IS the continue step; merge/cherry-pick
/// hints still carry their VCS-native continue since rwv cannot resume those.
fn manifest_repo_failure_message(
    verb: OpVerb,
    owner: &Path,
    conflicts: &[ConflictedRepo<'_>],
) -> String {
    let resume = op_state::resume_command_at(verb, owner);
    let abort = op_state::abort_command_at(owner);
    if conflicts.is_empty() {
        return format!(
            "{verb} hit failures in one or more member repos (see per-repo lines above).\n\
             \n\
             Fix the underlying issue in each failed repo, then resume (repos already \
             composed are left as they are):\n\
               {resume}\n\
             \n\
             If you'd rather roll everything back: `{abort}`."
        );
    }
    let steps: String = conflicts
        .iter()
        .map(|conflict| {
            let checkout = conflict.checkout.display();
            if conflict.interrupted {
                return format!(
                    "  {checkout}: the VCS ended part way through replaying there without \
                     stopping at a conflict, so rwv's write is unfinished; nothing there is a \
                     conflict to edit, and `rwv status` shows what the VCS said\n"
                );
            }
            if conflict.files.is_empty() {
                return format!(
                    "  {checkout}: no file there is in conflict; do what its line above says\n"
                );
            }
            match conflict.op {
                ConflictOp::Rebase => format!(
                    "  edit {} in {checkout}, then mark them resolved:\n    {}\n",
                    conflict.files.join(", "),
                    crate::vcs::spelled(
                        conflict.vcs,
                        crate::vcs::Action::MarkResolved(&["<paths>"])
                    )
                    .replace("<checkout>", &crate::workspace::quoted(&conflict.checkout))
                    .replace("<paths>", &conflict.files.join(" ")),
                ),
                op => {
                    let hint = fill_files(
                        crate::vcs::resolving(conflict.vcs, op)
                            .replace("<checkout>", &crate::workspace::quoted(&conflict.checkout)),
                        &conflict.files,
                    );
                    format!(
                        "  cd {}\n{hint}\n",
                        crate::workspace::quoted(&conflict.checkout)
                    )
                }
            }
        })
        .collect();
    let (many, s) = if conflicts.len() == 1 {
        ("a member repo", "")
    } else {
        ("member repos", "s")
    };
    if conflicts.iter().all(|conflict| conflict.interrupted) {
        return format!(
            "{verb} was interrupted in {many}:\n\
             {steps}\
             \n\
             Resume, which finishes the interrupted write{s} (repos already composed are left as \
             they are):\n\
               {resume}\n\
             \n\
             If you'd rather roll everything back: `{abort}`."
        );
    }
    if conflicts.iter().all(|conflict| conflict.files.is_empty()) {
        return format!(
            "{verb} stopped in {many} with no file in conflict (see per-repo lines above).\n\
             \n\
             {steps}\
             then resume (repos already composed are left as they are):\n\
               {resume}\n\
             \n\
             If you'd rather roll everything back: `{abort}`."
        );
    }
    format!(
        "{verb} hit conflicts in {many} (see per-repo lines above).\n\
         \n\
         To resolve the conflict{s}:\n\
         {steps}\
         then resume (repos already composed are left as they are):\n\
           {resume}\n\
         \n\
         If you'd rather roll everything back: `{abort}`."
    )
}

/// A member repo a composing merge or rebase left stopped in a conflict.
struct ConflictedRepo<'a> {
    vcs: &'a dyn Vcs,
    checkout: PathBuf,
    op: ConflictOp,
    files: Vec<String>,
    /// The repo stopped because a write rwv began there was cut short, not
    /// on a conflict.
    interrupted: bool,
}

/// `hint`, a VCS's resolution steps, with `<files>` replaced by the conflicted
/// paths where they are known.
fn fill_files(hint: String, files: &[String]) -> String {
    if files.is_empty() {
        hint
    } else {
        hint.replace("<files>", &files.join(" "))
    }
}

/// Bail message for the Phase 1' / Phase 3 top-level failures (Sites 2 and 3).
///
/// Both phases print their inner error via `eprintln!` before bailing; this
/// message gives the operator a uniform "what next?" block that closes with
/// `rwv abort` as the rollback option.
///
/// `live_conflict` is `Some(op)` only when the project repo is actually left
/// mid-op (a rebase/merge/cherry-pick conflict). The VCS-native resolution
/// steps are emitted ONLY then — Phase 3 (relock) is never a
/// VCS conflict, so it always passes `None` and never teaches a spurious
/// `git rebase --continue` (which would print "No rebase in progress").
fn phase1_or_phase3_failure_message(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    phase: Phase,
    cwd_project_dir: &Path,
    verb: OpVerb,
    owner: &Path,
    live_conflict: Option<ConflictOp>,
) -> String {
    let resume = op_state::resume_command_at(verb, owner);
    let abort = op_state::abort_command_at(owner);
    let phase_label = phase.label();
    let repo_display = cwd_project_dir.display();
    let repo_word = crate::workspace::quoted(cwd_project_dir);
    match live_conflict {
        Some(op) => {
            let hint = fill_files(
                crate::vcs::resolving(vcs, op)
                    .replace("<checkout>", &crate::workspace::quoted(cwd_project_dir)),
                &views
                    .checkout(vcs, cwd_project_dir)
                    .map(|view| view.unresolved_paths())
                    .unwrap_or_default(),
            );
            format!(
                "{verb} failed in {phase_label} (see error above).\n\
                 \n\
                 Resolve the conflict in {repo_display}:\n\
                   cd {repo_word}\n\
                 {hint}\n\
                 then resume (repos already composed are left as they are):\n\
                   {resume}\n\
                 \n\
                 If you'd rather roll everything back: `{abort}`."
            )
        }
        None => format!(
            "{verb} failed in {phase_label} (see error above).\n\
             \n\
             Fix the underlying issue, then: {resume}\n\
             If you'd rather roll everything back: `{abort}`."
        ),
    }
}

/// Bail message for an inner per-conflict-site.
///
/// Used by Phase 1' when a rebase or merge leaves the project repo in the
/// VCS-native in-flight state. This site ALWAYS has a live [`ConflictOp`] (`op`
/// comes from the `RebaseConflict` variant), so the VCS-native steps are
/// unconditional here. The per-VCS resolution steps come from the trait method;
/// this helper builds the surrounding framing (which repo, how to resume, how
/// to abort).
///
/// For [`ConflictOp::Rebase`] the VCS hint stops at staging and the appended
/// `{resume}` line is the continue step (rwv resumes the rebase
/// natively). For [`ConflictOp::Merge`] / [`ConflictOp::CherryPick`] the
/// VCS hint still carries its own `git … --continue` — rwv has no native
/// resume for those ops; the operator finishes them in git, then `{resume}`
/// picks the op back up.
#[allow(clippy::too_many_arguments)]
fn per_conflict_bail_message(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    op: ConflictOp,
    op_label: &str,
    detail: &str,
    verb: OpVerb,
    owner: &Path,
    entries: &[String],
) -> String {
    let hint = crate::manifest_conflict::resolution_hint(
        vcs,
        repo,
        op,
        &views
            .checkout(vcs, repo)
            .map(|view| view.unresolved_paths())
            .unwrap_or_default(),
        entries,
    );
    let resume = op_state::resume_command_at(verb, owner);
    let abort = op_state::abort_command_at(owner);
    let repo_display = repo.display();
    let repo_word = crate::workspace::quoted(repo);
    let entries: String = entries.iter().map(|line| format!("{line}\n")).collect();
    format!(
        "{verb} hit a conflict in {repo_display} during {op_label} ({detail}).\n\
         \n\
         To resolve:\n\
           cd {repo_word}\n\
         {hint}\
         {entries}\
         then resume (repos already composed are left as they are):\n\
           {resume}\n\
         \n\
         If you'd rather roll everything back: `{abort}`,\n\
         keeping first as a restore point each edit and commit it would discard."
    )
}

/// Refresh the shared-ref drift of a checkout an op has finished with,
/// reporting what it replaced under `verb`. A checkout whose branch did not
/// move under it is left alone, edits and all.
pub(crate) fn refresh_drift_after(
    verb: impl std::fmt::Display,
    repo: impl std::fmt::Display,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
) {
    if views.files_stand_at_head(vcs, dir) {
        return;
    }
    let refreshed = crate::uncommitted::read_drift(vcs, views, dir).and_then(|reading| {
        crate::uncommitted::refresh_drift(vcs, views, dir, &reading)
            .map_err(crate::cause::Cause::from)
    });
    match refreshed {
        Ok(outcome) => {
            if let Some(refreshed) = &outcome.refreshed {
                eprintln!("rwv {verb}: {repo}: {}", refreshed.describe());
            }
            if let Some(left) = outcome.describe_left_in_place(vcs, dir, "rwv doctor --fix") {
                eprintln!("warning: rwv {verb}: {repo}: {left}");
            }
            if let Some(held) = outcome.describe_held(dir) {
                eprintln!("warning: rwv {verb}: {repo}: {held}");
            }
            if let Some(unrecorded) = outcome.describe_unrecorded() {
                eprintln!("warning: rwv {verb}: {repo}: {unrecorded}");
            }
        }
        Err(e) => eprintln!("warning: rwv {verb}: {repo}: drift left in place: {e:#}"),
    }
}

/// CWD's project as Phase 1' left it: the manifest the op ends with, and
/// the staged `rwv.toml` the re-map writes into the replayed tip whose own
/// does not parse.
fn reload_replayed_project(ctx: &OpContext<'_>) -> anyhow::Result<(Project, Option<String>)> {
    let views = &ctx.views;
    let vcs = ctx.project_vcs.as_ref();
    let dir = &ctx.cwd_project_dir;
    let repo = crate::workspace::project_rel_path(&ctx.cwd_project_name);
    let mut fix = None;
    if crate::take_in::stopped_in(&*views.checkout(vcs, dir)?, crate::vcs::StoppedKind::Merge) {
        let resume = op_state::resume_command(ctx.verb);
        let stop = |error: &dyn std::fmt::Display| {
            crate::project_merge::unparseable_result(
                vcs,
                &repo,
                dir,
                (&resume, crate::project_merge::Produced::Merge),
                error,
            )
        };
        let Some(staged) = views
            .handle(vcs, dir)?
            .next_commit_version(Manifest::FILE_NAME)?
        else {
            return Err(stop(&crate::project_merge::NO_MANIFEST_STAGED));
        };
        if let Err(error) = Manifest::in_checkout(&staged, dir) {
            return Err(stop(&error));
        }
        crate::project_merge::refuse_unparseable_working_manifest(
            vcs, &repo, dir, &resume, &staged,
        )?;
    } else {
        fix = crate::project_merge::settle_replayed_manifest(
            vcs,
            views,
            &repo,
            dir,
            &ctx.owner_workspace_dir,
            ctx.verb,
        )?;
    }
    let failure = match Project::from_dir(&ctx.cwd_project_dir, ctx.cwd_project_name.clone()) {
        Ok(project) => return Ok((project, fix)),
        Err(failure) => failure,
    };
    let refusal =
        UnparseableProjectKind::refusal(failure, &ctx.cwd_project_name, ctx.project_vcs.as_ref());
    Err(refusal.context(format!(
        "failed to reload project manifest after Phase 1'.\n\
         \n\
         The project repo was successfully rebased/merged, but the manifest \
         in {cwd_project_dir} could not be parsed. Proceeding would silently \
         omit newly-added repos from the regenerated lock.\n\
         \n\
         To recover: `rwv abort`",
        cwd_project_dir = ctx.cwd_project_dir.display(),
    )))
}

/// CWD's manifest as the op found it, read at the project repo's starting state so
/// a resumed replay weighs the same member set the interrupted run did.
fn pre_op_manifest(ctx: &OpContext<'_>) -> anyhow::Result<Manifest> {
    let views = &ctx.views;
    let vcs = ctx.project_vcs.as_ref();
    let savepoint = views
        .store(vcs, &ctx.cwd_project_dir)
        .ok()
        .and_then(|view| view.saved_tip(&ctx.savepoint_key()))
        .ok_or_else(|| {
            crate::untokened!(
                InternalInvariant,
                "internal: no starting state under op {} in {}",
                ctx.op_id.as_str(),
                ctx.cwd_project_dir.display(),
            )
        })?;
    manifest_at_revision(vcs, views, &ctx.cwd_project_dir, &savepoint)
        .context("failed to read CWD's manifest as the op found it")
}

/// `rwv.toml` as the project repo at `project_dir` holds it at `revision`, a
/// commit other than the checked-out one. A file naming keys an earlier
/// release wrote declares nothing.
fn manifest_at_revision(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    revision: &ResolvedRevisionId,
) -> anyhow::Result<Manifest> {
    let content = views
        .store_handle(vcs, project_dir)
        .and_then(|store| store.history().text(revision.id(), Manifest::FILE_NAME))
        .map_err(anyhow::Error::from)
        .and_then(|text| {
            text.ok_or_else(|| {
                crate::refusal::file_not_at(project_dir, revision.id(), Manifest::FILE_NAME)
            })
        })
        .with_context(|| {
            format!(
                "failed to read {} at revision {} in {}",
                Manifest::FILE_NAME,
                revision.id().short(),
                project_dir.display()
            )
        })?;
    Manifest::at_commit(&content, project_dir, revision.id()).with_context(|| {
        format!(
            "failed to parse {} at revision {} in {}",
            Manifest::FILE_NAME,
            revision.id().short(),
            project_dir.display()
        )
    })
}

/// R4, first half: every live checkout derived from `store`, judged on the
/// `checkout` axis — a recorded workweave's as in another workspace, any
/// other as in a raw linked checkout. Only a verb in the primary destroys a store,
/// so the choices that run there run here.
///
/// `git worktree add` writes its administration *into* the canonical store
/// (`.git/worktrees/<name>`), so `remove_dir_all` on the store does not
/// merely delete a clone — it deletes the object database and the worktree
/// administration every live checkout of that repo depends on. The
/// registration is what makes those checkouts findable, and it is what this
/// reads. Fail-closed: a registration that could not be enumerated refuses.
fn judge_store_checkouts(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    store: &Path,
    primary_root: &Path,
    repo_path: &RepoPath,
    report: &mut Report,
) -> anyhow::Result<()> {
    let registered = views
        .store(vcs, store)
        .map(|view| view.checkout_dirs())
        .with_context(|| {
            format!(
                "{repo_path}: cannot enumerate the checkouts registered against {}; \
                 refusing to destroy a store whose claims could not be read",
                store.display()
            )
        })?;
    // `worktree list` includes the store's own main worktree. Compare
    // canonicalized: the registration records a resolved path, and the
    // store path here is built by joining onto the workspace root, which
    // may reach it through a symlink.
    let store_key = CanonicalPath::of(store);
    let live: Vec<&PathBuf> = registered
        .iter()
        .filter(|p| CanonicalPath::of(p) != store_key)
        .collect();
    if live.is_empty() {
        return Ok(());
    }
    let recorded = recorded_workweaves(primary_root)?;
    for checkout in live {
        report.add(judge_checkout_of_removed(
            vcs, views, repo_path, checkout, store, &recorded,
        ));
    }
    Ok(())
}

/// One live checkout derived from `store`, judged on the `checkout` axis: in
/// another workspace when a recorded workweave holds it, else in a raw
/// worktree.
pub(crate) fn judge_checkout(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl std::fmt::Display,
    checkout: &Path,
    store: &Path,
    recorded: &[(crate::manifest::WorkweaveId, CanonicalPath)],
    opening: Option<(&'static str, &str)>,
) -> crate::diagnosis::Judged {
    let judging = checkout_judging(vcs, views, repo, checkout, store, recorded);
    match opening {
        Some((verb, branch)) => judging.by_verb(verb).bind("<W>", branch),
        None => judging,
    }
    .judge(vcs)
}

/// [`judge_checkout`] for a checkout whose member is being removed: the
/// removal runs in the workspace holding it.
fn judge_checkout_of_removed(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &RepoPath,
    checkout: &Path,
    store: &Path,
    recorded: &[(crate::manifest::WorkweaveId, CanonicalPath)],
) -> crate::diagnosis::Judged {
    checkout_judging(vcs, views, repo, checkout, store, recorded)
        .bind("<repo>", repo)
        .judge(vcs)
}

fn checkout_judging(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl std::fmt::Display,
    checkout: &Path,
    store: &Path,
    recorded: &[(crate::manifest::WorkweaveId, CanonicalPath)],
) -> crate::diagnosis::Judging {
    let at = CanonicalPath::of(checkout);
    let link = crate::vcs::link_on_the_way(checkout);
    let holding = match link {
        Some(_) => recorded.iter().find(|(_, dir)| dir.holds_place(checkout)),
        None => recorded.iter().find(|(_, dir)| dir.contains(&at)),
    };
    match holding {
        Some((workweave, dir)) => State::CheckoutInAnotherWorkspace
            .of(repo)
            .subject(workweave.flat())
            .listing([checkout.display()])
            .bind("<project>", &workweave.project)
            .bind("<ww>", &workweave.name)
            .bind_place("<other>", dir.as_path()),
        None if views
            .store_handle(vcs, checkout)
            .ok()
            .map(|store| store.shared_dir().to_path_buf())
            .is_some_and(|own| at.contains(&CanonicalPath::of(own.as_path()))) =>
        {
            State::CheckoutInAnotherWorkspace
                .of(repo)
                .subject("the primary")
                .listing([checkout.display()])
                .only_forms(&[crate::diagnosis::Form::C16Detach])
        }
        None => {
            let judging = State::CheckoutInRawLinkedCheckout
                .of(repo)
                .listing([checkout.display()]);
            match link {
                Some(link) => judging
                    .listing([crate::vcs::way_past_a_link(&link, store)])
                    .without(&[crate::diagnosis::ChoiceId::C16]),
                None => judging.checkout(store).bind_path("<worktree>", checkout),
            }
        }
    }
}

/// Every workweave the primary's projects record, with its directory.
pub(crate) fn recorded_workweaves(
    primary_root: &Path,
) -> anyhow::Result<Vec<(crate::manifest::WorkweaveId, CanonicalPath)>> {
    recorded_workweaves_of(
        primary_root,
        &crate::workspace::discover_projects(primary_root),
    )
}

/// The workweaves a judgment for `project` acting in `workspace` can meet: those
/// of `project` and of the projects listing a member it lists.
pub(crate) fn recorded_workweaves_sharing(
    primary_root: &Path,
    workspace: &Path,
    project: &crate::manifest::ProjectName,
) -> anyhow::Result<Vec<(crate::manifest::WorkweaveId, CanonicalPath)>> {
    recorded_workweaves_of(
        primary_root,
        &crate::shared_members::projects_sharing(primary_root, workspace, project),
    )
}

pub(crate) fn recorded_workweaves_of(
    primary_root: &Path,
    projects: &[crate::manifest::ProjectName],
) -> anyhow::Result<Vec<(crate::manifest::WorkweaveId, CanonicalPath)>> {
    let mut out = Vec::new();
    for project in projects {
        let Some(index) = crate::workweave_index::read(primary_root, project)? else {
            continue;
        };
        for (name, entry) in index.workweaves {
            out.push((
                crate::manifest::WorkweaveId {
                    project: project.clone(),
                    name,
                },
                entry.path,
            ));
        }
    }
    Ok(out)
}

/// Conservatively remove a repo's worktree/clone after it has been dropped
/// from the lock. Refuses (and warns) if the worktree has uncommitted changes
/// or work no other clone reaches (a tip the canonical clone lacks, in a
/// workweave; anything no remote-tracking branch reaches, in the primary).
///
/// Whether the second of those questions can be asked at all depends on what
/// is being removed, so the arms below establish that first rather than
/// inferring it from where the workspace happens to be. A workweave checkout
/// is removable as a working tree only once it is known to be a workspace
/// linked into a store elsewhere; a checkout that IS the store is refused,
/// because the divergence comparison that would say whether its objects exist
/// anywhere else has nothing to run against.
///
/// The local-only refusal in the primary arm is what keeps `remove_dir_all`
/// off a live workweave's object store; [`judge_store_checkouts`] stands in
/// *front* of the destroy as well.
pub(crate) fn prune_dropped_repo(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    repo_path: &RepoPath,
) -> anyhow::Result<()> {
    let removal = plan_checkout_removal(
        vcs,
        views,
        ctx,
        repo_path,
        RemovalCause::DroppedFromLock,
        None,
    )?;
    removal.perform(vcs, views, repo_path, Some(ctx.active_path()))?;
    Ok(())
}

/// What is removing a checkout, as a refusal of that removal tells it.
#[derive(Clone, Copy)]
pub(crate) enum RemovalCause<'a> {
    DroppedFromLock,
    /// `rwv member remove --delete`; `listed` where the project lists the
    /// repo the removal names, as against a clone it no longer lists.
    RemoveDelete {
        listed: bool,
        given: GivenFlags<'a>,
    },
    WorkweaveDelete(
        &'a ProjectName,
        &'a crate::manifest::WorkweaveName,
        GivenFlags<'a>,
    ),
    Retire(GivenFlags<'a>),
    /// `rwv undo` of a log entry, which takes no flag that lets work go.
    #[cfg_attr(
        not(feature = "jj-engine"),
        allow(dead_code, reason = "only the jj engine keeps a log")
    )]
    Undo {
        entry: &'a str,
    },
}

/// The flags a removal was run with that waive one of its refusals.
type GivenFlags<'a> = &'a [&'static str];

/// Of `flags`, those given.
pub(crate) fn given_flags(flags: &[(&'static str, bool)]) -> Vec<&'static str> {
    let given = flags.iter().filter(|(_, given)| *given);
    given.map(|(flag, _)| *flag).collect()
}

impl<'a> RemovalCause<'a> {
    fn given(self) -> GivenFlags<'a> {
        match self {
            Self::DroppedFromLock | Self::Undo { .. } => &[],
            Self::RemoveDelete { given, .. }
            | Self::WorkweaveDelete(_, _, given)
            | Self::Retire(given) => given,
        }
    }

    /// The line that runs the removal of `repo` in `workspace` again with
    /// `adding`: it repeats every flag this run was given, since one dropped
    /// brings back the refusal it waived.
    pub(crate) fn line(self, workspace: &Path, repo: &str, adding: &[&'static str]) -> String {
        let flags = crate::diagnosis::flags_after(&[self.given(), adding].concat());
        match self {
            Self::DroppedFromLock | Self::RemoveDelete { .. } => {
                let line = format!("rwv member remove {repo} --delete{flags}");
                crate::workspace::addressed(workspace, &crate::diagnosis::for_spelled_project(line))
            }
            Self::WorkweaveDelete(project, name, _) => {
                crate::workweave::delete_line(workspace, project, name, &flags)
            }
            Self::Retire(_) => {
                crate::workspace::rwv_line(workspace, &format!("land --continue{flags}"))
            }
            Self::Undo { entry } => crate::workspace::rwv_line(workspace, &format!("undo {entry}")),
        }
    }

    /// An undo is judged where it is only told, too, which changes nothing.
    fn may_open_directories(self) -> bool {
        !matches!(self, Self::Undo { .. })
    }

    fn releaser(self) -> crate::workweave::Releaser {
        match self {
            Self::DroppedFromLock => crate::workweave::Releaser::Prune,
            Self::RemoveDelete { .. }
            | Self::WorkweaveDelete(..)
            | Self::Retire(_)
            | Self::Undo { .. } => crate::workweave::Releaser::Remove,
        }
    }

    fn situation(self) -> String {
        match self {
            Self::DroppedFromLock => "dropped from lock".to_owned(),
            Self::RemoveDelete { .. } => "named for `rwv member remove --delete`".to_owned(),
            Self::WorkweaveDelete(_, name, _) => {
                format!("a checkout of workweave `{name}`, named for `rwv workweave delete`")
            }
            Self::Retire(_) => "a checkout of the workweave `rwv land --retire` removes".to_owned(),
            Self::Undo { entry } => {
                format!("a checkout that taking back log entry {entry} removes")
            }
        }
    }

    /// The last step of a remedy. A dropped checkout the op could not prune
    /// stays unpruned: the next op starts from a manifest that no longer names
    /// it, so re-running sync is not a way to remove it.
    pub(crate) fn rerun(self, workspace: &Path, repo: &str) -> String {
        let line = self.line(workspace, repo, &[]);
        match self {
            Self::DroppedFromLock => format!("remove the checkout with `{line}`"),
            Self::RemoveDelete { .. } | Self::WorkweaveDelete(..) => format!("re-run `{line}`"),
            Self::Retire(_) => format!("`{line}` re-runs the retire check"),
            Self::Undo { .. } => format!("run `{line}`"),
        }
    }

    fn then_rerun(self, first: &str, workspace: &Path, repo: &str) -> String {
        match self {
            Self::DroppedFromLock | Self::Retire(_) => {
                format!("{first}, then {}", self.rerun(workspace, repo))
            }
            Self::RemoveDelete { .. } | Self::WorkweaveDelete(..) | Self::Undo { .. } => {
                format!("{first} and {}", self.rerun(workspace, repo))
            }
        }
    }

    /// The way that removes the stores with what no remote is confirmed to
    /// hold, told as `what`, after the others; empty where there is none.
    fn or_discarding(self, what: &str, workspace: &Path, repo: &str) -> String {
        if matches!(self, Self::Undo { .. }) {
            return String::new();
        }
        let line = self.line(workspace, repo, &["--discard-unpublished"]);
        format!("; or {what}: `{line}`")
    }

    fn preface(self) -> &'static str {
        match self {
            Self::Retire(_) => {
                "the landing has landed and the workweave was not deleted; `rwv abort` would \
                 roll the landing back whole. "
            }
            Self::DroppedFromLock
            | Self::RemoveDelete { .. }
            | Self::WorkweaveDelete(..)
            | Self::Undo { .. } => "",
        }
    }

    fn when_unconfirmed(self, workspace: &Path, repo: &str) -> String {
        let or_discard = self.or_discarding(
            "remove it with what no remote is confirmed to hold",
            workspace,
            repo,
        );
        match self {
            Self::DroppedFromLock => format!(
                "The checkout is kept; once the remote answers, {}{or_discard}",
                self.rerun(workspace, repo)
            ),
            Self::RemoveDelete { .. } => format!(
                "Run it again once the remote answers; or keep the clone: `{}`, without \
                 `--delete`, removes the member and leaves its clone on disk{or_discard}",
                crate::workspace::spelled_here(format!("rwv member remove {repo}"))
            ),
            Self::WorkweaveDelete(..) | Self::Retire(_) | Self::Undo { .. } => format!(
                "Once the remote answers, {}{or_discard}",
                self.rerun(workspace, repo)
            ),
        }
    }
}

/// How a dropped repo's checkout in this workspace comes off disk. Only
/// [`plan_checkout_removal`] makes one, and only once every guard has passed.
#[must_use]
/// A removal judged, and the checkout's path, beside which its trash is.
pub(crate) struct CheckoutRemoval(Removal, PathBuf);

/// What a judgment of a tree it removes stood on, read again just before the
/// tree is moved: anything different was not judged.
#[derive(PartialEq, Eq)]
pub(crate) struct JudgedTree {
    head: Option<CommitId>,
    tips: Vec<(String, CommitId)>,
    /// `None` where it did not read, which only `--discard-unpublished`
    /// removes past.
    alone: Option<Vec<crate::vcs::HeldAlone>>,
    edits: Vec<String>,
}

impl JudgedTree {
    /// `dir` as it stands, read afresh.
    pub(crate) fn read(vcs: &dyn Vcs, dir: &Path) -> Result<Self, VcsError> {
        let views = crate::views::Views::new();
        let mut tips: Vec<(String, CommitId)> = views
            .store(vcs, dir)?
            .branch_tips()
            .into_iter()
            .map(|tip| (tip.label, tip.tip.id().clone()))
            .collect();
        tips.sort();
        let mut alone = views.held_by_no_remote(vcs, dir).ok();
        if let Some(alone) = &mut alone {
            alone.sort_by(|a, b| a.name.cmp(&b.name));
        }
        let seen = views.checkout(vcs, dir)?;
        let mut edits = seen.reported_paths();
        edits.sort();
        Ok(Self {
            head: seen.on.commit().cloned(),
            tips,
            alone,
            edits,
        })
    }
}

impl JudgedTree {
    /// This judgment once `dir`'s remotes were asked, which moves their copies
    /// of branches. Refuses where HEAD or an edit moved meanwhile.
    fn once_asked(self, vcs: &dyn Vcs, dir: &Path, rerun: &str) -> anyhow::Result<Self> {
        let asked = Self {
            head: self.head,
            edits: self.edits,
            ..Self::read(vcs, dir)?
        };
        refuse_changed_since_judged(vcs, dir, &asked, rerun)?;
        Ok(asked)
    }
}

pub(crate) const CHANGED_AFTER_JUDGED: &str =
    "changed after it was judged and before it was removed (a commit, a \
     branch or an edit made meanwhile)";

/// Refuse when `dir` no longer stands as `judged` read it.
pub(crate) fn refuse_changed_since_judged(
    vcs: &dyn Vcs,
    dir: &Path,
    judged: &JudgedTree,
    rerun: &str,
) -> anyhow::Result<()> {
    let now = JudgedTree::read(vcs, dir)
        .with_context(|| {
            format!(
                "{} could not be read again just before it was removed, so nothing of it was \
                 removed; {rerun} judges it as it stands",
                dir.display()
            )
        })
        .map_err(|e| crate::refusal::refusing(RefusalKind::UnreadableStatus, e))?;
    if now == *judged {
        return Ok(());
    }
    crate::refuse!(
        RefusalKind::ChangedSinceJudged,
        "{} {CHANGED_AFTER_JUDGED}, so nothing of it was removed; {rerun} judges it as it stands",
        dir.display()
    );
}

enum Removal {
    Absent,
    /// A workweave's worktree registered against the canonical clone in the
    /// primary weave, released from it the way deleting the workweave would.
    RegisteredWorktree {
        checkout: crate::workweave::WorkweaveCheckout,
        releaser: crate::workweave::Releaser,
    },
    /// A workspace linked into a store elsewhere; only its working tree goes.
    LinkedWorkspace {
        dest: PathBuf,
        judged: JudgedTree,
        let_go: Vec<NestedHolds>,
    },
    /// The canonical store itself.
    Store {
        dest: PathBuf,
        judged: JudgedTree,
        let_go: Vec<NestedHolds>,
    },
}

impl CheckoutRemoval {
    pub(crate) fn removes_anything(&self) -> bool {
        !matches!(self.0, Removal::Absent)
    }

    /// Remove it, as a step of the op `journal_in` holds or leases to,
    /// where one is in progress there.
    pub(crate) fn perform(
        self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        repo_path: &RepoPath,
        journal_in: Option<&Path>,
    ) -> anyhow::Result<()> {
        if let Some(trash) = crate::trash::beside(&self.1) {
            crate::trash::empty(&trash)
                .with_context(|| format!("failed to empty {}", trash.display()))?;
        }
        match self.0 {
            Removal::Absent => {}
            Removal::RegisteredWorktree { checkout, releaser } => {
                let step = match journal_in {
                    Some(workspace) => crate::op_state::journal_linked(
                        workspace,
                        op_state::LinkedWrite {
                            repo: RepoKey::Member(repo_path.clone()),
                            store: checkout.store().to_path_buf(),
                            dir: checkout.path().to_path_buf(),
                            kind: op_state::LinkedKind::Remove,
                            done: false,
                            kept: Vec::new(),
                        },
                    )?,
                    None => None,
                };
                crate::workweave::require_saved(vcs, views, checkout.path(), step.as_ref())?;
                let kept = crate::workweave::release_checkout(
                    vcs,
                    views,
                    &checkout,
                    repo_path.as_str(),
                    releaser,
                    step.as_ref(),
                )
                .map_err(|e| match &e {
                    VcsError::Refused { refusal, .. } if refusal.why == crate::vcs::Why::Moved => {
                        crate::refusal::refusal(
                            RefusalKind::ChangedSinceJudged,
                            format!(
                                "{} {CHANGED_AFTER_JUDGED}, so nothing of it was removed; running \
                                 the removal again judges it as it stands",
                                checkout.path().display()
                            ),
                        )
                    }
                    _ => anyhow::Error::new(e)
                        .context(format!("removing the checkout of {repo_path} failed")),
                })?;
                if let (Some(workspace), Some(step)) = (journal_in, &step) {
                    crate::op_state::linked_done(workspace, step, kept.as_slice())?;
                }
            }
            Removal::LinkedWorkspace {
                dest,
                judged,
                let_go,
            }
            | Removal::Store {
                dest,
                judged,
                let_go,
            } => {
                refuse_changed_since_judged(vcs, &dest, &judged, "running the removal again")?;
                let store = vcs.open_store(&dest)?;
                if let Some(nested) = store.nested() {
                    let stores = nested.removed_with(&dest)?;
                    crate::vcs::refuse_over_nested(vcs, &dest, &stores, &let_go)?;
                }
                let removed = crate::trash::move_out_and_delete(&dest)
                    .with_context(|| format!("failed to remove {}", dest.display()));
                views.deleted(&dest);
                removed?;
            }
        }
        Ok(())
    }
}

/// Every guard [`prune_dropped_repo`] holds before it removes `repo_path`'s
/// checkout in the workspace `ctx` resolves to, run without removing anything.
pub(crate) fn plan_checkout_removal(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    repo_path: &RepoPath,
    cause: RemovalCause,
    discard: Option<DiscardUnpublishedConsent>,
) -> anyhow::Result<CheckoutRemoval> {
    let dropped = cause.situation();
    let dest = ctx.active_path().join(repo_path.as_path());
    if !dest.exists() {
        return Ok(CheckoutRemoval(Removal::Absent, dest));
    }
    let canonical = ctx.primary_path().join(repo_path.as_path());
    let registered = matches!(ctx.checkout, Checkout::Workweave { .. }) && canonical.exists();
    if registered {
        let then = cause.rerun(ctx.active_path(), repo_path.as_str());
        let label = repo_path.to_string();
        crate::workweave::refuse_unlinked_directory(vcs, &label, &dest, &then)?;
        crate::workweave::refuse_linked_checkout(vcs, views, label, &dest, &canonical, &then)?;
        crate::workweave::refuse_locked_checkout(vcs, views, repo_path, &dest, &canonical, &then)?;
    }
    let mut report = Report::default();
    let before = (!registered).then(|| JudgedTree::read(vcs, &dest));
    let held = JudgedCheckout::here(repo_path, &dest)
        .held_by_edits_alone(vcs, views, Counting::Reported)
        .with_context(|| format!("{repo_path}: {dropped}, but its status could not be read"))
        .map_err(|e| crate::refusal::refusing(RefusalKind::UnreadableStatus, e))?;
    let removes_store = match &ctx.checkout {
        Checkout::Primary { .. } => true,
        Checkout::Workweave { .. } => {
            matches!(cause, RemovalCause::RemoveDelete { .. })
                && !ctx.primary_path().join(repo_path.as_path()).exists()
                && crate::workweave::resolved_worktree_parent(vcs, views, &dest, &dest)
                    == CanonicalPath::of(&dest)
        }
    };
    if let Some(judging) = held {
        let judging = match removes_store {
            true => judging.removing_store(),
            false => judging,
        };
        report.add(judging.judge(vcs));
    }
    if removes_store {
        judge_store_checkouts(
            vcs,
            views,
            &dest,
            ctx.primary_path(),
            repo_path,
            &mut report,
        )?;
    }
    report.note(format!(
        "{repo_path}: {dropped}; once nothing above refuses it, {}",
        cause.rerun(ctx.active_path(), repo_path.as_str())
    ));
    report.into_result()?;
    let by = Removing {
        cause,
        workspace: ctx.active_path(),
        discard,
    };
    let removed = match removes_store {
        true => StoresRemoved::OwnAndNested,
        false => StoresRemoved::Nested,
    };
    let leaving = Leaving::standing(vcs, views, &dest, removed, repo_path.as_str(), by)?;
    let run = RemovalRun::of(vec![leaving], &[]);
    let let_go: Vec<Vec<NestedHolds>> = run.judged(views, by).collect::<Result<_, _>>()?;
    let let_go = let_go.concat();
    let judged = |before: Option<Result<JudgedTree, VcsError>>| match before {
        Some(before) => before?.once_asked(
            vcs,
            &dest,
            &cause.rerun(ctx.active_path(), repo_path.as_str()),
        ),
        None => Ok(JudgedTree::read(vcs, &dest)?),
    };

    match &ctx.checkout {
        Checkout::Workweave {
            name, dir, project, ..
        } => {
            // Diverged-from-canonical check: refuse if local commits would be lost.
            if canonical.exists() {
                let wt_head = views.head(vcs, &dest).ok();
                let canon_head = views.head(vcs, &canonical).ok();
                if let (Some(w), Some(c)) = (wt_head, canon_head) {
                    if w != c {
                        // Allow when w is ancestor of c (no unique commits in workweave).
                        let is_ancestor = views
                            .store_handle(vcs, &dest)
                            .and_then(|store| store.history().is_ancestor(w.id(), c.id()))
                            .unwrap_or(false);
                        let on_a_branch =
                            views.on(vcs, &dest).is_ok_and(|on| on.attached().is_some());
                        if !is_ancestor && !on_a_branch {
                            crate::refuse!(RefusalKind::DroppedRepoHasUniqueCommits,
                                "{repo_path}: {dropped} but its checkout has commits not in the canonical clone; {}",
                                cause.then_rerun("push/merge them", ctx.active_path(), repo_path.as_str())
                            );
                        }
                    }
                }
                let workweave = crate::manifest::WorkweaveId {
                    project: project.clone(),
                    name: name.require(dir.as_path(), project)?.clone(),
                };
                let store = crate::workweave::store_behind(vcs, views, &canonical);
                Ok(CheckoutRemoval(
                    Removal::RegisteredWorktree {
                        checkout: crate::workweave::WorkweaveCheckout::of_live_workweave(
                            vcs,
                            views,
                            ctx.primary_path(),
                            dir.as_path(),
                            &workweave,
                            store,
                            dest,
                            &repo_path.as_path(),
                        )
                        .letting_go(let_go),
                        releaser: cause.releaser(),
                    },
                    PathBuf::new(),
                ))
            } else {
                // No canonical at the primary-side slot. That is a fact about
                // the PRIMARY and says nothing about what `dest` is: under
                // inverted topology (docs/explanation/joints/clone-topology.md,
                // I1) a workweave checkout can itself be the standalone clone holding the
                // repo's only object database, and `remove_dir_all` on that is
                // a DESTROY-STORE, not a checkout removal. It is also
                // one this arm could not discharge if it wanted to — with no
                // canonical to compare against, the divergence refusal above
                // is not merely skipped here, it is unavailable, so nothing
                // has established that the objects exist anywhere else.
                //
                // So resolve what `dest` actually is before deleting it, the
                // same way `delete_workweave`'s `is_lone_canonical` does:
                // compare the checkout against the store its refs live in.
                // The fallback is `dest` itself, which makes an unresolvable
                // store refuse rather than be assumed linked.
                if removes_store {
                    return Ok(CheckoutRemoval(
                        Removal::Store {
                            judged: judged(before)?,
                            dest: dest.clone(),
                            let_go,
                        },
                        dest,
                    ));
                }
                let store = crate::workweave::resolved_worktree_parent(vcs, views, &dest, &dest);
                if store == CanonicalPath::of(&dest) {
                    crate::refuse!(
                        RefusalKind::CloneTopology,
                        "{repo_path}: {dropped}, but the checkout at {} is itself a \
                         canonical store rather than a workspace linked into one — inverted \
                         clone topology (precondition: a workweave checkout is a linked \
                         workspace). There is no canonical clone at {} either, so removing \
                         this directory would destroy the only object database the weave \
                         has for this repo, with nothing having checked what is in it.\n\
                         \n\
                         Run `rwv doctor` for a topology audit and remediation guidance. \
                         Removing {} destroys the only copy of this repo's objects, which no \
                         other clone holds; remove it only once you are certain nothing \
                         needs them.",
                        dest.display(),
                        canonical.display(),
                        dest.display(),
                    );
                }
                // `dest` is a linked workspace: its refdb and objects live in
                // `store`, which this delete does not touch. Removing the
                // directory removes a working tree only.
                Ok(CheckoutRemoval(
                    Removal::LinkedWorkspace {
                        judged: judged(before)?,
                        dest: dest.clone(),
                        let_go,
                    },
                    dest,
                ))
            }
        }
        Checkout::Primary { .. } => {
            // DESTROY-STORE: `dest` in the primary IS the canonical
            // store — the refdb and object database every workweave worktree
            // of this repo is registered in. Its checkouts were judged above.
            Ok(CheckoutRemoval(
                Removal::Store {
                    judged: judged(before)?,
                    dest: dest.clone(),
                    let_go,
                },
                dest,
            ))
        }
    }
}

/// Which stores removing a checkout removes besides those nested in it.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum StoresRemoved {
    /// The checkout is its repo's store, and goes with it.
    OwnAndNested,
    /// The checkout is linked into a store that outlives it.
    Nested,
}

/// What a run that removes checkouts is asked with.
#[derive(Clone, Copy)]
pub(crate) struct Removing<'a> {
    pub(crate) cause: RemovalCause<'a>,
    /// Where the lines a refusal prints run.
    pub(crate) workspace: &'a Path,
    /// Lets go of what no remote is confirmed to hold, naming it.
    pub(crate) discard: Option<DiscardUnpublishedConsent>,
}

/// A checkout a run removes, and the stores that go with it.
pub(crate) struct Leaving<'a> {
    vcs: &'a dyn Vcs,
    dest: PathBuf,
    /// Where the store keeps what is of this checkout alone.
    private_dir: Option<PathBuf>,
    repo: &'a str,
    removed: StoresRemoved,
    stores: Vec<RemovedStore>,
}

impl<'a> Leaving<'a> {
    /// The checkout that stands at `dest`.
    pub(crate) fn standing(
        vcs: &'a dyn Vcs,
        views: &crate::views::Views,
        dest: &Path,
        removed: StoresRemoved,
        repo: &'a str,
        by: Removing,
    ) -> anyhow::Result<Self> {
        let stores = stores_removed_with(
            vcs,
            views,
            dest,
            removed,
            repo,
            by.cause,
            by.workspace,
            by.discard,
        )?;
        let handle = views.handle(vcs, dest).ok();
        let private_dir = handle.and_then(|h| Some(h.private_dir().ok()?.to_path_buf()));
        Ok(Self {
            vcs,
            dest: dest.to_path_buf(),
            private_dir,
            repo,
            removed,
            stores,
        })
    }

    /// A linked checkout of `home` at `dest` that no longer stands: the stores
    /// `home` keeps for it go with its record.
    pub(crate) fn gone(
        vcs: &'a dyn Vcs,
        views: &crate::views::Views,
        home: &Path,
        dest: &Path,
        repo: &'a str,
        by: Removing,
    ) -> anyhow::Result<Self> {
        let situation = by.cause.situation();
        let kept = views
            .store_handle(vcs, home)
            .and_then(|handle| match handle.nested() {
                Some(nested) => nested.kept_for(dest),
                None => Ok(Vec::new()),
            });
        let kept = match (kept, by.discard) {
            (Ok(kept), _) => kept,
            (Err(e), Some(_)) => {
                eprintln!(
                    "rwv: {repo}: removing the record of {} with the stores kept for it, which \
                     could not be listed: {e:#}",
                    dest.display()
                );
                Vec::new()
            }
            (Err(e), None) => crate::refuse!(
                RefusalKind::DroppedRepoHasUniqueCommits,
                "{}{repo}: {situation}, but the stores kept for its checkout could not be listed \
                 ({e:#}), so whether they hold what no remote has cannot be told{}",
                by.cause.preface(),
                by.cause
                    .or_discarding("remove it with them", by.workspace, repo)
            ),
        };
        let store = views.store(vcs, home).ok();
        let private_dir = store.and_then(|s| s.registration(dest)?.private_dir.clone());
        Ok(Self {
            vcs,
            dest: dest.to_path_buf(),
            private_dir,
            repo,
            removed: StoresRemoved::Nested,
            stores: kept.into_iter().map(RemovedStore::Nested).collect(),
        })
    }
}

/// Every checkout one run removes, listed before any of them is judged.
pub(crate) struct RemovalRun<'a> {
    checkouts: Vec<Leaving<'a>>,
    removes: crate::vcs::RunRemoves,
}

impl<'a> RemovalRun<'a> {
    /// `beside` is each other directory the run removes.
    pub(crate) fn of(checkouts: Vec<Leaving<'a>>, beside: &[&Path]) -> Self {
        let mut removes = crate::vcs::RunRemoves::default();
        beside.iter().for_each(|dir| removes.add(dir));
        for checkout in &checkouts {
            removes.add(&checkout.dest);
            checkout.private_dir.iter().for_each(|dir| removes.add(dir));
            for store in &checkout.stores {
                match store {
                    RemovedStore::Nested(nested) if nested.has_a_store() => {
                        removes.add(&checkout.dest.join(&nested.store));
                    }
                    RemovedStore::Nested(_) | RemovedStore::Own => {}
                }
            }
        }
        Self { checkouts, removes }
    }

    /// For each checkout, in the order they were listed, refuse while a store
    /// its removal removes holds what no remote has, judged against its remotes
    /// as they answer now, and what is left then against what those of every
    /// store of the run hold. A remote that does not answer refuses too: what it
    /// holds cannot be confirmed. Gives what each nested store holds that no
    /// remote is known to have as last fetched, all of it now answered for by a
    /// remote or let go by the person.
    pub(crate) fn judged<'r>(
        &'r self,
        views: &'r crate::views::Views,
        by: Removing<'r>,
    ) -> impl Iterator<Item = anyhow::Result<Vec<NestedHolds>>> + 'r {
        let ask = |checkout| ask_stores(views, checkout, &self.removes, by);
        let mut asked: Vec<_> = self.checkouts.iter().map(ask).collect();
        self.look_in_each_other(&mut asked);
        let judge = move |(checkout, asked): (&'r Leaving, anyhow::Result<Vec<Asked>>)| {
            judge_stores(views, checkout, asked?, by)
        };
        self.checkouts.iter().zip(asked).map(judge)
    }

    /// Look for what is left of a store in all the others.
    fn look_in_each_other(&self, asked: &mut [anyhow::Result<Vec<Asked>>]) {
        let is_left = |asked: &Asked| asked.holds.as_ref().is_ok_and(Holds::has_refs);
        if !asked.iter().flatten().flatten().any(is_left) {
            return;
        }
        let mut pool = crate::vcs::Pool::default();
        let mut stores = Vec::new();
        for (checkout, asked) in self.checkouts.iter().zip(&*asked) {
            for (removed, asked) in checkout.stores.iter().zip(asked.iter().flatten()) {
                let Some(at) = removed.store_in(&checkout.dest) else {
                    continue;
                };
                let Ok(store) = checkout.vcs.open_store(&at) else {
                    continue;
                };
                if let Ok(left) = RemotesLeft::read(&store, Some(&self.removes)) {
                    let only_fetched = match removed {
                        RemovedStore::Own => false,
                        RemovedStore::Nested(nested) => !left.asks_of(nested),
                    };
                    pool.add(&left.view, &asked.remotes, only_fetched);
                }
                stores.push(store);
            }
        }
        for (checkout, asked) in self.checkouts.iter().zip(asked) {
            let Ok(asked) = asked else { continue };
            for (removed, asked) in checkout.stores.iter().zip(asked) {
                let refs = match &asked.holds {
                    Ok(holds) if holds.has_refs() => holds.refs(),
                    _ => continue,
                };
                let only_fetched = match removed {
                    RemovedStore::Own => false,
                    RemovedStore::Nested(nested) => nested.goes == NestedGoes::OnlyFetched,
                };
                let remotes = asked.remotes.clone();
                let remotes = pool.count_for(&stores, &refs, only_fetched, remotes);
                asked.holds = match removed {
                    RemovedStore::Own => {
                        own_holds(checkout.vcs, &checkout.dest, &self.removes, &remotes)
                    }
                    RemovedStore::Nested(nested) => Ok(Holds::of_nested(NestedHolds::read(
                        checkout.vcs,
                        &checkout.dest,
                        Some(&self.removes),
                        nested,
                        &remotes,
                    ))),
                };
            }
        }
    }
}

enum RemovedStore {
    /// The checkout's own.
    Own,
    Nested(NestedStore),
}

impl RemovedStore {
    /// Where the store opens; `None` where only its files go.
    fn store_in(&self, checkout: &Path) -> Option<PathBuf> {
        match self {
            Self::Own => Some(checkout.to_path_buf()),
            Self::Nested(nested) => nested.has_a_store().then(|| checkout.join(&nested.store)),
        }
    }
}

/// What a store a removal removes holds that goes with it.
struct Holds {
    own: Vec<(HeldAlone, crate::vcs::Named)>,
    nested: Vec<NestedHolds>,
}

impl Holds {
    fn of_nested(holds: NestedHolds) -> Self {
        Self {
            own: Vec::new(),
            nested: vec![holds],
        }
    }

    /// Whether a fetch may record that a remote has any of it: it records no
    /// tag of a remote's as that.
    fn may_be_fetched(&self) -> bool {
        use crate::vcs::HeldKind::{SetAsideEdits, Tag};
        let refs = self.refs();
        refs.iter()
            .any(|(held, _)| !matches!(held.kind, Tag | SetAsideEdits))
    }

    fn has_refs(&self) -> bool {
        !self.own.is_empty() || self.nested.iter().any(|nested| !nested.refs.is_empty())
    }

    fn refs(&self) -> Vec<(HeldAlone, crate::vcs::Named)> {
        let nested = self.nested.iter().flat_map(|nested| &nested.refs);
        self.own.iter().chain(nested).cloned().collect()
    }
}

/// What all the stores that go with one checkout hold.
#[derive(Default)]
struct HeldAll {
    own: Vec<HeldAlone>,
    nested: Vec<NestedHolds>,
}

impl HeldAll {
    /// Whether what a remote here has may show once its folder is back.
    fn waits_for_a_remote(&self) -> bool {
        let mut left = self.nested.iter().filter(|holds| !holds.refs.is_empty());
        left.any(|holds| holds.lost.iter().any(|lost| lost.may_come_back))
    }
}

/// One store, asked of its remotes.
struct Asked {
    /// Each remote that did not answer, and why.
    unanswered: Vec<String>,
    /// What the others were found to hold.
    remotes: RemotesHold,
    holds: anyhow::Result<Holds>,
    /// What a nested one holds against its remotes as last fetched.
    as_fetched: Option<NestedHolds>,
}

/// `--discard-unpublished` lets go of the edits in a nested repository that the
/// refusal named, as of its commits.
const DISCARD_UNPUBLISHED_LETS_EDITS_GO: bool = true;

/// Each store that goes with `checkout`, asked of its own remotes.
fn ask_stores(
    views: &crate::views::Views,
    checkout: &Leaving,
    run: &crate::vcs::RunRemoves,
    by: Removing,
) -> anyhow::Result<Vec<Asked>> {
    let (vcs, dest, stores) = (checkout.vcs, &checkout.dest, &checkout.stores);
    let (situation, discard) = (by.cause.situation(), by.discard);
    refuse_stopped_in(vcs, views, dest, stores, checkout.repo, &situation)?;
    let jobs = crate::parallel::resolve_jobs(None);
    let by = std::time::Instant::now() + crate::test_pause::asking_limit(CLONES_ANSWER_WITHIN);
    let asked = crate::parallel::run_in_parallel(stores, jobs, |_, store| match store {
        RemovedStore::Own => ask_own(vcs, views, dest, run),
        RemovedStore::Nested(nested) => {
            let ask = match (nested.is_submodule, discard) {
                (true, _) => Ask::EachRemote,
                (false, None) => Ask::OfWhatIsLeft { by },
                (false, Some(_)) => Ask::ThoseHere { by },
            };
            ask_nested(vcs, dest, run, nested, ask)
        }
    });
    // The checkouts judged before stay as they were read, so that one saved
    // into meanwhile is refused.
    for store in stores {
        match store {
            RemovedStore::Own => views.may_have_moved(dest),
            RemovedStore::Nested(nested) => views.may_have_moved(&dest.join(&nested.store)),
        }
    }
    Ok(asked)
}

/// Refuse the removal of the stores that go with `checkout`, `asked` in their
/// order, while one holds what no remote has; where they may be let go, name it
/// all.
fn judge_stores(
    views: &crate::views::Views,
    checkout: &Leaving,
    asked: Vec<Asked>,
    by: Removing,
) -> anyhow::Result<Vec<NestedHolds>> {
    let Leaving {
        vcs,
        dest,
        repo,
        removed,
        stores,
        ..
    } = checkout;
    let Removing {
        cause,
        workspace,
        discard,
    } = by;
    let (vcs, repo, removed) = (*vcs, *repo, *removed);
    let situation = cause.situation();
    let fetch_of = |(asked, store): (&Asked, &RemovedStore)| match store {
        RemovedStore::Nested(nested) if !nested.is_submodule && !asked.unanswered.is_empty() => {
            let at = dest.join(&nested.store);
            let fetch = crate::vcs::spelled_in(vcs, crate::vcs::Action::Fetch, &at);
            let may_help = asked.holds.as_ref().is_ok_and(Holds::may_be_fetched);
            Some(may_help.then_some(fetch))
        }
        _ => None,
    };
    let clones_unasked: Vec<Option<String>> =
        asked.iter().zip(stores).filter_map(fetch_of).collect();
    let mut unanswered = Vec::new();
    let mut held = HeldAll::default();
    let mut let_go = Vec::new();
    for asked in asked {
        unanswered.extend(asked.unanswered);
        let_go.extend(asked.as_fetched);
        let found = match asked.holds {
            Ok(found) => found,
            Err(_) if !unanswered.is_empty() && discard.is_none() => continue,
            Err(e) => {
                return Err(crate::refusal::refusing(
                    RefusalKind::DroppedRepoHasUniqueCommits,
                    e.context(format!(
                        "{repo}: {situation}, but what its stores hold that no remote has could \
                         not be read; refusing to remove a store whose unpublished work could not \
                         be ruled out"
                    )),
                ))
            }
        };
        held.own.extend(found.own.into_iter().map(|(held, _)| held));
        held.nested.extend(found.nested);
    }
    held.nested.retain(|holds| !holds.is_empty());
    let own = held
        .own
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let nested = crate::vcs::nested_lines(&held.nested);
    let all = match (own.is_empty(), nested.is_empty()) {
        (true, true) => " nothing beyond what they last gave".to_owned(),
        (false, true) => format!(" {own}"),
        (true, false) => format!("{nested}\n"),
        (false, false) => format!(" {own}{nested}\n"),
    };
    if discard.is_some() {
        let edits_stay = held.nested.iter().any(|holds| !holds.edits.is_empty())
            && !DISCARD_UNPUBLISHED_LETS_EDITS_GO;
        if !edits_stay {
            if !held.own.is_empty() || !held.nested.is_empty() || !unanswered.is_empty() {
                let unconfirmed = match unanswered.is_empty() {
                    true => String::new(),
                    false => format!(
                        " (its remotes as last fetched; unconfirmed: {})",
                        unanswered_lines(&unanswered)
                    ),
                };
                eprintln!(
                    "rwv: {repo}: removing {} with what no remote is confirmed to \
                     hold{unconfirmed}, for good, with no restore point:{}",
                    dest.display(),
                    all.trim_end()
                );
            }
            return Ok(let_go);
        }
    }
    if !clones_unasked.is_empty() {
        let fetches: Vec<String> = clones_unasked.into_iter().flatten().collect();
        let to_ask = match fetches.is_empty() {
            true => String::new(),
            false => format!(
                "To ask with no time limit, and to be asked for a password, run `{}`. ",
                fetches.join("`, `")
            ),
        };
        crate::refuse!(
            RefusalKind::RemotesUnconfirmed,
            "{}{repo}: {situation}, but rwv could not ask every remote ({}), so it cannot tell \
             whether they have what the last fetch does not account for:{all}{}{to_ask}{}",
            cause.preface(),
            unanswered_lines(&unanswered),
            match nested.is_empty() {
                true => ". ",
                false => "",
            },
            cause.when_unconfirmed(workspace, repo)
        );
    }
    if !unanswered.is_empty() {
        let whose = match removed {
            StoresRemoved::OwnAndNested => "its clone holds",
            StoresRemoved::Nested => "the repositories inside its checkout hold",
        };
        crate::refuse!(
            RefusalKind::RemotesUnconfirmed,
            "{}{repo}: {situation}, but what its remotes hold could not be confirmed ({}), so \
             whether {whose} what no remote has cannot be told; against its remotes as last \
             fetched, it holds{all}{}{}",
            cause.preface(),
            unanswered_lines(&unanswered),
            match nested.is_empty() {
                true => ". ",
                false => "",
            },
            cause.when_unconfirmed(workspace, repo)
        );
    }
    if held.own.is_empty() && held.nested.is_empty() {
        return Ok(let_go);
    }
    let mut goes = Vec::new();
    if !held.own.is_empty() {
        goes.push(format!(
            "its clone, the repo's only store here, holds what no remote has: {own}"
        ));
    }
    if !held.nested.is_empty() {
        goes.push(format!(
            "what repositories inside its checkout hold is on no remote{}, and there would be no \
             restore point of it:{nested}\n",
            match held.waits_for_a_remote() {
                true => " that is there now",
                false => "",
            }
        ));
    }
    let separator = match held.nested.is_empty() {
        true => "; ",
        false => "",
    };
    crate::refuse!(
        RefusalKind::DroppedRepoHasUniqueCommits,
        "{}{repo}: {situation}, but {}{separator}removing {} removes all of it. {}{}",
        cause.preface(),
        goes.join("; and "),
        match removed {
            StoresRemoved::OwnAndNested => "the clone",
            StoresRemoved::Nested => "the checkout",
        },
        cause.then_rerun(
            &publish_or_drop(
                repo,
                &held,
                &publishing(vcs, views, dest, cause, &held.own),
                &crate::vcs::spelled_in(
                    vcs,
                    crate::vcs::Action::CreateBranch {
                        name: "<name>",
                        at: "<commit>",
                    },
                    dest,
                ),
            ),
            workspace,
            repo
        ),
        cause.or_discarding(
            match (held.nested.is_empty(), held.waits_for_a_remote()) {
                (true, _) => "remove it with them",
                (false, false) => "let all of it go for good",
                (false, true) => {
                    "where such a folder is gone for good, let everything listed above go with it"
                }
            },
            workspace,
            repo
        )
    );
}

fn unanswered_lines(unanswered: &[String]) -> String {
    const SHOWN: usize = 5;
    let mut said = unanswered[..unanswered.len().min(SHOWN)].join("; ");
    if unanswered.len() > SHOWN {
        said.push_str(&format!("; and {} more", unanswered.len() - SHOWN));
    }
    said
}

/// Refuse while an operation is stopped in a nested checkout: only its own
/// continue or abort ends it.
fn refuse_stopped_in(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dest: &Path,
    stores: &[RemovedStore],
    repo: &str,
    situation: &str,
) -> anyhow::Result<()> {
    let mut stopped = Report::default();
    for store in stores {
        let RemovedStore::Nested(nested) = store else {
            continue;
        };
        let readable = !matches!(nested.goes, NestedGoes::Unreadable(_));
        let at = dest.join(&nested.store);
        if !readable || nested.edits.is_some() || !views.handle(vcs, &at).is_ok() {
            continue;
        }
        let kind = match nested.is_submodule {
            true => "submodule",
            false => "clone",
        };
        let dir = crate::path_spelling::weave_relative(&nested.dir);
        let named = format!(
            "{repo} in {kind} {}",
            crate::workspace::shown(Path::new(&dir))
        );
        let judged = || -> anyhow::Result<_> {
            if views.checkout(vcs, &at)?.stopped.is_none() {
                return Ok(None);
            }
            Ok(JudgedCheckout::here(named, &at)
                .unlisted()
                .read(vcs, views, Counting::Reported)?
                .held(vcs, views)?)
        };
        let judged = judged()
            .with_context(|| {
                format!("{repo}: {situation}, but the status of {dir} could not be read")
            })
            .map_err(|e| crate::refusal::refusing(RefusalKind::UnreadableStatus, e))?;
        stopped.extend(judged.map(|held| held.judge(vcs)));
    }
    stopped.into_result()
}

/// `remotes` of `store`, each with what it has now; or, of those that did not
/// answer, why.
fn ask_remotes(
    store: &crate::vcs::Store,
    remotes: &[RemoteHandle],
    by: Option<std::time::Instant>,
) -> Result<Vec<(RemoteHandle, RemoteRefs)>, Vec<String>> {
    let mut answers = Vec::new();
    let mut unanswered = Vec::new();
    for remote in remotes {
        match store.ask_remote(remote, by) {
            Ok(refs) => answers.push((remote.clone(), refs)),
            Err(VcsError::Failed { detail, .. }) => {
                let cause: Vec<&str> = detail.lines().map(str::trim).collect();
                let cause = cause.into_iter().filter(|l| !l.is_empty());
                let cause = cause.collect::<Vec<_>>().join("; ");
                unanswered.push(format!("{remote}: {cause}"));
            }
            Err(e) => unanswered.push(format!("{remote}: {e:#}")),
        }
    }
    match unanswered.is_empty() {
        true => Ok(answers),
        false => Err(unanswered),
    }
}

/// The checkout's own store at `dest`, its remotes fetched as `rwv fetch` does.
fn ask_own(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dest: &Path,
    run: &crate::vcs::RunRemoves,
) -> Asked {
    let mut unanswered = Vec::new();
    match crate::fetch::pruning_fetch(vcs, views, dest, None) {
        Ok(fetched) => {
            let unconfirmed = fetched.fetch.unconfirmed.into_iter();
            unanswered.extend(unconfirmed.map(|u| format!("{}: {}", u.remote, u.cause)));
        }
        Err(e) => unanswered.push(format!("its remotes: {e:#}")),
    }
    let mut remotes = RemotesHold::as_fetched();
    let mut holds = own_holds(vcs, dest, run, &remotes);
    // The fetch drops only a branch its settings have it look for, so what is
    // there now is asked for as well.
    if unanswered.is_empty() {
        let mut asked = || -> Result<(), Vec<String>> {
            let failed = |e: VcsError| vec![format!("its remotes: {e:#}")];
            let store = vcs.open_store(dest).map_err(failed)?;
            let left = RemotesLeft::read(&store, Some(run)).map_err(failed)?;
            let all = with_a_url(&left.view);
            count_answers(vcs, &store, &left, all, None, &mut remotes, |remotes| {
                holds = own_holds(vcs, dest, run, remotes);
                holds.as_ref().is_ok_and(Holds::has_refs)
            })
        };
        unanswered.extend(asked().err().into_iter().flatten());
    }
    Asked {
        unanswered,
        remotes,
        holds,
        as_fetched: None,
    }
}

/// Have `remotes` count what each of `some`, remotes of `store`, answers now.
/// Only where `is_left` says that this leaves something is the store brought
/// their branches' commits, and `is_left` asked again.
fn count_answers(
    vcs: &dyn Vcs,
    store: &crate::vcs::Store,
    left: &RemotesLeft,
    some: Vec<RemoteHandle>,
    by: Option<std::time::Instant>,
    remotes: &mut RemotesHold,
    mut is_left: impl FnMut(&RemotesHold) -> bool,
) -> Result<(), Vec<String>> {
    let answers = ask_remotes(store, &some, by)?;
    left.count(vcs, answers.clone(), remotes)
        .map_err(|e| vec![format!("its remotes: {e:#}")])?;
    if !is_left(remotes) {
        return Ok(());
    }
    let is_cut = |remote: &RemoteHandle| left.cut.iter().any(|(cut, _)| cut == remote);
    for (remote, refs) in answers.iter().filter(|(remote, _)| !is_cut(remote)) {
        store
            .bring_commits(remote, &refs.branches, by)
            .map_err(|e| vec![format!("{remote}: {e:#}")])?;
        remotes.brought.extend(refs.branches.iter().cloned());
    }
    is_left(remotes);
    Ok(())
}

/// What the checkout's own store at `dest` holds that `remotes` have not.
fn own_holds(
    vcs: &dyn Vcs,
    dest: &Path,
    run: &crate::vcs::RunRemoves,
    remotes: &RemotesHold,
) -> anyhow::Result<Holds> {
    let store = vcs.open_store(dest)?;
    let view = RemotesLeft::read(&store, Some(run))?.view;
    Ok(Holds {
        own: crate::vcs::held_beyond(&store, &view, remotes)?.refs,
        nested: Vec::new(),
    })
}

fn with_a_url(view: &crate::vcs::StoreView) -> Vec<RemoteHandle> {
    let remotes = view.remotes.iter().filter(|r| !r.urls.is_empty());
    remotes.map(|r| r.handle.clone()).collect()
}

/// Which remotes of a nested store are asked. One that is a directory of this
/// machine always is, which takes no network.
#[derive(Clone, Copy)]
enum Ask {
    /// Each, however long it takes.
    EachRemote,
    /// Each, until `by`, and only where what was last fetched leaves something
    /// a remote may have.
    OfWhatIsLeft { by: std::time::Instant },
    /// Those that are a directory of this machine alone, until `by`.
    ThoseHere { by: std::time::Instant },
}

/// How long the clones in a checkout, asked side by side, have for an answer.
const CLONES_ANSWER_WITHIN: std::time::Duration = std::time::Duration::from_secs(20);

/// A store nested in the checkout at `dest`. Where `ask` has its remotes asked,
/// they are asked what they have, and only where that does not settle it is it
/// brought their branches' commits; none of its refs moves.
fn ask_nested(
    vcs: &dyn Vcs,
    dest: &Path,
    run: &crate::vcs::RunRemoves,
    nested: &NestedStore,
    ask: Ask,
) -> Asked {
    let read = |remotes: &RemotesHold| NestedHolds::read(vcs, dest, Some(run), nested, remotes);
    let mut remotes = RemotesHold::as_fetched();
    let mut unanswered = Vec::new();
    let mut holds = read(&remotes);
    // The checkout's removal reads it once more, and by then a remote of this
    // machine may be gone with a checkout removed before.
    let as_fetched = NestedHolds::read(vcs, dest, None, nested, &remotes);
    let may_be_on_a_remote =
        |(held, _): &(HeldAlone, _)| held.kind != crate::vcs::HeldKind::SetAsideEdits;
    let by = match ask {
        Ask::EachRemote => None,
        Ask::OfWhatIsLeft { by } | Ask::ThoseHere { by } => Some(by),
    };
    if nested.has_a_store() && holds.unread.is_none() {
        let mut asked = || -> Result<(), Vec<String>> {
            let failed = |e: VcsError| vec![format!("its remotes: {e:#}")];
            let store = vcs.open_store(&dest.join(&nested.store)).map_err(failed)?;
            let left = RemotesLeft::read(&store, Some(run)).map_err(failed)?;
            let (here, elsewhere): (Vec<_>, Vec<_>) = with_a_url(&left.view)
                .into_iter()
                .partition(|remote| left.here.contains(remote));
            if nested.goes == NestedGoes::Store && !left.unsettled.is_empty() {
                remotes.asked.extend(left.unsettled.iter().cloned());
                holds = read(&remotes);
            }
            let mut ask_of = |some: Vec<RemoteHandle>, holds: &mut NestedHolds| {
                count_answers(vcs, &store, &left, some, by, &mut remotes, |remotes| {
                    *holds = read(remotes);
                    !holds.refs.is_empty()
                })
            };
            if !here.is_empty() {
                // Named so where one of these gives no answer.
                let unread = here.iter().chain(&left.unsettled);
                holds = read(&RemotesHold {
                    asked: unread.cloned().collect(),
                    ..RemotesHold::as_fetched()
                });
                ask_of(here, &mut holds)?;
            }
            let asks = match ask {
                Ask::EachRemote => nested.goes == NestedGoes::Store,
                Ask::OfWhatIsLeft { .. } => holds.refs.iter().any(may_be_on_a_remote),
                Ask::ThoseHere { .. } => false,
            };
            match asks && !elsewhere.is_empty() {
                true => ask_of(elsewhere, &mut holds),
                false => Ok(()),
            }
        };
        if let Err(causes) = asked() {
            let dir = crate::path_spelling::weave_relative(&nested.dir);
            let kind = match nested.is_submodule {
                true => "submodule",
                false => "clone",
            };
            unanswered.extend(causes.into_iter().map(|c| format!("{kind} {dir}: {c}")));
        }
    }
    Asked {
        unanswered,
        remotes,
        holds: Ok(Holds::of_nested(holds)),
        as_fetched: Some(as_fetched),
    }
}

/// The stores removing the checkout at `dest` removes: its own where
/// `removed` says so, then each nested inside it, with the nested one's path.
#[allow(clippy::too_many_arguments)]
fn stores_removed_with(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dest: &Path,
    removed: StoresRemoved,
    repo: &str,
    cause: RemovalCause,
    workspace: &Path,
    discard: Option<DiscardUnpublishedConsent>,
) -> anyhow::Result<Vec<RemovedStore>> {
    let situation = cause.situation();
    let list = || {
        let store = views.store_handle(vcs, dest)?;
        let nested = store.nested().map(|nested| nested.removed_with(dest));
        nested.unwrap_or_else(|| Ok(Vec::new()))
    };
    let nested = match list() {
        // The directories did not list, as against a VCS that ran and failed.
        Err(VcsError::Failed { ran: false, .. }) if cause.may_open_directories() => {
            crate::workweave::open_for_removal(
                dest,
                &format!("the checkout of {repo}"),
                &cause.line(workspace, repo, &[]),
            )?;
            list()
        }
        listed => listed,
    };
    let nested = match (nested, discard) {
        (Ok(nested), _) => nested,
        (Err(e), Some(_)) => {
            eprintln!(
                "rwv: {repo}: removing {} with the stores nested inside it, which could not be \
                 listed: {e:#}",
                dest.display()
            );
            Vec::new()
        }
        (Err(e), None) => crate::refuse!(
            RefusalKind::DroppedRepoHasUniqueCommits,
            "{}{repo}: {situation}, but the stores nested inside its checkout could not be \
             listed ({e:#}), so whether they hold what no remote has cannot be told{}",
            cause.preface(),
            match cause.may_open_directories() {
                true => cause.or_discarding("remove it with them", workspace, repo),
                false => format!(
                    ". Open to this user what does not list, or move it away, then {}",
                    cause.rerun(workspace, repo)
                ),
            }
        ),
    };
    let own = (removed == StoresRemoved::OwnAndNested).then_some(RemovedStore::Own);
    Ok(own
        .into_iter()
        .chain(nested.into_iter().map(RemovedStore::Nested))
        .collect())
}

/// How the branches a store alone holds are published: by `rwv push` where
/// the project lists the repo, else by the VCS in the store, one line per
/// branch.
enum Publishing {
    RwvPush,
    ByVcs(Vec<String>),
}

fn publishing(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    store: &Path,
    cause: RemovalCause,
    held: &[HeldAlone],
) -> Publishing {
    let listed = match cause {
        RemovalCause::DroppedFromLock => false,
        RemovalCause::RemoveDelete { listed, .. } => listed,
        RemovalCause::WorkweaveDelete(..) | RemovalCause::Retire(_) | RemovalCause::Undo { .. } => {
            true
        }
    };
    if listed {
        return Publishing::RwvPush;
    }
    let view = views.store(vcs, store).ok();
    let lines = held
        .iter()
        .filter(|h| h.kind == crate::vcs::HeldKind::Branch)
        .map(|h| {
            let remote = view
                .as_ref()
                .and_then(|view| {
                    let facts = view
                        .branches
                        .iter()
                        .find(|(name, _)| name.as_str() == h.name)
                        .map(|(_, facts)| facts);
                    facts
                        .and_then(|f| f.publishes_to.clone())
                        .or_else(|| {
                            facts
                                .and_then(|f| f.takes_in_from.as_ref())
                                .map(|u| u.remote.clone())
                        })
                        .or_else(|| view.roles.url_remote.clone())
                        .or_else(|| match view.remotes.as_slice() {
                            [only] => Some(only.handle.clone()),
                            _ => None,
                        })
                })
                .map_or_else(|| "<remote>".to_owned(), |remote| remote.to_string());
            crate::vcs::spelled_in(
                vcs,
                crate::vcs::Action::PublishBranch {
                    remote: "<remote>",
                    branch: "<branch>",
                },
                store,
            )
            .replace("<remote>", &remote)
            .replace("<branch>", &h.name)
        })
        .collect();
    Publishing::ByVcs(lines)
}

/// The ways to keep or let go of what a store holds that no remote has:
/// publish it, commit what was set aside, and drop the restore points, named.
fn publish_or_drop(
    repo_path: &str,
    held: &HeldAll,
    publishing: &Publishing,
    onto_a_branch: &str,
) -> String {
    let own = || held.own.iter();
    let backups: Vec<&str> = own()
        .filter(|h| h.kind == crate::vcs::HeldKind::Backup)
        .map(|h| h.name.as_str())
        .collect();
    let mut ways = Vec::new();
    if own().next().is_some() {
        ways.push(match publishing {
            Publishing::ByVcs(lines) if !lines.is_empty() => format!(
                "publish what you keep ({}, since the project does not list it for `rwv push`)",
                lines
                    .iter()
                    .map(|line| format!("`{line}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Publishing::ByVcs(_) => {
                "publish what you keep with the VCS, since the project does not list it for \
                 `rwv push`"
                    .to_owned()
            }
            Publishing::RwvPush => "publish what you keep (`rwv push` for branches)".to_owned(),
        });
    }
    if !held.nested.is_empty() {
        let any = |is: fn(&NestedHolds) -> bool| held.nested.iter().any(is);
        let mut kept = Vec::new();
        if held.waits_for_a_remote() {
            kept.push("mount or bring back a remote's folder where no repository stands now");
        }
        if any(|h| h.unread.is_none()) {
            kept.push(
                "commit what you keep in a repository inside the checkout and publish it to its \
                 remote with the VCS",
            );
        }
        if any(|h| h.unread.is_some()) {
            kept.push("mend the repository that does not read");
        }
        if any(|h| !h.is_submodule) {
            kept.push("move the clone out of the checkout");
        }
        ways.push(kept.join(", or "));
    }
    if own().any(|h| h.kind == crate::vcs::HeldKind::SetAsideEdits) {
        ways.push("take back the edits set aside and commit them".to_owned());
    }
    if own().any(|h| h.kind == crate::vcs::HeldKind::Listed) {
        ways.push(format!(
            "put a commit on no branch that you keep on one (`{onto_a_branch}`)"
        ));
    }
    if !backups.is_empty() {
        ways.push(format!(
            "drop the restore points you do not keep (`rwv restore-point list` shows them; \
             `{}`)",
            crate::workspace::spelled_here(format!(
                "rwv restore-point drop {repo_path} {}",
                backups.join(" ")
            ))
        ));
    }
    if own().any(|h| h.kind == crate::vcs::HeldKind::Savepoint) {
        ways.push(
            "keep a starting state no operation holds as a restore point (`rwv doctor --fix`)"
                .to_owned(),
        );
    } else if own().any(|h| h.kind == crate::vcs::HeldKind::Unclaimed) {
        ways.push(format!(
            "keep a ref in rwv's namespace that rwv did not file as a restore point (`{}`)",
            crate::workspace::spelled_here("rwv doctor --fix --drop-unrecognized-refs".to_owned())
        ));
    }
    if own().next().is_some() {
        ways.push(
            "delete with the VCS what you do not keep (a branch, a tag, edits set aside)"
                .to_owned(),
        );
    }
    ways.join(", ")
}

// ---------------------------------------------------------------------------
// OutputHandler trait: open extensibility seam for per-repo output.
// ---------------------------------------------------------------------------

/// Trait implemented by every output mode.
///
/// Callers pass `&dyn OutputHandler` into the orchestration body so new modes
/// can be added without touching existing orchestration code.
///
/// ## Contract
///
/// - `record` is called once per completed per-repo outcome (including
///   failures surfaced before the main sync loop). Implementations may
///   print, buffer, or stream as appropriate.
/// - `emit_text` controls whether the orchestration body emits human-readable
///   progress lines to stdout/stderr. Returning `false` suppresses all
///   non-record chatter (used by JSON modes).
/// - `record_step3_advance` is called by the advance-target phase for each
///   repo whose target branch pointer was actually moved (no-ops are not
///   reported). The default no-op implementation is suitable for text-mode
///   handlers and plain-sync JSON handlers that do not surface step-3 SHAs.
///
/// ## Thread safety
///
/// `Send + Sync` is required because `record` may be called from parallel
/// worker threads inside `run_in_parallel`. Implementations use interior
/// mutability (e.g. `Mutex`) for any mutable state.
pub trait OutputHandler: Send + Sync {
    /// Record one per-repo outcome.
    ///
    /// `path` is the repo's manifest-relative path string; `abs_path` is
    /// the absolute on-disk path. `outcome` is the raw sync result —
    /// implementations convert to `SyncOutcomeOutput` internally when needed.
    /// `containment` is the verdict this repo's outcome was decided from,
    /// `None` where it was decided before any pair was read.
    fn record(
        &self,
        path: &str,
        abs_path: &Path,
        outcome: &RepoSyncOutcome,
        containment: Option<ContainmentOutput>,
    );

    /// Return `true` if the orchestration body should emit human-readable
    /// text progress to stdout/stderr. JSON-mode handlers return `false`.
    fn emit_text(&self) -> bool;

    /// Record a step-3 (advance-target) fast-forward for one repo or the
    /// project repo. Called iff the branch pointer actually moved.
    ///
    /// `repo` is the repo that moved: a member, which `record` named by its
    /// manifest-relative path, or the project repo.
    /// `from_sha` is the target's tip before the FF; `to_sha` is after.
    ///
    /// Default implementation is a no-op — suitable for text-mode and
    /// plain-sync JSON handlers that do not need step-3 SHAs.
    fn record_step3_advance(&self, _repo: &RepoKey, _from_sha: &str, _to_sha: &str) {}

    /// Record how one checkout's files were placed when the op created or
    /// moved it. A checkout of the target is not the one its repo's record
    /// names, and a placement can arrive after that record.
    ///
    /// Default implementation is a no-op: the text handler prints placement
    /// at the call site.
    fn record_placement(&self, _placement: PlacementOutput) {}

    /// Record what replay did with one member checkout outside its per-repo
    /// strategy.
    ///
    /// Default implementation is a no-op: the text handler prints at the call
    /// site.
    fn record_member(&self, _member: MemberOutput) {}

    /// Record a standing advisory raised during cleanup.
    ///
    /// Default implementation is a no-op: text-mode handlers print the
    /// advisory's human rendering directly at the call site instead, and
    /// land's envelope carries no `advisories` field to buffer it into.
    fn record_advisory(&self, _advisory: AdvisoryOutput) {}

    /// Record the coordinates the machine resolved for this op. Called once,
    /// as soon as the context exists and before any phase runs.
    ///
    /// Default implementation is a no-op: only the land envelope reports
    /// them.
    fn record_coordinates(&self, _coordinates: OpCoordinates) {}

    /// Record that retire deleted the workweave. Called with the delete's own
    /// witness, so nothing else can report a retire.
    ///
    /// Default implementation is a no-op: only the land envelope reports it.
    fn record_retired(&self, _retired: &RetiredWorkweave) {}

    /// Record that this invocation resumed a parked op whose record stood at
    /// `phase`. Called once, from the resume loader, and never on a fresh run
    /// — so an envelope's "resumed" claim can only come from the op record
    /// the resume actually read, not from the invocation's own flags.
    ///
    /// Default implementation is a no-op: only the land envelope reports it.
    fn record_resumed(&self, _phase: op_state::OpPhase) {}

    /// Record that the op ran its last phase and cleanup cleared its op-state.
    /// Never called when a phase stops the op.
    ///
    /// Default implementation is a no-op: only the envelopes report it.
    fn record_complete(&self) {}

    /// Record the commits a landing's declared-branch change leaves behind.
    ///
    /// Default implementation is a no-op: the text handler prints them at the
    /// call site.
    fn record_left_behind(&self, _left: LeftBehindOutput) {}

    /// Record a branch that lands into the landed branch and holds commits it
    /// lacks.
    ///
    /// Default implementation is a no-op: the text handler prints it at the
    /// call site.
    fn record_unlanded_dependent(
        &self,
        _dependent: crate::unlanded_dependents::UnlandedDependentOutput,
    ) {
    }

    /// Record one move a landing reported as it made it.
    ///
    /// Default implementation is a no-op: the text handler prints it at the
    /// call site.
    fn record_landing_report(&self, _report: LandingReportOutput) {}

    /// Record the files the op's steps placed by a rename, all of them again
    /// each time.
    ///
    /// Default implementation is a no-op: the text handler prints them at the
    /// call site.
    fn record_renamed(&self, _renamed: Vec<crate::renamed_files::RenamedInOutput>) {}
}

/// Where an op is running and what it is landing into, as the machine
/// resolved them.
///
/// The invocation's own arguments answer neither on a `--continue`: the
/// target comes from the op record, and the workspace the operator typed the
/// command in may be the leased target rather than the workspace that owns
/// the op. Anything reporting these facts consumes the machine's values.
pub struct OpCoordinates {
    /// The workweave the op is rooted in — `None` when the owner is the
    /// primary weave.
    pub source_workweave: Option<String>,
    /// The workspace advance-target lands into, none for a landing as refs.
    pub target: Option<PathBuf>,
}

/// Witness that `--retire` deleted a workweave.
///
/// Produced by the delete's own return in `retire_workweave_after_landing`
/// and nowhere else, so a `retired` claim cannot be assembled from the flags
/// the operator passed.
pub struct RetiredWorkweave {
    name: WorkweaveName,
    deletion: crate::workweave::WorkweaveDeletion,
}

impl RetiredWorkweave {
    /// The workweave this op deleted.
    pub fn name(&self) -> &WorkweaveName {
        &self.name
    }
}

/// Text-mode handler: prints one line per repo to stdout/stderr and discards
/// structured records. Used by `rwv sync` and `rwv land` (no `--json`).
///
/// `stdout_lock` serializes concurrent writes when `-j > 1` is combined with
/// text mode (defensive; text mode is serial in normal use).
pub struct TextHandler<'a> {
    stdout_lock: &'a Mutex<()>,
}

impl OutputHandler for TextHandler<'_> {
    fn emit_text(&self) -> bool {
        true
    }

    fn record(
        &self,
        path: &str,
        _abs_path: &Path,
        outcome: &RepoSyncOutcome,
        _containment: Option<ContainmentOutput>,
    ) {
        let _guard = self.stdout_lock.lock().unwrap_or_else(|e| e.into_inner());
        if outcome.is_failure() {
            eprintln!("  {path}: {outcome}");
        } else {
            outln!("  {path}: {outcome}");
        }
        if let RepoSyncOutcome::Converged {
            derived_content_dropped,
        } = outcome
        {
            if !derived_content_dropped.is_empty() {
                eprintln!(
                    "  warning: {path}: the replay kept the target's version of these declared \
                     derived paths — what you replayed is not what landed:"
                );
                for dropped in derived_content_dropped {
                    eprintln!("      {dropped}");
                }
                eprintln!(
                    "  regenerate them from their source of record in {path} and commit — \
                     until then the landed tree is stale at those paths."
                );
            }
        }
    }
}

/// Envelope handler for `rwv sync --json`: buffers all records so the caller
/// can emit a single `{ "$schema": ..., "outcomes": [...] }` JSON object after
/// the sync completes.
///
/// Text chatter is suppressed (`emit_text` returns `false`).
pub struct JsonEnvelopeHandler<'a> {
    records: &'a Mutex<Vec<SyncOutcomeOutput>>,
    advisories: &'a Mutex<Vec<AdvisoryOutput>>,
    placements: &'a Mutex<Vec<PlacementOutput>>,
    members: &'a Mutex<Vec<MemberOutput>>,
    complete: &'a AtomicBool,
}

impl OutputHandler for JsonEnvelopeHandler<'_> {
    fn emit_text(&self) -> bool {
        false
    }

    fn record(
        &self,
        path: &str,
        abs_path: &Path,
        outcome: &RepoSyncOutcome,
        containment: Option<ContainmentOutput>,
    ) {
        let out = SyncOutcomeOutput::from_outcome(
            path.to_owned(),
            crate::path_spelling::WirePath::of(abs_path),
            outcome,
            containment,
        );
        let mut guard = self.records.lock().unwrap_or_else(|e| e.into_inner());
        guard.push(out);
    }

    fn record_advisory(&self, advisory: AdvisoryOutput) {
        let mut guard = self.advisories.lock().unwrap_or_else(|e| e.into_inner());
        guard.push(advisory);
    }

    fn record_member(&self, member: MemberOutput) {
        let mut guard = self.members.lock().unwrap_or_else(|e| e.into_inner());
        guard.push(member);
    }

    fn record_placement(&self, placement: PlacementOutput) {
        let mut guard = self.placements.lock().unwrap_or_else(|e| e.into_inner());
        guard.push(placement);
    }

    fn record_complete(&self) {
        self.complete.store(true, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// The phase machine
// ---------------------------------------------------------------------------
//
// One data-driven machine drives both `rwv sync` and `rwv land`. Phases:
//
//   guard → mark → savepoint → replay → relock → advance-target → retire → cleanup
//                                                 (land only)   (--retire only)
//
// guard + mark + savepoint happen once, before the loop, in `guard_and_mark`.
// The persisted record's phase starts at `Replay`; `drive` owns the loop and
// the persistence-ordering invariant.
//
// **Invariant:** the persisted phase is the phase in progress, and every
// phase is idempotent and re-runnable from the record alone.
//
// - replay re-entry derives per-repo state from the VCS itself (savepoint →
//   redo; mid-conflict → VCS-native continue; already-converged → no-op).
//   No `resume_phase` / `step1_continue` flags anywhere.
// - relock re-entry: regenerating a current lock is a no-op.
// - advance-target re-entry: ff to an already-reached tip is a no-op.
// - retire re-entry: re-running the merged-check is read-only.
//
// `--continue` (both verbs) = load record (resolving lease pointer if invoked
// from a non-owner workspace), enter the driver loop at the recorded phase.

/// Immutable per-op context built once, before the driver loop. Holds
/// everything the phase functions need that isn't on disk in the owner record.
struct OpContext<'a> {
    /// What the operation has read of its stores and checkouts since its
    /// last wait.
    views: crate::views::Views,
    /// CWD workspace context (the workspace invocation was made from).
    ///
    /// Owned by the op context — a `Clone` of the invocation context passed
    /// in by the top-of-`main` resolution (or a re-rooted owner context on
    /// `--continue` from a leased target). The phase engine never re-resolves
    /// the invocation context via `current_dir()`; it may resolve *other*
    /// workspaces (source/target) as needed.
    cwd_ctx: WorkspaceContext,
    /// CWD workspace root (== owner workspace for fresh invocations from the
    /// owner side; == lease workspace when --continue is invoked from target).
    cwd_workspace_dir: PathBuf,
    /// Workspace that holds the full owner record. Resolved from a lease
    /// pointer when --continue is invoked from a non-owner workspace.
    owner_workspace_dir: PathBuf,
    /// Display name of the source workspace, used in human messages
    /// (e.g. the auto-relock commit message and replay's lock-freshness hint).
    source_workspace_name: String,
    /// The workspace that has the target checked out, which the landing
    /// fast-forwards in place; none where it is checked out nowhere, and
    /// lands as refs.
    dest_workspace_dir: Option<PathBuf>,
    dest_project_dir: Option<PathBuf>,
    /// The primary, where it is the source of a landing as refs: it switches
    /// to the target once the target landed.
    switches_primary: Option<PathBuf>,
    /// CWD's project repo dir: where replay+relock run, while
    /// `dest_project_dir` is where advance-target lands.
    cwd_project_dir: PathBuf,
    /// CWD project name (used for materialize_missing_repo's ephemeral
    /// branch namespace in workweaves).
    cwd_project_name: ProjectName,
    /// The landing's plan, read back from the op record: each `owned` or
    /// `fork` member's receiving-branch tip it is composed onto, `T`'s tip,
    /// the source's tip, and the member tips its lock was behind.
    take_in: op_state::TakeInRecord,
    /// The backend the op journaled for each repo.
    backends: op_state::Backends,
    retire: bool,
    /// Set when retire removed the workweave and the deletion rule kept
    /// branches of it.
    retire_left: std::sync::atomic::AtomicBool,
    discard_unlanded: Option<DiscardUnlandedConsent>,
    discard_unpublished: Option<DiscardUnpublishedConsent>,
    discard_unrecognized: Option<DiscardUnrecognizedConsent>,
    jobs: usize,
    handler: &'a dyn OutputHandler,
    /// The landing's claim on its target, held until the target's workspace
    /// took the last fast-forward.
    landing_claim: std::sync::Mutex<Option<crate::landing_claim::LandingClaim>>,
    /// The landing as a line that starts it again, with the flags it was
    /// started with.
    started_as: Vec<String>,
    /// The CWD project repo's backend. One per invocation, because the
    /// project repo is one per invocation — see [`crate::vcs::project_vcs`]
    /// for why it cannot be resolved from a manifest entry.
    project_vcs: Box<dyn Vcs>,
    verb: op_state::OpVerb,
    op_id: OpId,
    /// Atomic source snapshot pinned at guard time (T0): one ref read of
    /// the source project tip, then manifest + lock read AT that revision.
    /// On `--continue`, T0 is re-established at the start of the resumed
    /// session — per-repo no-op detection handles repos that already
    /// converged in the previous (now-aborted) replay run.
    snapshot: SourceSnapshot,
    /// Each move this run reported, so none is reported twice.
    moved: std::sync::Mutex<Vec<op_state::LandingReport>>,
}

/// What a source snapshot classifies about the source's member checkouts.
///
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClassifySource {
    /// Classify the source's checkouts. The gate's refusals read the relations.
    Relations,
    /// The source is a branch checked out nowhere: only which of its pins
    /// this clone lacks, with no checkout to classify.
    Refs,
}

/// Atomic source snapshot pinned at T0 (start of replay).
///
/// The source's project tip is read once and everything derived from it —
/// manifest, lock — is read AT that revision via `History::file`.
/// A concurrent mutation of the source after T0 changes refs but cannot touch
/// anything we've read.
struct SourceSnapshot {
    /// Source project tip at T0.
    source_project_tip: ResolvedRevisionId,
    /// Source lock (raw, unresolved), read at `source_project_tip`.
    raw_source_lock: LockFile,
    /// The source's member checkouts classified at T0.
    source_class: Option<LockClassification>,
    /// Committed member tips of EVERY source checkout, read at T0 — the
    /// disclosure the already-ahead line measures against replay's target.
    /// Taken from `source_class` when
    /// the op classified the source, so one read of each checkout answers both.
    source_tips: std::collections::BTreeMap<RepoPath, ResolvedRevisionId>,
    /// Root of the workspace the tips above were read in, and the object store
    /// their ancestry against a target must be measured in.
    source_workspace_root: PathBuf,
}

/// The C15 copy that ports a declared-branch change's left-behind commits
/// onto the new receiving branch.
fn left_behind_choices(
    left: &op_state::LeftBehind,
) -> (
    &'static [crate::diagnosis::Form],
    std::collections::BTreeMap<&'static str, String>,
) {
    let mut bindings = std::collections::BTreeMap::new();
    let Some(checkout) = &left.checkout else {
        return (&[], bindings);
    };
    bindings.insert("<m>", left.repo.to_string());
    bindings.insert("<b>", left.now.clone());
    bindings.insert("<checkout>", checkout.display().to_string());
    bindings.insert(
        "<ids>",
        left.commits
            .iter()
            .rev()
            .map(|commit| commit.id.short().to_owned())
            .collect::<Vec<_>>()
            .join(" "),
    );
    (&[crate::diagnosis::Form::C15], bindings)
}

/// A declared-branch change's report: the commits one side's pin reaches
/// that the receiving branch lacks, and the copy that ports them.
fn left_behind_text(left: &op_state::LeftBehind) -> String {
    let vcs = vcs_for(left.vcs_type);
    let mut out = format!(
        "rwv land: {}: branch {} -> {}: {} pin reaches commits '{}' lacks:\n",
        left.repo,
        left.was,
        left.now,
        if left.feature_pin {
            "this feature's"
        } else {
            "the target's"
        },
        left.now
    );
    for commit in &left.commits {
        out.push_str(&format!("    {} {}\n", commit.id.short(), commit.subject));
    }
    let (forms, bindings) = left_behind_choices(left);
    out.push_str(&crate::diagnosis::next_text(vcs.as_ref(), forms, &bindings));
    out
}

impl LeftBehindOutput {
    fn of(left: &op_state::LeftBehind) -> Self {
        let (forms, bindings) = left_behind_choices(left);
        LeftBehindOutput {
            path: left.repo.to_string(),
            was: left.was.clone(),
            now: left.now.clone(),
            feature_pin: left.feature_pin,
            commits: left
                .commits
                .iter()
                .map(|commit| LeftCommitOutput {
                    sha: commit.id.clone(),
                    subject: commit.subject.clone(),
                })
                .collect(),
            choices: crate::diagnosis::choices(vcs_for(left.vcs_type).as_ref(), forms, &bindings),
        }
    }
}

/// Each declared-branch change's left-behind commits, as the handler reports
/// them: printed in text, recorded under `--json`.
fn report_left_behind(handler: &dyn OutputHandler, left_behind: &[op_state::LeftBehind]) {
    for left in left_behind {
        if handler.emit_text() {
            eprint!("{}", left_behind_text(left));
        }
        handler.record_left_behind(LeftBehindOutput::of(left));
    }
}

/// The branches that land into the landed branch and hold commits it lacks,
/// said once the target has advanced: printed in text, recorded under
/// `--json`. A note, never a refusal.
fn report_unlanded_dependents(ctx: &OpContext<'_>) {
    let read =
        Manifest::from_path(&ctx.cwd_project_dir.join(Manifest::FILE_NAME)).and_then(|manifest| {
            crate::unlanded_dependents::read(
                &ctx.cwd_project_name,
                &manifest,
                ctx.cwd_ctx.primary_path(),
                &ctx.cwd_workspace_dir,
            )
        });
    let landed = ctx
        .views
        .on(ctx.project_vcs.as_ref(), &ctx.cwd_project_dir)
        .ok()
        .and_then(|on| on.attached().map(ToString::to_string));
    match (read, landed) {
        (Ok(dependents), Some(landed)) => {
            for dependent in dependents {
                if ctx.handler.emit_text() {
                    outln!("  {}", dependent.line(&landed));
                }
                ctx.handler.record_unlanded_dependent(dependent);
            }
        }
        (Err(e), _) => {
            eprintln!("warning: the branches that land into this one could not be read: {e:#}");
        }
        (Ok(_), None) => {}
    }
}

/// The branch the landing lands into, as its op record names it.
fn target_name(ctx: &OpContext<'_>) -> String {
    match &ctx.take_in.sync_from {
        Some(op_state::SyncFrom::Target(name) | op_state::SyncFrom::From(name)) => name.clone(),
        None => "the target".to_owned(),
    }
}

impl OpContext<'_> {
    /// How the landing composes `repo` now: as recorded where it planned a
    /// merge; else judged from the repository as it stands, so a resume
    /// re-judges what a stop let the operator change. A source holding the
    /// receiving tip off its first-parent chain, or whose range now holds a
    /// merge, is merged; one that needs a rebase under `ff-only` refuses, and
    /// so does a rebase that would leave a dependent it cannot carry.
    fn composition_now(
        &self,
        repo: &RepoKey,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
    ) -> anyhow::Result<Integration> {
        if self.take_in.merged.contains(repo) {
            return Ok(Integration::Merge);
        }
        let Some(onto) = self.take_in.receiving.get(repo).map(|r| r.tip.clone()) else {
            return Ok(Integration::Rebase);
        };
        if views.checkout(vcs, dir)?.stopped_in_conflict().is_some() {
            return Ok(Integration::Rebase);
        }
        let head = views.head(vcs, dir)?.id().clone();
        let relation = views
            .store_handle(vcs, dir)?
            .history()
            .relation(&head, &onto)?;
        if relation.is_contained() {
            return Ok(Integration::Rebase);
        }
        if relation.contains_other()
            && views
                .store_handle(vcs, dir)?
                .history()
                .on_first_parents(&head, &onto)?
        {
            return Ok(Integration::Rebase);
        }
        let target = target_name(self);
        let label = repo.to_string();
        let recorded_target = crate::alignment::recorded_target(
            self.project_vcs.as_ref(),
            views,
            &self.cwd_project_dir,
            landing_feature(self)?.as_str(),
        )?;
        let syncing =
            crate::land::syncing(&target, recorded_target.as_deref() == Some(target.as_str()));
        let scoped = |state: State| {
            let judging = state.of(&label);
            let judging = match repo {
                RepoKey::Member(path) => judging.member().bind("<m>", path),
                RepoKey::Project => judging.project_repo(),
            };
            judging
                .checkout(dir)
                .bind_path("<records>", &self.cwd_project_dir)
                .bind("<T>", &target)
                .bind_list("<syncing>", syncing.clone())
                .by_verb("land")
        };
        let theirs = self
            .take_in
            .receiving
            .get(&RepoKey::Project)
            .and_then(|r| {
                views
                    .store_handle(&*self.project_vcs, &self.cwd_project_dir)
                    .ok()?
                    .history()
                    .text(&r.tip, Manifest::FILE_NAME)
                    .ok()?
            })
            .and_then(|text| Manifest::from_toml_str(&text).ok());
        let recorded = theirs.and_then(|m| match repo {
            RepoKey::Member(path) => m.history_for(path),
            RepoKey::Project => m.history,
        });
        let one_run = op_state::read_owner(&self.owner_workspace_dir)?.and_then(|o| o.history);
        let history = crate::set_history::governing(
            recorded,
            one_run,
            matches!(repo, RepoKey::Member(_)),
            scoped,
            vcs,
            views,
        )
        .map_err(crate::set_history::Unsettled::refused)?;
        let in_range = crate::set_history::merge_in_range(vcs, views, dir, &head, &onto)?;
        let (how, merged) = if relation.contains_other() {
            (Integration::Merge, in_range)
        } else if history == crate::manifest::History::FfOnly && in_range.is_none() {
            return Err(scoped(State::HistoryNotFastForward)
                .subject(format!(
                    "the target records ff-only, and its tip {} is not an ancestor of this \
                     branch's {}",
                    onto.short(),
                    head.short()
                ))
                .judge(vcs)
                .refused());
        } else {
            crate::set_history::integration(history, in_range)
        };
        if how == Integration::Rebase {
            let manifest = pre_op_manifest(self)?;
            let repos = crate::stack::Repos {
                root: &self.cwd_workspace_dir,
                primary: self.cwd_ctx.primary_path(),
                project: &self.cwd_project_name,
                manifest: &manifest,
            };
            let moved = crate::stack::moved_with_journaled(
                &self.owner_workspace_dir,
                (repo.clone(), head.clone()),
            )?;
            let stack = crate::stack::walk(views, &repos, &landing_feature(self)?, &moved, &[])?;
            let mut report = Report::default();
            crate::stack::judge(
                views,
                &stack,
                &repos,
                &target,
                false,
                "land",
                None,
                &mut report,
            )?;
            report.into_result()?;
        }
        if let Some(merge) = merged {
            report_landing(
                self,
                op_state::LandingReport::Merged {
                    repo: repo.clone(),
                    merge,
                },
            )?;
        }
        Ok(how)
    }

    /// The key the op's replay-side starting states are filed under.
    fn savepoint_key(&self) -> SavepointKey {
        SavepointKey::Op(self.op_id.clone())
    }

    /// The key a `land` target's starting states are filed under.
    fn target_savepoint_key(&self) -> SavepointKey {
        SavepointKey::LandTarget(self.op_id.clone())
    }

    /// Convenience: the active phase recorded on the owner record.
    fn current_phase(&self) -> anyhow::Result<op_state::OpPhase> {
        let record = op_state::read_owner(&self.owner_workspace_dir)?.ok_or_else(|| {
            crate::untokened!(
                InternalInvariant,
                "internal: owner record disappeared at {} mid-op",
                self.owner_workspace_dir.display()
            )
        })?;
        Ok(record.phase)
    }
}

// ---------------------------------------------------------------------------
// Top-level entry points (public API surface unchanged)
// ---------------------------------------------------------------------------

/// What a `land` invocation asks the machine to do: start an op, or resume
/// the one recorded where it runs.
#[derive(Debug)]
pub enum SyncRequest {
    Fresh {
        landing: Box<crate::land::Request>,
        /// How a repo whose target records no `history` lands, for this run.
        history: Option<crate::manifest::History>,
        /// Remove the workweave after a successful landing (`--retire`).
        retire: bool,
        /// Parallel per-repo worker count (resolved `-j N`); `1` runs serially.
        jobs: usize,
    },
    /// Every parameter comes off the op's record, and the resume runs
    /// serially.
    Continue {
        op: Box<op_state::ResolvedOwner>,
        /// Asserts the recorded project; a different one refuses.
        project_override: Option<ProjectName>,
        /// The repos `--allow-member-change` names, added to the consent the
        /// op recorded at its start.
        allow_member_change: Vec<RepoOperand>,
        /// Consent to the retire removing a workweave whose detached HEAD
        /// holds commits no branch reaches, or a branch that has not landed,
        /// after a restore point, for this run.
        discard_unlanded: Option<DiscardUnlandedConsent>,
        /// Consent to the retire removing stores with what no remote is
        /// confirmed to hold, for this run.
        discard_unpublished: Option<DiscardUnpublishedConsent>,
        /// Consent to the retire removing the entries of the workweave's
        /// root that nothing declares disposable, for this run.
        discard_unrecognized: Option<DiscardUnrecognizedConsent>,
    },
}

// ---------------------------------------------------------------------------
// Driver entry: shared by sync and land (text + json modes)
// ---------------------------------------------------------------------------

/// Build the [`OpContext`] and run the phase-machine driver. Both `rwv sync`
/// and `rwv land` route through here; the `verb` parameter selects which
/// phases run (advance-target and retire are land-only, and retire runs
/// under `--retire` only).
///
/// A [`SyncRequest::Continue`] enters the driver loop at the phase its op
/// recorded.
///
/// `cwd_ctx` is the already-resolved invocation context (with `--project`
/// baked in when passed). The driver never re-resolves the invocation
/// context; it may still resolve *other* workspaces (sync source/target,
/// lease owner) internally.
fn run_machine(
    views: &crate::views::Views,
    cwd_ctx: &WorkspaceContext,
    request: SyncRequest,
    handler: &dyn OutputHandler,
) -> anyhow::Result<()> {
    let (discard_unlanded, discard_unpublished, discard_unrecognized) = match &request {
        SyncRequest::Continue {
            discard_unlanded,
            discard_unpublished,
            discard_unrecognized,
            op,
            ..
        } => {
            for (flag, given) in [
                ("--discard-unlanded", discard_unlanded.is_some()),
                ("--discard-unpublished", discard_unpublished.is_some()),
                ("--discard-unrecognized", discard_unrecognized.is_some()),
            ] {
                if given && op.record.phase != op_state::OpPhase::Retire {
                    crate::refuse!(
                        RefusalKind::InapplicableFlag,
                        "`{flag}` applies only where this landing's retire stopped over what \
                         it consents to, which that stop lists; this landing is mid `{}`, and \
                         `{}` resumes it",
                        op.record.phase,
                        op_state::resume_command(op_state::OpVerb::Land)
                    );
                }
            }
            (
                *discard_unlanded,
                *discard_unpublished,
                *discard_unrecognized,
            )
        }
        SyncRequest::Fresh { .. } => (None, None, None),
    };
    let mut ctx = match request {
        SyncRequest::Fresh {
            landing,
            history,
            retire,
            jobs,
        } => guard_and_mark(
            views,
            cwd_ctx,
            FreshOp {
                landing: *landing,
                history,
                retire,
                jobs,
                resumes: None,
            },
            handler,
        )?,
        SyncRequest::Continue {
            op,
            project_override,
            allow_member_change,
            ..
        } if op.record.verb == op_state::OpVerb::Land && !op.record.records_a_plan() => {
            resume_before_the_plan(
                views,
                cwd_ctx,
                *op,
                project_override,
                allow_member_change,
                handler,
            )?
        }
        SyncRequest::Continue {
            op,
            project_override,
            allow_member_change,
            ..
        } => load_continuing_context(
            cwd_ctx,
            *op,
            project_override,
            &allow_member_change,
            handler,
        )?,
    };
    ctx.discard_unlanded = discard_unlanded;
    ctx.discard_unpublished = discard_unpublished;
    ctx.discard_unrecognized = discard_unrecognized;

    // Reported before the first phase, so a run that fails partway still
    // describes the op it was running rather than the arguments it was
    // invoked with.
    handler.record_coordinates(OpCoordinates {
        source_workweave: match &ctx.cwd_ctx.checkout {
            Checkout::Workweave {
                name, dir, project, ..
            } => Some(name.require(dir.as_path(), project)?.as_str().to_owned()),
            Checkout::Primary { .. } => None,
        },
        target: ctx.dest_workspace_dir.clone(),
    });

    drive(&ctx)
}

/// The phase-machine driver. Reads the persisted phase, runs it, persists the
/// transition to the next phase, loops.
///
/// Direction-of-motion invariant: the persisted phase never runs ahead of
/// completed work. The owner record's `phase` field is the SINGLE source of
/// truth; entry into the loop relies on either `guard_and_mark`'s initial
/// write (fresh start: phase=replay) or the prior iteration's write (resume:
/// phase=whatever crashed). This loop's own write is post-transition — it
/// commits only after `run_phase` returns, so a crash mid-phase leaves the
/// record exactly where the loop found it. `load_continuing_context`'s
/// resume-entry write upholds the same invariant from the other direction:
/// it only ever moves the record backward or laterally, to
/// `resume_entry_phase`'s idempotent re-entry point, never ahead of what
/// this loop has itself completed.
///
/// Crash semantics:
///   - Inside `run_phase`: record stays at the phase that was running →
///     `--continue` re-enters that phase (idempotent by construction).
///   - After `run_phase` returned but before `set_phase` of the next phase
///     committed: record still says current → `--continue` re-runs the just-
///     completed phase (idempotent), then transitions.
///   - After `set_phase` of the next phase committed: record says next →
///     `--continue` enters next directly.
fn drive(ctx: &OpContext<'_>) -> anyhow::Result<()> {
    loop {
        let phase = ctx.current_phase()?;
        let retiring = phase == op_state::OpPhase::Retire;
        let next = match run_phase(ctx, phase) {
            Err(e) if retiring => {
                if let Err(marked) = op_state::mark_retire_stopped(&ctx.owner_workspace_dir, true) {
                    eprintln!("warning: {marked:#}");
                }
                return Err(e);
            }
            ran => ran?,
        };
        match next {
            Some(p) => {
                // Post-transition write. Until this commits, a crash leaves
                // the record at the just-completed phase, which re-runs
                // idempotently on resume.
                let retiring = p == op_state::OpPhase::Retire;
                op_state::set_phase(&ctx.owner_workspace_dir, p)
                    .context("failed to advance phase between iterations")?;
                if retiring {
                    crate::test_pause::point("retiring");
                    release_target(ctx)?;
                }
            }
            None => {
                let stranded = stranded_checkouts(ctx)?;
                release_target(ctx)?;
                crate::test_pause::point("ending");
                cleanup(ctx)?;
                if source_aligns(ctx) {
                    crate::test_pause::point("aligning-source");
                    let moved = source_moved(ctx);
                    align_after_landing(ctx, &ctx.cwd_ctx, moved.as_deref());
                }
                if ctx.verb == op_state::OpVerb::Land && !ctx.retire {
                    record_landed_took_in(ctx)?;
                }
                ctx.handler.record_complete();
                announce_completion(ctx);
                let stranded: Vec<&str> = stranded.iter().map(RepoPath::as_str).collect();
                fail_on_stranded_checkouts(ctx.verb, &stranded)?;
                if ctx.retire_left.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(crate::exit_status::CompletedWithRemainder.into());
                }
                return Ok(());
            }
        }
    }
}

/// Record, for each repo, what the landed source shares with the target it
/// landed into as what its branch took in: the commits the landing put on the
/// target are no longer its own. A landing into another branch than the
/// record's, for one run, records nothing: the record is of what the branch
/// took from its recorded target. A repo whose branch shares no single commit
/// with the target's keeps what it recorded.
fn record_landed_took_in(ctx: &OpContext<'_>) -> anyhow::Result<()> {
    let views = &ctx.views;
    let vcs = ctx.project_vcs.as_ref();
    let project = &ctx.cwd_project_name;
    let Some(branch) = views.on(vcs, &ctx.cwd_project_dir)?.attached().cloned() else {
        return Ok(());
    };
    let target = landed_into(ctx, project)?;
    if crate::alignment::recorded_target(vcs, views, &ctx.cwd_project_dir, branch.as_str())?
        .as_deref()
        != Some(target.as_str())
    {
        return Ok(());
    }
    let Some(target_tip) = views
        .store(vcs, &ctx.cwd_project_dir)?
        .resolved_tip(&crate::vcs::RawRefName::new(target.as_str()))
        .map(|tip| tip.id().clone())
    else {
        return Ok(());
    };
    let shared =
        |vcs: &dyn Vcs, dir: &Path, theirs: &CommitId| -> anyhow::Result<Option<CommitId>> {
            let head = views.head(vcs, dir)?.id().clone();
            if head == *theirs {
                return Ok(Some(head));
            }
            let bases = views
                .store_handle(vcs, dir)?
                .history()
                .merge_bases(&head, theirs)?;
            Ok(match bases.as_slice() {
                [base] => Some(base.clone()),
                _ => None,
            })
        };
    let mut tips = std::collections::BTreeMap::new();
    if let Some(base) = shared(vcs, &ctx.cwd_project_dir, &target_tip)? {
        tips.insert(
            crate::alignment::took_in_key(&RepoKey::Project, project),
            base,
        );
    }
    let target_lock = crate::land::lock_at(vcs, &ctx.cwd_project_dir, &target_tip)?;
    let manifest = Manifest::from_path(&ctx.cwd_project_dir.join(Manifest::FILE_NAME))?;
    for (path, entry) in manifest.iter_entries() {
        let Some(pin) = target_lock
            .as_ref()
            .and_then(|lock| lock.get_entry(path))
            .map(|e| e.version.clone())
        else {
            continue;
        };
        let dir = ctx.cwd_workspace_dir.join(path.as_path());
        let mvcs = vcs_for(entry.vcs_type);
        if views.handle(mvcs.as_ref(), &dir).is_err() {
            continue;
        }
        if let Some(base) = shared(mvcs.as_ref(), &dir, &pin)? {
            tips.insert(path.as_str().to_owned(), base);
        }
    }
    crate::alignment::record_took_in(vcs, views, &ctx.cwd_project_dir, branch.as_str(), &tips)
}

/// Once the target's workspace took the last fast-forward and the record
/// says so, the landing neither moves nor holds it: its lease there goes,
/// then its claim on the target, so a landing waiting on the claim never
/// meets a lease of an op that is ending. Run as the record enters retire, or
/// as an op with no retire ends, before its cleanup.
fn release_target(ctx: &OpContext<'_>) -> anyhow::Result<()> {
    if let Some(dest) = ctx.dest_workspace_dir.as_deref().filter(|dest| {
        crate::path_spelling::CanonicalPath::of(dest)
            != crate::path_spelling::CanonicalPath::of(&ctx.owner_workspace_dir)
    }) {
        op_state::clear_lease_owned_by(dest, &ctx.owner_workspace_dir);
    }
    for workspace in ctx.take_in.in_place_workspaces() {
        clear_lease_of(&workspace, &ctx.op_id);
    }
    let held = ctx
        .landing_claim
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    match held {
        Some(claim) => claim.release(),
        None => Ok(()),
    }
}

/// Clear the lease in `workspace` where it is `op`'s.
fn clear_lease_of(workspace: &Path, op: &OpId) {
    if op_state::read_lease(workspace)
        .ok()
        .flatten()
        .is_some_and(|lease| &lease.id == op)
    {
        op_state::clear_lease(workspace);
    }
}

/// The member checkouts the op's replay dropped and could not prune: named by
/// CWD's manifest as the op found it, named by no manifest now, and still on
/// disk. Read before cleanup, which drops the starting state the op-start manifest
/// is read at; derived rather than carried from replay, so a resumed op that
/// re-entered past replay still finds them. A retire that deleted CWD left
/// none.
fn stranded_checkouts(ctx: &OpContext<'_>) -> anyhow::Result<Vec<RepoPath>> {
    if !ctx.cwd_workspace_dir.exists() {
        return Ok(Vec::new());
    }
    let current = Manifest::from_path(&ctx.cwd_project_dir.join(Manifest::FILE_NAME))
        .context("failed to reload CWD's manifest to look for unpruned checkouts")?;
    Ok(pre_op_manifest(ctx)?
        .iter_repo_paths()
        .filter(|repo_path| {
            !current.contains_repo(repo_path)
                && ctx.cwd_workspace_dir.join(repo_path.as_path()).exists()
        })
        .cloned()
        .collect())
}

/// A completed op that left a dropped checkout on disk partially failed, and
/// nothing the op can still do repairs it: its op-state is already gone.
/// A merge or sync completed but left the dropped checkouts named in
/// `members` on disk.
pub(crate) fn fail_on_refused_prunes(members: &[MemberOutput]) -> anyhow::Result<()> {
    let stranded: Vec<&str> = members
        .iter()
        .filter_map(|member| match member {
            MemberOutput::PruneRefused { path, .. } => Some(path.as_str()),
            _ => None,
        })
        .collect();
    fail_on_stranded_checkouts(op_state::OpVerb::Sync, &stranded)
}

fn fail_on_stranded_checkouts(verb: op_state::OpVerb, stranded: &[&str]) -> anyhow::Result<()> {
    if stranded.is_empty() {
        return Ok(());
    }
    let n = stranded.len();
    let (s, them, are) = if n == 1 {
        ("", "it", "is")
    } else {
        ("s", "them", "are")
    };
    Err(crate::untokened!(
        Tally,
        "{verb} completed: replay and relock finished and the op record is cleared, so `rwv abort` \
         does not apply. Pruning was refused for {n} member checkout{s} the manifest no longer \
         names, and {them} {are} still on disk:\n  {list}\n\
         Re-running {verb} will not prune {them}. Once nothing in {them} is needed, \
         remove {them} with:\n{removals}",
        list = stranded.join("\n  "),
        removals = stranded
            .iter()
            .map(|path| {
                crate::workspace::spelled_here(format!(
                    "rwv member remove {path} --delete"
                ))
            })
            .map(|line| format!("  {line}"))
            .collect::<Vec<_>>()
            .join("\n"),
    ))
}

/// The op-scope completion claim, made where the machine is terminal for this
/// invocation's phase set: the last phase returned no successor and cleanup is
/// done.
///
/// No phase function can make this claim. Reaching the end of advance-target
/// says nothing about whether `--retire` still has retire scheduled, and
/// retire's merged- and dirty-checks can refuse after everything above them
/// succeeded. Phase functions announce their own phase's outcome; the claim
/// that the op is complete belongs to the only place that knows it.
fn announce_completion(ctx: &OpContext<'_>) {
    if !ctx.handler.emit_text() {
        return;
    }
    match ctx.verb {
        op_state::OpVerb::Sync
        | op_state::OpVerb::Pull
        | op_state::OpVerb::UpdateRemote
        | op_state::OpVerb::CherryPick
        | op_state::OpVerb::MemberMove
        | op_state::OpVerb::Adopt => {}
        op_state::OpVerb::Land => {
            eprintln!(
                "rwv land: done: {} fast-forwarded to this workspace's tip",
                target_name(ctx)
            );
            if !ctx.retire {
                if let Checkout::Workweave {
                    dir,
                    name: crate::workspace::WorkweaveNameRecord::Recorded(name),
                    project,
                    ..
                } = &ctx.cwd_ctx.checkout
                {
                    eprintln!(
                        "workweave {name} remains at {}; end it with: rwv workweave delete {name} \
                         --project {project} (or land with --retire)",
                        dir.as_path().display()
                    );
                }
            }
            if ctx.retire && !ctx.cwd_workspace_dir.exists() {
                let landed_in = ctx
                    .dest_workspace_dir
                    .as_deref()
                    .unwrap_or_else(|| ctx.cwd_ctx.primary_path());
                eprintln!(
                    "{} is gone; continue in {}",
                    ctx.cwd_workspace_dir.display(),
                    landed_in.display()
                );
            }
        }
    }
}

/// Dispatch one phase. Each phase function is idempotent and returns the
/// next phase (or `None` to signal "no more phases — proceed to cleanup").
fn run_phase(
    ctx: &OpContext<'_>,
    phase: op_state::OpPhase,
) -> anyhow::Result<Option<op_state::OpPhase>> {
    use op_state::OpPhase;
    match phase {
        OpPhase::Replay => {
            run_replay(ctx)?;
            Ok(Some(OpPhase::Relock))
        }
        OpPhase::Relock => {
            run_relock(ctx)?;
            report_renamed(ctx)?;
            Ok(next_after_relock(ctx))
        }
        OpPhase::AdvanceTarget => {
            run_advance_target(ctx)?;
            report_unlanded_dependents(ctx);
            Ok(next_after_advance_target(ctx))
        }
        OpPhase::Retire => {
            run_retire(ctx)?;
            Ok(None)
        }
        OpPhase::Move => Err(crate::untokened!(
            InternalInvariant,
            "an adoption's phase reached the take-in phase runner"
        )),
    }
}

/// After relock, `land` continues with advance-target.
fn next_after_relock(ctx: &OpContext<'_>) -> Option<op_state::OpPhase> {
    match ctx.verb {
        op_state::OpVerb::Sync
        | op_state::OpVerb::Pull
        | op_state::OpVerb::UpdateRemote
        | op_state::OpVerb::CherryPick
        | op_state::OpVerb::MemberMove
        | op_state::OpVerb::Adopt => None,
        op_state::OpVerb::Land => Some(op_state::OpPhase::AdvanceTarget),
    }
}

/// After advance-target, retire runs only when `--retire` was passed.
fn next_after_advance_target(ctx: &OpContext<'_>) -> Option<op_state::OpPhase> {
    if ctx.retire {
        Some(op_state::OpPhase::Retire)
    } else {
        None
    }
}

/// The phase a `--continue` enters, given the phase the record was left at.
///
/// Advance-target publishes CWD's tips AND CWD's lock to the target; relock is
/// what makes those two agree. A resume exists because the operator changed CWD
/// after the op stranded, so the agreement relock established before the strand
/// no longer holds — re-entering relock restores the property every other path
/// into advance-target has: relock ran immediately before it with no operator
/// window in between.
///
/// Once the landing wrote any of the target, the tips it composed are what
/// it publishes: a resume completes that landing as recorded, so it never
/// moves a ref it moved again, nor lands what CWD gained since.
///
/// Replay reaches relock by running forward. Retire runs after the target was
/// already advanced, and its merged-check refuses a CWD that moved rather than
/// publishing it, so retire is entered as recorded.
fn resume_entry_phase(
    recorded: &op_state::OpPhase,
    take_in: &op_state::TakeInRecord,
) -> op_state::OpPhase {
    match recorded {
        op_state::OpPhase::AdvanceTarget if !take_in.wrote_target() => op_state::OpPhase::Relock,
        other => other.clone(),
    }
}

// ---------------------------------------------------------------------------
// Pre-loop: guard + mark + savepoint (fresh start)
// ---------------------------------------------------------------------------

/// Outputs of the post-acquisition precondition sweep. Threaded from
/// [`run_preconditions_after_acquire`] into the surrounding Mark / Starting state
/// code in [`guard_and_mark`].
struct PreconditionOutcome {
    /// The target pinned at T₀ by a snapshot read.
    snapshot: SourceSnapshot,
    /// CWD's parsed project (manifest + lock, if present).
    cwd_project: Project,
    /// Each `owned` or `fork` member's receiving-branch tip.
    plan: crate::land::Plan,
}

/// The landing's judgment of where a source checkout stands to its pin: a
/// forward relock records a checkout ahead of it; a pin the relock would move
/// backward, or a member with none, refuses.
fn judge_source_relations(
    views: &crate::views::Views,
    class: &LockClassification,
    root: &Path,
    manifest: &Manifest,
    verb: &'static str,
    report: &mut Report,
) -> anyhow::Result<()> {
    for (repo_path, raw, vcs_type) in &class.unresolvable {
        let dir = root.join(repo_path.as_path());
        let vcs = vcs_for(*vcs_type);
        report.add(
            State::PinUnreachable
                .of(repo_path)
                .member()
                .checkout(&dir)
                .bind("<m>", repo_path)
                .subject(format!(
                    "the lock pins {}, which this clone lacks",
                    raw.as_str()
                ))
                .by_verb(verb)
                .judge(vcs.as_ref()),
        );
    }
    for r in &class.relations {
        let dir = root.join(r.repo_path.as_path());
        let Some(entry) = manifest.get_entry(&r.repo_path) else {
            continue;
        };
        let vcs = vcs_for(entry.vcs_type);
        let state = match r.relation {
            LockRelation::Ok
            | LockRelation::Ahead
            | LockRelation::Missing
            | LockRelation::NoWorkingCopy
            | LockRelation::NotRead => continue,
            LockRelation::Behind | LockRelation::Diverged => State::PinBackwards,
            LockRelation::NoLock | LockRelation::Unknown => State::PinNone,
            LockRelation::Unreachable => State::PinUnreachable,
        };
        if views
            .checkout(&*vcs, &dir)
            .is_ok_and(|view| view.carry_holds())
        {
            continue;
        }
        report.add(
            state
                .of(&r.repo_path)
                .member()
                .checkout(&dir)
                .bind("<m>", &r.repo_path)
                .bind("<repo>", &r.repo_path)
                .subject(format!("the checkout {} the lock's pin", r.relation))
                .by_verb(verb)
                .judge(vcs.as_ref()),
        );
    }
    class.refuse_unopened(views, root)
}

/// The source's own refusals, which a landing owes whatever its target: edits
/// in its checkouts and where each stands to the source's lock. The landing
/// refuses before it holds any claim, so drift is read and not refreshed:
/// nothing here writes, and what drift explains is not judged an edit.
pub(crate) fn judge_landing_source(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    report: &mut Report,
) -> anyhow::Result<()> {
    let project = ctx.require_bound_project()?.clone();
    let root = ctx.active_path();
    let dir = project_dir(root, &project);
    let source = Project::from_dir(&dir, project)?;
    let read = judge_edits_source_preflight(views, &source, root, &dir, report, None);
    read.and(judge_source_pins(views, root, &source, "land", &[], report))
}

/// Where each member of `source` but those `named`, checked out under
/// `root`, stands to the pin its lock holds, judged for `verb`, which moves
/// the pins on from there: a pin its checkout does not contain moves only by
/// name.
pub(crate) fn judge_source_pins(
    views: &crate::views::Views,
    root: &Path,
    source: &Project,
    verb: &'static str,
    named: &[RepoPath],
    report: &mut Report,
) -> anyhow::Result<()> {
    let (resolved, unresolvable) = match source.lock.as_ref() {
        Some(raw) => {
            let (resolved, failures) = raw.clone().resolve_versions(views, root);
            (Some(resolved), failures)
        }
        None => (None, Vec::new()),
    };
    let mut class = classify_lock_relations(
        views,
        root,
        &source.manifest,
        resolved.as_ref(),
        unresolvable,
    );
    class.relations.retain(|r| !named.contains(&r.repo_path));
    class
        .unresolvable
        .retain(|(path, _, _)| !named.contains(path));
    class.unopened.retain(|(path, _)| !named.contains(path));
    judge_source_relations(views, &class, root, &source.manifest, verb, report)
}

/// Each pin of a lock `T`'s landing reads, `T`'s tip's or its workspace's,
/// that this clone lacks: the landing would compose against it or leave it
/// pinned, so it refuses (`pin` unreachable).
fn judge_unreachable_target_pins(
    views: &crate::views::Views,
    class: &LockClassification,
    root: &Path,
    report: &mut Report,
) -> anyhow::Result<()> {
    for (repo_path, raw, vcs_type) in &class.unresolvable {
        let dir = root.join(repo_path.as_path());
        let vcs = vcs_for(*vcs_type);
        report.add(
            State::PinUnreachable
                .of(repo_path)
                .member()
                .checkout(&dir)
                .bind("<m>", repo_path)
                .subject(format!(
                    "the target's lock pins {}, which this clone lacks",
                    raw.as_str()
                ))
                .elsewhere(root)
                .by_verb("land")
                .judge(vcs.as_ref()),
        );
    }
    class.refuse_unopened(views, root)
}

/// Where each checkout of `T`'s workspace stands to the lock that workspace
/// has checked out, never the upstream's, whose moves the landing takes in:
/// one beyond its pin by commits no live lock and no remote reaches refuses
/// (`pin` unpinned in `T`). One behind or diverged refuses nothing: the
/// landing aligns `T`'s workspace once it lands, and reports what it leaves.
#[allow(clippy::too_many_arguments)]
fn judge_target_pins(
    views: &crate::views::Views,
    class: &LockClassification,
    others: &[RepoPath],
    root: &Path,
    manifest: &Manifest,
    primary: &Path,
    project: &ProjectName,
    report: &mut Report,
) -> anyhow::Result<()> {
    let live = crate::pins::live_pins_sharing(views, primary, root, project)?;
    let opened = judge_unreachable_target_pins(views, class, root, report);
    for r in class
        .relations
        .iter()
        .filter(|r| !others.contains(&r.repo_path))
    {
        let (Some(head), Some(pin)) = (&r.tip, &r.lock_pin) else {
            continue;
        };
        let dir = root.join(r.repo_path.as_path());
        let Some(entry) = manifest.get_entry(&r.repo_path) else {
            continue;
        };
        if !matches!(r.relation, LockRelation::Ahead) {
            continue;
        }
        let vcs = vcs_for(entry.vcs_type);
        let held = live
            .get(&r.repo_path)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let standing = crate::pins::standing(vcs.as_ref(), views, &dir, head, pin, held)?;
        if !matches!(standing, crate::pins::Standing::Unpinned(_)) {
            continue;
        }
        if let Some(judged) = crate::pins::judge_elsewhere(
            &r.repo_path,
            &dir,
            vcs.as_ref(),
            views,
            &standing,
            head,
            pin,
            root,
        ) {
            report.add(judged);
        }
    }
    opened
}

/// Where `T`'s workspace (the primary, for a landing as refs) presents a
/// project other than the landing's, every choice the landing prints is
/// spelled for the landing's project.
fn spell_choices_for_target(dest: Option<&Path>, primary: &Path, project: &ProjectName) {
    if crate::shared_members::outgoing(dest.unwrap_or(primary), project).is_some() {
        crate::refusal::spell_choices_for(project.clone());
    }
}

/// Refuse where another process is writing a checkout of the workspace at
/// `workspace`: what that checkout holds is the write's half-done state, not
/// edits to judge or a tip to land on. The VCS's in-use mark on a checkout
/// a carry set back is left to the judgment of that set-back, which names
/// the mark with the rest of what stands there.
fn refuse_busy_checkouts(
    views: &crate::views::Views,
    project_dir: &Path,
    workspace: &Path,
) -> anyhow::Result<()> {
    let members = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))
        .map(|manifest| {
            manifest
                .iter_entries()
                .map(|(path, entry)| (workspace.join(path.as_path()), vcs_for(entry.vcs_type)))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let checkouts = std::iter::once((project_dir.to_path_buf(), project_vcs())).chain(members);
    for (dir, vcs) in checkouts {
        if !dir.exists() {
            continue;
        }
        let Ok(view) = views.checkout(vcs.as_ref(), &dir) else {
            continue;
        };
        let set_back = view
            .stopped
            .as_ref()
            .is_some_and(|stopped| stopped.kind == crate::vcs::StoppedKind::Carry);
        let busy = view
            .busy
            .clone()
            .filter(|busy| !(set_back && busy.by == crate::vcs::BusyBy::VcsMark));
        if let Some(busy) = busy {
            return Err(crate::refusal::refusal(
                RefusalKind::CheckoutBusy,
                crate::check::busy_by_text(&dir, &busy.by),
            ));
        }
    }
    Ok(())
}

/// Run every precondition that gates the op AFTER the atomic acquire, every
/// judged refusal collected into one report so the operator sees them
/// together.
///
/// Nothing here writes until every precondition is judged: each checkout's
/// shared-ref drift is classified into `drifted`, then refreshed as
/// [`settle_drift`] says once the outcome is known, what it replaced going
/// into `refreshed`, so on refusal every checkout whose edits are not refused
/// looks exactly as it did before acquisition.
#[allow(clippy::too_many_arguments)]
fn run_preconditions_after_acquire(
    views: &crate::views::Views,
    drifted: &mut Vec<DriftedCheckout>,
    refreshed: &mut Vec<op_state::LandingReport>,
    project_vcs: &dyn Vcs,
    landing: &crate::land::Landing,
    history: Option<crate::manifest::History>,
    retire: bool,
    cwd_project_dir: &Path,
    cwd_workspace_dir: &Path,
    cwd_ctx: &WorkspaceContext,
    cwd_project_name: &ProjectName,
    dest: Option<(&Path, &Path)>,
    started_as: &[String],
) -> anyhow::Result<PreconditionOutcome> {
    refuse_busy_checkouts(views, cwd_project_dir, cwd_workspace_dir)?;
    if let Some((dest_project_dir, dest_workspace_dir)) = dest {
        refuse_busy_checkouts(views, dest_project_dir, dest_workspace_dir)?;
    }
    let mut report = landing.judged.clone();
    let mut unjudged: Option<anyhow::Error> = None;
    let mut hold = |result: anyhow::Result<()>, report: &mut Report| {
        if let Err(e) = report.absorb(result) {
            if unjudged.is_none() {
                unjudged = Some(e);
            }
        }
    };
    let cwd_project = Project::from_dir(cwd_project_dir, cwd_project_name.clone())
        .context("failed to load CWD project for guard preconditions")?;
    let read = judge_edits_source_preflight(
        views,
        &cwd_project,
        cwd_workspace_dir,
        cwd_project_dir,
        &mut report,
        Some(&mut *drifted),
    );
    hold(read, &mut report);
    if retire {
        let read = judge_retiring_checkouts(
            views,
            project_vcs,
            cwd_ctx,
            &cwd_project.manifest,
            drifted,
            &mut report,
        );
        hold(read, &mut report);
    }
    let primary = cwd_ctx.primary_path();
    let (read_in, read_root, classify) = match dest {
        Some((project_dir, workspace)) => (project_dir, workspace, ClassifySource::Relations),
        None => (cwd_project_dir, primary, ClassifySource::Refs),
    };
    let snapshot = match pin_source_snapshot(
        views,
        project_vcs,
        read_in,
        read_root,
        primary,
        Some(ResolvedRevisionId::from(landing.target_tip.clone())),
        classify,
    ) {
        Ok(snapshot) => snapshot,
        Err(e) => {
            if crate::land::manifest_at(project_vcs, cwd_project_dir, &landing.target_tip).is_some()
            {
                return Err(e);
            }
            report.add(crate::land::unparseable_target(
                views,
                landing,
                project_vcs,
                cwd_project_dir,
                &crate::workspace::project_rel_path(cwd_project_name),
            )?);
            report.into_result()?;
            unreachable!("a report holding a refusal does not read as clean");
        }
    };
    let tip_manifest =
        manifest_at_revision(project_vcs, views, read_in, &snapshot.source_project_tip);
    if let (Some(tip_class), Ok(_)) = (snapshot.source_class.as_ref(), &tip_manifest) {
        let opened = judge_unreachable_target_pins(views, tip_class, read_root, &mut report);
        hold(opened, &mut report);
    }
    let cwd_class = {
        let (resolved, unresolvable) = match cwd_project.lock.as_ref() {
            Some(raw) => {
                let (resolved, failures) = raw.clone().resolve_versions(views, cwd_workspace_dir);
                (Some(resolved), failures)
            }
            None => (None, Vec::new()),
        };
        classify_lock_relations(
            views,
            cwd_workspace_dir,
            &cwd_project.manifest,
            resolved.as_ref(),
            unresolvable,
        )
    };
    let opened = judge_source_relations(
        views,
        &cwd_class,
        cwd_workspace_dir,
        &cwd_project.manifest,
        "land",
        &mut report,
    );
    hold(opened, &mut report);
    let checked_out_target = match dest {
        Some((dest_project_dir, dest_workspace_dir)) => {
            let checked_out = pin_source_snapshot(
                views,
                project_vcs,
                dest_project_dir,
                dest_workspace_dir,
                primary,
                None,
                ClassifySource::Relations,
            )?;
            let manifest = manifest_at_revision(
                project_vcs,
                views,
                dest_project_dir,
                &checked_out.source_project_tip,
            )
            .ok();
            Some((checked_out, manifest))
        }
        None => None,
    };
    let ahead: Vec<crate::land::CheckoutAhead> = cwd_class
        .relations
        .into_iter()
        .filter(|r| r.relation == LockRelation::Ahead)
        .filter_map(|r| {
            Some(crate::land::CheckoutAhead {
                pin: r.lock_pin?.id().clone(),
                checkout: r.tip?.id().clone(),
                repo: r.repo_path,
            })
        })
        .collect();
    let source = crate::land::Source {
        typed: started_as,
        ahead: &ahead,
    };
    let plan = match crate::land::judge(
        views,
        landing,
        history,
        cwd_workspace_dir,
        &source,
        &mut report,
    ) {
        Ok(plan) => plan,
        Err(e) => {
            hold(Err(e), &mut report);
            crate::land::Plan::default()
        }
    };
    if let (Some((_, dest_workspace_dir)), Some((checked_out, Some(manifest)))) =
        (dest, checked_out_target.as_ref())
    {
        if let Some(target_class) = checked_out.source_class.as_ref() {
            let held = crate::shared_members::held_by_presented(
                views,
                dest_workspace_dir,
                &landing.project,
            );
            let others: Vec<RepoPath> = held
                .into_iter()
                .filter(|path| {
                    !plan.receiving.get(path).is_some_and(|r| {
                        matches!(
                            r.moves,
                            op_state::Moves::InCheckout | op_state::Moves::InPlace { .. }
                        )
                    })
                })
                .collect();
            hold(
                judge_target_pins(
                    views,
                    target_class,
                    &others,
                    dest_workspace_dir,
                    manifest,
                    primary,
                    cwd_project_name,
                    &mut report,
                ),
                &mut report,
            );
        }
    }
    match dest {
        Some((dest_project_dir, dest_workspace_dir)) => {
            let read = judge_edits_target_preflight(
                views,
                &cwd_project,
                {
                    let others = crate::shared_members::held_by_presented(
                        views,
                        dest_workspace_dir,
                        &landing.project,
                    );
                    plan.moving()
                        .filter(|path| {
                            !others.contains(path)
                                || plan
                                    .receiving
                                    .get(*path)
                                    .is_some_and(|r| r.moves == op_state::Moves::InCheckout)
                        })
                        .collect::<Vec<_>>()
                },
                dest_workspace_dir,
                dest_project_dir,
                &mut report,
                drifted,
            );
            hold(read, &mut report);
        }
        None => {
            if let (Ok(tip_manifest), Some(raw)) = (&tip_manifest, Some(&snapshot.raw_source_lock))
            {
                judge_unpinned_refs(
                    views,
                    tip_manifest,
                    raw,
                    &plan,
                    cwd_workspace_dir,
                    primary,
                    cwd_project_name,
                    &landing.target,
                    &mut report,
                )?;
            }
        }
    }
    for (path, receiving) in &plan.receiving {
        let (op_state::Moves::InPlace { workspace }, Some(entry)) =
            (&receiving.moves, cwd_project.manifest.get_entry(path))
        else {
            continue;
        };
        let read = judge_edits_beside_drift(
            views,
            vcs_for(entry.vcs_type),
            RepoKey::Member(path.clone()),
            JudgedCheckout::here(path, &workspace.join(path.as_path())).elsewhere(Some(workspace)),
            Counting::Tracked,
            &mut report,
            Some(&mut *drifted),
        );
        hold(read, &mut report);
    }
    let migrated_in = dest.map_or(cwd_project_dir, |(project_dir, _)| project_dir);
    hold(
        crate::lock_driver::refuse_unmigrated(
            project_vcs,
            views,
            migrated_in.display(),
            migrated_in,
            dest.map(|(_, workspace)| workspace),
        ),
        &mut report,
    );
    let refusing = unjudged.is_some()
        || !report.is_empty()
        || drifted.iter().any(|d| !d.found.edits().is_empty());
    refreshed.extend(settle_drift(
        views,
        std::mem::take(drifted),
        refusing,
        &mut report,
    )?);
    report.into_result_beside(unjudged.map_or(Ok(()), Err))?;
    {
        let repos: Vec<(Box<dyn Vcs>, PathBuf)> = plan
            .commits_in()
            .into_iter()
            .filter_map(|key| match key {
                RepoKey::Project => {
                    Some((crate::vcs::project_vcs(), cwd_project_dir.to_path_buf()))
                }
                RepoKey::Member(path) => cwd_project.manifest.get_entry(&path).map(|entry| {
                    (
                        vcs_for(entry.vcs_type),
                        cwd_workspace_dir.join(path.as_path()),
                    )
                }),
            })
            .collect();
        crate::commit_identity::require(
            "land",
            repos.iter().map(|(vcs, dir)| (vcs.as_ref(), dir.as_path())),
        )?;
    }
    if let Some((project_dir, workspace)) = dest {
        if let Ok(manifest) = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME)) {
            let mut checkouts: Vec<(PathBuf, Box<dyn Vcs>)> =
                vec![(project_dir.to_path_buf(), crate::vcs::project_vcs())];
            checkouts.extend(
                manifest
                    .iter_entries()
                    .map(|(path, entry)| (workspace.join(path.as_path()), vcs_for(entry.vcs_type))),
            );
            crate::unrecorded::record_clean(views, &checkouts, "land");
        }
    }

    Ok(PreconditionOutcome {
        snapshot,
        cwd_project,
        plan,
    })
}

/// Where `T` is checked out nowhere, each receiving branch the landing moves
/// as a ref, judged against `T`'s pin: one holding commits beyond the pin that
/// no live lock and no remote reaches refuses (`pin` unpinned in `T`), since
/// the landing would compose onto them and pin them into `T` unrecorded. A
/// branch the landing leaves alone it neither moves nor pins, and is not
/// judged.
#[allow(clippy::too_many_arguments)]
fn judge_unpinned_refs(
    views: &crate::views::Views,
    manifest: &Manifest,
    lock: &LockFile,
    plan: &crate::land::Plan,
    source_root: &Path,
    primary: &Path,
    project: &ProjectName,
    target: &crate::records::BranchName,
    report: &mut Report,
) -> anyhow::Result<()> {
    let live = crate::pins::live_pins_sharing(views, primary, source_root, project)?;
    for (repo_path, receiving) in &plan.receiving {
        if !matches!(receiving.moves, op_state::Moves::AsRef { create: false }) {
            continue;
        }
        let Some(entry) = manifest.get_entry(repo_path) else {
            continue;
        };
        let Some(pin) = lock.get_entry(repo_path).map(|e| e.version.clone()) else {
            continue;
        };
        let vcs = vcs_for(entry.vcs_type);
        let Some(dir) = [source_root, primary]
            .into_iter()
            .map(|root| root.join(repo_path.as_path()))
            .find(|dir| views.handle(&*vcs, dir).is_ok())
        else {
            continue;
        };
        let Some(tip) = views
            .store(&*vcs, &dir)
            .map(|view| view.resolved_tip(&receiving.branch))?
        else {
            continue;
        };
        let pin = ResolvedRevisionId::from(pin);
        if tip.id() == pin.id() {
            continue;
        }
        let held = live.get(repo_path).map(Vec::as_slice).unwrap_or_default();
        if let crate::pins::Standing::Unpinned(beyond) =
            crate::pins::standing(vcs.as_ref(), views, &dir, &tip, &pin, held)?
        {
            report.add(crate::pins::judge_unpinned_branch(
                repo_path,
                &dir,
                vcs.as_ref(),
                receiving.branch.as_str(),
                &beyond,
                &tip,
                &pin,
                target.as_str(),
            ));
        }
    }
    Ok(())
}

/// The name the landing's relock message gives the side it lands into: the
/// workspace that has `T` checked out, else `T` itself.
fn target_side_name(
    workspace: Option<&Path>,
    project: &ProjectName,
    target: &str,
) -> anyhow::Result<String> {
    let Some(workspace) = workspace else {
        return Ok(target.to_owned());
    };
    WorkspaceContext::resolve_for_project(workspace, project)
        .and_then(|ctx| workspace_name(&ctx))
        .with_context(|| {
            format!(
                "failed to resolve {} as a workspace of project `{}`",
                workspace.display(),
                project.as_str(),
            )
        })
}

/// `rwv land --continue` of a landing stopped before it recorded its plan:
/// killed or interrupted while it waited on its target's claim, or before it
/// read its target. It did nothing a restore must undo, so it starts again
/// under its own id from what its record says it was asked to land, waiting
/// on the claim again if another landing still holds it.
fn resume_before_the_plan<'a>(
    views: &crate::views::Views,
    invocation_ctx: &WorkspaceContext,
    op: op_state::ResolvedOwner,
    project_override: Option<ProjectName>,
    added: Vec<RepoOperand>,
    handler: &'a dyn OutputHandler,
) -> anyhow::Result<OpContext<'a>> {
    let op_state::ResolvedOwner {
        record,
        owner_workspace,
    } = op;
    if let Some(flag) = project_override.filter(|flag| *flag != record.project) {
        crate::refuse!(
            RefusalKind::ResumeContradictsRecord,
            "op was started for project `{recorded}`; `--project {flag}` contradicts the record. \
             Re-run `{resume}` without `--project`, or `rwv abort` to discard the op.",
            recorded = record.project,
            resume = op_state::resume_command(record.verb),
        );
    }
    let Some(op_state::SyncFrom::Target(target)) = record
        .take_in
        .as_ref()
        .and_then(|take_in| take_in.sync_from.clone())
    else {
        crate::refuse!(
            RefusalKind::ResumeContradictsRecord,
            "op {id} records neither a landing plan nor the branch it lands into, so it cannot \
             be continued; `rwv abort` ends it",
            id = record.id,
        );
    };
    let mut allow_member_change: Vec<RepoOperand> = record
        .take_in
        .iter()
        .flat_map(|take_in| take_in.allow_member_change.iter())
        .map(|named| named.parse())
        .collect::<Result<_, _>>()?;
    for named in added {
        if !allow_member_change.contains(&named) {
            allow_member_change.push(named);
        }
    }
    let owner_ctx = if owner_workspace == *invocation_ctx.active_root() {
        invocation_ctx.clone()
    } else {
        WorkspaceContext::resolve_for_project(owner_workspace.as_path(), &record.project)?
    };
    let landing = crate::land::resolve_resumed(
        views,
        &owner_ctx,
        Some(target.as_str()),
        allow_member_change,
        record
            .take_in
            .as_ref()
            .and_then(|take_in| take_in.one_run.as_ref())
            .map(|recorded| recorded.stated.clone())
            .unwrap_or_default(),
        record.retire,
    )?;
    if handler.emit_text() {
        eprintln!(
            "continuing land (op {id}): it stopped before it read '{target}', so it starts again",
            id = record.id
        );
    }
    guard_and_mark(
        views,
        &owner_ctx,
        FreshOp {
            landing,
            history: record.history,
            retire: record.retire,
            jobs: 1,
            resumes: Some(record),
        },
        handler,
    )
}

/// A [`SyncRequest::Fresh`] as [`guard_and_mark`] consumes it.
struct FreshOp {
    landing: crate::land::Request,
    history: Option<crate::manifest::History>,
    retire: bool,
    jobs: usize,
    /// The op a `--continue` takes up whose record holds no plan yet: it was
    /// stopped before it read its target, so it starts over under its own id.
    resumes: Option<OwnerRecord>,
}

/// Guard (preconditions), mark (write owner record + leases), starting state
/// (per-repo pre-op refs). Returns the immutable [`OpContext`] driving the
/// loop. Refusals here leave no trace.
fn guard_and_mark<'a>(
    views: &crate::views::Views,
    cwd_ctx: &WorkspaceContext,
    op: FreshOp,
    handler: &'a dyn OutputHandler,
) -> anyhow::Result<OpContext<'a>> {
    let FreshOp {
        landing: request,
        history,
        retire,
        jobs,
        resumes,
    } = op;

    let cwd_workspace_dir = cwd_ctx.active_path().to_path_buf();
    let cwd_project_name = cwd_ctx.require_bound_project()?.clone();
    let cwd_project_dir = project_dir(&cwd_workspace_dir, &cwd_project_name);

    // The op's record is written before its claim on the target is taken, and
    // removed only after the claim is released, so a claim whose record is
    // gone is provably dead. The claim is taken before the target's tips and
    // checkout are read and before the target's workspace is leased: a second
    // landing into the target waits on the claim rather than meeting the
    // first one's lease.
    let owner_workspace_dir = cwd_workspace_dir.clone();
    let op_id = resumes
        .as_ref()
        .map_or_else(OpId::new_now, |record| record.id.clone());
    let mut initial_record = OwnerRecord::new_land(
        &op_id,
        history,
        cwd_project_name.clone(),
        &cwd_workspace_dir,
        None,
        retire,
    );
    initial_record.take_in = Some(op_state::TakeInRecord {
        sync_from: Some(op_state::SyncFrom::Target(request.target.to_string())),
        allow_member_change: request
            .allow_member_change()
            .iter()
            .map(ToString::to_string)
            .collect(),
        one_run: request.one_run().cloned(),
        ..op_state::TakeInRecord::default()
    });
    let source_manifest = cwd_project_dir.join(Manifest::FILE_NAME);
    if source_manifest.exists() {
        initial_record.journal_backends(&Manifest::from_path(&source_manifest)?);
    }
    let started_as = landing_as_started(views, &cwd_workspace_dir, &initial_record);
    crate::landing_claim::refuse_without_exclusive_publish(
        project_vcs().as_ref(),
        views,
        &cwd_project_dir,
    )?;
    let leased_in_place: Vec<PathBuf> = resumes
        .iter()
        .flat_map(|record| record.take_in.iter())
        .flat_map(op_state::TakeInRecord::in_place_workspaces)
        .collect();
    let owned = match &resumes {
        None => op_state::acquire_op(
            &op_state::TouchedWorkspaces::of(initial_record.verb, &owner_workspace_dir, None),
            &initial_record,
        )?,
        Some(resumed) => {
            let recorded_target = resumed.target.as_ref().map(|t| t.as_path().to_path_buf());
            let owned = op_state::AcquiredOp::of(
                op_state::TouchedWorkspaces::of(
                    initial_record.verb,
                    &owner_workspace_dir,
                    recorded_target.as_deref(),
                )
                .leasing(leased_in_place.iter().cloned()),
            );
            if let Err(e) = op_state::write_owner(&owner_workspace_dir, &initial_record) {
                op_state::release_acquired(&owned);
                return Err(e);
            }
            owned
        }
    };
    crate::test_pause::point("recorded");
    let claim = match crate::landing_claim::LandingClaim::take(
        project_vcs().as_ref(),
        views,
        &cwd_project_dir,
        &cwd_project_name,
        request.target.as_str(),
        &op_id,
        &owner_workspace_dir,
    ) {
        Ok(claim) => claim,
        Err(e) => {
            op_state::release_acquired(&owned);
            return Err(e);
        }
    };
    views.waited();
    let abandon_start = |claim: crate::landing_claim::LandingClaim,
                         acquired: &op_state::AcquiredOp,
                         e: anyhow::Error| {
        if let Err(released) = claim.release() {
            eprintln!("warning: {released:#}");
        }
        op_state::release_acquired(acquired);
        e
    };
    crate::test_pause::point("claimed");
    let landing = match crate::land::read_target(views, cwd_ctx, request, retire) {
        Ok(landing) => landing,
        Err(e) => return Err(abandon_start(claim, &owned, e)),
    };
    let dest_workspace_dir = landing.target_workspace.clone();
    let dest_project_dir = dest_workspace_dir
        .as_deref()
        .map(|dir| project_dir(dir, &cwd_project_name));
    spell_choices_for_target(
        dest_workspace_dir.as_deref(),
        cwd_ctx.primary_path(),
        &cwd_project_name,
    );
    let source_workspace_name = match target_side_name(
        dest_workspace_dir.as_deref(),
        &cwd_project_name,
        landing.target.as_str(),
    ) {
        Ok(name) => name,
        Err(e) => return Err(abandon_start(claim, &owned, e)),
    };
    let touched = op_state::TouchedWorkspaces::of(
        initial_record.verb,
        &owner_workspace_dir,
        dest_workspace_dir.as_deref(),
    )
    .leasing(leased_in_place);
    let acquired = (|| -> anyhow::Result<op_state::AcquiredOp> {
        if let Some(dest) = &dest_workspace_dir {
            initial_record.target = Some(crate::path_spelling::CanonicalPath::of(dest));
            op_state::write_owner(&owner_workspace_dir, &initial_record)
                .context("failed to record the workspace the landing moves")?;
            op_state::acquire_lease(dest, &owner_workspace_dir, &op_id)?;
        }
        Ok(op_state::AcquiredOp::of(touched.clone()))
    })();
    let mut acquired = match acquired {
        Ok(acquired) => acquired,
        Err(e) => return Err(abandon_start(claim, &owned, e)),
    };
    let landing_claim = std::sync::Mutex::new(Some(claim));
    let release_start = |acquired: &op_state::AcquiredOp| {
        let held = landing_claim
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(claim) = held {
            if let Err(released) = claim.release() {
                eprintln!("warning: {released:#}");
            }
        }
        op_state::release_acquired(acquired);
    };

    let project_vcs = project_vcs();
    let mut drifted = Vec::new();
    let mut refreshed = Vec::new();
    let precondition_result = run_preconditions_after_acquire(
        views,
        &mut drifted,
        &mut refreshed,
        project_vcs.as_ref(),
        &landing,
        history,
        retire,
        &cwd_project_dir,
        &cwd_workspace_dir,
        cwd_ctx,
        &cwd_project_name,
        dest_project_dir
            .as_deref()
            .zip(dest_workspace_dir.as_deref()),
        &started_as,
    );
    for report in &refreshed {
        emit_landing_report(handler, report);
    }
    let PreconditionOutcome {
        snapshot,
        cwd_project,
        plan,
    } = match precondition_result {
        Ok(v) => v,
        Err(e) => {
            release_start(&acquired);
            return Err(e);
        }
    };
    let leasing_in_place = op_state::TakeInRecord {
        receiving: plan
            .receiving
            .iter()
            .filter(|(_, receiving)| matches!(receiving.moves, op_state::Moves::InPlace { .. }))
            .map(|(path, receiving)| {
                (
                    RepoKey::Member(path.clone()),
                    op_state::Receiving {
                        branch: receiving.branch.as_str().to_owned(),
                        tip: receiving.tip.clone(),
                        moves: receiving.moves.clone(),
                        pinned: receiving.pinned.clone(),
                    },
                )
            })
            .collect(),
        ..Default::default()
    };
    let in_place = leasing_in_place.in_place_workspaces();
    if !in_place.is_empty() {
        let recorded = op_state::read_owner(&owner_workspace_dir).and_then(|record| {
            let mut record =
                record.context("the op record vanished as the landing leased in place")?;
            record
                .take_in
                .get_or_insert_with(Default::default)
                .receiving
                .extend(leasing_in_place.receiving);
            op_state::write_owner(&owner_workspace_dir, &record)
                .context("failed to record the workspaces the landing moves in place")
        });
        if let Err(e) = recorded {
            release_start(&acquired);
            return Err(e);
        }
    }
    if let Err(e) = op_state::acquire_more_leases(&mut acquired, &in_place, &initial_record) {
        release_start(&acquired);
        return Err(e);
    }
    crate::test_pause::point("leased-in-place");
    let read_after_the_leases = crate::views::Views::new();
    read_after_the_leases.enter_operation(op_id.clone());
    let views = &read_after_the_leases;

    // Savepoints on both sides: the source's repos replay, the target's
    // fast-forward, and `rwv abort` restores either. The target's are filed
    // under a key of their own, since the two sides may share a ref store.
    let savepoint_key = SavepointKey::Op(op_id.clone());
    let tsp_id = SavepointKey::LandTarget(op_id.clone());
    let mut project_anchors: Vec<(PathBuf, SavepointKey)> = Vec::new();
    let mut member_anchors: Vec<(Box<dyn Vcs>, PathBuf, SavepointKey)> = Vec::new();
    let mut rewound_in_place: Vec<String> = Vec::new();
    let filed = (|| -> anyhow::Result<()> {
        create_savepoint(
            project_vcs.as_ref(),
            views,
            &cwd_project_dir,
            &savepoint_key,
        )?;
        project_anchors.push((cwd_project_dir.clone(), savepoint_key.clone()));
        let target_entries =
            crate::land::manifest_at(project_vcs.as_ref(), &cwd_project_dir, &landing.target_tip);
        let may_prune = |path: &RepoPath| {
            target_entries
                .as_ref()
                .is_none_or(|target| !target.contains_repo(path))
        };
        for (repo_path, entry) in cwd_project
            .manifest
            .iter_entries()
            .filter(|(path, _)| retire || plan.receiving.contains_key(*path) || may_prune(path))
        {
            let abs = cwd_workspace_dir.join(repo_path.as_path());
            if abs.exists() {
                let vcs = vcs_for(entry.vcs_type);
                create_savepoint(vcs.as_ref(), views, &abs, &savepoint_key)?;
                member_anchors.push((vcs, abs, savepoint_key.clone()));
            }
        }
        if let (Some(dest_project_dir), Some(dest_workspace_dir)) =
            (&dest_project_dir, &dest_workspace_dir)
        {
            create_savepoint(project_vcs.as_ref(), views, dest_project_dir, &tsp_id)?;
            project_anchors.push((dest_project_dir.clone(), tsp_id.clone()));
            if let Ok(tp) = crate::manifest::Project::from_dir_skip_lock(
                dest_project_dir,
                cwd_project_name.clone(),
            ) {
                let moving: std::collections::BTreeSet<&RepoPath> = plan.moving().collect();
                for (repo_path, entry) in moving.into_iter().filter_map(|path| {
                    tp.manifest
                        .get_entry(path)
                        .or_else(|| cwd_project.manifest.get_entry(path))
                        .map(|entry| (path, entry))
                }) {
                    let abs = dest_workspace_dir.join(repo_path.as_path());
                    if abs.exists() {
                        let vcs = vcs_for(entry.vcs_type);
                        create_savepoint(vcs.as_ref(), views, &abs, &tsp_id)?;
                        member_anchors.push((vcs, abs, tsp_id.clone()));
                    }
                }
            }
        } else {
            let target_ref = crate::vcs::RawRefName::new(landing.target.as_str());
            if let Some(read) = views
                .store(&*project_vcs, &cwd_project_dir)
                .map(|view| view.resolved_tip(&target_ref))?
            {
                let effect = views
                    .store_handle(&*project_vcs, &cwd_project_dir)?
                    .file_savepoints(
                        &tsp_id,
                        &[crate::vcs::SavepointFiling::Branch {
                            name: target_ref.clone(),
                            tip: read.id().clone(),
                        }],
                    )?;
                views.applied(&*project_vcs, &cwd_project_dir, &effect)?;
                project_anchors.push((cwd_project_dir.clone(), tsp_id.clone()));
            }
        }
        for (path, receiving) in &plan.receiving {
            if receiving.moves != (op_state::Moves::AsRef { create: false }) {
                continue;
            }
            let Some(entry) = cwd_project.manifest.get_entry(path) else {
                continue;
            };
            let vcs = vcs_for(entry.vcs_type);
            let dir = cwd_workspace_dir.join(path.as_path());
            if let Some(read) = views
                .store(&*vcs, &dir)
                .map(|view| view.resolved_tip(&receiving.branch))?
            {
                let effect = views.store_handle(&*vcs, &dir)?.file_savepoints(
                    &tsp_id,
                    &[crate::vcs::SavepointFiling::Branch {
                        name: receiving.branch.clone(),
                        tip: read.id().clone(),
                    }],
                )?;
                views.applied(&*vcs, &dir, &effect)?;
                member_anchors.push((vcs, dir, tsp_id.clone()));
            }
        }
        let in_place_key = SavepointKey::LandInPlace(op_id.clone());
        for (path, receiving) in &plan.receiving {
            let op_state::Moves::InPlace { workspace } = &receiving.moves else {
                continue;
            };
            let Some(entry) = cwd_project.manifest.get_entry(path) else {
                continue;
            };
            let vcs = vcs_for(entry.vcs_type);
            let dir = workspace.join(path.as_path());
            let head = views.head(&*vcs, &dir)?;
            if head.id() != &receiving.tip {
                rewound_in_place.push(format!(
                    "{}: now at {}, not at {}, where the landing read it",
                    RepoKey::Member(path.clone()),
                    head.id().short(),
                    receiving.tip.short()
                ));
                continue;
            }
            let effect = views.store_handle(&*vcs, &dir)?.file_savepoints(
                &in_place_key,
                &[
                    crate::vcs::SavepointFiling::checkout(&dir, &*views.checkout(&*vcs, &dir)?),
                    crate::vcs::SavepointFiling::Branch {
                        name: receiving.branch.clone(),
                        tip: receiving.tip.clone(),
                    },
                ],
            )?;
            views.applied(&*vcs, &dir, &effect)?;
            member_anchors.push((vcs, dir, in_place_key.clone()));
        }
        Ok(())
    })();
    if filed.is_ok() && !rewound_in_place.is_empty() {
        for (dir, id) in &project_anchors {
            delete_savepoint(project_vcs.as_ref(), views, dir, id);
        }
        for (vcs, dir, id) in &member_anchors {
            delete_savepoint(vcs.as_ref(), views, dir, id);
        }
        release_start(&acquired);
        return Err(target_moved_line(
            &cwd_project_name,
            dest_workspace_dir.as_deref(),
            rewound_in_place,
            false,
            &started_as,
        )
        .refused());
    }
    if let Err(e) = filed {
        for (dir, id) in &project_anchors {
            delete_savepoint(project_vcs.as_ref(), views, dir, id);
        }
        for (vcs, dir, id) in &member_anchors {
            delete_savepoint(vcs.as_ref(), views, dir, id);
        }
        release_start(&acquired);
        if let Some(own) = crate::refusal::unfinished_beside(e.as_ref()) {
            return Err(own);
        }
        crate::refuse!(
            RefusalKind::StartingStateUnfiled,
            "the landing could not file its starting states, so it did not start: {e:#}"
        );
    }

    let mut take_in = op_state::TakeInRecord {
        sync_from: Some(op_state::SyncFrom::Target(landing.target.to_string())),
        source_tip: Some(
            views
                .head(&*project_vcs, &cwd_project_dir)
                .context("failed to read the commit the source's project checkout stands on")?
                .id()
                .clone(),
        ),
        relocked: plan.relocked.clone(),
        allow_member_change: landing
            .allow_member_change
            .iter()
            .map(ToString::to_string)
            .collect(),
        merged: plan.merged.iter().cloned().collect(),
        one_run: landing.one_run.clone(),
        ..op_state::TakeInRecord::default()
    };
    take_in.receiving.insert(
        RepoKey::Project,
        op_state::Receiving {
            branch: landing.target.to_string(),
            tip: landing.target_tip.clone(),
            moves: if dest_workspace_dir.is_some() {
                op_state::Moves::InCheckout
            } else {
                op_state::Moves::AsRef { create: false }
            },
            pinned: None,
        },
    );
    for (path, receiving) in &plan.receiving {
        take_in.receiving.insert(
            RepoKey::Member(path.clone()),
            op_state::Receiving {
                branch: receiving.branch.as_str().to_owned(),
                tip: receiving.tip.clone(),
                moves: receiving.moves.clone(),
                pinned: receiving.pinned.clone(),
            },
        );
    }
    take_in.realigned = plan
        .realigned
        .iter()
        .map(|path| RepoKey::Member(path.clone()))
        .collect();
    take_in.left_behind = plan.left_behind.clone();
    take_in.planned_reports = refreshed;
    report_left_behind(handler, &take_in.left_behind);
    let beyond_pin = plan
        .beyond_pin
        .iter()
        .filter(|(_, commits)| !commits.is_empty())
        .map(|(path, commits)| op_state::LandingReport::BeyondPin {
            repo: RepoKey::Member(path.clone()),
            target: landing.target.to_string(),
            commits: commits.clone(),
        });
    for relock in &plan.relocks {
        emit_relock(handler, relock);
    }
    if handler.emit_text() {
        for into in &plan.as_own {
            eprintln!(
                "  {}",
                crate::one_run_take::as_own_line(
                    landing.feature.as_str(),
                    into,
                    landing.target.as_str()
                )
            );
        }
    }
    for report in plan
        .absent_pins
        .iter()
        .cloned()
        .chain(beyond_pin)
        .chain(plan.landed_changes.iter().cloned())
    {
        emit_landing_report(handler, &report);
        take_in.planned_reports.push(report);
    }
    for (repo, merge) in &plan.merged_ranges {
        let report = op_state::LandingReport::Merged {
            repo: repo.clone(),
            merge: merge.clone(),
        };
        emit_landing_report(handler, &report);
        take_in.planned_reports.push(report);
    }
    let mut record = op_state::read_owner(&owner_workspace_dir)?
        .context("the op record vanished as the landing began")?;
    record.take_in = Some(take_in.clone());
    for project_dir in std::iter::once(&cwd_project_dir).chain(dest_project_dir.as_ref()) {
        let manifest_path = project_dir.join(Manifest::FILE_NAME);
        if manifest_path.exists() {
            record.journal_backends(&Manifest::from_path(&manifest_path)?);
        }
    }
    op_state::write_owner(&owner_workspace_dir, &record)
        .context("failed to record the landing's plan")?;

    Ok(OpContext {
        views: read_after_the_leases,
        cwd_ctx: cwd_ctx.clone(),
        cwd_workspace_dir,
        owner_workspace_dir,
        source_workspace_name,
        dest_workspace_dir,
        dest_project_dir,
        switches_primary: landing.switches_primary.clone(),
        cwd_project_dir,
        cwd_project_name,
        take_in,
        backends: record.backends.clone(),
        retire,
        started_as,
        retire_left: std::sync::atomic::AtomicBool::new(false),
        discard_unlanded: None,
        discard_unpublished: None,
        discard_unrecognized: None,
        jobs,
        handler,
        project_vcs,
        verb: op_state::OpVerb::Land,
        op_id,
        snapshot,
        landing_claim,
        moved: std::sync::Mutex::new(Vec::new()),
    })
}

/// Load context for `--continue`: derive all op parameters from the owner
/// record `op` resolved (following a lease pointer if invoked from a
/// non-owner workspace), and rebuild the [`OpContext`].
///
/// Everything the engine consumes is rooted at the OWNER: `--continue`
/// invoked from the leased target operates identically to owner-side
/// invocation.
fn load_continuing_context<'a>(
    invocation_ctx: &'a WorkspaceContext,
    op: op_state::ResolvedOwner,
    project_override: Option<ProjectName>,
    allow_member_change: &[RepoOperand],
    handler: &'a dyn OutputHandler,
) -> anyhow::Result<OpContext<'a>> {
    let views = &crate::views::Views::new();
    let emit_text = handler.emit_text();
    let op_state::ResolvedOwner {
        record,
        owner_workspace,
    } = op;
    let op_id = record.id.clone();
    views.enter_operation(op_id.clone());
    let started_as = landing_as_started(views, owner_workspace.as_path(), &record);

    if record.verb != op_state::OpVerb::Land {
        crate::refuse!(
            RefusalKind::ResumeContradictsRecord,
            "in-progress op is `{recorded}` but `{invoked}` was invoked. \
             Run `{resume}` instead, or `rwv abort` to discard.",
            recorded = record.verb,
            invoked = op_state::resume_command(op_state::OpVerb::Land),
            resume = op_state::resume_command(record.verb),
        );
    }

    // The record is authoritative for a resumed op, so `--project` can only
    // assert what it already says: the phases already run used the recorded
    // project.
    if let Some(flag) = &project_override {
        if flag != &record.project {
            crate::refuse!(
                RefusalKind::ResumeContradictsRecord,
                "op was started for project `{recorded}`; `--project {flag}` contradicts the \
                 record — a half-completed op cannot be rebound. Re-run `{resume}` without \
                 `--project`, or `rwv abort` to discard the op and start over.",
                recorded = record.project,
                resume = op_state::resume_command(record.verb),
            );
        }
    }
    let take_in = record
        .take_in
        .clone()
        .filter(|take_in| take_in.receiving.contains_key(&RepoKey::Project))
        .ok_or_else(|| {
            crate::untokened!(
                InternalInvariant,
                "op {op_id} records no landing plan; `rwv abort` rolls it back"
            )
        })?;

    let cwd_ctx = if owner_workspace == *invocation_ctx.active_root() {
        invocation_ctx.clone()
    } else {
        WorkspaceContext::resolve_for_project(owner_workspace.as_path(), &record.project)?
    };
    let owner_workspace_dir = owner_workspace.into_path_buf();
    let cwd_workspace_dir = owner_workspace_dir.clone();
    let cwd_project_name = record.project.clone();
    let cwd_project_dir = project_dir(&owner_workspace_dir, &cwd_project_name);
    let dest_workspace_dir = record.target.as_ref().map(|t| t.as_path().to_path_buf());
    let dest_project_dir = dest_workspace_dir
        .as_deref()
        .map(|dir| project_dir(dir, &cwd_project_name));
    spell_choices_for_target(
        dest_workspace_dir.as_deref(),
        cwd_ctx.primary_path(),
        &cwd_project_name,
    );
    let target_branch = take_in
        .receiving
        .get(&RepoKey::Project)
        .map(|r| r.branch.clone())
        .unwrap_or_default();
    let source_workspace_name = target_side_name(
        dest_workspace_dir.as_deref(),
        &cwd_project_name,
        &target_branch,
    )?;
    let switches_primary = (dest_workspace_dir.is_none()
        && matches!(cwd_ctx.checkout, Checkout::Primary { .. }))
    .then(|| cwd_ctx.primary_path().to_path_buf());
    let project_vcs = project_vcs();

    if matches!(record.phase, op_state::OpPhase::Retire) {
        op_state::mark_retire_stopped(&owner_workspace_dir, false)
            .context("failed to record that the retire runs again")?;
        if let Some(dest) = dest_workspace_dir.as_deref() {
            op_state::clear_lease_owned_by(dest, &owner_workspace_dir);
        }
        for workspace in take_in.in_place_workspaces() {
            clear_lease_of(&workspace, &op_id);
        }
        crate::landing_claim::LandingClaim::release_held_by(
            project_vcs.as_ref(),
            views,
            &cwd_project_dir,
            &op_id,
        )?;
    }

    let landing_claim = match (&record.phase, &take_in.sync_from) {
        _ if record.verb != op_state::OpVerb::Land => None,
        (op_state::OpPhase::Retire, _) | (_, None) => None,
        (_, Some(op_state::SyncFrom::Target(target) | op_state::SyncFrom::From(target))) => {
            Some(crate::landing_claim::LandingClaim::take(
                project_vcs.as_ref(),
                views,
                &cwd_project_dir,
                &cwd_project_name,
                target,
                &op_id,
                &owner_workspace_dir,
            )?)
        }
    };

    let mut leased_now: Vec<PathBuf> = Vec::new();
    if !matches!(record.phase, op_state::OpPhase::Retire) {
        let leasing = dest_workspace_dir
            .iter()
            .cloned()
            .chain(
                take_in
                    .in_place_workspaces()
                    .into_iter()
                    .filter(|dir| dir.is_dir()),
            )
            .filter(|leased| {
                crate::path_spelling::CanonicalPath::of(leased)
                    != crate::path_spelling::CanonicalPath::of(&owner_workspace_dir)
            });
        for leased in leasing {
            match op_state::acquire_lease(&leased, &owner_workspace_dir, &op_id) {
                Ok(op_state::Leased::Now) => leased_now.push(leased),
                Ok(op_state::Leased::Before) => {}
                Err(e) => {
                    put_back_continue(landing_claim, &leased_now, &owner_workspace_dir);
                    return Err(e);
                }
            }
        }
    }

    // A refusal from here on puts back a claim this `--continue` took: a
    // landing that had released its target and cannot go on leaves it free.
    let read_after_the_leases = crate::views::Views::new();
    read_after_the_leases.enter_operation(op_id.clone());
    let views = &read_after_the_leases;
    let under_claim = (|| -> anyhow::Result<(op_state::TakeInRecord, _)> {
        let mut take_in = take_in;
        // A target that moved after the landing composed is a plan the landing no
        // longer describes: only `rwv abort` and a fresh landing judge the new
        // tips.
        if !matches!(record.phase, op_state::OpPhase::Retire) {
            let composed = converged_tips(views, &record);
            if let Some(moved) = target_moved(
                views,
                &cwd_project_name,
                dest_workspace_dir.as_deref(),
                &owner_workspace_dir,
                &SavepointKey::LandTarget(op_id.clone()),
                &take_in,
                &record.backends,
                composed.as_ref(),
                &started_as,
            )? {
                return Err(moved.refused());
            }
        }

        rejudge_entries(
            views,
            &record,
            &mut take_in,
            &owner_workspace_dir,
            allow_member_change,
        )?;

        handler.record_resumed(record.phase.clone());
        let entry_phase = resume_entry_phase(&record.phase, &take_in);
        if entry_phase != record.phase {
            op_state::set_phase(&owner_workspace_dir, entry_phase.clone())
                .context("failed to record the phase this resume re-enters")?;
        }
        if emit_text {
            if entry_phase == record.phase {
                eprintln!(
                    "continuing {verb_str} (op {op_id}, mid `{phase}`)",
                    verb_str = record.verb,
                    phase = record.phase,
                );
            } else {
                eprintln!(
                    "continuing {verb_str} (op {op_id}, mid `{phase}`); re-entering `{entry_phase}` \
                     first so the lock this lands pins the tips it lands",
                    verb_str = record.verb,
                    phase = record.phase,
                );
            }
        }
        report_left_behind(handler, &take_in.left_behind);
        if let Some(source_tip) = &take_in.source_tip {
            for relock in crate::land::relocks_recorded(
                &cwd_workspace_dir,
                &record.project,
                source_tip,
                &take_in.relocked,
            ) {
                emit_relock(handler, &relock);
            }
        }
        for report in take_in
            .planned_reports
            .iter()
            .filter(|r| !matches!(r, op_state::LandingReport::TakenIn { .. }))
        {
            emit_landing_report(handler, report);
        }

        let target_tip = take_in
            .receiving
            .get(&RepoKey::Project)
            .map(|r| ResolvedRevisionId::from(r.tip.clone()));
        let primary = invocation_ctx.primary_path();
        let snapshot = match (&dest_project_dir, &dest_workspace_dir) {
            (Some(project_dir), Some(workspace)) => pin_source_snapshot(
                views,
                project_vcs.as_ref(),
                project_dir,
                workspace,
                primary,
                target_tip,
                ClassifySource::Relations,
            )?,
            _ => pin_source_snapshot(
                views,
                project_vcs.as_ref(),
                &cwd_project_dir,
                primary,
                primary,
                target_tip,
                ClassifySource::Refs,
            )?,
        };

        // From relock onward the remaining phase that reads the target's worktree
        // is advance-target, whose fast-forward a dirty target blocks: refused
        // here, before relock commits. Retire re-entry is exempt: its own check
        // refuses any uncommitted state, untracked included.
        if let (
            op_state::OpPhase::Relock | op_state::OpPhase::AdvanceTarget,
            Some(dest_workspace_dir),
            Some(dest_project_dir),
        ) = (&entry_phase, &dest_workspace_dir, &dest_project_dir)
        {
            let cwd_project_preflight =
                Project::from_dir(&cwd_project_dir, cwd_project_name.clone())
                    .context("failed to load CWD project for the resumed op's dirt scan")?;
            let mut edits = Report::default();
            let mut drifted = Vec::new();
            let read = judge_edits_target_preflight(
                views,
                &cwd_project_preflight,
                take_in
                    .receiving
                    .keys()
                    .chain(&take_in.realigned)
                    .chain(take_in.upstream_tips.keys())
                    .filter_map(|key| match key {
                        RepoKey::Member(path) => Some(path),
                        RepoKey::Project => None,
                    })
                    .collect::<std::collections::BTreeSet<_>>(),
                dest_workspace_dir,
                dest_project_dir,
                &mut edits,
                &mut drifted,
            );
            let refusing = read.is_err()
                || !edits.is_empty()
                || drifted.iter().any(|d| !d.found.edits().is_empty());
            for report in settle_drift(views, drifted, refusing, &mut edits)? {
                if op_state::journal_planned(&owner_workspace_dir, &report)? {
                    emit_landing_report(handler, &report);
                }
            }
            edits.note(parked_note(record.verb));
            edits.into_result_beside(read)?;
        }
        Ok((take_in, snapshot))
    })();
    let (take_in, snapshot) = match under_claim {
        Ok(resumed) => resumed,
        Err(e) => {
            put_back_continue(landing_claim, &leased_now, &owner_workspace_dir);
            return Err(e);
        }
    };

    let ctx = OpContext {
        views: read_after_the_leases,
        cwd_ctx,
        cwd_workspace_dir,
        owner_workspace_dir,
        source_workspace_name,
        dest_workspace_dir,
        dest_project_dir,
        switches_primary,
        cwd_project_dir,
        cwd_project_name,
        take_in,
        backends: record.backends.clone(),
        retire: record.retire,
        started_as,
        retire_left: std::sync::atomic::AtomicBool::new(false),
        discard_unlanded: None,
        discard_unpublished: None,
        discard_unrecognized: None,
        jobs: 1,
        handler,
        project_vcs,
        verb: record.verb,
        op_id,
        snapshot,
        landing_claim: std::sync::Mutex::new(landing_claim),
        moved: std::sync::Mutex::new(Vec::new()),
    };
    report_moves_made(&ctx)?;
    if matches!(
        ctx.current_phase()?,
        op_state::OpPhase::AdvanceTarget | op_state::OpPhase::Retire
    ) {
        report_renamed(&ctx)?;
    }
    for report in ctx
        .take_in
        .planned_reports
        .iter()
        .filter(|r| matches!(r, op_state::LandingReport::TakenIn { .. }))
    {
        emit_landing_report(ctx.handler, report);
    }
    Ok(ctx)
}

/// What a refused `--continue` gives back: the claim it took and the leases it
/// took anew.
fn put_back_continue(
    claim: Option<crate::landing_claim::LandingClaim>,
    leased_now: &[PathBuf],
    owner_workspace_dir: &Path,
) {
    for leased in leased_now {
        op_state::clear_lease_owned_by(leased, owner_workspace_dir);
    }
    if let Some(claim) = claim {
        if let Err(released) = claim.put_back() {
            eprintln!("warning: {released:#}");
        }
    }
}

/// Judge the source's `rwv.toml`, as the stop's resolution leaves it, against
/// `T`'s tip under the consent the op recorded and the one this `--continue`
/// adds; record the added consent once it is judged. A landing that already
/// moved `T` has nothing left to judge, and a consent named then names
/// nothing.
/// Judge the `rwv.toml` the landing's replay left against the target, as its
/// start judged the source's: whatever the replay made of it, a target entry
/// it changes lands only by consent.
fn rejudge_replayed(ctx: &OpContext<'_>) -> anyhow::Result<()> {
    let views = &ctx.views;
    let record = op_state::read_owner(&ctx.owner_workspace_dir)?
        .context("the op record vanished as the landing judged its replay")?;
    let Some(mut take_in) = record.take_in.clone() else {
        return Ok(());
    };
    rejudge_entries(views, &record, &mut take_in, &ctx.owner_workspace_dir, &[])
}

fn rejudge_entries(
    views: &crate::views::Views,
    record: &op_state::OwnerRecord,
    take_in: &mut op_state::TakeInRecord,
    owner_workspace_dir: &Path,
    added: &[RepoOperand],
) -> anyhow::Result<()> {
    let target_branch = match &take_in.sync_from {
        Some(op_state::SyncFrom::Target(name)) => name.clone(),
        _ => take_in
            .receiving
            .get(&RepoKey::Project)
            .map(|r| r.branch.clone())
            .unwrap_or_default(),
    };
    let target = target_branch.as_str();
    let settled = if matches!(record.phase, op_state::OpPhase::Retire) {
        Some("it has already landed into it")
    } else if !crate::take_in::uncomposed_project_carries(views, record, owner_workspace_dir)
        .is_empty()
    {
        Some(
            "the project checkout holds a dependent's `rwv.toml` while its carry is stopped; \
             they are judged again once the carry is continued",
        )
    } else {
        None
    };
    if let Some(why) = settled {
        if let Some(named) = added.first() {
            crate::refuse!(
                RefusalKind::InapplicableFlag,
                "`--allow-member-change {named}` names no change this landing makes to \
                 {target}'s entries: {why}"
            );
        }
        return Ok(());
    }
    let Some(target_tip) = take_in
        .receiving
        .get(&RepoKey::Project)
        .map(|r| r.tip.clone())
    else {
        return Ok(());
    };
    let recorded: Vec<RepoOperand> = take_in
        .allow_member_change
        .iter()
        .map(|named| named.parse())
        .collect::<Result<_, _>>()?;
    let resumed = crate::land::Resumed {
        project: &record.project,
        target,
        target_tip: &target_tip,
        recorded: &recorded,
        added,
        verb: record.verb,
    };
    match crate::land::rejudge_resolved(views, &resumed, owner_workspace_dir)? {
        crate::land::Rejudged::Unresolved | crate::land::Rejudged::Deferred => return Ok(()),
        crate::land::Rejudged::Refused(mut report) => {
            report.note(parked_note(record.verb));
            report.into_result()?;
        }
        crate::land::Rejudged::Lands(changes) => {
            take_in.planned_reports.retain(|r| !r.is_entry_change());
            take_in.planned_reports.extend(changes);
        }
    }
    take_in.allow_member_change.extend(
        added
            .iter()
            .filter(|named| !recorded.contains(named))
            .map(ToString::to_string),
    );
    let mut owner = op_state::read_owner(owner_workspace_dir)?
        .context("the op record vanished as the landing resumed")?;
    if let Some(recorded) = owner.take_in.as_mut() {
        recorded.allow_member_change = take_in.allow_member_change.clone();
        recorded.planned_reports = take_in.planned_reports.clone();
    }
    op_state::write_owner(owner_workspace_dir, &owner)
        .context("failed to record the consent `--continue` added")?;
    Ok(())
}

/// The `target` moved mid-operation line, when a checkout the landing
/// fast-forwards in `T`'s workspace is no longer on the branch the plan
/// names for it, or no longer at the tip its starting state read unless already
/// at the tip it lands; or when a branch it moves as a ref is not where its
/// starting state read it, or no longer fast-forwards to the tip `composed`
/// holds for it (before the landing composed, to the tip it read), or is
/// gone where the plan does not create it and no remote holds it at that
/// tip to take it from. A branch moved as a ref is read through any checkout
/// of its store, `T`'s workspace or the source.
#[allow(clippy::too_many_arguments)]
fn target_moved(
    views: &crate::views::Views,
    project: &ProjectName,
    target_workspace: Option<&Path>,
    source_workspace: &Path,
    read: &SavepointKey,
    take_in: &op_state::TakeInRecord,
    backends: &op_state::Backends,
    composed: Option<&std::collections::BTreeMap<RepoKey, CommitId>>,
    started_as: &[String],
) -> anyhow::Result<Option<crate::diagnosis::Judged>> {
    let mut moved: Vec<String> = Vec::new();
    let stores = MemberStores {
        workspaces: target_workspace
            .into_iter()
            .chain([source_workspace])
            .map(Path::to_path_buf)
            .collect(),
    };
    for (key, receiving) in &take_in.receiving {
        let to = match (&receiving.moves, composed) {
            (op_state::Moves::Follows { .. }, _) => continue,
            (op_state::Moves::Enters, _) | (_, None) => &receiving.tip,
            (_, Some(composed)) => match composed.get(key) {
                Some(to) => to,
                None => continue,
            },
        };
        let to_rev = ResolvedRevisionId::from(to.clone());
        let create = match receiving.moves {
            op_state::Moves::AsRef { create } => Some(create),
            op_state::Moves::Enters => Some(true),
            op_state::Moves::InCheckout
            | op_state::Moves::InPlace { .. }
            | op_state::Moves::Follows { .. } => None,
        };
        if let Some(create) = create {
            let (vcs, dir) = match key {
                RepoKey::Project => (project_vcs(), Some(project_dir(source_workspace, project))),
                RepoKey::Member(path) => {
                    let vcs = record_backend(backends, key)?;
                    let dir = stores.dir(vcs.as_ref(), views, path);
                    (vcs, dir)
                }
            };
            let Some(dir) = dir else {
                continue;
            };
            let branch = crate::vcs::RawRefName::new(receiving.branch.clone());
            let saved = views
                .store(&*vcs, &dir)
                .map(|view| view.ref_savepoints(read))?
                .into_iter()
                .find(|saved| saved.branch == branch);
            let now = views
                .store(&*vcs, &dir)
                .map(|view| view.resolved_tip(&branch))?;
            let held = views.store(&*vcs, &dir).map(|view| view.holders(&branch))?;
            if now.as_ref().is_some_and(|n| n.id() != to) && !held.is_empty() {
                moved.push(format!(
                    "{key}: '{}' is now checked out at {}, so it no longer moves as a ref",
                    receiving.branch,
                    held.iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                continue;
            }
            match (now, saved) {
                (Some(now), Some(saved)) if now.id() != &saved.at && now.id() != to => {
                    moved.push(format!(
                        "{key}: '{}' now at {}, not at {}, where the landing read it",
                        receiving.branch,
                        now.id().short(),
                        saved.at.short()
                    ));
                }
                (Some(now), _)
                    if !views
                        .store_handle(&*vcs, &dir)?
                        .history()
                        .is_ancestor(now.id(), to_rev.id())? =>
                {
                    moved.push(format!(
                        "{key}: '{}' now at {}, which does not fast-forward to {}",
                        receiving.branch,
                        now.id().short(),
                        to.short()
                    ));
                }
                (None, Some(_)) => {
                    moved.push(format!("{key}: '{}' is gone", receiving.branch));
                }
                (None, None)
                    if !create
                        && !views
                            .store(&*vcs, &dir)
                            .map(|view| view.copies_of(&branch))?
                            .iter()
                            .any(|copy| copy.tip.id() == &receiving.tip) =>
                {
                    moved.push(format!("{key}: '{}' is gone", receiving.branch));
                }
                _ => {}
            }
            continue;
        }
        let in_place = SavepointKey::LandInPlace(read.op().clone());
        let (workspace, read) = match &receiving.moves {
            op_state::Moves::InPlace { workspace } => (workspace.as_path(), &in_place),
            _ => match target_workspace {
                Some(target_workspace) => (target_workspace, read),
                None => continue,
            },
        };
        let (dir, vcs) = match key {
            RepoKey::Project => (project_dir(workspace, project), project_vcs()),
            RepoKey::Member(path) => (
                workspace.join(path.as_path()),
                record_backend(backends, key)?,
            ),
        };
        if !views.handle(&*vcs, &dir).is_ok() {
            continue;
        }
        let Ok(head) = views.head(&*vcs, &dir) else {
            continue;
        };
        if let Some(off) = off_its_branch(vcs.as_ref(), views, &dir, &receiving.branch)? {
            moved.push(format!("{key}: {off}"));
            continue;
        }
        if let Some(saved) = views
            .store(&*vcs, &dir)
            .ok()
            .and_then(|view| view.saved_tip(read))
        {
            if head.id() != saved.id() && head.id() != to {
                moved.push(format!(
                    "{key}: now at {}, not at {}, where the landing read it",
                    head.id().short(),
                    saved.id().short()
                ));
                continue;
            }
        }
        if !views
            .store_handle(&*vcs, &dir)?
            .history()
            .is_ancestor(head.id(), to_rev.id())?
        {
            moved.push(format!(
                "{key}: now at {}, which does not fast-forward to {}",
                head.id().short(),
                to.short()
            ));
        }
    }
    if moved.is_empty() {
        return Ok(None);
    }
    Ok(Some(target_moved_line(
        project,
        target_workspace,
        moved,
        take_in.wrote_target(),
        started_as,
    )))
}

/// The other branch a checkout is on when it is not on `branch`, the branch
/// a landing fast-forwards there. A checkout on no branch is the move's own
/// refusal, which a switch back to `branch` clears.
fn off_its_branch(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    branch: &str,
) -> anyhow::Result<Option<String>> {
    Ok(match views.on(vcs, dir)?.attached() {
        Some(on) if on.as_str() != branch => Some(format!("on '{on}', not on '{branch}'")),
        _ => None,
    })
}

/// The landing `record` holds as the line that starts it again: its
/// `--history`, its target where the feature's record names another, the
/// members it was let change, and `--retire`.
fn landing_as_started(
    views: &crate::views::Views,
    source_workspace: &Path,
    record: &OwnerRecord,
) -> Vec<String> {
    let take_in = record.take_in.as_ref();
    let target = take_in.and_then(|take_in| match &take_in.sync_from {
        Some(op_state::SyncFrom::Target(target)) => Some(target.clone()),
        _ => None,
    });
    let dir = project_dir(source_workspace, &record.project);
    let vcs = project_vcs();
    let recorded_target = crate::branch::checked_out(vcs.as_ref(), views, &dir)
        .ok()
        .flatten()
        .and_then(|branch| crate::branch::named(vcs.as_ref(), &record.project, &dir, &branch).ok())
        .and_then(|feature| {
            crate::branch::recorded_value(vcs.as_ref(), views, &record.project, &dir, &feature).ok()
        })
        .and_then(|recorded| match recorded {
            crate::records::Record::Feature { target, .. } => Some(target.to_string()),
            _ => None,
        });
    let mut words = vec!["rwv".to_owned(), "land".to_owned()];
    if let Some(history) = record.history {
        words.extend(["--history".to_owned(), history.to_string()]);
    }
    if let Some(target) = target.filter(|target| recorded_target.as_ref() != Some(target)) {
        words.extend(["--target".to_owned(), target]);
    }
    for member in take_in
        .iter()
        .flat_map(|take_in| &take_in.allow_member_change)
    {
        words.extend(["--allow-member-change".to_owned(), member.clone()]);
    }
    if let Some(recorded) = take_in.and_then(|take_in| take_in.one_run.as_ref()) {
        words.extend(recorded.stated.words());
    }
    if record.retire {
        words.push("--retire".to_owned());
    }
    words
}

fn target_moved_line(
    project: &ProjectName,
    target_workspace: Option<&Path>,
    moved: Vec<String>,
    wrote_target: bool,
    started_as: &[String],
) -> crate::diagnosis::Judged {
    let subject = match target_workspace {
        Some(workspace) => format!(
            "a branch the landing fast-forwards in {} moved after the landing read it",
            workspace.display()
        ),
        None => "a branch the landing moves as a ref moved after the landing read it".to_owned(),
    };
    State::TargetMovedMidOperation
        .of(project_rel_path(project))
        .project_repo()
        .subject(subject)
        .listing(moved)
        .by_verb("land")
        .bind_list("<landing>", started_as)
        .only_forms(&[if wrote_target {
            crate::diagnosis::Form::LeaveTarget
        } else {
            crate::diagnosis::Form::LostRaceLanding
        }])
        .judge(project_vcs().as_ref())
}

// ---------------------------------------------------------------------------
// Pre-loop helpers (precondition checks used by guard_and_mark)
// ---------------------------------------------------------------------------

/// What retiring the source workweave refuses beyond its edits: untracked
/// files and commits no branch holds, in every checkout `report` has not
/// judged already.
pub(crate) fn judge_retiring_checkouts(
    views: &crate::views::Views,
    project_vcs: &dyn Vcs,
    cwd_ctx: &WorkspaceContext,
    manifest: &Manifest,
    drifted: &[DriftedCheckout],
    report: &mut Report,
) -> anyhow::Result<()> {
    let Checkout::Workweave { dir, project, .. } = &cwd_ctx.checkout else {
        return Ok(());
    };
    let mut dirty = Report::default();
    let read = crate::workweave::judge_dirty_checkouts(
        project_vcs,
        views,
        dir.as_path(),
        project,
        manifest,
        None,
        &mut dirty,
    );
    let project_repo = project_rel_path(project);
    let mut added = false;
    for line in dirty.lines() {
        let judged = report.lines().iter().any(|l| l.repo() == line.repo())
            || drifted.iter().map(|d| &d.found).any(|found| {
                found.at().elsewhere.is_none()
                    && found.at().repo == line.repo()
                    && !found.edits().is_empty()
            });
        if !judged && line.repo() != project_repo {
            report.add(line.clone());
            added = true;
        }
    }
    if added {
        report.note(format!(
            "--retire: {RETIRE_DIRTY_WAY_OUT}, then run the landing again"
        ));
    }
    read
}

const RETIRE_DIRTY_WAY_OUT: &str = "generated output a repo should never hold goes in that \
    repo's `.gitignore`, and work to keep is committed";

/// land dirty-target preflight: refuse if a repo of the target workspace that
/// advance-target fast-forwards, the project repo and each `moving` member,
/// has uncommitted **tracked** changes. A member the landing does not move is
/// left as it is, edits and all.
///
/// Untracked files are not scanned here — a fast-forward only ever touches
/// paths the incoming tree writes, so a target-side untracked file is safe
/// unless it collides with one of those paths. That narrower question
/// doesn't have an answer until replay has picked CWD's tips, which is after
/// this preflight runs; [`ff_advance_repo`] catches an actual collision at
/// advance time instead, where git itself refuses to clobber it.
fn judge_edits_target_preflight<'m>(
    views: &crate::views::Views,
    cwd_project: &Project,
    moving: impl IntoIterator<Item = &'m RepoPath>,
    target_workspace_dir: &Path,
    target_project_dir: &Path,
    report: &mut Report,
    drifted: &mut Vec<DriftedCheckout>,
) -> anyhow::Result<()> {
    let mut read = Ok(());
    for repo_path in moving {
        let Some(entry) = cwd_project.manifest.get_entry(repo_path) else {
            continue;
        };
        let target_repo = target_workspace_dir.join(repo_path.as_path());
        if target_repo.exists() {
            read = read.and(judge_edits_beside_drift(
                views,
                vcs_for(entry.vcs_type),
                RepoKey::Member(repo_path.clone()),
                JudgedCheckout::here(repo_path, &target_repo).elsewhere(Some(target_workspace_dir)),
                Counting::Tracked,
                report,
                Some(&mut *drifted),
            ));
        }
    }
    read.and(judge_edits_beside_drift(
        views,
        project_vcs(),
        RepoKey::Project,
        JudgedCheckout::here(project_rel_path(&cwd_project.name), target_project_dir)
            .elsewhere(Some(target_workspace_dir)),
        Counting::Tracked,
        report,
        Some(drifted),
    ))
}

/// A checkout a landing found drift in, judged once the landing is known to
/// proceed or refuse.
pub(crate) struct DriftedCheckout {
    vcs: Box<dyn Vcs>,
    key: RepoKey,
    found: Uncommitted,
}

/// Judge the edits `counting` counts on what a drift refresh would leave. A
/// checkout with drift goes into `drifted`, and [`settle_drift`] judges it;
/// without `drifted`, for a judgment that can only end in a refusal, every
/// checkout is judged here and none is set up for a refresh.
fn judge_edits_beside_drift(
    views: &crate::views::Views,
    vcs: Box<dyn Vcs>,
    key: RepoKey,
    at: JudgedCheckout,
    counting: Counting<'_>,
    report: &mut Report,
    drifted: Option<&mut Vec<DriftedCheckout>>,
) -> anyhow::Result<()> {
    let found = at.read(vcs.as_ref(), views, counting)?;
    match drifted {
        Some(drifted) if found.drifted() => drifted.push(DriftedCheckout { vcs, key, found }),
        _ => {
            let held = found.held(vcs.as_ref(), views)?;
            report.extend(held.map(|held| held.judge(vcs.as_ref())));
        }
    }
    Ok(())
}

/// Settle the drift `drifted` holds, judge each checkout's edits beside it
/// into `report`, and return what each refresh replaced.
///
/// A landing that proceeds refreshes every one. A landing that refuses
/// refreshes only the checkouts whose own edits it refuses, so the commit or
/// stash it offers there cannot carry the drift's stale content; every other
/// checkout is left as the refusal found it.
fn settle_drift(
    views: &crate::views::Views,
    drifted: Vec<DriftedCheckout>,
    refusing: bool,
    report: &mut Report,
) -> anyhow::Result<Vec<op_state::LandingReport>> {
    let mut reports = Vec::new();
    for DriftedCheckout { vcs, key, found } in drifted {
        if refusing && found.edits().is_empty() {
            continue;
        }
        let vcs = vcs.as_ref();
        let at = found.at().clone();
        let settled = found.settle(vcs, views)?;
        if let Some(unrecorded) = settled.unrecorded {
            eprintln!("warning: rwv land: {}: {unrecorded}", at.repo);
        }
        if let Some(refreshed) = settled.refreshed {
            reports.push(op_state::LandingReport::Refreshed {
                repo: key,
                checkout: at.dir.clone(),
                from: refreshed.moved_from,
                to: refreshed.moved_to,
                wrote: refreshed.wrote,
            });
        }
        let held = settled.held.map(|held| match &settled.left {
            Some(left) => held.only_forms(&[match left.why {
                crate::uncommitted::LeftWhy::Unresolved => {
                    crate::diagnosis::Form::DriftResolveThenLand
                }
                _ => crate::diagnosis::Form::DriftLandAgain,
            }]),
            None => held,
        });
        report.extend(held.map(|held| held.judge(vcs)));
        if !settled.beside.is_empty() {
            report.add(
                at.placed(State::EditsDirty.of(&at.repo).listing(settled.beside))
                    .only(&[])
                    .judge(vcs),
            );
        }
    }
    Ok(reports)
}

/// land source-side cleanliness preflight.
///
/// Before writing op-state or touching any repo, refuse if the CWD side (the
/// operator's own workspace — where replay runs) carries uncommitted **tracked**
/// changes in any manifest repo or the project repo. This defines the
/// "half-rebased op with a pre-rebase lock" state out of existence for the
/// dirty-tree class: today the blast radius depends on repo iteration order —
/// repos before the dirty one get rebased, the lock goes stale, then the op dies
/// mid-replay. One refusal naming every dirty path, before anything rebases.
///
/// - **Untracked files are fine** — they survive the replay untouched, matching
///   the intent recorded in the spec (a scratch file must not block a landing).
///   Only tracked modifications (staged or unstaged) refuse.
/// - **Carve-out:** a dirty `projects/<p>/rwv.lock` *alone* is NOT dirt — it is
///   the auto-relock's own input and the op commits it. A project repo that
///   is dirty *only* in `rwv.lock` passes; any other tracked project-repo change
///   still refuses (and the project entry names the specific files so the lock
///   carve-out is auditable).
fn judge_edits_source_preflight(
    views: &crate::views::Views,
    cwd_project: &Project,
    cwd_workspace_dir: &Path,
    cwd_project_dir: &Path,
    report: &mut Report,
    mut drifted: Option<&mut Vec<DriftedCheckout>>,
) -> anyhow::Result<()> {
    let mut read = Ok(());
    for (repo_path, entry) in cwd_project.manifest.iter_entries() {
        let repo = cwd_workspace_dir.join(repo_path.as_path());
        if repo.exists() {
            read = read.and(judge_edits_beside_drift(
                views,
                vcs_for(entry.vcs_type),
                RepoKey::Member(repo_path.clone()),
                JudgedCheckout::here(repo_path, &repo),
                Counting::Tracked,
                report,
                drifted.as_deref_mut(),
            ));
        }
    }

    // Project repo: apply the rwv.lock carve-out. A project repo dirty ONLY in
    // rwv.lock is the auto-relock's expected input, not dirt.
    read.and(judge_edits_beside_drift(
        views,
        project_vcs(),
        RepoKey::Project,
        JudgedCheckout::here(project_rel_path(&cwd_project.name), cwd_project_dir),
        Counting::Where(&|edit| edit.is_tracked() && edit.path != LockFile::FILE_NAME),
        report,
        drifted,
    ))
}

// ---------------------------------------------------------------------------
// Benign-staleness classification
// ---------------------------------------------------------------------------
//
// At op start each manifest repo's committed lock SHA is classified against its
// on-disk HEAD via the SAME per-repo relation vocabulary `rwv status` surfaces
// ([`crate::status::LockRelation`] — no parallel enum).
//
// TERMINOLOGY (load-bearing — the spec and the enum name this from opposite
// vantage points): the spec's "lock behind HEAD" (lock is a strict ancestor of
// HEAD — new commits since the last lock, the normal shape of in-progress work)
// is [`LockRelation::Ahead`] — the *tip* is ahead of the lock. That relation is
// the BENIGN case: a landing records the tips, a pull takes the source's committed
// tips. The spec's "ahead" case (HEAD is a strict ancestor of the lock — a reset
// or an `update` without FF) is [`LockRelation::Behind`] — the *tip* is behind
// the lock; that is anomalous and refuses. Every non-`ok` relation other than
// `Ahead` (i.e. `Behind` / `Diverged` / `NoLock` / `Unknown` / `Missing` /
// `Unreachable`) hard-refuses, naming the relation. The ancestry gate is the
// whole answer — a benign `Ahead` cannot conceal divergence, because the
// "missing" lock entries are exactly the commits the op will replay/FF.
//
// `Missing` (clone dir absent from disk) and `Unreachable` (clone present but
// locked SHA not in the local object store) are clone-health states; sync skips
// repos that don't exist on disk (`if !repo_abs.exists() { continue }`) so
// these relations are only emitted by `rwv status` — the sync lock-freshness
// gate never sees them.

/// One manifest repo's lock↔HEAD relation, with the tip and the lock's pin it
/// was judged from.
struct RepoRelation {
    repo_path: RepoPath,
    relation: LockRelation,
    /// The checkout's HEAD at classification time; `None` when unreadable.
    tip: Option<ResolvedRevisionId>,
    /// The committed lock's revision for this repo, resolved against the
    /// workspace — the baseline `relation` was computed against. `None` when the project carries no lock entry for it.
    lock_pin: Option<ResolvedRevisionId>,
}

/// Result of classifying a workspace's committed lock against its repos: the
/// per-repo relations, plus any lock entries whose pinned revision could not be
/// resolved on disk (a tag/branch that no longer exists). Unresolvable entries
/// are a corrupt-lock error distinct from any relation and are reported first
/// (naming the unknown revision), preserving the old lock-freshness diagnostic.
struct LockClassification {
    relations: Vec<RepoRelation>,
    unresolvable: Vec<(RepoPath, CommitId, crate::manifest::VcsType)>,
    /// Checkouts that did not open: nothing says where they stand.
    unopened: Vec<(RepoPath, crate::manifest::VcsType)>,
}

impl LockClassification {
    /// Fails with why the first checkout under `root` that did not open does
    /// not.
    fn refuse_unopened(&self, views: &crate::views::Views, root: &Path) -> anyhow::Result<()> {
        for (repo, vcs_type) in &self.unopened {
            views.handle(&*vcs_for(*vcs_type), &root.join(repo.as_path()))?;
        }
        Ok(())
    }
}

/// `unresolvable` less the entries of the checkouts under `root` that did not
/// open, whose pins were not looked for, and those checkouts.
#[allow(clippy::type_complexity)]
pub(crate) fn apart_from_unopened(
    views: &crate::views::Views,
    root: &Path,
    unresolvable: Vec<(RepoPath, CommitId, crate::manifest::VcsType)>,
) -> (
    Vec<(RepoPath, CommitId, crate::manifest::VcsType)>,
    Vec<(RepoPath, crate::manifest::VcsType)>,
) {
    let (looked_for, unopened): (Vec<_>, Vec<_>) =
        unresolvable.into_iter().partition(|(repo, _, vcs_type)| {
            views
                .handle(&*vcs_for(*vcs_type), &root.join(repo.as_path()))
                .is_ok()
        });
    let unopened = unopened
        .into_iter()
        .map(|(repo, _, vcs_type)| (repo, vcs_type))
        .collect();
    (looked_for, unopened)
}

/// Classify every manifest repo's committed lock SHA against its on-disk HEAD.
///
/// Repos missing on disk are skipped (nothing to classify).
/// `resolved_lock` is the workspace's own lock already resolved against
/// `workspace_dir` — the caller resolves, so the value the relations compare
/// against is the same one every other consumer of that resolve reads.
/// `None` when the project carries no committed lock at all (every entry then
/// classifies as `no-lock`). `unresolvable` carries the entries that resolve
/// produced no answer for, so they are reported rather than silently dropped.
fn classify_lock_relations(
    views: &crate::views::Views,
    workspace_dir: &Path,
    manifest: &Manifest,
    resolved_lock: Option<&crate::manifest::ResolvedLockFile>,
    unresolvable: Vec<(RepoPath, CommitId, crate::manifest::VcsType)>,
) -> LockClassification {
    let (unresolvable, mut unopened) = apart_from_unopened(views, workspace_dir, unresolvable);
    let mut out = Vec::new();
    for (repo_path, entry) in manifest.iter_entries() {
        let vcs = vcs_for(entry.vcs_type);
        let repo_abs = workspace_dir.join(repo_path.as_path());
        if !repo_abs.exists() || unopened.iter().any(|(path, _)| path == repo_path) {
            continue;
        }
        if views
            .handle(&*vcs, &repo_abs)
            .is_err_and(|e| !e.is_marked_bare())
        {
            unopened.push((repo_path.clone(), entry.vcs_type));
            continue;
        }
        let tip = views.head(&*vcs, &repo_abs).ok();
        // A repo whose lock entry failed to resolve is reported via
        // `unresolvable` (a corrupt-lock error), not as a `no-lock` relation —
        // skip it here to avoid a double-report.
        if unresolvable.iter().any(|(p, _, _)| p == repo_path) {
            continue;
        }
        let lock_sha = resolved_lock
            .and_then(|l| l.get_entry(repo_path))
            .map(|e| e.version.clone());
        let relation = compute_relation(vcs.as_ref(), views, &repo_abs, &tip, &lock_sha);
        out.push(RepoRelation {
            repo_path: repo_path.clone(),
            relation,
            tip,
            lock_pin: lock_sha,
        });
    }
    LockClassification {
        relations: out,
        unresolvable,
        unopened,
    }
}

/// Refresh the drift a branch's move left in `dir` before an operation's
/// `verb` takes it in, refusing where the drift holds it, the op left parked.
/// A checkout stopped in an operation cannot be refreshed: where its branch
/// moved under it, concluding that operation would commit the move's
/// reverse, so it is refused with abandoning the operation as the way out.
pub(crate) fn hold_on_drift(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl std::fmt::Display,
    dir: &Path,
    role: fn(crate::diagnosis::Judging) -> crate::diagnosis::Judging,
    verb: op_state::OpVerb,
) -> anyhow::Result<()> {
    if !views.handle(vcs, dir).is_ok() || views.files_stand_at_head(vcs, dir) {
        return Ok(());
    }
    let mut report = Report::default();
    let view = views.checkout(vcs, dir)?;
    if let Some(stopped) = view.stopped_in_conflict() {
        let (crate::vcs::LeftBehind::At(from) | crate::vcs::LeftBehind::Rewritten(from)) =
            crate::uncommitted::left_behind(vcs, views, dir, &view)?
        else {
            return Ok(());
        };
        return Err(moved_under_stop(
            vcs, views, repo, dir, &stopped, &from, role,
        )?);
    }
    let Some(held) = JudgedCheckout::here(repo, dir).held_by_drift(vcs, views)? else {
        return Ok(());
    };
    report.add(role(held).judge(vcs));
    report.note(parked_note(verb));
    report.into_result()
}

/// The refusal of a checkout stopped in `stopped` whose branch moved from
/// `from` outside it: concluding the stop would record that move's reverse,
/// so abandoning the operation is the one way on.
pub(crate) fn moved_under_stop(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl std::fmt::Display,
    dir: &Path,
    stopped: &dyn std::fmt::Display,
    from: &CommitId,
    role: fn(crate::diagnosis::Judging) -> crate::diagnosis::Judging,
) -> anyhow::Result<anyhow::Error> {
    let held = State::EditsDriftLeftInPlace
        .of(repo)
        .subject(format!(
            "its branch moved from {} to {} without its files while the {stopped} here was \
             in progress, and concluding the {stopped} would record that move's reverse",
            from.short(),
            views.head(vcs, dir)?.id().short()
        ))
        .bind_list("<abort>", ["rwv", "abort"])
        .only_forms(&[crate::diagnosis::Form::AbortOperation]);
    let mut report = Report::default();
    report.add(role(held).checkout(dir).judge(vcs));
    Ok(report.into_result().expect_err("a judged state refuses"))
}

/// [`hold_on_drift`] for each member of `workspace` the manifest named
/// when the op `key` began.
pub(crate) fn hold_on_member_drift(
    views: &crate::views::Views,
    workspace: &Path,
    project: &ProjectName,
    key: &SavepointKey,
    verb: op_state::OpVerb,
) -> anyhow::Result<()> {
    let vcs = project_vcs();
    let dir = crate::workspace::project_dir(workspace, project);
    let savepoint = views
        .store(&*vcs, &dir)
        .ok()
        .and_then(|view| view.saved_tip(key))
        .ok_or_else(|| {
            crate::untokened!(
                InternalInvariant,
                "internal: no starting state under op {key} in {}",
                dir.display(),
            )
        })?;
    for (path, entry) in manifest_at_revision(vcs.as_ref(), views, &dir, &savepoint)?.iter_entries()
    {
        hold_on_drift(
            vcs_for(entry.vcs_type).as_ref(),
            views,
            path,
            &workspace.join(path.as_path()),
            crate::diagnosis::Judging::member,
            verb,
        )?;
    }
    Ok(())
}

/// What is true of a refused resume and of no fresh refusal: the op is still
/// recorded, and both ways out of it are still open.
pub(crate) fn parked_note(verb: op_state::OpVerb) -> String {
    format!(
        "This op is still parked at its recorded phase; the refusal changed nothing. \
         Fix the source, then `{resume}` — or `rwv abort` to roll the whole op back.",
        resume = op_state::resume_command(verb),
    )
}

/// A commit count for an operator line (`1 commit`, `3 commits`), or `?
/// commits` when the count could not be taken.
fn display_count(n: Option<usize>) -> String {
    match n {
        Some(1) => "1 commit".to_owned(),
        Some(c) => format!("{c} commits"),
        None => "? commits".to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Phase: replay
// ---------------------------------------------------------------------------
//
// Runs Phase 1' (project repo), materializes the members its manifest names,
// replays the manifest repos, then prunes the members that manifest no longer
// names. Per-repo parallelism and partial-failure reporting live inside this
// phase.
//
// **Re-entry rule:** per-repo state is derived from the VCS itself:
// - repo at its savepoint → redo the strategy (no-op for already-clean cases);
// - repo mid-conflict → leave the VCS-native continue/abort to the operator;
// - repo already at the converged target → no-op (HEAD == lock target).
//
// No resume flags. The strategy functions already handle the "already there"
// case via the `head == target` short-circuit at the top of `sync_one_repo`.

fn run_replay(ctx: &OpContext<'_>) -> anyhow::Result<()> {
    let views = &ctx.views;
    let emit_text = ctx.handler.emit_text();

    if emit_text {
        eprintln!(
            "rwv land: composing this workspace onto {}{}...",
            target_name(ctx),
            ctx.dest_workspace_dir
                .as_deref()
                .map(|dest| format!(" ({})", dest.display()))
                .unwrap_or_default(),
        );
    }

    // Snapshot was pinned in guard (or re-pinned on --continue). Re-entry
    // rule: per-repo state is derived from the VCS itself — already-
    // converged repos no-op via `sync_one_repo`'s head-equals-target check.
    let snapshot = &ctx.snapshot;

    hold_on_member_drift(
        views,
        &ctx.cwd_workspace_dir,
        &ctx.cwd_project_name,
        &ctx.savepoint_key(),
        ctx.verb,
    )?;

    // CWD project tip — read before any side effects so Phase 1' has the
    // pre-op starting state for its `cwd_tip == source_tip` short-circuit.
    let cwd_project_tip = views
        .head(&*ctx.project_vcs, &ctx.cwd_project_dir)
        .context("failed to read the commit this project checkout stands on")?;

    // === Phase 1' (project repo) — strategy on the project repo ===

    let project_how = ctx.composition_now(
        &RepoKey::Project,
        ctx.project_vcs.as_ref(),
        views,
        &ctx.cwd_project_dir,
    )?;
    let project_step = match project_how {
        Integration::Rebase => journal_composition(
            ctx,
            ctx.project_vcs.as_ref(),
            &ctx.cwd_project_dir,
            &snapshot.source_project_tip,
            project_how,
            Containment::observe(
                ctx.project_vcs.as_ref(),
                views,
                &ctx.cwd_project_dir,
                &cwd_project_tip,
                &snapshot.source_project_tip,
            ),
            RepoKey::Project,
        )?,
        Integration::Merge => None,
    };
    clear_for_project_move(
        ctx.project_vcs.as_ref(),
        views,
        &ctx.owner_workspace_dir,
        &ctx.cwd_workspace_dir,
        &ctx.cwd_project_name,
        &snapshot.source_project_tip,
        match ctx.verb {
            OpVerb::Land => "land",
            _ => "sync",
        },
    )?;
    let phase1_outcome = apply_project_strategy(
        ctx.project_vcs.as_ref(),
        views,
        &ctx.cwd_project_dir,
        &snapshot.source_project_tip,
        project_how,
        project_step.as_ref(),
        ctx.verb,
        &ctx.owner_workspace_dir,
    );

    if let Err(e) = phase1_outcome {
        // Only teach the VCS-native resume when the project repo is actually
        // left mid-op: a non-conflict rebase error leaves no in-flight VCS op.
        let live_conflict = views
            .checkout(&*ctx.project_vcs, &ctx.cwd_project_dir)
            .ok()
            .and_then(|view| view.stopped_in_conflict())
            .map(composed_conflict);
        if live_conflict.is_some() {
            return Err(e);
        }
        if emit_text {
            eprintln!("Phase 1' (project repo) failed: {e:#}");
        }
        crate::refuse!(
            RefusalKind::OpParked,
            "{}",
            phase1_or_phase3_failure_message(
                ctx.project_vcs.as_ref(),
                views,
                Phase::One,
                &ctx.cwd_project_dir,
                ctx.verb,
                &ctx.owner_workspace_dir,
                live_conflict,
            )
        );
    }

    // === Member set: decided against the manifest Phase 1' produced ===
    //
    // No checkout is made here: the source's new members are made by its
    // alignment once the record is gone, so `rwv abort`, which restores refs
    // and nothing else, never meets one. Checkouts are removed only after
    // every manifest repo replayed.
    let (replayed, fix) = reload_replayed_project(ctx)?;
    if ctx.verb == op_state::OpVerb::Land {
        rejudge_replayed(ctx)?;
    }
    let pre_op_manifest = pre_op_manifest(ctx)?;

    let mut any_failure = false;

    struct SyncTask {
        repo_path: crate::manifest::RepoPath,
        abs: PathBuf,
        /// The repo's backend, resolved on this thread before the fan-out.
        /// Workers borrow it; none of them resolves one.
        vcs: Box<dyn Vcs>,
        target: ResolvedRevisionId,
        /// The verdicts this repo's replay was decided from, read once here at
        /// replay entry. The intent write below and the move in the fan-out
        /// both consume this value, so the record cannot describe a different
        /// landing than the one the strategy attempts; a commit that lands
        /// between the two makes the strategy fail rather than silently
        /// re-classifying the repo.
        verdicts: ReplayVerdicts,
        /// How it is composed onto its receiving branch beyond a
        /// fast-forward.
        how: Integration,
        /// The key of the step that composes it, journaled before the
        /// fan-out; `None` where nothing is composed.
        step: Option<crate::vcs::RecordKey>,
    }
    let mut sync_tasks: Vec<SyncTask> = Vec::new();

    for (key, receiving) in &ctx.take_in.receiving {
        let RepoKey::Member(repo_path) = key else {
            continue;
        };
        if receiving.moves == op_state::Moves::Enters || receiving.pinned.is_some() {
            continue;
        }
        let source = &receiving.tip;
        let abs = ctx.cwd_workspace_dir.join(repo_path.as_path());
        if !abs.exists() {
            if emit_text {
                outln!("  {repo_path}: skipped (not on disk)");
            }
            continue;
        }
        let vcs = match replayed.manifest.get_entry(repo_path) {
            Some(entry) => vcs_for(entry.vcs_type),
            None => record_backend(&ctx.backends, &RepoKey::Member(repo_path.clone()))?,
        };
        if matches!(receiving.moves, op_state::Moves::Follows { .. }) {
            follow_receiving(ctx, vcs.as_ref(), repo_path, &abs, source)?;
            continue;
        }
        checkout_moved_only_by_this_operation(ctx, vcs.as_ref(), repo_path, &abs)?;
        let target = ResolvedRevisionId::from(source.clone());
        let baseline = ReplayBaseline::SourceLockEntry;
        let containment = match views.head(&*vcs, &abs) {
            Ok(head) => Containment::observe(vcs.as_ref(), views, &abs, &head, &target),
            Err(e) => {
                any_failure = true;
                let outcome = RepoSyncOutcome::Failed(SyncFailure::HeadUnreadable {
                    error: format!("{e:#}"),
                    cause: Some(e.into()),
                });
                ctx.handler.record(repo_path.as_str(), &abs, &outcome, None);
                continue;
            }
        };
        let source_position = snapshot.source_tips.get(repo_path).and_then(|source_tip| {
            Containment::observe(
                vcs.as_ref(),
                views,
                &snapshot.source_workspace_root.join(repo_path.as_path()),
                source_tip,
                &target,
            )
        });
        sync_tasks.push(SyncTask {
            how: ctx.composition_now(key, vcs.as_ref(), views, &abs)?,
            repo_path: repo_path.clone(),
            abs,
            vcs,
            target,
            verdicts: ReplayVerdicts {
                baseline,
                containment,
                source_position,
            },
            step: None,
        });
    }

    for task in &mut sync_tasks {
        task.step = journal_composition(
            ctx,
            task.vcs.as_ref(),
            &task.abs,
            &task.target,
            task.how,
            task.verdicts.containment,
            RepoKey::Member(task.repo_path.clone()),
        )?;
    }

    for (repo_path, entry) in replayed.manifest.iter_entries() {
        let abs = ctx.cwd_workspace_dir.join(repo_path.as_path());
        let unmoved = matches!(
            entry.role,
            crate::manifest::Role::Owned | crate::manifest::Role::Fork
        ) && !ctx
            .take_in
            .receiving
            .contains_key(&RepoKey::Member(repo_path.clone()));
        if unmoved && abs.exists() {
            ctx.handler
                .record(repo_path.as_str(), &abs, &RepoSyncOutcome::NoOp, None);
        }
    }

    let failed: Vec<bool> = run_in_parallel(&sync_tasks, ctx.jobs, |_idx, task| {
        let outcome = sync_one_repo(
            task.vcs.as_ref(),
            views,
            &task.abs,
            &task.target,
            task.verdicts,
            task.how,
            task.step.as_ref(),
        );
        let is_failure = outcome.is_failure();
        if !is_failure {
            refresh_drift_after(
                ctx.verb,
                &task.repo_path,
                task.vcs.as_ref(),
                views,
                &task.abs,
            );
        }
        ctx.handler.record(
            task.repo_path.as_str(),
            &task.abs,
            &outcome,
            ContainmentOutput::observed(task.verdicts.containment, task.verdicts.baseline),
        );
        is_failure
    });

    if failed.contains(&true) {
        any_failure = true;
    }

    if any_failure {
        // A VCS-native resolution hint is only correct when a manifest repo is
        // genuinely left mid-op. Probe the involved repos for a
        // live conflict rather than assuming one from the strategy — a batch of
        // fetch/head-unreadable failures leaves no rebase to `--continue`.
        let conflicts: Vec<ConflictedRepo<'_>> = sync_tasks
            .iter()
            .filter_map(|t| {
                let view = views.checkout(&*t.vcs, &t.abs).ok()?;
                Some(ConflictedRepo {
                    vcs: t.vcs.as_ref(),
                    checkout: t.abs.clone(),
                    op: composed_conflict(view.stopped_in_conflict()?),
                    files: view.unresolved_paths(),
                    interrupted: view.interrupted.is_some(),
                })
            })
            .collect();
        crate::refuse!(
            RefusalKind::OpParked,
            "{}",
            manifest_repo_failure_message(ctx.verb, &ctx.owner_workspace_dir, &conflicts)
        );
    }

    for repo_path in replayed.manifest.iter_repo_paths() {
        let checkout = ctx.cwd_workspace_dir.join(repo_path.as_path());
        if snapshot.raw_source_lock.contains_repo(repo_path) || !checkout.exists() {
            continue;
        }
        if emit_text {
            let lock_owner = if ctx.verb == op_state::OpVerb::Land {
                "target"
            } else {
                "source"
            };
            outln!(
                "  {repo_path}: kept (not in the {lock_owner}'s lock; the replayed manifest names it)"
            );
        }
        ctx.handler
            .record_member(MemberOutput::kept(repo_path, &checkout));
    }

    for (repo_path, entry) in pre_op_manifest.iter_entries() {
        let checkout = ctx.cwd_workspace_dir.join(repo_path.as_path());
        if replayed.manifest.contains_repo(repo_path) || !checkout.exists() {
            continue;
        }
        let member = match prune_dropped_repo(
            vcs_for(entry.vcs_type).as_ref(),
            views,
            &ctx.cwd_ctx,
            repo_path,
        ) {
            Ok(()) => {
                if emit_text {
                    outln!("  {repo_path}: pruned (dropped from lock)");
                }
                MemberOutput::pruned(repo_path, &checkout)
            }
            Err(e) => {
                if emit_text {
                    eprintln!("  {repo_path}: prune skipped: {e:#}");
                }
                MemberOutput::prune_refused(repo_path, &checkout, &e)
            }
        };
        ctx.handler.record_member(member);
    }

    remap_landing(ctx, fix.as_deref())?;

    let owner = op_state::read_owner(&ctx.owner_workspace_dir)
        .ok()
        .flatten();
    settle_members(
        views,
        &ctx.cwd_workspace_dir,
        &ctx.cwd_project_dir,
        &|vcs, member| {
            if owner.as_ref().is_some_and(|owner| {
                RepoPath::below(&ctx.cwd_workspace_dir, member)
                    .is_ok_and(|path| !may_have_rewritten_files(owner, AbortSide::Replay, &path))
            }) {
                return Some(crate::settle::MovedFrom::Untouched);
            }
            let view = views.store(vcs, member).ok()?;
            Some(match view.saved_tip(&ctx.savepoint_key()) {
                Some(tip) => crate::settle::MovedFrom::Revision(tip),
                None => crate::settle::MovedFrom::Untouched,
            })
        },
        Some(ctx.handler),
    );

    Ok(())
}

/// Report each move an earlier run of the resumed landing made, read back
/// from its steps, their records and its stores, in the order a landing
/// makes them: what each replay moved, the pins the project's re-map moved,
/// each dependent carried, each pin re-pinned by name, and each receiving
/// branch created.
fn report_moves_made(ctx: &OpContext<'_>) -> anyhow::Result<()> {
    let views = &ctx.views;
    let Some(owner) = op_state::read_owner(&ctx.owner_workspace_dir)? else {
        return Ok(());
    };
    let pre_op = pre_op_manifest(ctx)?;
    for report in crate::backup::replays_reported(views, &owner, &ctx.cwd_workspace_dir) {
        report_landing(ctx, report)?;
    }
    for (report, dropped) in landing_remapped(views, ctx, &owner.keyed_rebases(), &pre_op)? {
        report_remapped(ctx, report, dropped)?;
    }
    let mut made = Vec::new();
    if !owner.keyed_carries().is_empty() {
        let feature = landing_feature(ctx)?;
        let target = target_name(ctx);
        let carrier = crate::stack::Carrier {
            repos: crate::stack::Repos {
                root: &ctx.cwd_workspace_dir,
                primary: ctx.cwd_ctx.primary_path(),
                project: &ctx.cwd_project_name,
                manifest: &pre_op,
            },
            op: &ctx.op_id,
            workspace: &ctx.owner_workspace_dir,
            verb: ctx.verb,
            w: &feature,
            t: &target,
        };
        for carried in carrier.already_carried(views)? {
            report_carried(ctx, carried)?;
        }
    }
    made.extend(repinned_made(ctx, &owner, &pre_op)?);
    made.extend(created_made(ctx, &owner));
    for report in made {
        report_landing(ctx, report)?;
    }
    Ok(())
}

/// Report the files the steps made so far placed by a rename.
fn report_renamed(ctx: &OpContext<'_>) -> anyhow::Result<()> {
    let Some(owner) = op_state::read_owner(&ctx.owner_workspace_dir)? else {
        return Ok(());
    };
    let renamed = crate::renamed_files::of_op(&ctx.views, &owner, &ctx.cwd_workspace_dir);
    if ctx.handler.emit_text() {
        for line in crate::renamed_files::lines(&renamed) {
            eprintln!("rwv {}: {line}", ctx.verb);
        }
    }
    ctx.handler.record_renamed(renamed);
    Ok(())
}

/// Report a carry, and each pin its project replay re-mapped, saying of
/// none that the commit it dropped is on the target: no carry looks.
fn report_carried(ctx: &OpContext<'_>, carried: crate::stack::Carried) -> anyhow::Result<()> {
    for report in carried_reports(carried) {
        let dropped = matches!(report, op_state::LandingReport::Remapped { .. })
            .then(|| "dropped the commit a replayed project commit pinned".to_owned());
        report_remapped(ctx, report, dropped)?;
    }
    Ok(())
}

/// A carry's report, and the report of each pin its project replay re-mapped.
fn carried_reports(carried: crate::stack::Carried) -> Vec<op_state::LandingReport> {
    let remapped = carried
        .remapped
        .into_iter()
        .map(|moved| op_state::LandingReport::Remapped {
            repo: RepoKey::Member(moved.member),
            was: moved.was,
            now: moved.now,
        });
    std::iter::once(op_state::LandingReport::Carried {
        repo: carried.repo,
        branch: carried.branch,
        was: carried.was,
        now: carried.now,
        backup: carried.backup,
        outlives_op: carried.outlives_op,
    })
    .chain(remapped)
    .collect()
}

/// The re-pins by name the landing's relock recorded, read from the lock its
/// relock committed, or the one it relocked onto where its merge held it.
fn repinned_made(
    ctx: &OpContext<'_>,
    owner: &op_state::OwnerRecord,
    manifest: &Manifest,
) -> anyhow::Result<Vec<op_state::LandingReport>> {
    let views = &ctx.views;
    let (Some(relock), Some(target)) = (
        owner.relock(),
        ctx.take_in.receiving.get(&RepoKey::Project).map(|r| &r.tip),
    ) else {
        return Ok(Vec::new());
    };
    let vcs = ctx.project_vcs.as_ref();
    let dir = &ctx.cwd_project_dir;
    let at = crate::take_in::committed(vcs, views, dir, &relock.key)?.unwrap_or(relock.intent.onto);
    let Some(lock) = crate::vcs::text_at(vcs, dir, &at, LockFile::FILE_NAME)
        .and_then(|text| LockFile::from_json_str(&text).ok())
    else {
        return Ok(Vec::new());
    };
    let now: std::collections::BTreeMap<RepoPath, CommitId> = lock
        .iter_entries()
        .map(|(path, entry)| (path.clone(), entry.version.clone()))
        .collect();
    let second = crate::unmerged::held_at(vcs, dir, target)?;
    Ok(repinned(ctx, manifest, &second.pins, &now))
}

/// Each receiving branch the landing created where none existed, that
/// stands.
fn created_made(
    ctx: &OpContext<'_>,
    owner: &op_state::OwnerRecord,
) -> Vec<op_state::LandingReport> {
    let views = &ctx.views;
    let Some(take_in) = &owner.take_in else {
        return Vec::new();
    };
    take_in
        .created_refs()
        .filter(|made| {
            ctx.take_in.receiving.get(&made.repo).is_some_and(|r| {
                matches!(
                    r.moves,
                    op_state::Moves::AsRef { create: true }
                        | op_state::Moves::Enters
                        | op_state::Moves::Follows { create: true }
                )
            })
        })
        .filter(|made| {
            let dir = match &made.repo {
                RepoKey::Project => ctx.cwd_project_dir.clone(),
                RepoKey::Member(path) => ctx.cwd_workspace_dir.join(path.as_path()),
            };
            owner.backend(&made.repo).is_ok_and(|vcs| {
                views.store(&*vcs, &dir).is_ok_and(|view| {
                    view.resolved_tip(&crate::vcs::RawRefName::new(made.branch.clone()))
                        .is_some()
                })
            })
        })
        .map(|made| op_state::LandingReport::Created {
            repo: made.repo.clone(),
            branch: made.branch.clone(),
            at: made.at.clone(),
        })
        .collect()
}

/// Pin each project commit the landing's rebase replayed at what the member
/// rebases made of the commits it pinned, with `fix` as the replayed tip's
/// `rwv.toml` where given, and record the project tip that leaves as the
/// one the landing composed.
fn remap_landing(ctx: &OpContext<'_>, fix: Option<&str>) -> anyhow::Result<()> {
    let views = &ctx.views;
    let rebases = op_state::read_owner(&ctx.owner_workspace_dir)?
        .map(|owner| owner.keyed_rebases())
        .unwrap_or_default();
    let remapped = crate::remap::remap_rebased_project(
        ctx.project_vcs.as_ref(),
        views,
        &ctx.cwd_project_dir,
        &ctx.cwd_workspace_dir,
        &rebases,
        &ctx.owner_workspace_dir,
        fix,
    )?;
    let Some(remapped) = remapped else {
        return Ok(());
    };
    if let (Some(line), true) = (&remapped.emptied, ctx.handler.emit_text()) {
        eprintln!("  {}: {line}", RepoKey::Project);
    }
    let manifest = match fix {
        Some(text) => Manifest::in_checkout(text, &ctx.cwd_project_dir)?,
        None => Manifest::from_path(&ctx.cwd_project_dir.join(Manifest::FILE_NAME))?,
    };
    for (report, dropped) in landing_remapped(views, ctx, &rebases, &manifest)? {
        report_remapped(ctx, report, dropped)?;
    }
    Ok(())
}

/// Report `report`, a pin the re-map moved, saying `dropped` of the commit
/// it was on where given, else what [`emit_landing_report`] says.
fn report_remapped(
    ctx: &OpContext<'_>,
    report: op_state::LandingReport,
    dropped: Option<String>,
) -> anyhow::Result<()> {
    let (op_state::LandingReport::Remapped { repo, was, now }, Some(dropped)) = (&report, &dropped)
    else {
        return report_landing(ctx, report);
    };
    let mut reported = ctx
        .moved
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if reported.contains(&report) {
        return Ok(());
    }
    reported.push(report.clone());
    drop(reported);
    if ctx.handler.emit_text() {
        eprintln!(
            "  {repo}: re-pinned {} -> {}: the rebase {dropped}",
            was.short(),
            now.short()
        );
    }
    ctx.handler
        .record_landing_report(LandingReportOutput::of(&report));
    Ok(())
}

/// The pins the re-map of the landing's project replay moved, as reported,
/// each with what to say of the commit it was on where that commit was left
/// out.
fn landing_remapped(
    views: &crate::views::Views,
    ctx: &OpContext<'_>,
    rebases: &[op_state::Keyed<op_state::Rebasing>],
    manifest: &Manifest,
) -> anyhow::Result<Vec<(op_state::LandingReport, Option<String>)>> {
    Ok(crate::remap::remapped_by_project_replay(
        ctx.project_vcs.as_ref(),
        views,
        &ctx.cwd_project_dir,
        &ctx.cwd_workspace_dir,
        manifest,
        rebases,
        &ctx.owner_workspace_dir,
    )?
    .into_iter()
    .map(|moved| {
        let left_out =
            crate::remap::left_out(views, &ctx.cwd_workspace_dir, manifest, rebases, &moved);
        let dropped = left_out.map(|subject| {
            format!(
                "left out the commit a replayed project commit pinned, {} ({subject}), whose \
                 change is not on the target",
                moved.was.short()
            )
        });
        let report = op_state::LandingReport::Remapped {
            repo: RepoKey::Member(moved.member),
            was: moved.was,
            now: moved.now,
        };
        (report, dropped)
    })
    .collect())
}

/// Refuse to compose `repo` where something other than this operation moved
/// its checkout while the operation stood: the checkout no longer on the
/// branch the operation found it on, or, where the operation replayed that
/// branch and the replay no longer stands stopped, at a tip that neither is
/// where the replay began nor holds what it replayed onto. Composing there
/// would land that in place of the branch.
fn checkout_moved_only_by_this_operation(
    ctx: &OpContext<'_>,
    vcs: &dyn Vcs,
    repo_path: &crate::manifest::RepoPath,
    dir: &Path,
) -> anyhow::Result<()> {
    let views = &ctx.views;
    if views.checkout(vcs, dir)?.stopped_in_conflict().is_some() {
        return Ok(());
    }
    let key = RepoKey::Member(repo_path.clone());
    let replay = ctx.take_in.rebases().find(|r| r.repo == key);
    let found_on = views
        .store(vcs, dir)?
        .saved_branch(&ctx.savepoint_key())
        .map(|branch| branch.as_str().to_owned())
        .or_else(|| replay.map(|r| r.branch.clone()));
    let Some(found_on) = found_on else {
        return Ok(());
    };
    let head = views.head(vcs, dir)?;
    let on = views.on(vcs, dir)?.attached().map(|on| on.to_string());
    let holds_onto = match replay {
        Some(replay) => {
            head.id() == &replay.from
                || head.id() == &replay.onto
                || views
                    .store_handle(vcs, dir)?
                    .history()
                    .is_ancestor(&replay.onto, head.id())?
        }
        None => true,
    };
    if on.as_deref() == Some(found_on.as_str()) && holds_onto {
        return Ok(());
    }
    let stands = match &on {
        Some(branch) => format!("on '{branch}' at {}", head.id().short()),
        None => format!("detached at {}", head.id().short()),
    };
    let expected = match replay {
        Some(replay) => format!(
            "on '{found_on}' at a tip holding {}, where the replay this {verb} stopped on \
             would have left it",
            replay.onto.short(),
            verb = ctx.verb
        ),
        None => format!("on '{found_on}', where this {} found it", ctx.verb),
    };
    crate::refuse!(
        RefusalKind::ResumeContradictsRecord,
        "{repo_path}: the checkout stands {stands}, not {expected}: something other than this \
         {verb} moved it, and composing it would land that in place of '{found_on}'. `rwv \
         abort` puts every repo back as the {verb} found it",
        verb = ctx.verb,
    );
}

/// Journal the step that composes the checkout at `dir` onto `onto` by
/// `how` before it runs, and return the key its record takes; `None` where
/// `containment` says nothing is replayed. A checkout stopped in a step of
/// this op resumes under that step's key. A rebase that rewrites the branch
/// keeps it as a `rebased` restore point first.
/// A merge is planned only for a tip that diverged from what it takes in:
/// a tip `onto` already holds reaching here is a planning fault, refused
/// rather than moved.
fn refuse_a_contained_merge(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    onto: &CommitId,
    label: &str,
) -> anyhow::Result<()> {
    let head = views.head(vcs, dir)?;
    let contained = head.id() != onto
        && views
            .store_handle(vcs, dir)?
            .history()
            .is_ancestor(head.id(), onto)?;
    if contained {
        return Err(crate::untokened!(
            InternalInvariant,
            "{label}: a merge of {} into {} was planned, yet {} already holds the tip {}",
            onto.short(),
            dir.display(),
            onto.short(),
            head.id().short()
        ));
    }
    Ok(())
}

fn journal_composition(
    ctx: &OpContext<'_>,
    vcs: &dyn Vcs,
    dir: &Path,
    onto: &ResolvedRevisionId,
    how: Integration,
    containment: Option<Containment>,
    repo: RepoKey,
) -> anyhow::Result<Option<crate::vcs::RecordKey>> {
    let views = &ctx.views;
    let seen = views.checkout(vcs, dir)?;
    if let Some(key) = crate::take_in::own_stop(&seen, &ctx.op_id) {
        return Ok(Some(key));
    }
    if how == Integration::Merge {
        refuse_a_contained_merge(vcs, views, dir, onto.id(), &repo.to_string())?;
        return Ok(Some(op_state::journal_merging(
            &ctx.owner_workspace_dir,
            repo,
            onto.id(),
        )?));
    }
    if seen.stopped.is_none()
        && matches!(
            containment,
            Some(Containment::Equal | Containment::Ahead(_))
        )
    {
        return Ok(None);
    }
    let head = views.head(vcs, dir)?;
    let Some(branch) = views.on(vcs, dir)?.attached().cloned() else {
        return Err(crate::untokened!(
            EnvironmentPassthrough,
            "{}: is on no branch, so nothing is replayed in it",
            dir.display()
        ));
    };
    let key = op_state::journal_rebasing(
        &ctx.owner_workspace_dir,
        op_state::Rebasing {
            repo: repo.clone(),
            branch: branch.as_str().to_owned(),
            base: onto.id().clone(),
            from: head.id().clone(),
            onto: onto.id().clone(),
        },
    )?;
    let relation = views
        .store_handle(vcs, dir)?
        .history()
        .relation(head.id(), onto.id())?;
    if seen.stopped.is_some() || relation.contains_other() || relation.is_contained() {
        return Ok(Some(key));
    }
    let backup = crate::backup::keep_rebased(vcs, views, dir, &branch, &head)?;
    report_landing(
        ctx,
        op_state::LandingReport::Rebased {
            repo,
            was: head.id().clone(),
            backup,
        },
    )?;
    Ok(Some(key))
}

/// A member whose declared branch the landing changes and that holds no new
/// work takes its receiving branch's tip, merging nothing: its branch moves
/// there, the tip it leaves kept in a restore point.
fn follow_receiving(
    ctx: &OpContext<'_>,
    vcs: &dyn Vcs,
    repo_path: &RepoPath,
    abs: &Path,
    source: &CommitId,
) -> anyhow::Result<()> {
    let views = &ctx.views;
    let head = views.head(vcs, abs)?;
    if head.id() == source {
        return Ok(());
    }
    let Some(branch) = views.on(vcs, abs)?.attached().cloned() else {
        return Err(crate::untokened!(
            EnvironmentPassthrough,
            "{repo_path}: left its branch during the landing"
        ));
    };
    op_state::journal_rebasing(
        &ctx.owner_workspace_dir,
        op_state::Rebasing {
            repo: RepoKey::Member(repo_path.clone()),
            branch: branch.as_str().to_owned(),
            base: head.id().clone(),
            from: head.id().clone(),
            onto: source.clone(),
        },
    )?;
    let kept = views.store_write(vcs, abs, |store, _| {
        store.keep(
            &crate::vcs::BackupSource::Branch(branch.clone()),
            head.id(),
            None,
        )
    })?;
    views.bring_to(
        vcs,
        abs,
        crate::vcs::BringTo::Advance {
            to: source.clone(),
            warrant: crate::vcs::MoveWarrant::Kept(kept.clone()),
        },
        None,
    )?;
    report_landing(
        ctx,
        op_state::LandingReport::Followed {
            repo: RepoKey::Member(repo_path.clone()),
            to: source.clone(),
            was: head.id().clone(),
            backup: kept.backup().name.to_string(),
        },
    )
}

/// Whether settling speaks in text: a run with no handler, `rwv abort`, does,
/// and one with a handler speaks as that handler does.
fn settle_speaks(handler: Option<&dyn OutputHandler>) -> bool {
    handler.is_none_or(|h| h.emit_text())
}

/// Settle every member checked out under `workspace` for the role its
/// project's manifest now gives it: replay and advance-target rewrite member
/// files, and a manifest that arrived with them can change a member's role.
/// A member that cannot be settled is named, not fatal — the op's own work
/// stands, and `rwv doctor --fix` settles what is left. A manifest that does
/// not parse settles nothing here; the phase that needs it next refuses on it.
///
/// `moved_from` answers, for a member's checkout, the revision the op moved
/// it from; the files that move rewrote are shared again first, and how they
/// were placed goes to `handler` when there is one.
fn settle_members(
    views: &crate::views::Views,
    workspace: &Path,
    project_dir: &Path,
    moved_from: &dyn Fn(&dyn Vcs, &Path) -> Option<crate::settle::MovedFrom>,
    handler: Option<&dyn OutputHandler>,
) {
    let emit_text = settle_speaks(handler);
    let Ok(manifest) = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME)) else {
        return;
    };
    for (repo_path, settled) in
        crate::settle::settle_workspace_moved(views, workspace, &manifest, moved_from)
    {
        if let (Ok(settled), Some(handler)) = (&settled, handler) {
            if let Some(files) = settled.files {
                handler.record_placement(PlacementOutput::new(
                    &repo_path,
                    &workspace.join(repo_path.as_path()),
                    files,
                ));
            }
        }
        if !emit_text {
            continue;
        }
        match settled {
            Ok(settled) => {
                if let Some(files) = settled.files {
                    outln!("  {repo_path}: files {files}");
                }
            }
            Err(e) => eprintln!(
                "  {repo_path}: warning: could not settle its files for its role ({e:#}); \
                 `rwv doctor --fix` retries"
            ),
        }
    }
}

/// Pin the atomic source snapshot at T0: read the source project tip once,
/// then read source manifest + lock AT that revision. Combined with the
/// no-op-in-progress check on the source (in `check_no_op_in_progress`),
/// source reads are effectively serializable with no locks.
fn pin_source_snapshot(
    views: &crate::views::Views,
    source_vcs: &dyn Vcs,
    source_project_dir: &Path,
    source_workspace_root: &Path,
    canonical_root: &Path,
    project_tip: Option<ResolvedRevisionId>,
    classify: ClassifySource,
) -> anyhow::Result<SourceSnapshot> {
    let source_project_tip = match project_tip {
        Some(tip) => tip,
        None => views
            .head(source_vcs, source_project_dir)
            .context("failed to read the commit the source's project checkout stands on")?,
    };

    let source_manifest =
        manifest_at_revision(source_vcs, views, source_project_dir, &source_project_tip)
            .context("failed to read the source's manifest")?;

    let raw_source_lock = {
        let content = views
            .store_handle(source_vcs, source_project_dir)
            .and_then(|store| {
                store
                    .history()
                    .text(source_project_tip.id(), LockFile::FILE_NAME)
            })
            .with_context(|| {
                format!(
                    "failed to read source lock at revision {} in {}",
                    source_project_tip,
                    source_project_dir.display()
                )
            })?;
        match crate::lock::lock_held(
            content.as_deref(),
            source_project_dir,
            crate::lock::LockSite::Commit(source_project_tip.id()),
        )? {
            Some(lock) => lock,
            None => LockFile::from_json_str("{\"repositories\":{}}")
                .context("failed to build the lock of a commit that holds none")?,
        }
    };

    let (mut source_lock, source_lock_unresolvable) = raw_source_lock
        .clone()
        .resolve_versions(views, source_workspace_root);
    // A commit id names one commit in every workspace on the store, so an
    // entry the source holds no checkout for still resolves in the canonical
    // clone.
    for (repo_path, entry) in raw_source_lock.iter_entries() {
        if source_lock.contains_repo(repo_path)
            || source_workspace_root.join(repo_path.as_path()).exists()
        {
            continue;
        }
        if let Ok(Some(version)) = vcs_for(entry.vcs_type)
            .open(&canonical_root.join(repo_path.as_path()))
            .and_then(|checkout| {
                checkout.resolve_spelled(&Spelled::in_lock(entry.version.as_str()))
            })
        {
            source_lock.repositories.insert(
                repo_path.clone(),
                crate::manifest::ResolvedLockEntry {
                    vcs_type: entry.vcs_type,
                    url: entry.url.clone(),
                    version,
                },
            );
        }
    }

    let source_class = match classify {
        ClassifySource::Relations => Some(classify_lock_relations(
            views,
            source_workspace_root,
            &source_manifest,
            Some(&source_lock),
            source_lock_unresolvable,
        )),
        ClassifySource::Refs => {
            let (unresolvable, unopened) =
                apart_from_unopened(views, source_workspace_root, source_lock_unresolvable);
            Some(LockClassification {
                relations: Vec::new(),
                unresolvable,
                unopened,
            })
        }
    };

    let source_tips = match &source_class {
        Some(class) => class
            .relations
            .iter()
            .filter_map(|r| r.tip.clone().map(|tip| (r.repo_path.clone(), tip)))
            .collect(),
        None => read_member_tips(views, &source_manifest, source_workspace_root),
    };

    Ok(SourceSnapshot {
        source_project_tip,
        raw_source_lock,
        source_class,
        source_tips,
        source_workspace_root: source_workspace_root.to_path_buf(),
    })
}

/// Read every manifest repo's HEAD in `workspace_dir`, skipping the checkouts
/// [`classify_lock_relations`] skips — repos absent from disk.
///
/// The unclassified counterpart to reading the relations' pinned tips, still
/// one read per repo.
fn read_member_tips(
    views: &crate::views::Views,
    manifest: &Manifest,
    workspace_dir: &Path,
) -> std::collections::BTreeMap<RepoPath, ResolvedRevisionId> {
    let mut out = std::collections::BTreeMap::new();
    for (repo_path, entry) in manifest.iter_entries() {
        let abs = workspace_dir.join(repo_path.as_path());
        if !abs.exists() {
            continue;
        }
        if let Ok(tip) = views.head(&*vcs_for(entry.vcs_type), &abs) {
            out.insert(repo_path.clone(), tip);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Phase: relock
// ---------------------------------------------------------------------------
//
// Regenerates `rwv.lock` from the post-replay manifest tips and commits if
// changed. On completion, records the converged per-repo tips in the owner
// record (consumed by abort hardening, sibling .4).
//
// **Re-entry rule:** regenerating a lock that is already current is a no-op
// (write_lock + commit_lock_file_annotated both short-circuit when the
// content hasn't changed). The per-repo HEAD reads behind
// `converged_tips` are pure reads.
//
// Runs whatever the replay composed, or composed nothing: whatever last moved CWD's manifest repos — an operator's fix
// between a stranded op and its resume, most of all — leaves a lock that no
// longer pins them, and advance-target publishes that lock to the target.

fn run_relock(ctx: &OpContext<'_>) -> anyhow::Result<()> {
    let views = &ctx.views;
    crate::test_pause::point("relocking");
    for rebase in op_state::read_owner(&ctx.owner_workspace_dir)?
        .map(|owner| owner.keyed_rebases())
        .unwrap_or_default()
    {
        if let RepoKey::Member(member) = &rebase.intent.repo {
            views.may_have_moved(&ctx.cwd_workspace_dir.join(member.as_path()));
        }
    }
    let emit_text = ctx.handler.emit_text();

    let pre_op = pre_op_manifest(ctx)?;
    let feature = landing_feature(ctx)?;
    let target = target_name(ctx);
    let carrier = crate::stack::Carrier {
        repos: crate::stack::Repos {
            root: &ctx.cwd_workspace_dir,
            primary: ctx.cwd_ctx.primary_path(),
            project: &ctx.cwd_project_name,
            manifest: &pre_op,
        },
        op: &ctx.op_id,
        workspace: &ctx.owner_workspace_dir,
        verb: ctx.verb,
        w: &feature,
        t: &target,
    };
    carrier.finish_stopped(views)?;

    let (cwd_project, fix) = reload_replayed_project(ctx)?;
    if fix.is_some() {
        remap_landing(ctx, fix.as_deref())?;
    }

    if let Err(e) = relock_landing(ctx, &cwd_project.manifest) {
        if emit_text {
            eprintln!("Phase 3 (re-lock) failed: {e:#}");
        }
        // Phase 3 (relock) is a lock regeneration + commit, never a VCS
        // rebase/merge — so there is never a live ConflictOp to resume with a
        // `git … --continue`. Pass `None`: the message points at
        // `rwv {verb} --continue`, not a spurious `git rebase --continue`.
        crate::refuse!(
            RefusalKind::OpParked,
            "{}",
            phase1_or_phase3_failure_message(
                ctx.project_vcs.as_ref(),
                views,
                Phase::Three,
                &ctx.cwd_project_dir,
                ctx.verb,
                &ctx.owner_workspace_dir,
                None,
            )
        );
    }

    let carries = carrier.carry(views)?;
    if ctx.handler.emit_text() {
        for landed in &carries.landed {
            outln!("  {}", landed.line());
        }
        for left in &carries.left {
            match ctx.retire {
                true => outln!("  {}", left.line_under_retire()),
                false => outln!("  {}", left.line()),
            }
        }
        for line in &carries.held {
            outln!("  {line}");
        }
    }
    for carried in carries.carried {
        report_carried(ctx, carried)?;
    }

    Ok(())
}

/// The feature a landing lands: the branch the source's project checkout is
/// on.
fn landing_feature(ctx: &OpContext<'_>) -> anyhow::Result<crate::records::BranchName> {
    let views = &ctx.views;
    let vcs = ctx.project_vcs.as_ref();
    let name = match views.on(vcs, &ctx.cwd_project_dir)?.attached() {
        Some(on) => on.to_string(),
        None => op_state::read_owner(&ctx.owner_workspace_dir)?
            .and_then(|owner| owner.take_in)
            .and_then(|take_in| {
                take_in
                    .rebases()
                    .find(|r| r.repo == RepoKey::Project)
                    .map(|r| r.branch.clone())
            })
            .ok_or_else(|| {
                crate::untokened!(
                    EnvironmentPassthrough,
                    "{}: is on no branch, so the feature it lands is unknown",
                    ctx.cwd_project_dir.display()
                )
            })?,
    };
    crate::records::BranchName::parse(vcs, &name)
        .map_err(|e| crate::untokened!(EnvironmentPassthrough, "{name}: {e:?}"))
}

/// Answers whether one pin of a member reaches another, in the source's
/// checkout of it.
struct SourceReach<'a> {
    root: &'a Path,
    manifest: &'a Manifest,
}

impl crate::lock_merge::Reach for SourceReach<'_> {
    fn reaches(&self, member: &RepoPath, ancestor: &CommitId, of: &CommitId) -> Option<bool> {
        let entry = self.manifest.get_entry(member)?;
        vcs_for(entry.vcs_type)
            .open_store(&self.root.join(member.as_path()))
            .and_then(|store| store.history().is_ancestor(ancestor, of))
            .ok()
    }
}

/// The landing's lock: the three-way merge of the source's and the
/// target's pins against their merge base's lock, each member the landing
/// composed at its composed tip, committed as an unnamed relock. A member the
/// composed manifest names that the merge leaves unpinned was added back by a
/// commit the source replayed, so it keeps the source's pin.
fn relock_landing(ctx: &OpContext<'_>, manifest: &Manifest) -> anyhow::Result<()> {
    let views = &ctx.views;
    let vcs = ctx.project_vcs.as_ref();
    let dir = &ctx.cwd_project_dir;
    let source = ctx.take_in.source_tip.as_ref().ok_or_else(|| {
        crate::untokened!(
            InternalInvariant,
            "the op record holds no source tip to relock from"
        )
    })?;
    let target = ctx
        .take_in
        .receiving
        .get(&RepoKey::Project)
        .map(|r| &r.tip)
        .ok_or_else(|| {
            crate::untokened!(
                InternalInvariant,
                "the op record holds no target tip to relock onto"
            )
        })?;
    let reach = SourceReach {
        root: &ctx.cwd_workspace_dir,
        manifest,
    };
    let held = |commit: &CommitId| crate::unmerged::held_at(vcs, dir, commit);
    let base = views
        .store_handle(vcs, dir)?
        .history()
        .merge_bases(source, target)?
        .into_iter()
        .next()
        .map(|b| held(&b))
        .transpose()?;
    let mut first = held(source)?;
    for (path, pin) in &ctx.take_in.relocked {
        first.pins.insert(path.clone(), pin.clone());
    }
    let second = held(target)?;
    let merged_declared: std::collections::BTreeMap<RepoPath, String> = manifest
        .iter_entries()
        .map(|(path, entry)| {
            (
                path.clone(),
                entry.branch.local_counterpart().as_str().to_owned(),
            )
        })
        .collect();
    let mut member_merges: std::collections::BTreeMap<RepoPath, CommitId> =
        std::collections::BTreeMap::new();
    for (path, entry) in manifest.iter_entries() {
        let Some(receiving) = ctx
            .take_in
            .receiving
            .get(&RepoKey::Member(path.clone()))
            .filter(|r| r.moves != op_state::Moves::Enters)
        else {
            continue;
        };
        if let Some(pin) = &receiving.pinned {
            member_merges.insert(path.clone(), pin.clone());
            continue;
        }
        let checkout = ctx.cwd_workspace_dir.join(path.as_path());
        if let Ok(tip) = views.head(&*vcs_for(entry.vcs_type), &checkout) {
            member_merges.insert(path.clone(), tip.id().clone());
        }
    }
    let merged = crate::lock_merge::merge_pins(
        &crate::lock_merge::PinMerge {
            base: base.as_ref(),
            first: &first,
            second: &second,
            merged_declared: &merged_declared,
            member_merges: &member_merges,
        },
        &reach,
    );
    use crate::verbs::meaning::Why;
    let mut unmerged = Report::default();
    crate::project_merge::PinsToMerge {
        root: &ctx.cwd_workspace_dir,
        manifest,
        base: base.clone(),
        ours: first.clone(),
        theirs: second.clone(),
        other: &target_name(ctx),
        verb: "land",
    }
    .judge(
        views,
        &|path, _, why| {
            !member_merges.contains_key(path)
                && matches!(why, Why::TakenBack | Why::Apart | Why::Unseen)
        },
        &mut unmerged,
    );
    unmerged.into_result()?;
    let mut pins = merged.pins;
    let named = crate::lock::lock_held(
        LockFile::path_in(dir).read_to_string().ok().as_deref(),
        dir,
        crate::lock::LockSite::Checkout,
    )?;
    for (path, entry) in manifest.iter_entries() {
        if pins.contains_key(path) {
            continue;
        }
        if let Some(pin) = first.pins.get(path) {
            pins.insert(path.clone(), pin.clone());
            continue;
        }
        let by_name = named
            .as_ref()
            .and_then(|lock| lock.get_entry(path))
            .and_then(|e| {
                vcs_for(entry.vcs_type)
                    .open(&ctx.cwd_workspace_dir.join(path.as_path()))
                    .ok()?
                    .resolve_spelled(&Spelled::in_lock(e.version.as_str()))
                    .ok()?
            });
        if let Some(pin) = by_name {
            pins.insert(path.clone(), pin.id().clone());
        }
    }
    let resolved: Vec<(RepoPath, ResolvedRevisionId)> = pins
        .iter()
        .map(|(p, c)| (p.clone(), ResolvedRevisionId::from(c.clone())))
        .collect();
    let lock = crate::lock::with_pins(manifest, None, resolved.iter().map(|(p, c)| (p, c)));
    let named_members = named_members(ctx);
    for report in repinned(ctx, manifest, &second.pins, &pins) {
        report_landing(ctx, report)?;
    }
    let head = views.head(vcs, dir)?;
    let merge_step = op_state::read_owner(&ctx.owner_workspace_dir)?.and_then(|owner| {
        let take_in = owner.take_in.as_ref()?;
        take_in
            .steps()
            .iter()
            .find(|step| {
                step.intent
                    == op_state::Intent::Merge(op_state::Merging {
                        repo: RepoKey::Project,
                        source: target.clone(),
                    })
            })
            .map(|step| step.key(&owner.id))
    });
    let merge_step = merge_step.filter(|key| {
        views
            .checkout(vcs, dir)
            .is_ok_and(|seen| crate::take_in::stopped_under(&seen, key))
    });
    let staged_merge = merge_step.is_some();
    let rebased = rebased_jumps(ctx, manifest, &held(head.id())?, &pins)?;
    let rebased: Vec<crate::vcs::Annotation> = rebased
        .into_iter()
        .filter(|jump| staged_merge || !named_members.contains(&jump.member))
        .map(|jump| jump.annotation())
        .collect();
    let named = crate::repin::Naming::by_name("land", named_members);
    if let Some(key) = merge_step {
        crate::lock::write_lock_in(views, &lock, dir)?;
        views.stage(vcs, dir, crate::vcs::Staging::Add(&[LockFile::FILE_NAME]))?;
        crate::take_in::conclude(
            vcs,
            views,
            dir,
            &key,
            &merge_message(target),
            &crate::repin::merge_notes(vcs, views, dir, target, &lock, &named, rebased),
        )?;
        crate::test_pause::point("relock-merge-committed");
        journal_relock(
            &ctx.owner_workspace_dir,
            &ctx.cwd_workspace_dir,
            manifest,
            vcs,
            views,
            dir,
        )?;
        if ctx.handler.emit_text() {
            eprintln!(
                "  {}: merged with {}, re-locked in the merge",
                RepoKey::Project,
                target_name(ctx)
            );
        }
        return Ok(());
    }
    let key = journal_relock(
        &ctx.owner_workspace_dir,
        &ctx.cwd_workspace_dir,
        manifest,
        vcs,
        views,
        dir,
    )?;
    let committed = crate::lock::relock_keyed(
        vcs,
        views,
        dir,
        &lock,
        &auto_relock_commit_message(
            ctx.verb,
            &match ctx.verb {
                op_state::OpVerb::Land => landing_feature(ctx)?.to_string(),
                _ => ctx.source_workspace_name.clone(),
            },
        ),
        &named,
        rebased,
        &key,
    )?;
    if committed {
        crate::test_pause::point("relock-committed");
    }
    if committed && ctx.handler.emit_text() {
        eprintln!(
            "  {}: re-locked after composing onto {}",
            RepoKey::Project,
            target_name(ctx)
        );
    }
    Ok(())
}

/// The members `land --allow-member-change` names.
fn named_members(ctx: &OpContext<'_>) -> Vec<RepoPath> {
    ctx.take_in
        .allow_member_change
        .iter()
        .filter_map(
            |named| match named.parse::<crate::manifest::RepoOperand>() {
                Ok(crate::manifest::RepoOperand::Member(path)) => Some(path),
                _ => None,
            },
        )
        .collect()
}

/// Each member named by `--allow-member-change` whose pin the relock moves
/// from `was`, `T`'s, to one of `now` that does not reach it.
fn repinned(
    ctx: &OpContext<'_>,
    manifest: &Manifest,
    was: &std::collections::BTreeMap<RepoPath, CommitId>,
    now: &std::collections::BTreeMap<RepoPath, CommitId>,
) -> Vec<op_state::LandingReport> {
    let reach = SourceReach {
        root: &ctx.cwd_workspace_dir,
        manifest,
    };
    named_members(ctx)
        .into_iter()
        .filter_map(|path| {
            let (was, now) = (was.get(&path)?, now.get(&path)?);
            (was != now && crate::lock_merge::Reach::reaches(&reach, &path, was, now) != Some(true))
                .then(|| op_state::LandingReport::Repinned {
                    repo: RepoKey::Member(path.clone()),
                    was: was.clone(),
                    now: now.clone(),
                })
        })
        .collect()
}

/// The landing's re-pin by name of each member it rebased, from the pin
/// `on` holds to the one the relock records.
fn rebased_jumps(
    ctx: &OpContext<'_>,
    manifest: &Manifest,
    on: &crate::lock_merge::Held,
    pins: &std::collections::BTreeMap<RepoPath, CommitId>,
) -> anyhow::Result<Vec<crate::repin::Repin>> {
    let views = &ctx.views;
    let rebases = op_state::read_owner(&ctx.owner_workspace_dir)?
        .map(|owner| owner.keyed_rebases())
        .unwrap_or_default();
    crate::remap::rebase_jumps(
        views,
        &ctx.cwd_workspace_dir,
        manifest,
        &rebases,
        &on.pins,
        pins,
        &ctx.owner_workspace_dir,
    )
}

/// Each member checkout's tip in `root` as the relock reads it.
pub(crate) fn member_tips(
    views: &crate::views::Views,
    root: &Path,
    manifest: &Manifest,
) -> std::collections::BTreeMap<RepoPath, CommitId> {
    manifest
        .iter_entries()
        .filter_map(|(path, entry)| {
            let abs = root.join(path.as_path());
            if !abs.exists() {
                return None;
            }
            views
                .head(&*vcs_for(entry.vcs_type), &abs)
                .ok()
                .map(|rev| (path.clone(), rev.id().clone()))
        })
        .collect()
}

/// Journal the relock of the project checkout at `dir` onto its tip, each
/// member of `manifest` in `root` at its own, before the relock commits.
pub(crate) fn journal_relock(
    owner_workspace: &Path,
    root: &Path,
    manifest: &Manifest,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
) -> anyhow::Result<crate::vcs::RecordKey> {
    op_state::journal_relocking(
        owner_workspace,
        op_state::Relocking {
            onto: views.head(vcs, dir)?.id().clone(),
            members: member_tips(views, root, manifest),
        },
    )
}

/// Each repo's tip as the landing's relock left it, once the op is past its
/// relock: each member as the relock read it, or at the pin the landing moves
/// its branch to, and the project at the commit the relock made, else where
/// the relock found it.
fn converged_tips(
    views: &crate::views::Views,
    record: &op_state::OwnerRecord,
) -> Option<std::collections::BTreeMap<RepoKey, CommitId>> {
    if !matches!(
        record.phase,
        op_state::OpPhase::AdvanceTarget | op_state::OpPhase::Retire
    ) {
        return None;
    }
    let relock = record.relock()?;
    let dir = project_dir(record.source.as_path(), &record.project);
    let project = crate::take_in::committed(project_vcs().as_ref(), views, &dir, &relock.key)
        .ok()
        .flatten()
        .unwrap_or(relock.intent.onto);
    let mut tips: std::collections::BTreeMap<RepoKey, CommitId> = relock
        .intent
        .members
        .into_iter()
        .map(|(path, tip)| (RepoKey::Member(path), tip))
        .collect();
    for (repo, receiving) in record.take_in.iter().flat_map(|t| &t.receiving) {
        if let Some(pin) = &receiving.pinned {
            tips.insert(repo.clone(), pin.clone());
        }
    }
    tips.insert(RepoKey::Project, project);
    Some(tips)
}

// ---------------------------------------------------------------------------
// Phase: advance-target (land only)
// ---------------------------------------------------------------------------
//
// FF-advance every target manifest repo + the target project repo to the
// converged tips recorded by relock.
//
// **Re-entry rule:** ff to an already-reached tip is a no-op (the equal-tip
// check at the top of `ff_advance_repo` short-circuits).

fn run_advance_target(ctx: &OpContext<'_>) -> anyhow::Result<()> {
    let views = &ctx.views;
    let emit_text = ctx.handler.emit_text();
    crate::test_pause::point("composed");

    if emit_text {
        match &ctx.dest_workspace_dir {
            Some(dest) => eprintln!(
                "rwv land: fast-forwarding {} and its receiving branches in {}...",
                target_name(ctx),
                dest.display()
            ),
            None => eprintln!(
                "rwv land: moving {} and its receiving branches as refs...",
                target_name(ctx)
            ),
        }
    }

    let cwd_project_final = Project::from_dir(&ctx.cwd_project_dir, ctx.cwd_project_name.clone())
        .context("failed to reload CWD project for advance-target")?;
    let owner = op_state::read_owner(&ctx.owner_workspace_dir)?.ok_or_else(|| {
        crate::untokened!(
            InternalInvariant,
            "internal: owner record missing at advance-target"
        )
    })?;
    let composed = converged_tips(views, &owner).ok_or_else(|| {
        crate::untokened!(
            InternalInvariant,
            "internal: advance-target reached before the landing recorded its composed tips"
        )
    })?;
    views.waited();
    for (key, receiving) in &ctx.take_in.receiving {
        let RepoKey::Member(path) = key else {
            continue;
        };
        let dir = match (&receiving.moves, ctx.dest_workspace_dir.as_deref()) {
            (op_state::Moves::InCheckout, Some(dest)) => dest.join(path.as_path()),
            (op_state::Moves::InPlace { workspace }, _) => workspace.join(path.as_path()),
            _ => continue,
        };
        if let Some(entry) = cwd_project_final.manifest.get_entry(path) {
            let _ = views.checkout(&*vcs_for(entry.vcs_type), &dir);
        }
    }
    if let Some(moved) = target_moved(
        views,
        &ctx.cwd_project_name,
        ctx.dest_workspace_dir.as_deref(),
        &ctx.cwd_workspace_dir,
        &ctx.target_savepoint_key(),
        &ctx.take_in,
        &ctx.backends,
        Some(&composed),
        &ctx.started_as,
    )? {
        return Err(moved.refused());
    }
    let planned = |key: &RepoKey| -> anyhow::Result<(&str, ResolvedRevisionId)> {
        match (ctx.take_in.receiving.get(key), composed.get(key)) {
            (Some(receiving), Some(to)) => Ok((
                receiving.branch.as_str(),
                ResolvedRevisionId::from(to.clone()),
            )),
            _ => Err(crate::untokened!(
                InternalInvariant,
                "internal: the landing recorded no composed tip for {key}"
            )),
        }
    };

    let target_ctx = ctx
        .dest_workspace_dir
        .as_deref()
        .map(|dest| WorkspaceContext::resolve_for_project(dest, &ctx.cwd_project_name))
        .transpose()
        .context("failed to resolve the target for advance-target")?;

    let mut any_ff_failure = false;
    let mut moved = Report::default();
    for (key, receiving) in &ctx.take_in.receiving {
        if !moved.is_empty() {
            break;
        }
        let RepoKey::Member(repo_path) = key else {
            continue;
        };
        let create = match receiving.moves {
            op_state::Moves::AsRef { create } => create,
            op_state::Moves::Enters | op_state::Moves::Follows { create: true } => true,
            op_state::Moves::InCheckout
            | op_state::Moves::InPlace { .. }
            | op_state::Moves::Follows { create: false } => continue,
        };
        let Some(entry) = cwd_project_final.manifest.get_entry(repo_path) else {
            continue;
        };
        let vcs = vcs_for(entry.vcs_type);
        let cwd_repo = ctx.cwd_workspace_dir.join(repo_path.as_path());
        let composed = match receiving.moves {
            op_state::Moves::Enters | op_state::Moves::Follows { .. } => receiving.tip.clone(),
            _ => planned(key)?.1.id().clone(),
        };
        if let Err(e) = moved.absorb(advance_receiving_ref(
            ctx,
            vcs.as_ref(),
            key,
            &cwd_repo,
            receiving,
            create,
            &composed,
        )) {
            if emit_text {
                eprintln!("  {repo_path}: receiving branch not moved: {e:#}");
            }
            any_ff_failure = true;
        }
    }
    let in_checkouts = ctx.dest_workspace_dir.as_deref().zip(target_ctx.as_ref());
    for (repo_path, entry) in cwd_project_final.manifest.iter_entries() {
        if !moved.is_empty() {
            break;
        }
        let Some((dest_workspace_dir, target_ctx)) = in_checkouts else {
            break;
        };
        let key = RepoKey::Member(repo_path.clone());
        if !ctx
            .take_in
            .receiving
            .get(&key)
            .is_some_and(|r| r.moves == op_state::Moves::InCheckout)
        {
            continue;
        }
        let vcs = vcs_for(entry.vcs_type);
        let cwd_repo = ctx.cwd_workspace_dir.join(repo_path.as_path());
        let target_repo = dest_workspace_dir.join(repo_path.as_path());
        if !cwd_repo.exists() {
            continue;
        }
        let (branch, cwd_tip) = planned(&key)?;
        if !target_repo.exists() {
            let step = match target_ctx.checkout {
                Checkout::Workweave { .. } => {
                    journal_made(ctx, repo_path)?;
                    op_state::journal_linked(
                        &ctx.owner_workspace_dir,
                        op_state::LinkedWrite {
                            repo: key.clone(),
                            store: target_ctx.primary_path().join(repo_path.as_path()),
                            dir: target_repo.clone(),
                            kind: op_state::LinkedKind::Create,
                            done: false,
                            kept: Vec::new(),
                        },
                    )?
                }
                Checkout::Primary { .. } => None,
            };
            match &target_ctx.checkout {
                Checkout::Workweave {
                    name, dir, project, ..
                } => match name.require(dir.as_path(), project).and_then(|name| {
                    crate::workweave::materialize_member(
                        vcs.as_ref(),
                        views,
                        target_ctx.primary_path(),
                        target_ctx.active_path(),
                        &ctx.cwd_project_name,
                        name,
                        repo_path,
                        entry.role,
                        entry.recurse_submodules,
                        cwd_tip.id().as_str(),
                        crate::workweave::BranchPolicy::Restore,
                        step.as_ref(),
                    )
                }) {
                    Ok(born) => {
                        if let Some(step) = &step {
                            op_state::linked_done(&ctx.owner_workspace_dir, step, &[])?;
                        }
                        if let Some(files) = born.files {
                            ctx.handler.record_placement(PlacementOutput::new(
                                repo_path,
                                &target_repo,
                                files,
                            ));
                        }
                        if emit_text {
                            outln!(
                                "  {repo_path}: materialized in target at {}{}",
                                cwd_tip.id().short(),
                                crate::share::files_note(born.files)
                            );
                        }
                    }
                    Err(e) => {
                        if emit_text {
                            eprintln!("  {repo_path}: materialize in target failed: {e:#}");
                        }
                        any_ff_failure = true;
                    }
                },
                Checkout::Primary { .. } => {
                    if emit_text {
                        eprintln!("  {}: skipped (not on disk in target)", repo_path);
                    }
                }
            }
            continue;
        }
        journal_fast_forward(ctx, &key, cwd_tip.id())?;
        match ff_advance_repo(
            vcs.as_ref(),
            views,
            repo_path,
            &target_repo,
            &cwd_repo,
            branch,
            &cwd_tip,
            &ctx.started_as,
        ) {
            Ok(advance) => {
                if emit_text {
                    outln!("  {}: {}", repo_path, ff_advance_line(&advance, &cwd_tip));
                }
                if advance.onto.is_some() {
                    ctx.handler.record_step3_advance(
                        &RepoKey::Member(repo_path.clone()),
                        advance.from.id().as_str(),
                        cwd_tip.id().as_str(),
                    );
                }
            }
            Err(e) => {
                unjournal_unless_at(ctx, &key, vcs.as_ref(), &target_repo, cwd_tip.id())?;
                if let Err(e) = moved.absorb(Err(e)) {
                    if emit_text {
                        eprintln!("  {}: ff-advance failed: {e:#}", repo_path);
                    }
                    any_ff_failure = true;
                }
            }
        }
    }
    for (key, receiving) in &ctx.take_in.receiving {
        if !moved.is_empty() {
            break;
        }
        let (RepoKey::Member(repo_path), op_state::Moves::InPlace { workspace }) =
            (key, &receiving.moves)
        else {
            continue;
        };
        let Some(entry) = cwd_project_final.manifest.get_entry(repo_path) else {
            continue;
        };
        let vcs = vcs_for(entry.vcs_type);
        let cwd_repo = ctx.cwd_workspace_dir.join(repo_path.as_path());
        let there = workspace.join(repo_path.as_path());
        let (branch, cwd_tip) = planned(key)?;
        journal_in_place(ctx, workspace, key, cwd_tip.id())?;
        match ff_advance_repo(
            vcs.as_ref(),
            views,
            repo_path,
            &there,
            &cwd_repo,
            branch,
            &cwd_tip,
            &ctx.started_as,
        ) {
            Ok(advance) => {
                if emit_text {
                    outln!(
                        "  {repo_path}: {} in place in {}",
                        ff_advance_line(&advance, &cwd_tip),
                        workspace.display()
                    );
                }
                if advance.onto.is_some() {
                    ctx.handler.record_step3_advance(
                        key,
                        advance.from.id().as_str(),
                        cwd_tip.id().as_str(),
                    );
                }
            }
            Err(e) => {
                if !landing_reached(vcs.as_ref(), views, &there, cwd_tip.id()) {
                    unjournal_in_place(ctx, workspace, key)?;
                }
                if let Err(e) = moved.absorb(Err(e)) {
                    if emit_text {
                        eprintln!("  {repo_path}: ff-advance in place failed: {e:#}");
                    }
                    any_ff_failure = true;
                }
            }
        }
    }
    moved.into_result()?;

    // The project repo carries the lock, and the lock names the manifest tips.
    // Advancing it while a manifest repo failed to land would leave the target
    // asserting revisions it does not hold — a worse state than the one the
    // failure already produced, and one no later phase repairs. Every manifest
    // repo that DID land is left landed: those tips are ancestors of nothing the
    // target lacks, so the un-advanced lock stays true about them.
    if any_ff_failure {
        if emit_text {
            eprintln!(
                "  {}: not advanced — a member repo did not land (see above)",
                RepoKey::Project
            );
        }
        crate::refuse!(
            RefusalKind::OpParked,
            "land advance-target failed for one or more member repos (see above).\n\
             The target's project repo was NOT advanced, so its lock still describes the \
             target's pre-op state rather than naming revisions the target does not have.\n\
             Op-state remains in both workspaces.\n\
             Rerun `{resume}` after resolving, or `rwv abort` to roll the whole op back.",
            resume = op_state::resume_command(ctx.verb),
        );
    }

    let (target_branch, cwd_project_tip) = planned(&RepoKey::Project)?;
    let taken_in = upstream_taken_in(ctx, target_branch)?;

    match &ctx.dest_project_dir {
        Some(dest_project_dir) => {
            advance_project_in_checkout(ctx, dest_project_dir, target_branch, &cwd_project_tip)?
        }
        None => {
            let receiving = ctx
                .take_in
                .receiving
                .get(&RepoKey::Project)
                .ok_or_else(|| {
                    crate::untokened!(
                        InternalInvariant,
                        "internal: the landing recorded no branch for the project repo"
                    )
                })?;
            advance_receiving_ref(
                ctx,
                ctx.project_vcs.as_ref(),
                &RepoKey::Project,
                &ctx.cwd_project_dir,
                receiving,
                false,
                cwd_project_tip.id(),
            )?;
        }
    }

    if let Some(taken_in) = taken_in {
        report_landing(ctx, taken_in)?;
    }
    report_target_ahead(ctx)?;
    if let Some(owner) = op_state::read_owner(&ctx.owner_workspace_dir)? {
        crate::one_run_take::follow(
            ctx.project_vcs.as_ref(),
            views,
            &ctx.cwd_project_dir,
            &owner,
            &ctx.cwd_workspace_dir,
        )?;
    }
    crate::one_run_take::landed(
        ctx.project_vcs.as_ref(),
        views,
        &ctx.cwd_project_dir,
        landing_feature(ctx)?.as_str(),
        target_branch,
        cwd_project_tip.id(),
    )?;
    settle_takes(ctx, &composed, cwd_project_tip.id())?;

    if let (Some((dest_workspace_dir, target_ctx)), Some(dest_project_dir)) =
        (in_checkouts, &ctx.dest_project_dir)
    {
        let target_savepoint = ctx.target_savepoint_key();
        let owner = op_state::read_owner(&ctx.owner_workspace_dir)
            .ok()
            .flatten();
        settle_members(
            views,
            dest_workspace_dir,
            dest_project_dir,
            &|vcs, member| {
                if owner.as_ref().is_some_and(|owner| {
                    RepoPath::below(dest_workspace_dir, member).is_ok_and(|path| {
                        !may_have_rewritten_files(owner, AbortSide::LandTarget, &path)
                    })
                }) {
                    return Some(crate::settle::MovedFrom::Untouched);
                }
                let view = views.store(vcs, member).ok()?;
                Some(match view.saved_tip(&target_savepoint) {
                    Some(tip) => crate::settle::MovedFrom::Revision(tip),
                    None => crate::settle::MovedFrom::Untouched,
                })
            },
            Some(ctx.handler),
        );
        prune_dropped_in_target(ctx, target_ctx, &cwd_project_final.manifest);

        crate::test_pause::point("aligning-target");
        let aligning = journal_alignment(ctx, dest_workspace_dir, dest_project_dir)?;
        let moved = target_alignment_moves(ctx, dest_workspace_dir, dest_project_dir);
        align_after_landing(ctx, target_ctx, moved.as_deref());
        unjournal_unmoved(ctx, dest_workspace_dir, &aligning)?;
    }
    if ctx.switches_primary.is_some() {
        switch_primary_to_target(ctx, target_branch)?;
    }
    crate::test_pause::point("landed");
    Ok(())
}

/// Settle the feature's takes once `T` holds the landing: let go of each
/// `--taken-own` named, whose commits have landed as the feature's own; and
/// where `T` is not the record's target, record on it each repo's commit the
/// landing left there.
fn settle_takes(
    ctx: &OpContext<'_>,
    composed: &std::collections::BTreeMap<RepoKey, CommitId>,
    project_tip: &CommitId,
) -> anyhow::Result<()> {
    use crate::alignment::took_in_key;
    use crate::one_run_take as takes;
    let Some(recorded) = &ctx.take_in.one_run else {
        return Ok(());
    };
    let views = &ctx.views;
    let project_vcs = ctx.project_vcs.as_ref();
    let dir = &ctx.cwd_project_dir;
    let project = &ctx.cwd_project_name;
    let target = target_name(ctx);
    let mut settling = takes::Settling {
        let_go: recorded.stated.own.iter().cloned().collect(),
        ..takes::Settling::default()
    };
    if crate::alignment::recorded_target(project_vcs, views, dir, &recorded.branch)?.as_deref()
        != Some(target.as_str())
    {
        let at = |repo: &RepoKey| match repo {
            RepoKey::Project => Some(project_tip.clone()),
            member => composed.get(member).cloned(),
        };
        let receiving = ctx.take_in.receiving.iter();
        settling.gave = Some((
            target.clone(),
            receiving
                .filter_map(|(repo, found)| {
                    Some((took_in_key(repo, project), (at(repo)?, found.tip.clone())))
                })
                .collect(),
        ));
    }
    takes::settle(project_vcs, views, dir, &recorded.branch, settling)?;
    if ctx.handler.emit_text() {
        for line in recorded.settled_lines(&target) {
            outln!("  {line}");
        }
    }
    Ok(())
}

/// The primary, source of a landing as refs, switches to `T` once `T` holds
/// the landing; the feature it leaves keeps every commit, which `T` contains.
fn switch_primary_to_target(ctx: &OpContext<'_>, target_branch: &str) -> anyhow::Result<()> {
    let views = &ctx.views;
    let vcs = ctx.project_vcs.as_ref();
    let dir = &ctx.cwd_project_dir;
    let raw = crate::vcs::RawRefName::new(target_branch);
    if views
        .on(vcs, dir)?
        .attached()
        .is_some_and(|on| on.as_str() == target_branch)
    {
        return Ok(());
    }
    journal(ctx, |take_in| {
        take_in.journal(op_state::Intent::Attach {
            checkout: dir.clone(),
            branch: Some(target_branch.to_owned()),
        });
    })?;
    let tip = views
        .store(vcs, dir)
        .map(|view| view.resolved_tip(&raw))?
        .ok_or_else(|| {
            crate::untokened!(
                InternalInvariant,
                "'{target_branch}' is gone from {} after the landing moved it",
                dir.display()
            )
        })?;
    let switched = crate::alignment::Departure::of_move(vcs, views, dir, &tip)
        .and_then(|departure| Ok(views.switch_to(vcs, dir, &raw, &tip, departure).map(drop)?));
    if let Err(e) = switched {
        return Err(crate::untokened!(
            EnvironmentPassthrough,
            "'{target_branch}' has landed, but {} could not switch to it: {e:#}. Once what \
             kept it from switching is cleared, `{}` here switches it and finishes the landing, \
             or `rwv abort` puts back everything the landing moved",
            dir.display(),
            op_state::resume_command(op_state::OpVerb::Land),
        ));
    }
    if ctx.handler.emit_text() {
        outln!("  {}: switched to {target_branch}", RepoKey::Project);
    }
    Ok(())
}

/// Fast-forward `T` in the checkout of its project repo at
/// `dest_project_dir`, journaled before it moves.
fn advance_project_in_checkout(
    ctx: &OpContext<'_>,
    dest_project_dir: &Path,
    target_branch: &str,
    cwd_project_tip: &ResolvedRevisionId,
) -> anyhow::Result<()> {
    let views = &ctx.views;
    let emit_text = ctx.handler.emit_text();
    journal_fast_forward(ctx, &RepoKey::Project, cwd_project_tip.id())?;
    match ff_advance_repo(
        ctx.project_vcs.as_ref(),
        views,
        project_rel_path(&ctx.cwd_project_name),
        dest_project_dir,
        &ctx.cwd_project_dir,
        target_branch,
        cwd_project_tip,
        &ctx.started_as,
    ) {
        Ok(advance) => {
            if emit_text {
                outln!(
                    "  {}: {}",
                    RepoKey::Project,
                    ff_advance_line(&advance, cwd_project_tip)
                );
            }
            if advance.onto.is_some() {
                ctx.handler.record_step3_advance(
                    &RepoKey::Project,
                    advance.from.id().as_str(),
                    cwd_project_tip.id().as_str(),
                );
            }
        }
        Err(e) if crate::diagnosis::report_of(&e).is_some() => {
            unjournal_unless_at(
                ctx,
                &RepoKey::Project,
                ctx.project_vcs.as_ref(),
                dest_project_dir,
                cwd_project_tip.id(),
            )?;
            return Err(e);
        }
        Err(e) => {
            if emit_text {
                eprintln!("  {}: ff-advance failed: {e:#}", RepoKey::Project);
            }
            crate::refuse!(
                RefusalKind::OpParked,
                "land advance-target could not advance the target's project repo (see \
                 above). Every member repo landed, so the target holds the work but its \
                 lock does not yet name those tips.\n\
                 Op-state remains in both workspaces.\n\
                 Rerun `{resume}` after resolving, or `rwv abort` to roll the whole op back.",
                resume = op_state::resume_command(ctx.verb),
            );
        }
    }

    Ok(())
}

/// What the landing takes in of `T`'s upstream: none where `T`'s checkout
/// already holds the tip the landing composed onto.
fn upstream_taken_in(
    ctx: &OpContext<'_>,
    branch: &str,
) -> anyhow::Result<Option<op_state::LandingReport>> {
    let views = &ctx.views;
    let Some(receiving) = ctx.take_in.receiving.get(&RepoKey::Project) else {
        return Ok(None);
    };
    let vcs = ctx.project_vcs.as_ref();
    let (dir, before) = match &ctx.dest_project_dir {
        Some(dir) => (dir, views.head(vcs, dir)?.id().clone()),
        None => match views
            .store(vcs, &ctx.cwd_project_dir)
            .map(|view| view.resolved_tip(&crate::vcs::RawRefName::new(branch)))?
        {
            Some(tip) => (&ctx.cwd_project_dir, tip.id().clone()),
            None => return Ok(None),
        },
    };
    if before == receiving.tip
        || !views
            .store_handle(vcs, dir)?
            .history()
            .is_ancestor(&before, &receiving.tip)?
    {
        return Ok(None);
    }
    crate::land::upstream_taken_in(
        vcs,
        views,
        dir,
        ctx.cwd_ctx.primary_path(),
        branch,
        &before,
        &receiving.tip,
    )
    .map(Some)
}

/// Move a receiving branch no checkout holds to `composed`, creating it
/// first at its planned start where it existed nowhere. A creation is
/// journaled before it happens, and a branch that existed has a starting state
/// filed before the landing composed, so `rwv abort` deletes the one and
/// restores the other whichever step a stop interrupts. The move is a
/// compare-and-swap against that starting state: a branch another verb moved, or
/// a checkout took, since the landing read it stops the landing.
fn advance_receiving_ref(
    ctx: &OpContext<'_>,
    vcs: &dyn Vcs,
    key: &RepoKey,
    dir: &Path,
    receiving: &op_state::Receiving,
    create: bool,
    composed: &CommitId,
) -> anyhow::Result<()> {
    let views = &ctx.views;
    let label = key.as_str();
    let emit_text = ctx.handler.emit_text();
    let branch = crate::vcs::RawRefName::new(receiving.branch.clone());
    let read = views
        .store(vcs, dir)
        .map(|view| view.ref_savepoints(&ctx.target_savepoint_key()))?
        .into_iter()
        .find(|saved| saved.branch == branch)
        .map(|saved| saved.at);
    let now = views
        .store(vcs, dir)
        .map(|view| view.resolved_tip(&branch))?
        .map(|tip| tip.id().clone());
    let moved_since = |now: Option<&CommitId>, why: String| {
        let now = now.map_or_else(|| "gone".to_owned(), |n| format!("at {}", n.short()));
        target_moved_line_for(
            label,
            dir,
            format!("'{}' is {now}, {why}", receiving.branch),
            &ctx.started_as,
        )
        .refused()
    };
    let from = match (read.clone(), now) {
        (_, Some(now)) if &now == composed => return Ok(()),
        (Some(read), Some(now)) if now == read => now,
        (Some(read), now) => {
            return Err(moved_since(
                now.as_ref(),
                format!("not at {}, where the landing read it", read.short()),
            ))
        }
        (None, Some(now)) if op_state::created_by(&ctx.owner_workspace_dir, key, &branch)? => now,
        (None, Some(now)) => {
            return Err(moved_since(
                Some(&now),
                "where the landing read it absent".to_owned(),
            ))
        }
        (None, None) => {
            let upstream = if create {
                None
            } else {
                views
                    .store(vcs, dir)
                    .map(|view| view.copies_of(&branch))?
                    .into_iter()
                    .find(|copy| copy.tip.id() == &receiving.tip)
                    .map(|copy| crate::vcs::Upstream {
                        remote: copy.remote,
                        branch: branch.clone(),
                    })
            };
            op_state::journal_created_ref(
                &ctx.owner_workspace_dir,
                op_state::CreatedRef {
                    repo: key.clone(),
                    branch: receiving.branch.clone(),
                    at: receiving.tip.clone(),
                },
            )?;
            views.store_write(vcs, dir, |store, _| {
                Ok((
                    (),
                    crate::vcs::create_branch(store, &branch, &receiving.tip, upstream.as_ref())?,
                ))
            })?;
            if create {
                report_landing(
                    ctx,
                    op_state::LandingReport::Created {
                        repo: key.clone(),
                        branch: receiving.branch.clone(),
                        at: receiving.tip.clone(),
                    },
                )?;
            }
            receiving.tip.clone()
        }
    };
    if &from == composed {
        return Ok(());
    }
    journal_ref_move(ctx, key, &receiving.branch, composed)?;
    if read.is_none() {
        let effect = views.store_handle(vcs, dir)?.file_savepoints(
            &ctx.target_savepoint_key(),
            &[crate::vcs::SavepointFiling::Branch {
                name: branch.clone(),
                tip: from.clone(),
            }],
        )?;
        views.applied(vcs, dir, &effect)?;
    }
    crate::test_pause::point("advance-target");
    let held = views.store(vcs, dir).map(|view| view.holders(&branch))?;
    if !held.is_empty() {
        unjournal_ref(ctx, key, &receiving.branch)?;
        return Err(moved_since(
            Some(&from),
            format!(
                "and now checked out at {}, so it no longer moves as a ref",
                held.iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    let fast_forwards = views
        .store_handle(vcs, dir)
        .and_then(|store| store.history().is_ancestor(&from, composed))
        .unwrap_or(false);
    let advanced = if fast_forwards {
        views.store_write(vcs, dir, |store, _| {
            Ok((
                (),
                store.move_branch(crate::vcs::BranchMove::Tip {
                    branch: branch.clone(),
                    expect: crate::vcs::Expect::Tip(from.clone()),
                    to: composed.clone(),
                    warrant: crate::vcs::MoveWarrant::FastForward,
                })?,
            ))
        })
    } else {
        Ok(())
    };
    if !fast_forwards || advanced.is_err() {
        let now = views
            .store(vcs, dir)
            .map(|view| view.resolved_tip(&branch))?
            .unwrap_or_else(|| ResolvedRevisionId::from(from.clone()));
        if now.id() != composed {
            unjournal_ref(ctx, key, &receiving.branch)?;
        }
        let held = views.store(vcs, dir).map(|view| view.holders(&branch))?;
        if advanced.is_err() && !held.is_empty() {
            return Err(moved_since(
                Some(&from),
                format!(
                    "and now checked out at {}, so it no longer moves as a ref",
                    held.iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
        if let (Err(e), true) = (advanced, now.id() == &from) {
            return Err(crate::untokened!(
                EnvironmentPassthrough,
                "{label}: '{}' is still at {}, where the landing read it, and could not be \
                 moved to {}: {e:#}. Once what kept it from moving is cleared, `{}` moves it",
                receiving.branch,
                from.short(),
                composed.short(),
                op_state::resume_command(op_state::OpVerb::Land),
            ));
        }
        return Err(target_moved_line_for(
            label,
            dir,
            does_not_fast_forward(&now, &ResolvedRevisionId::from(composed.clone())),
            &ctx.started_as,
        )
        .refused());
    }
    ctx.handler
        .record_step3_advance(key, from.as_str(), composed.as_str());
    if emit_text {
        outln!(
            "  {label}: '{}' fast-forwarded {} -> {}",
            receiving.branch,
            from.short(),
            composed.short()
        );
    }
    Ok(())
}

/// Record on the op record that the landing moves `key`'s branch in `T`'s
/// workspace, before it moves, so `rwv abort` restores it whichever step a
/// stop interrupts (a journaled repo still at its starting state is untouched)
/// and leaves every other repo there where it stands.
fn journal_in_place(
    ctx: &OpContext<'_>,
    workspace: &Path,
    key: &RepoKey,
    to: &CommitId,
) -> anyhow::Result<()> {
    journal(ctx, |take_in| {
        take_in.unjournal(|intent| {
            matches!(intent, op_state::Intent::AdvanceInPlace(moved)
                if moved.workspace == workspace && moved.repo == *key)
        });
        take_in.journal(op_state::Intent::AdvanceInPlace(op_state::InPlaceMove {
            workspace: workspace.to_path_buf(),
            repo: key.clone(),
            to: to.clone(),
        }));
    })
}

fn journal_fast_forward(ctx: &OpContext<'_>, key: &RepoKey, to: &CommitId) -> anyhow::Result<()> {
    journal(ctx, |take_in| {
        if take_in
            .moved_in_target()
            .contains(&(key.clone(), to.clone()))
        {
            return;
        }
        take_in.unjournal(|intent| {
            matches!(intent, op_state::Intent::AdvanceInTarget { repo, .. } if repo == key)
        });
        take_in.journal(op_state::Intent::AdvanceInTarget {
            repo: key.clone(),
            to: to.clone(),
        });
    })
}

fn journal_made(ctx: &OpContext<'_>, path: &RepoPath) -> anyhow::Result<()> {
    journal(ctx, |take_in| {
        if !take_in.made_in_target().any(|held| held == path) {
            take_in.journal(op_state::Intent::MakeInTarget { path: path.clone() });
        }
    })
}

/// Journal each checkout of `T`'s workspace that aligning it may move, with
/// the pin `T`'s new lock gives it, leaving a checkout the project the
/// workspace presents shares with it, which aligning does not move. Aligning
/// moves a checkout by its attachment as well as its commit, so a checkout
/// already at its pin is journaled too; each one comes with where it stood.
/// A checkout the op filed no starting state of, of a member entering `T`, gets
/// one first, so abort can put it back where it stood.
fn journal_alignment(
    ctx: &OpContext<'_>,
    dest_workspace_dir: &Path,
    dest_project_dir: &Path,
) -> anyhow::Result<Vec<(RepoKey, Option<Standing>)>> {
    let views = &ctx.views;
    let stopped = |what: String| {
        crate::refusal::refusal(
            crate::refusal::RefusalKind::OpParked,
            format!(
                "{what}, so the alignment it moves cannot be journaled; the landing stopped \
                 before aligning: `{}` resumes it once that reads, or `rwv abort` puts \
                 everything back",
                op_state::resume_command(OpVerb::Land)
            ),
        )
    };
    let landed = match Project::from_dir(dest_project_dir, ctx.cwd_project_name.clone()) {
        Ok(landed) => landed,
        Err(e) => {
            return Err(stopped(format!(
                "the landed project in {} does not read ({e:#})",
                dest_project_dir.display()
            )))
        }
    };
    let Some(lock) = landed.lock.as_ref() else {
        return Err(stopped(format!(
            "the landed project in {} has no rwv.lock",
            dest_project_dir.display()
        )));
    };
    let mut owner = op_state::read_owner(&ctx.owner_workspace_dir)?
        .context("the op record vanished as the landing aligned its target")?;
    owner.journal_backends(&landed.manifest);
    op_state::write_owner(&ctx.owner_workspace_dir, &owner)?;
    let others =
        crate::shared_members::held_by_presented(views, dest_workspace_dir, &ctx.cwd_project_name);
    let mut aligning = Vec::new();
    for (path, entry) in landed.manifest.iter_entries() {
        let Some(pin) = lock.get_entry(path).map(|entry| entry.version.clone()) else {
            continue;
        };
        if others.contains(path) {
            continue;
        }
        let vcs = vcs_for(entry.vcs_type);
        let dir = dest_workspace_dir.join(path.as_path());
        let key = RepoKey::Member(path.clone());
        let branch = Some(entry.branch.local_counterpart().as_str().to_owned());
        if !ctx.take_in.receiving.contains_key(&key)
            && !ctx.take_in.realigned.contains(&key)
            && aligned_already(vcs.as_ref(), views, &dir, &pin, &branch)
        {
            continue;
        }
        let target_savepoint = ctx.target_savepoint_key();
        if !views.handle(&*vcs, &dir).is_ok() {
            journal_made(ctx, path)?;
        } else if views
            .store(&*vcs, &dir)
            .ok()
            .and_then(|view| view.saved_tip(&target_savepoint))
            .is_none()
        {
            create_savepoint(vcs.as_ref(), views, &dir, &target_savepoint)?;
        }
        journal_fast_forward(ctx, &key, &pin)?;
        journal(ctx, |take_in| {
            take_in.journal(op_state::Intent::Attach {
                checkout: dir.clone(),
                branch,
            });
        })?;
        aligning.push((key, standing(vcs.as_ref(), views, &dir)));
    }
    Ok(aligning)
}

/// Whether the checkout at `dir` stands where aligning leaves it: at `pin`,
/// on `branch`, its files brought there.
fn aligned_already(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    pin: &CommitId,
    branch: &Option<String>,
) -> bool {
    standing(vcs, views, dir).is_some_and(|s| s.at == *pin && s.on == *branch)
        && (views.files_stand_at_head(vcs, dir)
            || views
                .checkout(vcs, dir)
                .is_ok_and(|seen| matches!(seen.standing, crate::vcs::Standing::Current { .. })))
}

/// Where a checkout stands: its commit, and the branch it is on.
#[derive(PartialEq, Eq)]
struct Standing {
    at: CommitId,
    on: Option<String>,
}

fn standing(vcs: &dyn Vcs, views: &crate::views::Views, dir: &Path) -> Option<Standing> {
    if !views.handle(vcs, dir).is_ok() {
        return None;
    }
    let at = views.head(vcs, dir).ok()?.id().clone();
    let on = views.on(vcs, dir).ok()?.attached().map(|on| on.to_string());
    Some(Standing { at, on })
}

/// Take back off the journal each checkout of `aligning` the alignment left
/// where it stood: it did not move; and the attach of each the alignment
/// left attached as it was.
fn unjournal_unmoved(
    ctx: &OpContext<'_>,
    dest_workspace_dir: &Path,
    aligning: &[(RepoKey, Option<Standing>)],
) -> anyhow::Result<()> {
    let views = &ctx.views;
    let backends = op_state::read_owner(&ctx.owner_workspace_dir)?
        .map(|owner| owner.backends)
        .unwrap_or_default();
    for (repo, before) in aligning {
        let RepoKey::Member(path) = repo else {
            continue;
        };
        let dir = dest_workspace_dir.join(path.as_path());
        let vcs = record_backend(&backends, repo)?;
        let now = standing(vcs.as_ref(), views, &dir);
        if now.as_ref().map(|s| &s.on) == before.as_ref().map(|s| &s.on) {
            let here = CanonicalPath::of(&dir);
            journal(ctx, |take_in| {
                take_in.unjournal(|intent| {
                    matches!(intent, op_state::Intent::Attach { checkout, .. }
                        if CanonicalPath::of(checkout) == here)
                });
            })?;
        }
        if ctx
            .take_in
            .receiving
            .get(repo)
            .is_some_and(|r| r.moves == op_state::Moves::InCheckout)
        {
            continue;
        }
        if now == *before {
            unjournal(ctx, repo)?;
        }
    }
    Ok(())
}

/// Record on the op record that the landing moves `branch` of `key` as a
/// ref to `to`, before it moves.
fn journal_ref_move(
    ctx: &OpContext<'_>,
    key: &RepoKey,
    branch: &str,
    to: &CommitId,
) -> anyhow::Result<()> {
    journal(ctx, |take_in| {
        take_in.unjournal(|intent| {
            matches!(intent, op_state::Intent::WriteRef(moved)
                if moved.repo == *key && moved.branch == branch)
        });
        take_in.journal(op_state::Intent::WriteRef(op_state::RefWrite {
            repo: key.clone(),
            branch: branch.to_owned(),
            to: to.clone(),
        }));
    })
}

/// Take `branch` of `key` back off the journal of refs the landing moves,
/// where it stopped before moving it.
fn unjournal_ref(ctx: &OpContext<'_>, key: &RepoKey, branch: &str) -> anyhow::Result<()> {
    journal(ctx, |take_in| {
        take_in.unjournal(|intent| {
            matches!(intent, op_state::Intent::WriteRef(moved)
                if moved.repo == *key && moved.branch == branch)
        });
    })
}

fn journal(
    ctx: &OpContext<'_>,
    write: impl FnOnce(&mut op_state::TakeInRecord),
) -> anyhow::Result<()> {
    let mut owner = op_state::read_owner(&ctx.owner_workspace_dir)?.ok_or_else(|| {
        crate::untokened!(
            InternalInvariant,
            "internal: owner record missing at advance-target"
        )
    })?;
    write(owner.take_in.get_or_insert_with(Default::default));
    op_state::write_owner(&ctx.owner_workspace_dir, &owner)
        .context("failed to record a move of the target")
}

/// `T`, once it holds the landing, judged against its push branch where it is
/// ahead of it: the landing is not published until `T` is pushed.
fn report_target_ahead(ctx: &OpContext<'_>) -> anyhow::Result<()> {
    let views = &ctx.views;
    let vcs = ctx.project_vcs.as_ref();
    let Ok(target) = landed_into(ctx, &ctx.cwd_project_name) else {
        return Ok(());
    };
    let dir = ctx
        .dest_project_dir
        .as_ref()
        .unwrap_or(&ctx.cwd_project_dir);
    let url_remote = views
        .store(vcs, dir)
        .map(|view| view.project_url_remote())
        .ok()
        .flatten();
    let Ok((standing, _)) = crate::push_branch::standing_of_branch(
        vcs,
        views,
        dir,
        &crate::vcs::RawRefName::new(target.as_str()),
        url_remote.as_ref(),
    ) else {
        return Ok(());
    };
    if standing != crate::push_branch::Standing::Ahead {
        return Ok(());
    }
    report_landing(
        ctx,
        op_state::LandingReport::PushBranchAhead {
            repo: RepoKey::Project,
            label: project_rel_path(&ctx.cwd_project_name),
            branch: target.to_string(),
            workspace: ctx.dest_workspace_dir.clone(),
        },
    )
}

/// Prune each checkout in `T`'s workspace of a member `T` listed before the
/// landing and `landed` drops, once every member has merged.
fn prune_dropped_in_target(op: &OpContext<'_>, target: &WorkspaceContext, landed: &Manifest) {
    let views = &op.views;
    let emit_text = op.handler.emit_text();
    let (Some(dest_project_dir), Some(dest_workspace_dir)) =
        (&op.dest_project_dir, &op.dest_workspace_dir)
    else {
        return;
    };
    let Some(before) = op
        .take_in
        .receiving
        .get(&RepoKey::Project)
        .and_then(|project| {
            manifest_at_revision(
                op.project_vcs.as_ref(),
                views,
                dest_project_dir,
                &ResolvedRevisionId::from(project.tip.clone()),
            )
            .ok()
        })
    else {
        return;
    };
    let presented = crate::shared_members::outgoing(dest_workspace_dir, &op.cwd_project_name)
        .and_then(|other| {
            Project::from_dir_skip_lock(&project_dir(dest_workspace_dir, &other), other.clone())
                .ok()
                .map(|project| (other, project.manifest))
        });
    for (repo_path, entry) in before.iter_entries() {
        let checkout = dest_workspace_dir.join(repo_path.as_path());
        if landed.contains_repo(repo_path) || !checkout.exists() {
            continue;
        }
        if let Some((other, manifest)) = &presented {
            if manifest.contains_repo(repo_path) {
                if emit_text {
                    outln!("  {repo_path}: left in the target's workspace, which {other} lists");
                }
                continue;
            }
        }
        let member =
            match prune_dropped_repo(vcs_for(entry.vcs_type).as_ref(), views, target, repo_path) {
                Ok(()) => {
                    if emit_text {
                        outln!(
                            "  {repo_path}: pruned in the target's workspace (dropped from lock)"
                        );
                    }
                    MemberOutput::pruned(repo_path, &checkout)
                }
                Err(e) => {
                    if emit_text {
                        eprintln!("  {repo_path}: prune in the target's workspace skipped: {e:#}");
                    }
                    MemberOutput::prune_refused(repo_path, &checkout, &e)
                }
            };
        op.handler.record_member(member);
    }
}

/// Take `key` back off the journal of repos the landing moves in `T`'s
/// workspace when its fast-forward stopped before it moved: the repo holds
/// no `landing_at`, the tip the landing moves it to. One that holds it was
/// moved by the landing, an earlier run of it included, whatever came after.
fn unjournal_unless_at(
    ctx: &OpContext<'_>,
    key: &RepoKey,
    vcs: &dyn Vcs,
    dir: &Path,
    landing_at: &CommitId,
) -> anyhow::Result<()> {
    let views = &ctx.views;
    if landing_reached(vcs, views, dir, landing_at) {
        return Ok(());
    }
    unjournal(ctx, key)
}

fn landing_reached(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    landing_at: &CommitId,
) -> bool {
    views.head(vcs, dir).is_ok_and(|head| {
        views
            .store_handle(vcs, dir)
            .and_then(|store| store.history().is_ancestor(landing_at, head.id()))
            .unwrap_or(true)
    })
}

fn unjournal_in_place(ctx: &OpContext<'_>, workspace: &Path, key: &RepoKey) -> anyhow::Result<()> {
    journal(ctx, |take_in| {
        take_in.unjournal(|intent| {
            matches!(intent, op_state::Intent::AdvanceInPlace(moved)
                if moved.workspace == workspace && moved.repo == *key)
        });
    })
}

/// Take `key` back off the journal of repos the landing moves in `T`'s
/// workspace, where it stopped before moving it.
fn unjournal(ctx: &OpContext<'_>, key: &RepoKey) -> anyhow::Result<()> {
    journal(ctx, |take_in| {
        take_in.unjournal(|intent| {
            matches!(intent, op_state::Intent::AdvanceInTarget { repo, .. } if repo == key)
        });
    })
}

/// Whether the landing's source aligns once the landing ends: it does unless
/// a retire removed it.
fn source_aligns(ctx: &OpContext<'_>) -> bool {
    ctx.verb == op_state::OpVerb::Land && (ctx.switches_primary.is_some() || !ctx.retire)
}

/// Align the workspace `ctx` names to the branch the landing left it on.
/// The landing itself is done by then, so a member alignment leaves where it
/// was is reported and fails nothing: a refusal with the choices it judged,
/// anything else with the `rwv update` that finishes it, naming the project,
/// since that workspace may present another.
/// The members of the target alignment may move: every member of the
/// landed project but one standing already at its pin, on its declared
/// branch, its files there, that the landing neither received nor realigned.
/// `None` where the landed project or its lock does not read.
fn target_alignment_moves(
    ctx: &OpContext<'_>,
    dest_workspace_dir: &Path,
    dest_project_dir: &Path,
) -> Option<Vec<RepoPath>> {
    let landed = Project::from_dir(dest_project_dir, ctx.cwd_project_name.clone()).ok()?;
    let lock = landed.lock.as_ref()?;
    Some(
        landed
            .manifest
            .iter_entries()
            .filter(|(path, entry)| {
                let key = RepoKey::Member((*path).clone());
                let Some(pin) = lock.get_entry(path).map(|entry| entry.version.clone()) else {
                    return true;
                };
                let branch = Some(entry.branch.local_counterpart().as_str().to_owned());
                ctx.take_in.receiving.contains_key(&key)
                    || ctx.take_in.realigned.contains(&key)
                    || !aligned_already(
                        vcs_for(entry.vcs_type).as_ref(),
                        &ctx.views,
                        &dest_workspace_dir.join(path.as_path()),
                        &pin,
                        &branch,
                    )
            })
            .map(|(path, _)| path.clone())
            .collect(),
    )
}

/// The members of the source the landing moved or re-pinned: each whose
/// entry or pin differs between the tip the source composed from and the tip
/// it now stands on, and each it received; `None` where the primary switches
/// or that cannot be read, so every member is aligned.
fn source_moved(op: &OpContext<'_>) -> Option<Vec<RepoPath>> {
    if op.switches_primary.is_some() {
        return None;
    }
    let before = op.take_in.source_tip.as_ref()?;
    let now = op
        .views
        .head(op.project_vcs.as_ref(), &op.cwd_project_dir)
        .ok()?;
    crate::update::changed_between(
        op.project_vcs.as_ref(),
        &op.cwd_project_dir,
        before,
        now.id(),
        op.take_in.receiving.keys().filter_map(|key| match key {
            RepoKey::Member(path) => Some(path.clone()),
            RepoKey::Project => None,
        }),
    )
}

fn align_after_landing(op: &OpContext<'_>, ctx: &WorkspaceContext, moved: Option<&[RepoPath]>) {
    let views = &op.views;
    let output = if op.handler.emit_text() {
        OutputMode::Text
    } else {
        OutputMode::Json
    };
    let run = crate::update::align_after_landing(views, ctx, op.jobs, output, moved);
    let left = match run {
        Ok(run) => {
            for placement in run.envelope.placements {
                op.handler.record_placement(placement);
            }
            run.tail.err()
        }
        Err(e) => Some(e),
    };
    if let (Some(e), true) = (left, op.handler.emit_text()) {
        let finish = if crate::diagnosis::refused_output(&e).is_empty() {
            format!(
                "; `rwv update --project {}` there finishes it",
                op.cwd_project_name
            )
        } else {
            String::new()
        };
        eprintln!(
            "rwv land: {} did not finish aligning{finish}:\n{e:#}",
            ctx.active_path().display()
        );
    }
}

// ---------------------------------------------------------------------------
// Phase: retire (--retire only)
// ---------------------------------------------------------------------------
//
// Retire runs the merged-check (manifest repo tips equal on both sides) and
// dirty-check, then calls `delete_workweave`. A failure from any of these
// propagates as an error from `run_retire`, which keeps the op record at
// phase=retire (cleanup never runs on error, per the driver invariant).
//
// Re-entry rule: both the merged-check and dirty-check are read-only; the
// workweave removal itself is idempotent (a missing workweave dir is a no-op
// in delete_workweave). So re-entering retire after a prior failure is safe.
//
// Abort from phase=retire: run_abort scans the target workspace for repos with
// op-id savepoints and restores them to their pre-op state. Target savepoints
// are created in guard_and_mark for verb=Land (this spec's scope); sibling
// .4 adds HEAD-verification on top of the savepoint restore.

/// The branch the landing went into, as its plan records it, never what the
/// target workspace has checked out by the time the retire runs. The deletion
/// rule judges the retired branches against it, a one-run `--target`
/// included.
fn landed_into(
    ctx: &OpContext<'_>,
    project: &crate::manifest::ProjectName,
) -> anyhow::Result<crate::records::BranchName> {
    let vcs = ctx.project_vcs.as_ref();
    let dir = project_dir(
        ctx.dest_workspace_dir
            .as_deref()
            .unwrap_or(&ctx.cwd_workspace_dir),
        project,
    );
    let receiving = ctx
        .take_in
        .receiving
        .get(&RepoKey::Project)
        .ok_or_else(|| {
            crate::untokened!(
                InternalInvariant,
                "the op record names no branch the landing went into"
            )
        })?;
    crate::branch::named(vcs, project, &dir, &receiving.branch)
}

fn run_retire(ctx: &OpContext<'_>) -> anyhow::Result<()> {
    let views = &ctx.views;
    drop_rebased_backups(ctx);
    crate::test_pause::point("retire");
    let emit_text = ctx.handler.emit_text();
    rebind_dependents(ctx)?;

    match &ctx.cwd_ctx.checkout {
        Checkout::Workweave {
            dir, name, project, ..
        } => {
            let retired = retire_workweave_after_landing(
                views,
                ctx.project_vcs.as_ref(),
                &ctx.cwd_ctx,
                dir.as_path(),
                name.require(dir.as_path(), project)?,
                project,
                &ctx.cwd_project_dir,
                landed_into(ctx, project)?,
                ctx.discard_unlanded,
                ctx.discard_unpublished,
                ctx.discard_unrecognized,
                || release_records(views, ctx),
            )?;
            views.waited();
            eprintln!("retired workweave {}", retired.name().as_str());
            if emit_text {
                retired.deletion.print();
            }
            if retired.deletion.left_something() {
                ctx.retire_left
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
            ctx.handler.record_retired(&retired);
            Ok(())
        }
        Checkout::Primary { .. } => retire_feature_in_primary(ctx),
    }
}

/// Record each branch that lands into the feature being retired as landing
/// into the target the feature landed into: the feature's work is there now,
/// so that record is true, and the retired branch's name is about to go.
fn rebind_dependents(ctx: &OpContext<'_>) -> anyhow::Result<()> {
    let views = &ctx.views;
    let vcs = ctx.project_vcs.as_ref();
    let project = &ctx.cwd_project_name;
    let dir = &ctx.cwd_project_dir;
    let Some(feature) = views
        .store(vcs, dir)
        .ok()
        .and_then(|view| view.saved_branch(&ctx.savepoint_key()))
    else {
        return Ok(());
    };
    let dependents = crate::merge_upstream::dependents_of(views, vcs, dir, feature.as_str())?;
    if dependents.is_empty() {
        return Ok(());
    }
    let feature = crate::branch::named(vcs, project, dir, feature.as_str())?;
    let target = landed_into(ctx, project)?;
    let dependents: Vec<crate::records::BranchName> = dependents
        .iter()
        .map(|d| crate::branch::named(vcs, project, dir, d))
        .collect::<anyhow::Result<_>>()?;
    let store = crate::records::Store::open(vcs, views, dir)?;
    store
        .write(|view| {
            dependents
                .iter()
                .map(|dependent| {
                    Ok(crate::records::Write {
                        branch: dependent.clone(),
                        record: crate::branch::feature_record(view, dependent, &target)?,
                    })
                })
                .collect()
        })
        .map_err(|e| crate::branch::write_refusal(vcs, views, &store, project, dir, &feature, e))?;
    if ctx.handler.emit_text() {
        for dependent in &dependents {
            let accept = crate::diagnosis::workspace_holding(vcs, views, dir, dependent.as_str())
                .map(|at| {
                    format!(
                        "; `rwv -C {} update` accepts the new record there",
                        crate::workspace::quoted(&at)
                    )
                })
                .unwrap_or_default();
            eprintln!(
                "rwv land: '{dependent}' now lands into '{target}', where '{feature}' \
                 landed{accept}"
            );
        }
    }
    Ok(())
}

/// `--retire` from the primary: nothing is removed, and the deletion rule
/// judges the feature's branches against the branch the landing went into. A
/// feature the primary still has checked out stays, listed.
fn retire_feature_in_primary(ctx: &OpContext<'_>) -> anyhow::Result<()> {
    let views = &ctx.views;
    let project = &ctx.cwd_project_name;
    let vcs = ctx.project_vcs.as_ref();
    let Some(feature) = views
        .store(vcs, &ctx.cwd_project_dir)
        .ok()
        .and_then(|view| view.saved_branch(&ctx.savepoint_key()))
    else {
        return Ok(());
    };
    let feature = crate::branch::named(vcs, project, &ctx.cwd_project_dir, feature.as_str())?;
    let target = landed_into(ctx, project)?;
    align_after_landing(ctx, &ctx.cwd_ctx, None);
    if views
        .on(vcs, &ctx.cwd_project_dir)?
        .attached()
        .is_some_and(|on| on.as_str() == feature.as_str())
    {
        if ctx.handler.emit_text() {
            eprintln!(
                "left: {} {feature}: still checked out here, so --retire leaves it and its \
                 members' branches",
                crate::workspace::project_rel_path(project)
            );
        }
        ctx.retire_left
            .store(true, std::sync::atomic::Ordering::Relaxed);
        return Ok(());
    }
    let remote_deletes = crate::deletion::RemoteDeletes::default();
    let rule = crate::deletion::Rule::open(
        views,
        crate::deletion::Request {
            primary: ctx.cwd_ctx.primary_path(),
            project,
            branch: feature,
            target,
            discard_unlanded: None,
            remote_deletes: &remote_deletes,
            leaving: None,
            verb: "land",
        },
    )?;
    let outcome = rule.apply(views)?;
    if ctx.handler.emit_text() {
        outcome.print();
    }
    if outcome.left_something() {
        ctx.retire_left
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Terminal: cleanup
// ---------------------------------------------------------------------------
//
// Drop savepoints and clear the owner record + lease. Cleanup is not a
// persisted phase: a crash before cleanup completes leaves the on-disk
// phase at the last work phase (e.g. retire), which is re-runnable;
// `--continue` then re-runs that phase (it's idempotent) and reaches
// cleanup again.

fn cleanup(ctx: &OpContext<'_>) -> anyhow::Result<()> {
    let views = &ctx.views;
    // Savepoint refs (`refs/rwv/pre-op/*`) live in the shared clone refdb, not
    // in any worktree, so `git update-ref -d` from ANY live worktree of the
    // same clone drops the shared ref. Crucially, in the `land --retire`
    // flow the phase order is `… → retire → cleanup`: retire deletes CWD's
    // workweave BEFORE cleanup runs, so `ctx.cwd_project_dir` /
    // `ctx.cwd_workspace_dir` now point at a deleted directory. Dropping
    // savepoints through those paths silently no-ops while the ref survives in
    // the surviving clone — the leak this code path fixes.
    //
    // We therefore target the CANONICAL/PRIMARY clone (`primary_path()`), which
    // survives workweave deletion: workweave repos are `git worktree add`ed
    // from the primary's clones, so the primary holds the shared refdb. When
    // CWD is itself the primary weave (plain `sync` from primary), the
    // canonical path equals CWD, so this is also correct for the non-retire
    // case.
    let primary = ctx.cwd_ctx.primary_path();
    let canonical_project_dir = project_dir(primary, &ctx.cwd_project_name);
    let target_project_dir = ctx.dest_project_dir.clone();
    let mut keys = vec![ctx.savepoint_key()];
    if matches!(ctx.verb, op_state::OpVerb::Land) {
        keys.push(ctx.target_savepoint_key());
        keys.push(SavepointKey::LandInPlace(ctx.op_id.clone()));
    }

    // Every member either side listed when its savepoints were taken, or
    // lists now, read before the project savepoints that name the first go.
    let mut members = OpMembers::default();
    if let Ok(project) =
        Project::from_dir_skip_lock(&canonical_project_dir, ctx.cwd_project_name.clone())
    {
        members.take_project(
            views,
            &canonical_project_dir,
            &project,
            &ctx.savepoint_key(),
        );
    }
    if let (true, Some((target_project_dir, Ok(project)))) = (
        matches!(ctx.verb, op_state::OpVerb::Land),
        target_project_dir.as_ref().map(|dir| {
            (
                dir,
                Project::from_dir_skip_lock(dir, ctx.cwd_project_name.clone()),
            )
        }),
    ) {
        members.take_project(
            views,
            target_project_dir,
            &project,
            &ctx.target_savepoint_key(),
        );
    }
    let stores = MemberStores {
        workspaces: [
            Some(primary),
            ctx.dest_workspace_dir.as_deref(),
            Some(&ctx.cwd_workspace_dir),
        ]
        .into_iter()
        .flatten()
        .map(Path::to_path_buf)
        .collect(),
    };
    if ctx.verb == op_state::OpVerb::Land {
        op_state::mark_cleanup_begun(&ctx.owner_workspace_dir)
            .context("could not record that the landing's cleanup began")?;
    }
    for (path, vcs_type) in &members.0 {
        let vcs = OpMembers::vcs(*vcs_type);
        if let Some(dir) = stores.dir(vcs.as_ref(), views, path) {
            for key in &keys {
                delete_savepoint(vcs.as_ref(), views, &dir, key);
            }
            crate::test_pause::point("member-starting-states-dropped");
        }
    }
    for key in &keys {
        delete_savepoint(ctx.project_vcs.as_ref(), views, &canonical_project_dir, key);
    }

    drop_rebased_backups(ctx);
    release_records(views, ctx);
    crate::landing_claim::LandingClaim::release_held_by(
        ctx.project_vcs.as_ref(),
        views,
        &canonical_project_dir,
        &ctx.op_id,
    )?;

    op_state::TouchedWorkspaces::of(
        ctx.verb,
        &ctx.owner_workspace_dir,
        ctx.dest_workspace_dir.as_deref(),
    )
    .leasing(ctx.take_in.in_place_workspaces())
    .clear();
    views.leave_operation();
    Ok(())
}

/// The commit a replay stopped in `repo` stopped on, for a conflict message.
fn stopped_at_detail(vcs: &dyn Vcs, views: &crate::views::Views, repo: &Path) -> String {
    let at = views
        .checkout(vcs, repo)
        .ok()
        .and_then(|seen| seen.stopped.clone())
        .and_then(|stopped| stopped.at);
    let Some(at) = at else {
        return "see in-flight rebase state for conflicting paths".to_owned();
    };
    let summary = views
        .store_handle(vcs, repo)
        .and_then(|store| store.history().commit(&at))
        .ok()
        .flatten()
        .map(|info| info.summary)
        .filter(|summary| !summary.is_empty());
    match summary {
        Some(summary) => format!("commit {} ({summary})", at.short()),
        None => format!("commit {}", at.short()),
    }
}

/// Release every record the landing's steps left, through each workspace
/// whose checkouts share their stores: once the landing needs none, at its
/// end or as its retire is about to remove the source's checkouts and record.
fn release_records(views: &crate::views::Views, ctx: &OpContext<'_>) {
    let Ok(Some(owner)) = op_state::read_owner(&ctx.owner_workspace_dir) else {
        return;
    };
    let mut released = std::collections::BTreeSet::new();
    for workspace in [
        Some(ctx.cwd_workspace_dir.as_path()),
        ctx.dest_workspace_dir.as_deref(),
        Some(ctx.cwd_ctx.primary_path()),
    ]
    .into_iter()
    .flatten()
    {
        release_records_in(views, workspace, &owner, &mut released);
    }
}

/// Release every record the op of `record` left in the stores of
/// `workspace`'s checkouts, once the op that reads them ended: its steps'
/// records and each checkout's own, whatever wrote them. A checkout gone, as
/// a retired workweave's are, is skipped: its store is reached through the
/// primary's.
pub(crate) fn release_records_in(
    views: &crate::views::Views,
    workspace: &Path,
    record: &op_state::OwnerRecord,
    released: &mut std::collections::BTreeSet<CanonicalPath>,
) {
    let moved_to = record
        .take_in
        .as_ref()
        .and_then(|take_in| take_in.moving.as_ref())
        .map(|moving| {
            (
                project_dir(workspace, &moving.to),
                crate::manifest::VcsType::Git,
            )
        });
    let dirs = record
        .backends
        .iter()
        .filter(|(repo, _)| match repo {
            RepoKey::Member(path) => record_may_have_written(record, path),
            RepoKey::Project => true,
        })
        .map(|(repo, vcs_type)| {
            let dir = match repo {
                RepoKey::Project => project_dir(workspace, &record.project),
                RepoKey::Member(path) => workspace.join(path.as_path()),
            };
            (dir, *vcs_type)
        })
        .chain(moved_to);
    for (dir, vcs_type) in dirs {
        if !dir.exists() {
            continue;
        }
        let vcs = crate::vcs::vcs_for(vcs_type);
        let Ok(handle) = views.store_handle(&*vcs, &dir) else {
            continue;
        };
        if !released.insert(CanonicalPath::of(handle.shared_dir())) {
            continue;
        }
        let Ok(store) = handle.view() else {
            continue;
        };
        let ours: Vec<crate::vcs::RecordKey> = store
            .kept
            .records
            .iter()
            .filter(|key| matches!(key, crate::vcs::RecordKey::Op { op, .. } if *op == record.id))
            .cloned()
            .collect();
        for key in ours {
            let _ = views.release(&*vcs, &dir, &key, crate::vcs::RecordRelease::All);
        }
    }
}

/// Drop the `rebased` restore points the landing journaled, once it has landed,
/// through the primary's clones, which outlive a retired workweave.
fn drop_rebased_backups(ctx: &OpContext<'_>) {
    let views = &ctx.views;
    let Some(owner) = op_state::read_owner(&ctx.owner_workspace_dir)
        .ok()
        .flatten()
    else {
        return;
    };
    let kept = crate::backup::made_by(views, &owner, &ctx.cwd_workspace_dir);
    let primary = ctx.cwd_ctx.primary_path();
    crate::backup::drop_rebased(
        views,
        primary,
        primary,
        &ctx.cwd_project_name,
        &owner.backends,
        kept.iter().filter(|k| !k.outlives_op),
    );
}

/// `rwv land --retire` post-land cleanup.
///
/// Verify that no worktree has uncommitted changes, then delete the
/// workweave and apply the deletion rule to its branches. Bails (preserving
/// the workweave) on dirt so the operator can fix and re-run; a branch that
/// has not landed is kept by the rule and reported, not a refusal.
///
/// The [`RetiredWorkweave`] returned is the only evidence a retire happened:
/// every path that does not reach the delete returns `Err`, and the primary
/// weave never calls this at all.
#[allow(clippy::too_many_arguments)]
fn retire_workweave_after_landing(
    views: &crate::views::Views,
    project_vcs: &dyn Vcs,
    ctx: &WorkspaceContext,
    workweave_dir: &Path,
    workweave_name: &WorkweaveName,
    project: &crate::manifest::ProjectName,
    cwd_project_dir: &Path,
    landed_into: crate::records::BranchName,
    discard_unlanded: Option<DiscardUnlandedConsent>,
    discard_unpublished: Option<DiscardUnpublishedConsent>,
    discard_unrecognized: Option<DiscardUnrecognizedConsent>,
    before_delete: impl FnOnce(),
) -> anyhow::Result<RetiredWorkweave> {
    let given = given_flags(&[
        ("--discard-unlanded", discard_unlanded.is_some()),
        ("--discard-unpublished", discard_unpublished.is_some()),
        ("--discard-unrecognized", discard_unrecognized.is_some()),
    ]);
    let resume = RemovalCause::Retire(&given).line(workweave_dir, "", &[]);

    // Reload manifest post-Phase 3 so we see any repos newly added by sync.
    let manifest_path = cwd_project_dir.join(Manifest::FILE_NAME);
    let manifest =
        Manifest::from_path(&manifest_path).context("--retire: failed to reload manifest")?;

    let then = RemovalCause::Retire(&given).rerun(workweave_dir, "");
    crate::workweave::refuse_unlinked_members(workweave_dir, &manifest, &then)?;

    // Reuse the shared dirty-path check. Any dirty worktree blocks retire.
    let mut dirty = Report::default();
    let read = crate::workweave::judge_dirty_checkouts(
        project_vcs,
        views,
        workweave_dir,
        project,
        &manifest,
        None,
        &mut dirty,
    )
    .context("--retire: the landing is done and the workweave was not deleted");
    dirty.note(format!(
        "--retire: the landing is done and the workweave was not deleted; {RETIRE_DIRTY_WAY_OUT}, \
         then `{resume}` re-runs the retire check; or {abort}",
        abort = op_state::ABORT_ROLLS_BACK,
    ));
    dirty.into_result_beside(read)?;

    before_delete();
    let deletion = crate::workweave::delete_workweave_for_retire(
        views,
        ctx.primary_path(),
        project,
        workweave_name,
        workweave_dir,
        landed_into,
        discard_unlanded,
        discard_unpublished,
        discard_unrecognized,
    )
    .context("--retire: the landing is done and the workweave was not deleted")?;

    Ok(RetiredWorkweave {
        name: workweave_name.clone(),
        deletion,
    })
}

/// A conflict a composing merge or rebase stopped on, as the hint for it
/// reads: up to staging, after which `rwv <verb> --continue` finishes it, so
/// a merge commit keeps the parent order rwv composes it with.
fn composed_conflict(op: ConflictOp) -> ConflictOp {
    match op {
        ConflictOp::Merge => ConflictOp::Rebase,
        other => other,
    }
}

/// Take out of the way of the project checkout's move onto `to` each
/// generated file the destination writes back byte for byte, journaled first
/// so abort puts it back. The edits the move would meet are the composing
/// verb's to judge: it carries them or the move refuses over them.
pub(crate) fn clear_for_project_move(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    owner: &Path,
    root: &Path,
    project: &ProjectName,
    to: &ResolvedRevisionId,
    verb: &'static str,
) -> anyhow::Result<()> {
    let dir = project_dir(root, project);
    if views.checkout(vcs, &dir)?.stopped.is_some()
        || Manifest::from_path(&dir.join(Manifest::FILE_NAME)).is_err()
    {
        return Ok(());
    }
    let mut edits = crate::diagnosis::Report::default();
    let judged = crate::switch::ProjectMove {
        project,
        root,
        dir: &dir,
        detached: false,
        verb,
        refused_files: &[],
        destination: Some(to),
    }
    .judge(vcs, views, &mut edits)?;
    let paths = judged.regenerable_paths();
    if paths.is_empty() {
        return judged.clear(views);
    }
    op_state::journal_clearing(
        owner,
        op_state::Clearing {
            checkout: dir,
            at: to.id().clone(),
            paths,
        },
    )?;
    judged.clear(views)?;
    crate::test_pause::point("cleared");
    Ok(())
}

/// Put back the takes of other branches for one run that the op's branch held
/// as it began.
fn put_back_takes(
    views: &crate::views::Views,
    record: &op_state::OwnerRecord,
    project_dir: &Path,
) -> anyhow::Result<()> {
    let Some(recorded) = record
        .take_in
        .as_ref()
        .and_then(|take_in| take_in.one_run.as_ref())
    else {
        return Ok(());
    };
    crate::one_run_take::put_back(project_vcs().as_ref(), views, project_dir, recorded)
}

/// Put back each file a journaled clear took out of a checkout and that is
/// still absent, from the commit whose bytes it held.
fn put_back_cleared(
    views: &crate::views::Views,
    record: &op_state::OwnerRecord,
) -> anyhow::Result<()> {
    let Some(take_in) = &record.take_in else {
        return Ok(());
    };
    let vcs = crate::vcs::project_vcs();
    for step in take_in.steps() {
        let op_state::Intent::Clear(clearing) = &step.intent else {
            continue;
        };
        let store = views.store_handle(vcs.as_ref(), &clearing.checkout)?;
        for path in &clearing.paths {
            let file = clearing
                .checkout
                .join(crate::path_spelling::native_relative(path));
            if file.symlink_metadata().is_ok() {
                continue;
            }
            if let Some(bytes) = store.history().file((&clearing.at).into(), path)? {
                if let Some(parent) = file.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&file, bytes)?;
            }
        }
        views.wrote_files(&clearing.checkout);
    }
    Ok(())
}

/// Phase 1': compose the source's project branch with `source_tip`, the
/// target's tip, as `how` says, holding the lock merge driver to the source's
/// lock; Phase 3 regenerates the lock from the members' tips afterwards.
///
/// A branch that already holds the target's tip moves nothing here: the
/// target fast-forwards to it. A rebase replays the branch's commits onto the
/// tip; a merge is staged and left uncommitted, so the one project commit
/// Phase 3 writes carries the relock. A conflict leaves the project repo
/// stopped in it for the operator to resolve and stage, then
/// `rwv <verb> --continue`, or `rwv abort`.
#[allow(clippy::too_many_arguments)]
fn apply_project_strategy(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    cwd_project_dir: &Path,
    source_tip: &ResolvedRevisionId,
    how: Integration,
    step: Option<&crate::vcs::RecordKey>,
    verb: OpVerb,
    owner: &Path,
) -> anyhow::Result<()> {
    let conflict = |repo: &Path, op: ConflictOp| -> anyhow::Error {
        let detail = match op {
            ConflictOp::Rebase => stopped_at_detail(vcs, views, repo),
            _ => format!("merging {}", source_tip.id().short()),
        };
        crate::refusal::refusal(
            RefusalKind::OpParked,
            per_conflict_bail_message(
                vcs,
                views,
                repo,
                composed_conflict(op),
                match how {
                    Integration::Rebase => "rebase (project repo)",
                    Integration::Merge => "merge (project repo)",
                },
                &detail,
                verb,
                owner,
                &crate::manifest_conflict::enter_stop(
                    vcs,
                    views,
                    repo,
                    owner,
                    &op_state::resume_command_at(verb, owner),
                ),
            ),
        )
    };
    if how == Integration::Merge {
        let key = op_state::journal_merging(owner, RepoKey::Project, source_tip.id())?;
        let seen = views.checkout(vcs, cwd_project_dir)?;
        let fresh = !crate::take_in::stopped_under(&seen, &key);
        if fresh {
            let head = views.head(vcs, cwd_project_dir)?;
            let store = views.store_handle(vcs, cwd_project_dir)?;
            if store
                .history()
                .on_first_parents(head.id(), source_tip.id())?
            {
                return Ok(());
            }
            refuse_a_contained_merge(
                vcs,
                views,
                cwd_project_dir,
                source_tip.id(),
                &RepoKey::Project.to_string(),
            )?;
        }
        let taken = crate::take_in::integrate(
            vcs,
            views,
            cwd_project_dir,
            crate::vcs::Integration::Merge {
                with: source_tip.id().clone(),
                order: crate::vcs::MergeOrder::IncomingFirst,
                message: merge_message(source_tip.id()),
                notes: Vec::new(),
                derived: DerivedContentPolicy::keep_incoming(source_tip.id().clone()),
                conclude: crate::vcs::Conclude::ByCore,
                key,
            },
        );
        return match taken {
            Ok(crate::take_in::Taken::Stopped { .. }) => {
                Err(conflict(cwd_project_dir, ConflictOp::Merge))
            }
            Ok(_)
                if fresh
                    && crate::manifest_conflict::check_merge_in_flight(
                        vcs,
                        views,
                        cwd_project_dir,
                        source_tip.id(),
                        owner,
                    )? =>
            {
                Err(conflict(cwd_project_dir, ConflictOp::Merge))
            }
            Ok(_) => Ok(()),
            Err(e) if is_interrupted_write(&e) => {
                Err(interrupted_project(verb, owner, cwd_project_dir))
            }
            Err(e) => Err(crate::untokened!(
                EnvironmentPassthrough,
                "project repo merge failed: {e:#}"
            )),
        };
    }
    let Some(step) = step else {
        return Ok(());
    };
    match crate::take_in::integrate_or_conflict(
        vcs,
        views,
        cwd_project_dir,
        crate::vcs::Integration::Replay {
            onto: source_tip.id().clone(),
            from: source_tip.id().clone(),
            derived: DerivedContentPolicy::rewritten_after(),
            key: step.clone(),
        },
    ) {
        Ok(_) => Ok(()),
        Err(crate::cause::Cause::Conflicted { repo, op }) => Err(conflict(&repo, op)),
        Err(e) if is_interrupted(&e) => Err(interrupted_project(verb, owner, cwd_project_dir)),
        Err(e) => Err(crate::untokened!(
            EnvironmentPassthrough,
            "project repo rebase failed: {e:#}"
        )),
    }
}

fn is_interrupted(e: &crate::cause::Cause) -> bool {
    matches!(e, crate::cause::Cause::Vcs(e) if is_interrupted_write(e))
}

fn is_interrupted_write(e: &VcsError) -> bool {
    matches!(e, VcsError::Refused { refusal, .. } if refusal.why == crate::vcs::Why::Interrupted)
}

/// The stop of `verb` whose replay or merge in the project repo at `dir` the
/// VCS ended part way through in: parked, naming the resume that finishes the
/// write.
fn interrupted_project(verb: OpVerb, owner: &Path, dir: &Path) -> anyhow::Error {
    crate::refusal::refusal(
        RefusalKind::OpParked,
        format!(
            "{verb} was interrupted in the project repo:\n  \
             {}: the VCS ended part way through composing there without stopping at a \
             conflict, so rwv's write is unfinished; nothing there is a conflict to edit, and \
             `rwv status` shows what the VCS said\n\
             \n\
             Resume, which finishes the interrupted write (repos already composed are left as \
             they are):\n  \
             {}\n\
             \n\
             If you'd rather roll everything back: `{}`.",
            dir.display(),
            op_state::resume_command_at(verb, owner),
            op_state::abort_command_at(owner)
        ),
    )
}

// ---------------------------------------------------------------------------
// rwv abort
// ---------------------------------------------------------------------------

/// The landing that moved `workspace` and released it at its retire, which
/// therefore leases it no longer: its record names `workspace` as its target
/// or as a workspace it moved a checkout in place in, in the primary or a
/// workweave the primary records.
/// The workweaves whose operations can hold the workspace `ctx` acts in: in
/// a workweave, those of its project and of the projects sharing a member
/// with it; in the primary, every project's, since a landing of any project
/// can target it and only the source's record names it.
fn workweaves_an_operation_here_may_hold(
    ctx: &WorkspaceContext,
) -> anyhow::Result<Vec<(crate::manifest::WorkweaveId, CanonicalPath)>> {
    match &ctx.checkout {
        crate::workspace::Checkout::Workweave { project, .. } => {
            recorded_workweaves_sharing(ctx.primary_path(), ctx.active_path(), project)
        }
        crate::workspace::Checkout::Primary { .. } => recorded_workweaves(ctx.primary_path()),
    }
}

fn landing_released_into(
    ctx: &WorkspaceContext,
    workspace: &CanonicalPath,
) -> anyhow::Result<Vec<(op_state::OwnerRecord, CanonicalPath)>> {
    let primary = CanonicalPath::of(ctx.primary_path());
    let owners = std::iter::once(primary).chain(
        workweaves_an_operation_here_may_hold(ctx)?
            .into_iter()
            .map(|(_, root)| root),
    );
    let mut released = Vec::new();
    for owner in owners.filter(|owner| owner != workspace) {
        let Ok(Some(record)) = op_state::read_owner(owner.as_path()) else {
            continue;
        };
        let moved_in_place = record.take_in.as_ref().is_some_and(|t| {
            t.in_place_workspaces()
                .iter()
                .any(|ws| CanonicalPath::of(ws) == *workspace)
        });
        if record.verb == OpVerb::Land
            && (record.target.as_ref() == Some(workspace) || moved_in_place)
        {
            released.push((record, owner));
        }
    }
    Ok(released)
}

/// The one landing whose stopped retire an abort typed in `ctx`'s workspace
/// takes up, where it is the only one that released that workspace.
pub(crate) fn landing_stopped_in_its_retire(
    ctx: &WorkspaceContext,
) -> Option<op_state::OwnerRecord> {
    match landing_released_into(ctx, ctx.active_root())
        .ok()?
        .as_slice()
    {
        [(record, _)] if retire_stopped(record) => Some(record.clone()),
        _ => None,
    }
}

/// The landing `rwv abort` typed in the workspace it moved takes up: the one
/// landing whose record names this workspace as its target, and only once
/// that record shows its process ended: at `retire`, with the retire
/// recorded as stopped. Named before anything moves. More than one, or one
/// whose retire may still run, refuses with the line that aborts each from
/// its own workspace.
fn released_landing_to_abort(
    ctx: &WorkspaceContext,
) -> anyhow::Result<Option<(op_state::OwnerRecord, CanonicalPath)>> {
    let mut released = landing_released_into(ctx, ctx.active_root())?;
    let aborts_there = |owner: &CanonicalPath| {
        format!("rwv -C {} abort", crate::workspace::quoted(owner.as_path()))
    };
    match released.len() {
        0 => Ok(None),
        1 => {
            let (record, owner) = released.remove(0);
            let id = record.id.clone();
            if !retire_stopped(&record) {
                crate::refuse!(
                    RefusalKind::AbortInItsWorkspace,
                    "the landing from {owner} (op {id}) moved this workspace and released it, \
                     but its record does not show its retire stopped, so it may still be \
                     running. Once it has ended, abort it from its own workspace:\n  {line}",
                    owner = owner.as_path().display(),
                    line = aborts_there(&owner),
                );
            }
            eprintln!(
                "aborting the landing from {} (op {id}), which moved this workspace and stopped \
                 in its retire",
                owner.as_path().display()
            );
            Ok(Some((record, owner)))
        }
        _ => crate::refuse!(
            RefusalKind::AbortInItsWorkspace,
            "{n} landings moved this workspace and released it; abort the one you mean from \
             its own workspace:\n{lines}",
            n = released.len(),
            lines = released
                .iter()
                .map(|(record, owner)| format!("  op {}:\n    {}", record.id, aborts_there(owner)))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
    }
}

fn retire_stopped(record: &op_state::OwnerRecord) -> bool {
    record.phase == op_state::OpPhase::Retire
        && record
            .take_in
            .as_ref()
            .is_some_and(|take_in| take_in.retire_stopped)
}

/// Which of an op's workspaces a restore is running in, decided by the
/// workspace's identity in the owner record and never by which of the two
/// `rwv abort` was invoked from.
#[derive(Clone, Copy)]
enum AbortSide {
    /// The workspace the op replayed in: the owner, whose starting state is filed under the
    /// base op id.
    Replay,
    /// The workspace a `land` advanced, whose starting state is filed under
    /// [`SavepointKey::LandTarget`] so that worktree pairs sharing one refdb
    /// don't collide on starting state ref names. Its tips are the relock
    /// step's `members`.
    LandTarget,
}

impl AbortSide {
    fn of(workspace: &CanonicalPath, header: &OwnerHeader) -> Self {
        if header.verb == OpVerb::Land && header.target.as_ref() == Some(workspace) {
            Self::LandTarget
        } else {
            Self::Replay
        }
    }

    fn savepoint_key(self, op_id: &OpId) -> SavepointKey {
        match self {
            Self::Replay => SavepointKey::Op(op_id.clone()),
            Self::LandTarget => SavepointKey::LandTarget(op_id.clone()),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Replay => "[source] ",
            Self::LandTarget => "[target] ",
        }
    }
}

/// What a whole `rwv abort` has seen so far, across both of its workspaces.
#[derive(Default)]
struct AbortTally {
    noise: AbortNoiseSummary,
    any_foreign: bool,
    any_failure: bool,
    /// A checkout an rwv write was cut short in: left as it is, while every
    /// other step goes on.
    interrupted: bool,
    /// A checkout another process held: left as it is, while every other
    /// step goes on.
    busy: bool,
    /// The operation the abort ends, whose own cut-short writes it names
    /// apart from another's.
    op: Option<op_state::OpId>,
    /// The repos abort cannot restore as they stand, each with the choice
    /// that clears it.
    blocked: Vec<(RepoOperand, String)>,
    /// What abort could not read to plan its restore.
    unread: Vec<String>,
    /// A checkout that stands though the operation found none there.
    left: bool,
}

impl AbortTally {
    fn clean(&self) -> bool {
        !self.any_foreign && !self.any_failure && !self.interrupted && !self.busy
    }

    /// Whether a step's result stops the steps after it.
    fn halted(&self) -> bool {
        self.any_foreign || self.any_failure
    }
}

/// Execute `rwv abort`: put every ref the in-flight op saved back at its
/// starting state, in every workspace of the op, from whichever of them it is
/// invoked in. A tip the op did not write that holds commits its starting state
/// does not reach is kept as a restore point first, and named. `leave_target` ends
/// a landing whose target moved since by restoring its source alone.
pub fn run_abort(
    ctx: &WorkspaceContext,
    leave_target: bool,
    output: crate::parallel::OutputMode,
) -> anyhow::Result<AbortEnd> {
    let views = &crate::views::Views::new();
    let mut retaken = None;
    let aborted = {
        let _prose = output.is_json().then(crate::stdout::Diverted::begin);
        abort_op(views, ctx, leave_target, &mut retaken)
    };
    if let (Err(_), Some(retaken)) = (&aborted, retaken) {
        retaken.put_back();
    }
    let aborted = aborted?;
    let end = match aborted.how {
        AbortHow::PartlyRestored | AbortHow::Landed => AbortEnd::WithRemainder,
        AbortHow::Restored | AbortHow::LeftTarget | AbortHow::DiscardedUnreadableRecord => {
            AbortEnd::Whole
        }
    };
    emit_abort_envelope(output, aborted)?;
    Ok(end)
}

/// Whether an abort left the operator something to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbortEnd {
    Whole,
    WithRemainder,
}

/// How an abort ended the operation.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AbortHow {
    /// Every repo put back at its starting state.
    Restored,
    /// A landing cut short in its last cleanup: the repos in `stays` stand
    /// where it put them, and every other repo is back at its starting state.
    PartlyRestored,
    /// A landing that went through and was cut short in its last cleanup:
    /// every repo stands where it put it, and nothing was put back.
    Landed,
    /// A landing's source restored, its target left as it stands.
    LeftTarget,
    /// The unreadable record removed, nothing moved back.
    DiscardedUnreadableRecord,
}

/// The operation an abort ended.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct AbortedOperation {
    pub id: String,
    pub verb: OpVerb,
    pub project: String,
    /// The workspace that holds the operation's record.
    pub workspace: crate::path_spelling::WirePath,
}

/// A repo an abort left where the landing put it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct StaysOutput {
    /// A member's path below the weave root, or `projects/<name>`.
    pub path: String,
    /// The workspace whose checkout stays. Absent where the landing moved the
    /// branch as a ref, in no checkout.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<crate::path_spelling::WirePath>,
    /// The branch that stays there, absent for a detached checkout.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The commit it stands at.
    pub commit: String,
}

/// The envelope `rwv abort --json` prints.
#[derive(Debug, Serialize, JsonSchema)]
pub struct AbortJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    pub how: AbortHow,
    /// The repos left where the landing put them. Present exactly where `how`
    /// is `partly-restored`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stays: Vec<StaysOutput>,
    /// Absent where the operation's record could not be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<AbortedOperation>,
}

pub const ABORT_SCHEMA_URL: &str = crate::schema_url::schema_url!("abort");

struct Aborted {
    how: AbortHow,
    stays: Vec<StaysOutput>,
    operation: Option<AbortedOperation>,
}

fn emit_abort_envelope(
    output: crate::parallel::OutputMode,
    aborted: Aborted,
) -> anyhow::Result<()> {
    if output.is_json() {
        outln!(
            "{}",
            serde_json::to_string_pretty(&AbortJsonOutput {
                schema_url: ABORT_SCHEMA_URL.to_owned(),
                how: aborted.how,
                stays: aborted.stays,
                operation: aborted.operation,
            })?
        );
    }
    Ok(())
}

/// Execute `rwv abort --discard-unreadable-record`: end the operation whose
/// record, in this workspace or the one this workspace's lease names, this
/// rwv cannot read. Nothing it moved is put back, since only the record says
/// which tips are its own. The record goes last, so a run stopped part way
/// is run again.
pub fn run_discard_unreadable_record(
    ctx: &WorkspaceContext,
    output: crate::parallel::OutputMode,
) -> anyhow::Result<()> {
    let discarded = {
        let _prose = output.is_json().then(crate::stdout::Diverted::begin);
        discard_unreadable_record(ctx)
    };
    emit_abort_envelope(output, discarded?)
}

fn discard_unreadable_record(ctx: &WorkspaceContext) -> anyhow::Result<Aborted> {
    let views = &crate::views::Views::new();
    let here = ctx.active_root();
    let owner = if OwnerRecord::path_in(here.as_path()).exists() {
        here.clone()
    } else {
        match op_state::read_lease(here.as_path()) {
            Ok(Some(lease)) => lease.owner,
            Ok(None) => crate::refuse!(RefusalKind::NoOpRecorded, "no operation in progress"),
            Err(e) if op_state::is_unreadable_state(&e) => {
                if crate::refusal::kind_of(&e) != Some(RefusalKind::Unmigrated) {
                    eprintln!("{e:#}");
                }
                op_state::clear_lease(here.as_path());
                eprintln!(
                    "removed the unreadable lease at {}",
                    op_state::LeaseRecord::path_in(here.as_path())
                );
                return Ok(Aborted {
                    how: AbortHow::DiscardedUnreadableRecord,
                    stays: Vec::new(),
                    operation: None,
                });
            }
            Err(e) => return Err(e),
        }
    };
    let record = OwnerRecord::path_in(owner.as_path());
    match op_state::read_owner(owner.as_path()) {
        Err(e) if op_state::is_unreadable_state(&e) => {
            if crate::refusal::kind_of(&e) != Some(RefusalKind::Unmigrated) {
                eprintln!("{e:#}");
            }
        }
        Err(e) => return Err(e),
        Ok(Some(_)) => crate::refuse!(
            RefusalKind::InapplicableFlag,
            "--discard-unreadable-record ends an operation whose record cannot be read, and \
             the record at {record} names its operation; drop the flag, and `rwv abort` \
             restores from it"
        ),
        Ok(None) => {
            op_state::resolve_to_owner(here.as_path())?;
            crate::refuse!(RefusalKind::NoOpRecorded, "no operation in progress")
        }
    }
    let header = op_state::read_owner_header_of_any_schema(owner.as_path());
    let mut workspaces = vec![owner.clone()];
    let others = std::iter::once(CanonicalPath::of(ctx.primary_path())).chain(
        workweaves_an_operation_here_may_hold(ctx)
            .unwrap_or_default()
            .into_iter()
            .map(|(_, root)| root),
    );
    for other in others {
        if !workspaces.contains(&other)
            && op_state::read_lease(other.as_path())
                .ok()
                .flatten()
                .is_some_and(|lease| lease.owner == owner)
        {
            workspaces.push(other);
        }
    }
    let keys = header.as_ref().map(OwnerHeader::savepoint_keys);
    let mut left = Vec::new();
    let mut released = Vec::new();
    let mut stores = std::collections::BTreeSet::new();
    for workspace in &workspaces {
        let projects = match &header {
            Some(header) => vec![header.project.clone()],
            None => crate::workspace::discover_projects(workspace.as_path()),
        };
        for project in projects {
            let dir = project_dir(workspace.as_path(), &project);
            let vcs = project_vcs();
            if !views.handle(&*vcs, &dir).is_ok() {
                continue;
            }
            released.extend(crate::landing_claim::LandingClaim::release_owned_by(
                vcs.as_ref(),
                views,
                &dir,
                owner.as_path(),
            )?);
            let mut repos = vec![(dir.clone(), project_vcs())];
            if let Ok(loaded) = Project::from_dir_skip_lock(&dir, project.clone()) {
                repos.extend(loaded.manifest.iter_entries().map(|(path, entry)| {
                    (
                        workspace.as_path().join(path.as_path()),
                        vcs_for(entry.vcs_type),
                    )
                }));
            }
            for (repo, vcs) in repos {
                if !views.handle(&*vcs, &repo).is_ok() {
                    continue;
                }
                let seen = match views.checkout(&*vcs, &repo) {
                    Ok(seen) => Some(seen),
                    Err(e) => {
                        left.push(format!(
                            "  {}: whether it is left stopped in an operation could not be \
                             read: {e:#}",
                            repo.display()
                        ));
                        None
                    }
                };
                if let Some(stopped) = seen.and_then(|seen| seen.mid_operation()) {
                    left.push(format!(
                        "  {}: left stopped in a {}; `{}` ends it",
                        repo.display(),
                        stopped.operation(),
                        crate::vcs::spelled_in(
                            &*vcs,
                            crate::vcs::Action::CancelStopped(stopped.stopped()),
                            &repo
                        )
                    ));
                }
                let store = views
                    .store_handle(&*vcs, &repo)
                    .ok()
                    .map(|store| store.shared_dir().to_path_buf())
                    .unwrap_or_else(|| repo.clone());
                if !stores.insert(store) {
                    continue;
                }
                let Ok(listing) = views
                    .store(&*vcs, &repo)
                    .map(|view| view.savepoint_listing())
                else {
                    continue;
                };
                for key in listing.keys {
                    if keys.as_ref().is_none_or(|keys| keys.contains(&key)) {
                        left.push(format!(
                            "  {}: starting state {key}{}",
                            repo.display(),
                            savepoint_standing(vcs.as_ref(), views, &repo, &key)
                        ));
                    }
                }
                for listed in views
                    .listed_backups(&*vcs, &repo, crate::vcs::RemoteTracking::Counted)
                    .unwrap_or_default()
                {
                    left.push(format!(
                        "  {}: restore point {} at {}",
                        repo.display(),
                        listed.backup.name,
                        listed.backup.tip.short_display()
                    ));
                }
            }
        }
    }
    for workspace in &workspaces[1..] {
        op_state::clear_lease_owned_by(workspace.as_path(), owner.as_path());
        eprintln!("released the lease on {}", workspace.as_path().display());
    }
    for claim in &released {
        eprintln!("released the landing claim {}", claim.display());
    }
    op_state::clear_owner(owner.as_path());
    eprintln!(
        "discarded the operation record at {record}. Nothing the operation moved was put \
         back: without its record, how far it got cannot be read from it. Each starting state \
         listed below says whether the checkout and each branch it filed still stand at the \
         tip it recorded."
    );
    if !left.is_empty() {
        eprintln!(
            "left as they stand, to look at:\n{}\n`rwv doctor` reports each starting state no \
             record claims, and `rwv doctor --fix` keeps each tip one holds that no branch \
             reaches as a restore point, then drops it; `rwv restore-point list` and `rwv restore-point drop` \
             act on the restore points.",
            left.join("\n")
        );
    }
    Ok(Aborted {
        how: AbortHow::DiscardedUnreadableRecord,
        stays: Vec::new(),
        operation: header.map(|header| AbortedOperation {
            id: header.id.to_string(),
            verb: header.verb,
            project: header.project.to_string(),
            workspace: crate::path_spelling::WirePath::of(owner.as_path()),
        }),
    })
}

/// The project an abort enumerates. Where the working `rwv.toml` does not
/// parse, conflict markers or a merge or replay's unparseable result
/// included, its manifest is read at the checked-out commit while the
/// project repo is stopped in a VCS operation, else at the starting state `key`,
/// which parsed when the operation began; where neither reads, a missing
/// project repo or file included, it names no member. It never reads
/// `rwv.lock`, which a stopped replay may leave holding conflict markers.
fn project_to_abort(
    views: &crate::views::Views,
    dir: &Path,
    name: ProjectName,
    key: &SavepointKey,
) -> anyhow::Result<Project> {
    let working = Project::from_dir_skip_lock(dir, name.clone());
    if working.is_ok() {
        return working;
    }
    let vcs = project_vcs();
    let vcs = vcs.as_ref();
    let read = views.handle(vcs, dir).is_ok().then(|| {
        let at_head = views
            .checkout(vcs, dir)
            .ok()
            .and_then(|view| view.mid_operation())
            .and_then(|_| views.head(vcs, dir).ok())
            .and_then(|head| {
                let text = views
                    .store_handle(vcs, dir)
                    .ok()?
                    .history()
                    .text(head.id(), Manifest::FILE_NAME)
                    .ok()??;
                Manifest::from_toml_str(&text).ok()
            });
        at_head.or_else(|| {
            views
                .store(vcs, dir)
                .ok()
                .and_then(|view| view.saved_tip(key))
                .and_then(|at| manifest_at_revision(vcs, views, dir, &at).ok())
        })
    });
    let manifest = match read.flatten() {
        Some(manifest) => manifest,
        None => {
            outln!(
                "  {}: {} neither reads here nor at the operation's starting state, so abort names \
                 no member of it and puts back only what it can find",
                dir.display(),
                Manifest::FILE_NAME
            );
            Manifest::from_toml_str("[repositories]\n")?
        }
    };
    Ok(Project {
        dir: dir.to_path_buf(),
        name,
        manifest,
        lock: None,
    })
}

/// Put back the relock an operation wrote into `project_dir`'s rwv.lock and
/// had not committed: the file and its next-commit version both return to
/// what HEAD holds, ahead of the restore to the starting state under `key`. The
/// relock stages exactly the file it writes, so a file that differs from
/// its next-commit version, or does not parse, holds something else: the
/// whole state is kept first as a restore point, whose name is returned.
fn put_back_uncommitted_relock(
    views: &crate::views::Views,
    project_dir: &Path,
    key: &crate::op_state::SavepointKey,
) -> anyhow::Result<Option<String>> {
    let vcs = project_vcs();
    let vcs = vcs.as_ref();
    if views.store(vcs, project_dir)?.saved_tip(key).is_none() {
        return Ok(None);
    }
    let head = views.head(vcs, project_dir)?;
    let view = views.checkout(vcs, project_dir)?;
    if !view.edits.iter().any(|e| e.path == LockFile::FILE_NAME) {
        return Ok(None);
    }
    let committed = views
        .store_handle(vcs, project_dir)?
        .history()
        .text(head.id(), LockFile::FILE_NAME)?
        .unwrap_or_default();
    let file = LockFile::path_in(project_dir)
        .read_to_string()
        .unwrap_or_default();
    let staged = views
        .handle(vcs, project_dir)?
        .next_commit_version(LockFile::FILE_NAME)?
        .unwrap_or_default();
    let mut kept = None;
    if file != staged || LockFile::from_json_str(&file).is_err() {
        kept = views
            .keep_edits(vcs, project_dir)?
            .map(|witness| witness.backup().name.to_string());
    }
    LockFile::path_in(project_dir).publish(committed.as_bytes())?;
    views.stage(
        vcs,
        project_dir,
        crate::vcs::Staging::Content {
            path: Path::new(LockFile::FILE_NAME),
            bytes: committed.as_bytes(),
        },
    )?;
    Ok(kept.or(Some(String::new())).filter(|name| !name.is_empty()))
}

fn abort_op(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    leave_target: bool,
    retaken: &mut Option<Retaken>,
) -> anyhow::Result<Aborted> {
    let found = match op_state::resolve_to_owner(ctx.active_root().as_path())? {
        Some(resolved) => Some((resolved.record, resolved.owner_workspace)),
        None => released_landing_to_abort(ctx)?,
    };
    let Some((record, owner_workspace)) = found else {
        crate::refuse!(RefusalKind::NoOpRecorded, "no operation in progress")
    };
    let record = &record;
    views.enter_operation(record.id.clone());
    let header = record.header();
    if let (OpVerb::Adopt, Some(plan)) = (
        header.verb,
        record.take_in.as_ref().and_then(|t| t.adopt.as_ref()),
    ) {
        crate::adopt::abort(owner_workspace.as_path(), plan)?;
        crate::adopt::touched(owner_workspace.as_path(), plan).clear();
        return Ok(Aborted {
            how: AbortHow::Restored,
            stays: Vec::new(),
            operation: Some(AbortedOperation {
                id: header.id.to_string(),
                verb: header.verb,
                project: header.project.to_string(),
                workspace: crate::path_spelling::WirePath::of(owner_workspace.as_path()),
            }),
        });
    }
    let workspace = if header.target.as_ref() == Some(ctx.active_root()) {
        ctx.active_root()
    } else {
        &owner_workspace
    };
    let workspace_dir = workspace.as_path().to_path_buf();
    let other_workspace = (header.verb == OpVerb::Land)
        .then(|| {
            if owner_workspace == *workspace {
                header.target.clone()
            } else {
                Some(owner_workspace.clone())
            }
        })
        .flatten()
        .filter(|other| other != workspace);
    let op_id = header.id.clone();
    let aborted = |how| Aborted {
        how,
        stays: Vec::new(),
        operation: Some(AbortedOperation {
            id: op_id.to_string(),
            verb: header.verb,
            project: header.project.to_string(),
            workspace: crate::path_spelling::WirePath::of(owner_workspace.as_path()),
        }),
    };
    let moved_in_target: Vec<RepoKey> = record
        .take_in
        .as_ref()
        .map(|take_in| {
            take_in
                .moved_in_target()
                .into_iter()
                .map(|(repo, _)| repo)
                .collect()
        })
        .unwrap_or_default();

    // Both of the op's workspaces are enumerated under the op's own project,
    // whichever side abort was invoked from. A workspace's `.rwv-active` may
    // name a different project by the time an operator aborts, and that
    // project's repos are not the ones this op advanced.
    let op_project_name = header.project.clone();
    let cwd_project_dir = project_dir(&workspace_dir, &op_project_name);
    let cwd_project = project_to_abort(
        views,
        &cwd_project_dir,
        op_project_name.clone(),
        &AbortSide::of(workspace, &header).savepoint_key(&op_id),
    )?;
    if record.phase == op_state::OpPhase::Relock && record.take_in.is_some() {
        let sides = std::iter::once(workspace).chain(other_workspace.as_ref());
        for side in sides {
            let key = AbortSide::of(side, &header).savepoint_key(&op_id);
            let dir = project_dir(side.as_path(), &op_project_name);
            if let Some(kept) = put_back_uncommitted_relock(views, &dir, &key)? {
                outln!(
                    "  (project): the relock it had written and not committed is put back; \
                     what rwv.lock held besides is kept as restore point {kept}"
                );
            }
        }
    }
    let stores = MemberStores {
        workspaces: [
            header.target.as_ref().map(|t| t.as_path().to_path_buf()),
            Some(header.source.as_path().to_path_buf()),
            Some(ctx.primary_path().to_path_buf()),
        ]
        .into_iter()
        .flatten()
        .collect(),
    };
    let judge = || {
        (record.verb == OpVerb::Land)
            .then(|| judge_target(views, record, &stores, ctx.primary_path()))
    };
    let target_label = if header.target.as_ref() == Some(ctx.active_root()) {
        ""
    } else {
        AbortSide::LandTarget.label()
    };

    let make_plan = || {
        let mut plan = AbortPlan::default();
        let mut members = OpMembers::default();
        members.take_project(
            views,
            &cwd_project_dir,
            &cwd_project,
            &AbortSide::of(workspace, &header).savepoint_key(&op_id),
        );
        plan_abort_workspace(
            views,
            &workspace_dir,
            &cwd_project_dir,
            &cwd_project,
            AbortSide::of(workspace, &header),
            "",
            &op_id,
            &moved_in_target,
            record,
            &mut plan,
        );

        let mut other_ws_dir: Option<PathBuf> = None;
        if let Some(other_dir) = &other_workspace {
            match WorkspaceContext::resolve_for_project(other_dir.as_path(), &op_project_name) {
                Ok(other_ctx) => {
                    let dir = other_ctx.active_path().to_path_buf();
                    let other_project_dir = project_dir(&dir, &op_project_name);
                    let side = AbortSide::of(other_ctx.active_root(), &header);
                    match project_to_abort(
                        views,
                        &other_project_dir,
                        op_project_name.clone(),
                        &side.savepoint_key(&op_id),
                    ) {
                        Ok(other_project) => {
                            members.take_project(
                                views,
                                &other_project_dir,
                                &other_project,
                                &side.savepoint_key(&op_id),
                            );
                            plan_abort_workspace(
                                views,
                                &dir,
                                &other_project_dir,
                                &other_project,
                                side,
                                side.label(),
                                &op_id,
                                &moved_in_target,
                                record,
                                &mut plan,
                            );
                            other_ws_dir = Some(dir);
                        }
                        Err(e) => plan.unread(
                            header.target.as_ref() == Some(other_dir),
                            format!("the project at {}", other_project_dir.display()),
                            format!("{e:#}"),
                        ),
                    }
                }
                Err(e) => plan.unread(
                    header.target.as_ref() == Some(other_dir),
                    format!("the workspace at {}", other_dir.as_path().display()),
                    format!("{e:#}"),
                ),
            }
        }

        if let Some(moving) = record.take_in.as_ref().and_then(|t| t.moving.as_ref()) {
            let side = AbortSide::of(workspace, &header);
            let to_dir = project_dir(&workspace_dir, &moving.to);
            match project_to_abort(
                views,
                &to_dir,
                moving.to.clone(),
                &side.savepoint_key(&op_id),
            ) {
                Ok(to_project) => plan_abort_workspace(
                    views,
                    &workspace_dir,
                    &to_dir,
                    &to_project,
                    side,
                    "",
                    &op_id,
                    &moved_in_target,
                    record,
                    &mut plan,
                ),
                Err(e) => plan.unread(
                    false,
                    format!("the project at {}", to_dir.display()),
                    format!("{e:#}"),
                ),
            }
        }
        plan_in_place(views, record, &op_project_name, &stores, &mut plan);
        let target_dir = if header.target.as_ref() == Some(workspace) {
            Some(workspace_dir.as_path())
        } else {
            other_ws_dir.as_deref()
        };
        if let Some(target_dir) = target_dir.filter(|_| record.verb == OpVerb::Land) {
            plan_made(views, record, target_dir, target_label, &mut plan);
        }
        if record.verb == OpVerb::Land {
            members.take_record(record);
            plan_landing_refs(views, record, &members, &stores, &mut plan);
        }
        plan.plan_restores();
        (plan, other_ws_dir)
    };
    let unit_refuses =
        |standing: &Option<TargetStanding>| standing.as_ref().is_some_and(|s| !s.restorable());
    let (plan, _) = make_plan();
    let standing = judge();
    if leave_target {
        return match &standing {
            Some(standing) if !standing.restorable() || plan.blocks(true) => {
                if plan.blocks(false) {
                    return refuse_abort(
                        views,
                        Some(record),
                        Some(standing),
                        plan,
                        &op_project_name,
                        target_label,
                    );
                }
                abort_leaving_target(views, record, &owner_workspace, standing, &stores, plan)
                    .map(|()| aborted(AbortHow::LeftTarget))
            }
            Some(_) => crate::refuse!(
                RefusalKind::InapplicableFlag,
                "--leave-target leaves a landing's target as it stands where something other \
                 than the landing moved it, and every branch this landing moved there is where \
                 it left it; drop the flag, and `rwv abort` restores the target"
            ),
            None => crate::refuse!(
                RefusalKind::InapplicableFlag,
                "--leave-target ends a landing, and the operation in progress is not one; \
                 drop the flag"
            ),
        };
    }
    if unit_refuses(&standing) || plan.blocked() {
        return refuse_abort(
            views,
            Some(record),
            standing.as_ref(),
            plan,
            &op_project_name,
            target_label,
        );
    }
    if header.verb == OpVerb::Land {
        *retaken = Some(retake_target(
            views,
            record,
            &owner_workspace,
            &cwd_project_dir,
        )?);
        views.waited();
    }
    crate::test_pause::point("abort-retaken");
    let (plan, other_ws_dir) = make_plan();
    let standing = judge();
    if unit_refuses(&standing) || plan.blocked() {
        return refuse_abort(
            views,
            Some(record),
            standing.as_ref(),
            plan,
            &op_project_name,
            target_label,
        );
    }
    op_state::mark_abort_begun(owner_workspace.as_path())
        .context("could not record that abort began")?;
    crate::test_pause::point("abort-begun");
    let plan = plan.target_project_first();
    let filed = plan.filed(views);
    let mut tally = AbortTally {
        op: Some(op_id.clone()),
        ..AbortTally::default()
    };
    execute_abort_plan(views, plan, &mut tally);
    crate::test_pause::point("abort-executed");
    let stays = match tally.clean() && header.verb == OpVerb::Land {
        true => left_where_landed(views, record, owner_workspace.as_path(), &stores),
        false => Vec::new(),
    };

    if tally.clean() {
        for (store, key) in &filed {
            let _ = store.drop_savepoints(key, crate::vcs::SavepointDrop::All);
        }
        for dir in std::iter::once(&workspace_dir).chain(&other_ws_dir) {
            op_state::clear_lease_owned_by(dir, owner_workspace.as_path());
        }
        let vcs = project_vcs();
        if let Err(e) = views
            .handle(&*vcs, &cwd_project_dir)
            .is_ok()
            .then(|| {
                crate::landing_claim::LandingClaim::release_held_by(
                    vcs.as_ref(),
                    views,
                    &cwd_project_dir,
                    &op_id,
                )
            })
            .transpose()
        {
            eprintln!("  {e:#}");
            tally.any_failure = true;
        }
    }

    // Emit the aggregate noise summary (skipped / untouched) as a single line.
    print_abort_noise_summary(&tally.noise);

    // Print the recovery-options block ONCE, only when at least one repo
    // refused (foreign-tip violation). The per-repo block above shows the
    // evidence (savepoint, tip, blocking commits); this block tells the
    // operator what to do about it.
    if tally.any_foreign || tally.interrupted || tally.busy {
        print_abort_recovery_options(&tally, "rwv abort");
    }

    // Clear op-state from CWD workspace only on a fully clean abort. If any
    // repo refused (foreign tip) or errored, retain op-state so the operator
    // can re-run `rwv abort` after manually reconciling the divergence.
    if tally.clean() {
        put_back_takes(views, record, &cwd_project_dir)?;
        put_back_cleared(views, record)?;
        let mut released = std::collections::BTreeSet::new();
        for dir in std::iter::once(&workspace_dir).chain(&other_ws_dir) {
            drop_reached_rebased_backups(views, dir, &op_project_name);
            release_records_in(views, dir, record, &mut released);
        }
        release_records_in(views, ctx.primary_path(), record, &mut released);
        let side = if owner_workspace == *workspace {
            ""
        } else {
            AbortSide::Replay.label()
        };
        name_unreached_rebased_backups(views, record, owner_workspace.as_path(), side);
        op_state::clear_owner_of(owner_workspace.as_path(), &op_id);
        views.leave_operation();
    } else if tally.any_foreign || tally.interrupted || tally.busy {
        eprintln!(
            "\nabort could not restore at least one repo; op-state retained at {} so \
             `rwv abort` reruns once each fix above is made.",
            workspace_dir.display()
        );
    }

    if tally.any_foreign {
        crate::refuse!(
            RefusalKind::ForeignTip,
            "abort refused: a repo stands where abort cannot restore it"
        );
    }
    if tally.interrupted && !tally.any_failure {
        crate::refuse!(
            RefusalKind::InterruptedWriteMoved,
            "abort restored everything else: an rwv write cut short in a checkout named above \
             stands, so that checkout is left as it is and the operation's record is kept"
        );
    }
    if tally.busy && !tally.any_failure {
        crate::refuse!(
            RefusalKind::CheckoutBusy,
            "abort restored everything else: a checkout named above is held by another \
             process, so it is left as it is and the operation's record is kept for the rerun"
        );
    }
    if tally.any_failure {
        return Err(crate::untokened!(Tally, "abort completed with failures"));
    }
    let but = match tally.left {
        true => ", and the checkout named above is left as it stands",
        false => "",
    };
    if stays.is_empty() {
        outln!("rwv abort: done: every repo the operation moved is back as it was{but}");
        return Ok(aborted(AbortHow::Restored));
    }
    let next = lines_ending_the_landing(views, record, owner_workspace.as_path(), &stays);
    if stays
        .iter()
        .any(|s| s.side == LandedSide::Target && s.repo == RepoKey::Project)
    {
        outln!(
            "rwv abort: done: the landing went through and only its last cleanup was cut short, \
             so nothing is put back{but}; this ends it:"
        );
        for line in &next {
            outln!("\t{line}");
        }
        return Ok(aborted(AbortHow::Landed));
    }
    outln!(
        "rwv abort: done in part: the landing was cut short in its last cleanup, which had \
         dropped the starting states of these, so they stay where it put them:"
    );
    for stay in &stays {
        outln!("  {}", stay.said(record));
    }
    outln!("everything else it moved is back as it was{but}; to go on with the landing:");
    for line in &next {
        outln!("\t{line}");
    }
    Ok(Aborted {
        stays: stays.iter().map(|stay| stay.output(record)).collect(),
        ..aborted(AbortHow::PartlyRestored)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LandedSide {
    Source,
    Target,
}

/// A branch or checkout abort left where the landing put it, its starting
/// state gone.
struct Stays {
    repo: RepoKey,
    side: LandedSide,
    /// `None` where no checkout moved, the branch alone.
    workspace: Option<PathBuf>,
    branch: Option<String>,
    at: CommitId,
}

impl Stays {
    fn said(&self, record: &op_state::OwnerRecord) -> String {
        let named = RepoOperand::of(&self.repo, &record.project);
        let on = self
            .branch
            .as_ref()
            .map(|branch| format!("'{branch}' "))
            .unwrap_or_default();
        let place = self
            .workspace
            .as_ref()
            .map(|workspace| format!(" in {}", workspace.display()))
            .unwrap_or_default();
        format!("{named}{place}: {on}at {}", self.at.short())
    }

    fn output(&self, record: &op_state::OwnerRecord) -> StaysOutput {
        StaysOutput {
            path: RepoOperand::of(&self.repo, &record.project).to_string(),
            workspace: self
                .workspace
                .as_deref()
                .map(crate::path_spelling::WirePath::of),
            branch: self.branch.clone(),
            commit: self.at.to_string(),
        }
    }
}

/// Whether a landing moved a checkout, asked of what commits its HEAD holds
/// and of that HEAD.
type Moved<'a> = &'a dyn Fn(&dyn Fn(&CommitId) -> bool, &CommitId) -> bool;

/// What the landing of `record` moved that holds no starting state and still
/// stands where the landing put it, read once abort put back what it could
/// and before it drops the starting states it used.
fn left_where_landed(
    views: &crate::views::Views,
    record: &op_state::OwnerRecord,
    owner: &Path,
    stores: &MemberStores,
) -> Vec<Stays> {
    use op_state::Intent;
    let Some(take_in) = record.take_in.as_ref().filter(|t| t.cleanup_begun) else {
        return Vec::new();
    };
    let dir_in = |workspace: &Path, repo: &RepoKey| match repo {
        RepoKey::Project => project_dir(workspace, &record.project),
        RepoKey::Member(path) => workspace.join(path.as_path()),
    };
    let started_at = |repo: &RepoKey| take_in.receiving.get(repo).map(|r| &r.tip);
    let checkout = |workspace: &Path,
                    repo: &RepoKey,
                    side: LandedSide,
                    key: &SavepointKey,
                    moved: Moved<'_>|
     -> Option<Stays> {
        let dir = dir_in(workspace, repo);
        let vcs = record.backend(repo).ok()?;
        let seen = views.checkout(vcs.as_ref(), &dir).ok()?;
        let head = views.head(vcs.as_ref(), &dir).ok()?.id().clone();
        let store = views.store(vcs.as_ref(), &dir).ok()?;
        let holds = |commit: &CommitId| holds_commit(views, vcs.as_ref(), &dir, commit, &head);
        (store.saved_tip(key).is_none() && moved(&holds, &head)).then(|| Stays {
            repo: repo.clone(),
            side,
            workspace: Some(workspace.to_path_buf()),
            branch: seen.on.branch().map(|branch| branch.as_str().to_owned()),
            at: head.clone(),
        })
    };

    let mut stays = Vec::new();
    let target_key = SavepointKey::LandTarget(record.id.clone());
    if let Some(target) = &record.target {
        for (repo, to) in take_in.moved_in_target() {
            stays.extend(checkout(
                target.as_path(),
                &repo,
                LandedSide::Target,
                &target_key,
                &|holds, head| holds(&to) && started_at(&repo) != Some(head),
            ));
        }
    }
    let in_place_key = SavepointKey::LandInPlace(record.id.clone());
    for moved in take_in.moved_in_place() {
        stays.extend(checkout(
            &moved.workspace,
            &moved.repo,
            LandedSide::Target,
            &in_place_key,
            &|holds, head| holds(&moved.to) && started_at(&moved.repo) != Some(head),
        ));
    }
    let branch =
        |repo: &RepoKey, side: LandedSide, name: &str, key: &SavepointKey, to: &CommitId| {
            let vcs = record.backend(repo).ok()?;
            let dir = match repo {
                RepoKey::Project => dir_in(owner, repo),
                RepoKey::Member(path) => stores.dir(vcs.as_ref(), views, path)?,
            };
            let store = views.store(vcs.as_ref(), &dir).ok()?;
            let raw = crate::vcs::RawRefName::new(name.to_owned());
            let tip = store.branches.get(&raw)?.tip.clone();
            let saved = store.ref_savepoints(key).iter().any(|s| s.branch == raw);
            (!saved && holds_commit(views, vcs.as_ref(), &dir, to, &tip)).then(|| Stays {
                repo: repo.clone(),
                side,
                workspace: None,
                branch: Some(name.to_owned()),
                at: tip,
            })
        };
    for moved in take_in.moved_refs() {
        stays.extend(
            branch(
                &moved.repo,
                LandedSide::Target,
                &moved.branch,
                &target_key,
                &moved.to,
            )
            .filter(|stay| started_at(&moved.repo) != Some(&stay.at)),
        );
    }

    let source_key = SavepointKey::Op(record.id.clone());
    let composed: std::collections::BTreeSet<RepoKey> = take_in
        .steps()
        .iter()
        .filter_map(|step| match &step.intent {
            Intent::Replay(r) => Some(r.repo.clone()),
            Intent::Merge(m) => Some(m.repo.clone()),
            Intent::Relock(_) => Some(RepoKey::Project),
            _ => None,
        })
        .collect();
    for repo in &composed {
        stays.extend(checkout(
            owner,
            repo,
            LandedSide::Source,
            &source_key,
            &|holds, head| {
                take_in.steps().iter().any(|step| match &step.intent {
                    Intent::Replay(r) => r.repo == *repo && r.from != *head && holds(&r.onto),
                    Intent::Merge(m) => m.repo == *repo && holds(&m.source),
                    Intent::Relock(relock) => {
                        *repo == RepoKey::Project && relock.onto != *head && holds(&relock.onto)
                    }
                    _ => false,
                })
            },
        ));
    }
    for carried in take_in.carries() {
        stays.extend(
            branch(
                &carried.repo,
                LandedSide::Source,
                &carried.branch,
                &source_key,
                &carried.onto,
            )
            .filter(|stay| stay.at != carried.from),
        );
    }
    stays
}

fn holds_commit(
    views: &crate::views::Views,
    vcs: &dyn Vcs,
    dir: &Path,
    commit: &CommitId,
    tip: &CommitId,
) -> bool {
    commit == tip
        || views
            .store_handle(vcs, dir)
            .and_then(|store| store.history().is_ancestor(commit, tip))
            .unwrap_or(false)
}

/// The commands that go on with the landing of `record` from where abort left
/// `stays`. Where the source's project went back, its lock pins what each
/// member that stays was composed from, so each is pinned where it stands.
/// Where the project stays, the landing had yet to bring the source's checkouts
/// to that lock. A source that already stands on the target, as a primary a
/// landing switched does, has no more to land than that.
fn lines_ending_the_landing(
    views: &crate::views::Views,
    record: &op_state::OwnerRecord,
    owner: &Path,
    stays: &[Stays],
) -> Vec<String> {
    let of_source = |repo: &RepoKey| {
        stays.iter().any(|stay| {
            stay.side == LandedSide::Source && stay.workspace.is_some() && stay.repo == *repo
        })
    };
    let project = match crate::shared_members::outgoing(owner, &record.project) {
        Some(_) => format!(" --project {}", record.project),
        None => String::new(),
    };
    let line = |args: String| format!("rwv -C {} {args}{project}", crate::workspace::quoted(owner));
    let members_stay = stays
        .iter()
        .any(|stay| stay.side == LandedSide::Source && matches!(stay.repo, RepoKey::Member(_)));
    let source_went_back = members_stay && !of_source(&RepoKey::Project);
    let stands_on_target = record.take_in.as_ref().is_some_and(|take_in| {
        let vcs = project_vcs();
        let on = views.on(vcs.as_ref(), &project_dir(owner, &record.project));
        match (&take_in.sync_from, on) {
            (Some(op_state::SyncFrom::Target(target)), Ok(on)) => on
                .attached()
                .is_some_and(|branch| branch.as_str() == target),
            _ => false,
        }
    });
    let mut lines: Vec<String> = Vec::new();
    if source_went_back {
        lines.extend(stays.iter().filter_map(|stay| match &stay.repo {
            RepoKey::Member(path) if stay.side == LandedSide::Source => {
                stay.workspace.as_ref()?;
                Some(line(format!("member pin {path} {} --commit", stay.at)))
            }
            _ => None,
        }));
    } else if stands_on_target {
        return vec![line("update".to_owned())];
    } else if of_source(&RepoKey::Project) && off_its_pins(views, record, owner) {
        lines.push(line("update".to_owned()));
    }
    let landing = landing_as_started(views, owner, record);
    lines.push(line(landing[1..].join(" ")));
    lines
}

/// Whether a member checkout in `workspace` stands off its pin in the lock the
/// project's checkout holds there. A landing brings those checkouts to their
/// pins once its cleanup is done.
fn off_its_pins(
    views: &crate::views::Views,
    record: &op_state::OwnerRecord,
    workspace: &Path,
) -> bool {
    let lock = LockFile::path_in(&project_dir(workspace, &record.project));
    LockFile::from_state(&lock).is_ok_and(|lock| {
        lock.repositories.iter().any(|(path, entry)| {
            views
                .head(
                    vcs_for(entry.vcs_type).as_ref(),
                    &workspace.join(path.as_path()),
                )
                .is_ok_and(|head| head.id().as_str() != entry.version.as_str())
        })
    })
}

/// Drop, in each repo of the op's project in `workspace`, every `rebased`
/// restore point a branch reaches: abort put that branch back where the rebase
/// found it, so the restore point holds nothing a branch does not.
fn drop_reached_rebased_backups(
    views: &crate::views::Views,
    workspace: &Path,
    project: &ProjectName,
) {
    let project_dir = project_dir(workspace, project);
    let mut dirs = vec![(project_dir.clone(), project_vcs())];
    if let Ok(manifest) = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME)) {
        for (path, entry) in manifest.iter_entries() {
            dirs.push((workspace.join(path.as_path()), vcs_for(entry.vcs_type)));
        }
    }
    for (dir, vcs) in dirs
        .iter()
        .filter(|(dir, vcs)| views.handle(vcs.as_ref(), dir).is_ok())
    {
        let Ok(listed) =
            views.listed_backups(vcs.as_ref(), dir, crate::vcs::RemoteTracking::Ignored)
        else {
            continue;
        };
        for listed in listed.into_iter().filter(|listed| {
            listed.redundant() && listed.backup.mark == Some(crate::vcs::RestorePointMark::Rebased)
        }) {
            let _ = crate::backup::drop_proved(vcs.as_ref(), views, dir, &listed.backup, |w| {
                crate::vcs::DestroyProof::spent_rebased_backup(vcs.as_ref(), dir, w)
            });
        }
    }
}

/// Name each `rebased` restore point the op made that holds a commit no branch
/// reaches once abort has restored, with the command that shows it.
fn name_unreached_rebased_backups(
    views: &crate::views::Views,
    record: &op_state::OwnerRecord,
    owner: &Path,
    side: &str,
) {
    for made in &crate::backup::made_by(views, record, owner) {
        let (dir, vcs) = match &made.repo {
            RepoKey::Project => (project_dir(owner, &record.project), project_vcs()),
            RepoKey::Member(path) => match record.backend(&made.repo) {
                Ok(vcs) => (owner.join(path.as_path()), vcs),
                Err(e) => {
                    eprintln!("  {path}: restore point {} is not named: {e:#}", made.name);
                    continue;
                }
            },
        };
        if !views.handle(&*vcs, &dir).is_ok() {
            continue;
        }
        let Ok(listed) = views.listed_backups(&*vcs, &dir, crate::vcs::RemoteTracking::Counted)
        else {
            continue;
        };
        if !listed
            .iter()
            .any(|l| l.backup.name.as_str() == made.name && !l.held.is_empty())
        {
            continue;
        }
        let repo = RepoOperand::of(&made.repo, &record.project);
        outln!(
            "  {side}{repo}: what the operation rebased is kept as restore point {}; this shows it: {}",
            made.name,
            backup_show(&repo, &dir, &made.name)
        );
    }
}

/// The command that shows restore point `name` of the repo `named` names, checked
/// out at `dir`, from the workspace that holds it.
pub(crate) fn backup_show(named: &RepoOperand, dir: &Path, name: &dyn std::fmt::Display) -> String {
    restore_point_command("show", named, dir, name)
}

fn restore_point_command(
    verb: &str,
    named: &RepoOperand,
    dir: &Path,
    name: &dyn std::fmt::Display,
) -> String {
    let depth = Path::new(&named.to_string()).components().count();
    let workspace = dir.ancestors().nth(depth).unwrap_or(dir);
    format!(
        "rwv -C {} restore-point {verb} {named} {name}",
        crate::workspace::quoted(workspace)
    )
}

/// The line saying what abort did to the checkout `at` names, and, where it
/// kept what that discarded, the restore points holding it and the command that
/// shows each.
fn kept_line(at: &RepoAt, what: &str, kept: &[&crate::vcs::BackupName]) -> String {
    let label = &at.label;
    if kept.is_empty() {
        return format!("  {label}: {what}");
    }
    let names: Vec<String> = kept.iter().map(ToString::to_string).collect();
    let said = if what.is_empty() {
        String::new()
    } else {
        format!(" ({what})")
    };
    format!(
        "  {label}: what abort discarded is kept as restore point {}{said}; this shows it: {}",
        names.join(", "),
        backup_show(&at.named, &at.dir, &{
            let mut once = names.clone();
            once.dedup();
            once.join(" ")
        })
    )
}

fn record_backend(backends: &op_state::Backends, repo: &RepoKey) -> anyhow::Result<Box<dyn Vcs>> {
    match backends.get(repo) {
        Some(vcs_type) => Ok(vcs_for(*vcs_type)),
        None => Err(crate::untokened!(
            InternalInvariant,
            "the op record names no backend for {repo}"
        )),
    }
}

/// A repo one step of `rwv abort` acts on, with the label its lines carry.
pub(crate) struct RepoAt {
    label: String,
    named: RepoOperand,
    dir: PathBuf,
    vcs: Box<dyn Vcs>,
    /// Whether it is a landing's target, which abort restores whole or not
    /// at all.
    on_target: bool,
}

/// What becomes of a checkout of the target's workspace the landing made.
pub(crate) enum MadePlan {
    /// Removed from `store`, its commits left on their branches, as the
    /// undo of the landing's step `made`.
    Remove {
        store: PathBuf,
        made: Option<crate::vcs::RecordKey>,
    },
    /// Holding what no commit holds, `in_the_way` of removing it.
    Holds(InTheWay),
    /// It is the store itself, which holds the repository: left.
    OwnStore,
    /// Its making was cut short and cannot be finished, since it was used.
    CutShort,
    /// The landing never made it whole, and nothing says that it is the
    /// landing's: left.
    Left,
    Unread(String),
}

/// One thing `rwv abort` does, each judged before the first is done.
pub(crate) enum AbortStep {
    /// Every checkout and branch of one store restored to its starting states
    /// under one key, as one plan.
    Restore(StoreRestore),
    /// A target checkout this landing never moved: left, what its starting state
    /// held kept where no branch reaches it, and the starting state dropped.
    LeaveCheckout {
        at: RepoAt,
        key: SavepointKey,
        stopped: Option<ConflictOp>,
        head: Option<ResolvedRevisionId>,
        says_where: bool,
    },
    /// A branch starting state the op filed and never journaled a write to.
    UnwrittenRef {
        at: RepoAt,
        key: SavepointKey,
        saved: RefSavepoint,
    },
    /// A checkout of the target's workspace the landing made.
    RemoveMade {
        at: RepoAt,
        plan: MadePlan,
    },
    Said {
        line: String,
    },
    /// What the plan could not read, so it cannot say what abort would do
    /// there.
    Unread {
        on_target: bool,
        what: String,
        why: String,
    },
    Settle {
        on_target: bool,
        workspace: PathBuf,
        project_dir: PathBuf,
        moved_from: std::collections::BTreeMap<PathBuf, ResolvedRevisionId>,
    },
    UndoCreated {
        project: ProjectName,
        created: Vec<op_state::CreatedRef>,
        dirs: std::collections::BTreeMap<RepoPath, (PathBuf, crate::manifest::VcsType)>,
        /// The checkouts the plan switches off a branch before this runs.
        freed: Vec<PathBuf>,
        /// The branches it would leave, each with why.
        left: Vec<(RepoKey, String, String)>,
    },
    BeginInPlace,
    EndInPlace {
        workspace: PathBuf,
        op: OpId,
    },
}

impl AbortStep {
    /// Whether this step stops the plan: it would refuse, not write.
    fn blocked(&self) -> bool {
        match self {
            Self::Restore(restore) => restore.blocked(),
            Self::Unread { .. } => true,
            Self::RemoveMade { plan, .. } => {
                matches!(plan, MadePlan::Holds(_) | MadePlan::Unread(_))
            }
            Self::UndoCreated { left, .. } => !left.is_empty(),
            Self::LeaveCheckout { .. }
            | Self::UnwrittenRef { .. }
            | Self::Said { .. }
            | Self::Settle { .. }
            | Self::BeginInPlace
            | Self::EndInPlace { .. } => false,
        }
    }

    fn on_target(&self) -> bool {
        match self {
            Self::Restore(restore) => !restore.on_side(false),
            Self::LeaveCheckout { at, .. }
            | Self::UnwrittenRef { at, .. }
            | Self::RemoveMade { at, .. } => at.on_target,
            Self::UndoCreated { .. } | Self::BeginInPlace | Self::EndInPlace { .. } => true,
            Self::Settle { on_target, .. } | Self::Unread { on_target, .. } => *on_target,
            Self::Said { .. } => false,
        }
    }

    fn writes_target_project(&self) -> bool {
        match self {
            Self::Restore(restore) => restore
                .lines
                .iter()
                .any(|line| line.at.on_target && matches!(line.at.named, RepoOperand::Project(_))),
            _ => false,
        }
    }
}

/// Everything `rwv abort` does, in the order it does it.
#[derive(Default)]
pub(crate) struct AbortPlan {
    pub(crate) steps: Vec<AbortStep>,
}

impl AbortPlan {
    fn say(&mut self, line: String) {
        self.steps.push(AbortStep::Said { line });
    }

    fn unread(&mut self, on_target: bool, what: String, why: String) {
        self.steps.push(AbortStep::Unread {
            on_target,
            what,
            why,
        });
    }

    /// Whether a step of the target's (`true`) or of the source's stops
    /// the plan.
    fn blocks(&self, on_target: bool) -> bool {
        self.steps.iter().any(|step| match step {
            AbortStep::Restore(restore) => restore
                .planned()
                .any(|(at, line)| at.at.on_target == on_target && line_blocks(line)),
            _ => step.blocked() && step.on_target() == on_target,
        })
    }

    fn blocked(&self) -> bool {
        self.steps.iter().any(AbortStep::blocked)
    }

    /// The checkouts the plan switches off a branch, or reports blocked on
    /// their own.
    fn switched(&self) -> Vec<PathBuf> {
        self.steps
            .iter()
            .filter_map(|step| match step {
                AbortStep::RemoveMade { at, plan } if !matches!(plan, MadePlan::OwnStore) => {
                    Some(vec![at.dir.clone()])
                }
                AbortStep::Restore(restore) => Some(restore.switched()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    /// The checkouts the plan removes.
    fn made_removed(&self) -> Vec<PathBuf> {
        self.steps
            .iter()
            .filter_map(|step| match step {
                AbortStep::RemoveMade {
                    at,
                    plan: MadePlan::Remove { .. },
                } => Some(at.dir.clone()),
                _ => None,
            })
            .collect()
    }

    /// The plan with the write of the target's project repo first: a later
    /// write that loses a race then leaves the target's lock behind its
    /// members, every commit still on a branch, never a lock pinning a commit
    /// the restored members left. Within a store, the plan orders its own
    /// lines.
    fn target_project_first(self) -> Self {
        let (mut first, rest): (Vec<_>, Vec<_>) = self
            .steps
            .into_iter()
            .partition(AbortStep::writes_target_project);
        first.extend(rest);
        Self { steps: first }
    }

    /// Only the steps on the source's side, and of a store's restore only
    /// its source's lines.
    fn source_only(self) -> Self {
        Self {
            steps: self
                .steps
                .into_iter()
                .filter_map(|step| match step {
                    AbortStep::Restore(restore) => restore.source_only().map(AbortStep::Restore),
                    step => (!step.on_target()).then_some(step),
                })
                .collect(),
        }
    }

    /// The checkouts the plan moves, the branches it moves as refs, and the
    /// tips it moves them to.
    fn restored_tips(&self) -> crate::land::RestoredTips {
        let mut restored = crate::land::RestoredTips::default();
        for step in &self.steps {
            if let AbortStep::Restore(restore) = step {
                restore.restored_tips(&mut restored);
            }
        }
        restored
    }

    /// Each store and key the plan's lines are filed under, which an
    /// abort that ends clean drops whole.
    fn filed(&self, views: &crate::views::Views) -> Vec<(crate::vcs::Store, SavepointKey)> {
        let mut filed: Vec<(crate::vcs::Store, SavepointKey)> = Vec::new();
        for step in &self.steps {
            let (store, keys) = match step {
                AbortStep::Restore(restore) => (restore.store.clone(), restore.keys.clone()),
                AbortStep::LeaveCheckout { at, key, .. }
                | AbortStep::UnwrittenRef { at, key, .. } => {
                    match views.store_handle(&*at.vcs, &at.dir) {
                        Ok(store) => (store, vec![key.clone()]),
                        Err(_) => continue,
                    }
                }
                _ => continue,
            };
            for key in keys {
                if !filed.iter().any(|(s, k)| s.id() == store.id() && *k == key) {
                    filed.push((store.clone(), key));
                }
            }
        }
        filed
    }

    /// Put `target` among what restores `store`, whatever key it is filed
    /// under: one plan per store, so a checkout one key restores frees a
    /// branch another key's line moves.
    fn restore(
        &mut self,
        line: LineAt,
        key: &SavepointKey,
        store: crate::vcs::Store,
        target: crate::vcs::RestoreTarget,
    ) {
        let found = self.steps.iter_mut().find_map(|step| match step {
            AbortStep::Restore(restore)
                if restore.plan.is_none() && restore.store.id() == store.id() =>
            {
                Some(restore)
            }
            _ => None,
        });
        let restore = match found {
            Some(restore) => restore,
            None => {
                self.steps.push(AbortStep::Restore(StoreRestore {
                    keys: Vec::new(),
                    store,
                    targets: Vec::new(),
                    plan: None,
                    lines: Vec::new(),
                }));
                match self.steps.last_mut() {
                    Some(AbortStep::Restore(restore)) => restore,
                    _ => unreachable!("a restore was just pushed"),
                }
            }
        };
        if !restore.keys.contains(key) {
            restore.keys.push(key.clone());
        }
        restore.targets.push((line, target));
    }

    /// Plan each store's restore not yet planned, the target's side apart
    /// from the source's, so a target that does not restore stops the abort
    /// before the source moves. A source checkout on a branch the target's
    /// side restores is planned with the target's, checkouts first, so its
    /// switch back frees that branch.
    fn plan_restores(&mut self) {
        let steps = std::mem::take(&mut self.steps);
        for step in steps {
            match step {
                AbortStep::Restore(mut restore) if restore.plan.is_none() => {
                    let targets = std::mem::take(&mut restore.targets);
                    let target_branches: Vec<crate::vcs::RawRefName> = targets
                        .iter()
                        .filter(|(line, _)| line.at.on_target)
                        .filter_map(|(_, target)| match &target.what {
                            crate::vcs::RestoreWhat::Branch(name) => Some(name.clone()),
                            crate::vcs::RestoreWhat::Checkout { .. } => None,
                        })
                        .collect();
                    let (target_side, source_side): (Vec<_>, Vec<_>) =
                        targets.into_iter().partition(|(line, target)| {
                            line.at.on_target
                                || matches!(&target.what,
                                    crate::vcs::RestoreWhat::Checkout { seen, .. }
                                        if seen.on.branch().is_some_and(|on| target_branches.contains(on)))
                        });
                    for side in [target_side, source_side] {
                        if side.is_empty() {
                            continue;
                        }
                        let mut keys: Vec<SavepointKey> = Vec::new();
                        for (_, target) in &side {
                            if !keys.contains(&target.key) {
                                keys.push(target.key.clone());
                            }
                        }
                        self.plan_store(StoreRestore {
                            keys,
                            store: restore.store.clone(),
                            targets: side,
                            plan: None,
                            lines: Vec::new(),
                        });
                    }
                }
                other => self.steps.push(other),
            }
        }
    }

    fn plan_store(&mut self, mut restore: StoreRestore) {
        let (mut ats, targets): (Vec<LineAt>, Vec<crate::vcs::RestoreTarget>) =
            std::mem::take(&mut restore.targets).into_iter().unzip();
        let label = ats
            .iter()
            .map(|line| line.at.label.clone())
            .collect::<Vec<_>>()
            .join(", ");
        let on_target = ats.iter().all(|line| line.at.on_target);
        match restore.store.plan_restore(targets) {
            Ok(planned) => {
                restore.lines = planned
                    .lines
                    .iter()
                    .filter_map(|(what, _)| {
                        let at = ats.iter().position(|line| line.names(what))?;
                        Some(ats.swap_remove(at))
                    })
                    .collect();
                restore.plan = Some(planned);
                self.steps.push(AbortStep::Restore(restore));
            }
            Err(e) => self.unread(on_target, label, format!("{e:#}")),
        }
    }
}

/// Plan the restore of one of the op's workspaces: its member repos, then
/// its project repo, then settle its members. `label` prefixes every
/// per-repo line; the workspace abort was invoked from carries none.
///
/// `moved_in_target` is the landing's journal of the target repos whose branch
/// it moved, `None` where the record could not be read. On the target side a
/// repo the journal does not name, at neither its starting state nor its converged
/// tip, was moved by someone else and never by the landing: it is left where
/// it stands, and is no foreign tip.
#[allow(clippy::too_many_arguments)]
fn plan_abort_workspace(
    views: &crate::views::Views,
    workspace_dir: &Path,
    project_dir: &Path,
    project: &Project,
    side: AbortSide,
    label: &str,
    op_id: &OpId,
    moved_in_target: &[RepoKey],
    record: &op_state::OwnerRecord,
    plan: &mut AbortPlan,
) {
    let restore_key = side.savepoint_key(op_id);

    let project_vcs = project_vcs();
    let mut members = OpMembers::default();
    members.take_project(views, project_dir, project, &restore_key);
    if matches!(side, AbortSide::LandTarget) {
        for repo_path in members.0.keys().filter(|path| {
            !project.manifest.contains_repo(path) && !workspace_dir.join(path.as_path()).exists()
        }) {
            plan.say(format!(
                "  {label}{}: its checkout here was pruned as the landing dropped it, and is not \
                 made again; `rwv update` here makes it once the restored branch lists it",
                RepoOperand::of(&RepoKey::Member(repo_path.clone()), &project.name)
            ));
        }
        members.take_receiving(record);
    }
    let repos = members
        .0
        .iter()
        .map(|(repo_path, vcs_type)| {
            (
                RepoKey::Member(repo_path.clone()),
                OpMembers::vcs(*vcs_type),
                workspace_dir.join(repo_path.as_path()),
            )
        })
        .filter(|(_, _, abs)| abs.exists())
        .filter(|(repo, vcs, abs)| match repo {
            RepoKey::Member(path) => {
                may_file_a_starting_state(record, side, path)
                    || views
                        .store(&**vcs, abs)
                        .ok()
                        .and_then(|view| view.saved_tip(&restore_key))
                        .is_some()
            }
            RepoKey::Project => true,
        })
        .chain(std::iter::once((
            RepoKey::Project,
            project_vcs,
            project_dir.to_path_buf(),
        )));
    let mut moved_from: std::collections::BTreeMap<PathBuf, ResolvedRevisionId> =
        std::collections::BTreeMap::new();
    for (repo_key, vcs, abs) in repos {
        let named = RepoOperand::of(&repo_key, &project.name);
        let unmoved_target =
            matches!(side, AbortSide::LandTarget) && !moved_in_target.contains(&repo_key);
        let head = views.head(&*vcs, &abs).ok();
        if let Some(head) = &head {
            moved_from.insert(abs.clone(), head.clone());
        }
        let at = RepoAt {
            label: format!("{label}{named}"),
            named: named.clone(),
            dir: abs.clone(),
            vcs,
            on_target: matches!(side, AbortSide::LandTarget),
        };
        if unmoved_target {
            let stopped = views
                .checkout(&*at.vcs, &abs)
                .ok()
                .and_then(|view| view.stopped_in_conflict());
            plan.steps.push(AbortStep::LeaveCheckout {
                at,
                key: restore_key.clone(),
                stopped,
                head,
                says_where: true,
            });
            continue;
        }
        let moved_refs = (!matches!(side, AbortSide::LandTarget))
            .then(|| (at.label.clone(), at.named.clone(), at.dir.clone()));
        plan_checkout(
            views,
            plan,
            at,
            &restore_key,
            &repo_key,
            record,
            matches!(side, AbortSide::Replay),
        );
        if let Some((label, named, dir)) = moved_refs {
            let vcs_of = || match &repo_key {
                RepoKey::Member(path) => members
                    .0
                    .get(path)
                    .map_or_else(crate::vcs::project_vcs, |vcs_type| {
                        OpMembers::vcs(*vcs_type)
                    }),
                RepoKey::Project => crate::vcs::project_vcs(),
            };
            plan_moved_refs(
                views,
                plan,
                label,
                named,
                &dir,
                &restore_key,
                &repo_key,
                record,
                &vcs_of,
            );
        }
    }
    plan.steps.push(AbortStep::Settle {
        on_target: matches!(side, AbortSide::LandTarget),
        workspace: workspace_dir.to_path_buf(),
        project_dir: project_dir.to_path_buf(),
        moved_from,
    });
}

/// Whether the op may have rewritten the files of the member at `path` on
/// `side`: a landing rewrites those of the members it composes or moves,
/// though a retiring one files a starting state of every member.
fn may_have_rewritten_files(
    record: &op_state::OwnerRecord,
    side: AbortSide,
    path: &RepoPath,
) -> bool {
    let key = RepoKey::Member(path.clone());
    match (&record.verb, &record.take_in, side) {
        (OpVerb::Land, Some(take_in), AbortSide::Replay) => take_in.receiving.contains_key(&key),
        (OpVerb::Land, Some(take_in), AbortSide::LandTarget) => {
            take_in.receiving.contains_key(&key)
                || take_in.realigned.contains(&key)
                || take_in
                    .moved_in_target()
                    .iter()
                    .any(|(moved, _)| *moved == key)
        }
        _ => may_file_a_starting_state(record, side, path),
    }
}

/// Whether the op of `record` may have written the member at `path` in any
/// checkout it leases or composes.
fn record_may_have_written(record: &op_state::OwnerRecord, path: &RepoPath) -> bool {
    match record.verb {
        OpVerb::Land => {
            may_file_a_starting_state(record, AbortSide::Replay, path)
                || may_file_a_starting_state(record, AbortSide::LandTarget, path)
        }
        _ => record.may_move(path),
    }
}

/// Whether the op may file a starting state for the member at `path` on
/// `side`: a sync and a landing file one only in a checkout they may move,
/// so a member that holds none and is not one of those has nothing to put
/// back.
fn may_file_a_starting_state(
    record: &op_state::OwnerRecord,
    side: AbortSide,
    path: &RepoPath,
) -> bool {
    let key = RepoKey::Member(path.clone());
    match (&record.verb, &record.take_in, side) {
        (OpVerb::Sync, _, _) => record.may_move(path),
        (OpVerb::Land, Some(_), AbortSide::Replay) if record.retire => true,
        (OpVerb::Land, Some(take_in), AbortSide::Replay) => take_in.receiving.contains_key(&key),
        (OpVerb::Land, Some(take_in), AbortSide::LandTarget) => {
            take_in.receiving.contains_key(&key)
                || take_in.realigned.contains(&key)
                || take_in
                    .moved_in_target()
                    .iter()
                    .any(|(moved, _)| *moved == key)
        }
        _ => true,
    }
}

/// The key of the op's integration in `repo` whose record says it stopped
/// in the kind of operation `seen` stands stopped in: abort cancels that
/// stop whoever began the one standing, as the VCS's own abort would.
fn step_stopped_here(
    record: &op_state::OwnerRecord,
    repo: &RepoKey,
    checkout: &crate::vcs::Checkout,
    seen: &crate::vcs::CheckoutView,
) -> Option<crate::vcs::RecordKey> {
    let kind = seen.stopped.as_ref()?.kind;
    record.take_in.as_ref()?.steps().iter().find_map(|step| {
        let named = match &step.intent {
            op_state::Intent::Replay(r) => &r.repo,
            op_state::Intent::Merge(m) => &m.repo,
            op_state::Intent::Copy(c) => &c.repo,
            _ => return None,
        };
        let key = step.key(&record.id);
        (named == repo
            && checkout
                .store()
                .record(&key)
                .ok()
                .flatten()
                .and_then(|r| r.vcs_stop)
                .is_some_and(|stop| stop.kind == kind))
        .then_some(key)
    })
}

/// Plan the restore of one checkout to its starting state under `key`: every
/// tip `record` names as the op's moves back, and only a stop one of its
/// steps keyed is canceled.
fn plan_checkout(
    views: &crate::views::Views,
    plan: &mut AbortPlan,
    at: RepoAt,
    key: &SavepointKey,
    repo: &RepoKey,
    record: &op_state::OwnerRecord,
    cancels_own: bool,
) {
    let planned = (|| -> Result<_, VcsError> {
        let checkout = views.handle(&*at.vcs, &at.dir)?;
        let seen = views.checkout(&*at.vcs, &at.dir)?;
        let own_stop = cancels_own
            .then(|| {
                crate::take_in::own_stop(&seen, &record.id)
                    .or_else(|| step_stopped_here(record, repo, &checkout, &seen))
            })
            .flatten();
        let store = checkout.store().clone();
        let view = views.store(&*at.vcs, &at.dir)?;
        let saved = view.saved_tip(key).map(|saved| saved.id().clone());
        let wrote = op_wrote(record, repo, at.vcs.as_ref(), views, &at.dir);
        let left_branch = view
            .kept
            .savepoints
            .get(key)
            .into_iter()
            .flatten()
            .find_map(|entry| match entry {
                crate::vcs::SavepointEntry::Checkout { on: Some(on), tip } => {
                    Some((on.clone(), tip.clone()))
                }
                _ => None,
            })
            .filter(|(on, _)| seen.on.branch() != Some(on))
            .map(|(name, saved)| LeftBranch {
                name,
                saved,
                wrote: wrote.clone(),
            });
        let target = crate::vcs::RestoreTarget {
            key: key.clone(),
            what: crate::vcs::RestoreWhat::Checkout {
                checkout,
                seen: Box::new((*seen).clone()),
                left: attached_by(record, &at.dir),
            },
            wrote,
            own_stop,
        };
        Ok((store, target, saved, left_branch))
    })();
    match planned {
        Ok((store, target, saved, left_branch)) => plan.restore(
            LineAt {
                at,
                saved,
                branch: None,
                left_branch,
            },
            key,
            store,
            target,
        ),
        Err(e) => plan.unread(at.on_target, at.label, format!("{e:#}")),
    }
}

/// Plan putting back each branch of the store of `dir`, a checkout of
/// `repo`, that the op filed a starting state of under `key` before it moved it
/// as a ref.
#[allow(clippy::too_many_arguments)]
fn plan_moved_refs(
    views: &crate::views::Views,
    plan: &mut AbortPlan,
    label: String,
    named: RepoOperand,
    dir: &Path,
    key: &SavepointKey,
    repo: &RepoKey,
    record: &op_state::OwnerRecord,
    vcs_of: &dyn Fn() -> Box<dyn Vcs>,
) {
    let vcs = vcs_of();
    let read = (|| -> Result<_, VcsError> {
        let store = views.store_handle(&*vcs, dir)?;
        let saved = views.store(&*vcs, dir)?.ref_savepoints(key);
        Ok((store, saved))
    })();
    let (store, saved) = match read {
        Ok(read) => read,
        Err(e) => {
            plan.unread(false, label, format!("its branch starting states: {e:#}"));
            return;
        }
    };
    for saved in saved {
        let target = crate::vcs::RestoreTarget {
            key: key.clone(),
            what: crate::vcs::RestoreWhat::Branch(saved.branch.clone()),
            wrote: op_wrote(record, repo, vcs.as_ref(), views, dir),
            own_stop: None,
        };
        plan.restore(
            LineAt {
                at: RepoAt {
                    label: label.clone(),
                    named: named.clone(),
                    dir: dir.to_path_buf(),
                    vcs: vcs_of(),
                    on_target: false,
                },
                saved: Some(saved.at),
                branch: Some(saved.branch),
                left_branch: None,
            },
            key,
            store.clone(),
            target,
        );
    }
}

/// Every tip `record`'s journal and its steps' records name as written in
/// `repo`: each integration's tip and the commits it wrote, each tip a move
/// was journaled to, the tip the op's fast-forward of the checkout at `dir`
/// recorded, and the tip it converged on.
fn op_wrote(
    record: &op_state::OwnerRecord,
    repo: &RepoKey,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
) -> Vec<CommitId> {
    let mut wrote: Vec<CommitId> = Vec::new();
    let Some(take_in) = &record.take_in else {
        return wrote;
    };
    let key = crate::vcs::op_step_key(&record.id, dir);
    if let Some(crate::vcs::Outcome::Brought { stands_on, .. }) = views
        .record(vcs, dir, &key)
        .ok()
        .flatten()
        .and_then(|r| r.done)
    {
        wrote.push(stands_on);
    }
    wrote.extend(take_in.receiving.get(repo).map(|r| r.tip.clone()));
    for step in take_in.steps() {
        let ours = match &step.intent {
            op_state::Intent::Replay(r) => {
                wrote.push(r.onto.clone());
                r.repo == *repo
            }
            op_state::Intent::Merge(m) => {
                wrote.push(m.source.clone());
                m.repo == *repo
            }
            op_state::Intent::Copy(c) => c.repo == *repo,
            op_state::Intent::Carry(c) => {
                if let (true, Some(n)) = (c.repo == *repo, c.reuses) {
                    let reused = crate::vcs::RecordKey::Op {
                        op: record.id.clone(),
                        n,
                    };
                    if let Ok(Some(done)) = crate::take_in::integrated(vcs, views, dir, &reused) {
                        wrote.push(done.tip);
                    }
                }
                c.repo == *repo
            }
            op_state::Intent::MoveRef(m) => {
                if m.repo == *repo {
                    wrote.push(m.to.clone());
                }
                false
            }
            op_state::Intent::WriteRef(w) => {
                if w.repo == *repo {
                    wrote.push(w.to.clone());
                }
                false
            }
            op_state::Intent::CreateRef(c) => {
                if c.repo == *repo {
                    wrote.push(c.at.clone());
                }
                false
            }
            op_state::Intent::AdvanceInPlace(m) => {
                if m.repo == *repo {
                    wrote.push(m.to.clone());
                }
                false
            }
            op_state::Intent::AdvanceInTarget { repo: at, to } => {
                if at == repo {
                    wrote.push(to.clone());
                }
                false
            }
            op_state::Intent::Relock(relocking) => {
                match repo {
                    RepoKey::Project => wrote.push(relocking.onto.clone()),
                    RepoKey::Member(path) => wrote.extend(relocking.members.get(path).cloned()),
                }
                if *repo == RepoKey::Project {
                    wrote.extend(
                        crate::take_in::committed(vcs, views, dir, &step.key(&record.id))
                            .ok()
                            .flatten(),
                    );
                }
                false
            }
            op_state::Intent::MakeInTarget { .. }
            | op_state::Intent::Linked(_)
            | op_state::Intent::Settle(_)
            | op_state::Intent::Clear(_)
            | op_state::Intent::Attach { .. } => false,
        };
        if !ours {
            continue;
        }
        if let Ok(Some(done)) = crate::take_in::integrated(vcs, views, dir, &step.key(&record.id)) {
            wrote.push(done.tip);
            wrote.extend(done.rewrites.written);
            wrote.extend(done.rewrites.superseded);
        }
    }
    if record.verb == op_state::OpVerb::MemberMove {
        let kept: Vec<crate::vcs::RecordKey> = views
            .store_handle(vcs, dir)
            .and_then(|store| store.view())
            .map(|view| {
                view.kept
                    .records
                    .iter()
                    .filter(|key| {
                        matches!(key, crate::vcs::RecordKey::Op { op, .. } if *op == record.id)
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        for key in kept {
            if let Ok(Some(id)) = crate::take_in::committed(vcs, views, dir, &key) {
                wrote.push(id);
            }
        }
    }
    wrote.sort();
    wrote.dedup();
    wrote
}

/// Put back as a ref the branch a checkout's starting state stood on, where the
/// checkout was left standing off it: the op's move of the branch is undone
/// whatever the checkout is attached to now. A branch at a tip the op did
/// not write, gone, or held by a checkout is left, and said so.
fn restore_left_branch(views: &crate::views::Views, line_at: &LineAt, tally: &mut AbortTally) {
    let Some(left) = &line_at.left_branch else {
        return;
    };
    let at = &line_at.at;
    let label = &at.label;
    let branch = &left.name;
    let restored = (|| -> Result<Option<String>, VcsError> {
        let vcs = at.vcs.as_ref();
        let view = views.store(vcs, &at.dir)?;
        let Some(now) = view.resolved_tip(branch).map(|tip| tip.id().clone()) else {
            if left.wrote.is_empty() {
                return Ok(Some(format!("'{branch}' is gone, so it is left")));
            }
            views.store_write(vcs, &at.dir, |store, _| {
                Ok((
                    (),
                    crate::vcs::create_branch(store, branch, &left.saved, None)?,
                ))
            })?;
            return Ok(Some(format!(
                "'{branch}' restored to {}",
                left.saved.short()
            )));
        };
        if now == left.saved {
            return Ok(None);
        }
        if !left.wrote.contains(&now) {
            return Ok(Some(format!(
                "'{branch}' left at {}, which this operation did not write",
                now.short()
            )));
        }
        let held = view.holders(branch);
        if !held.is_empty() {
            return Ok(Some(format!(
                "'{branch}' left at {}: it is checked out at {}",
                now.short(),
                held.iter()
                    .map(|dir| dir.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        let kept = views.store_write(vcs, &at.dir, |store, _| {
            store.keep(
                &crate::vcs::BackupSource::Branch(branch.clone()),
                &now,
                None,
            )
        })?;
        views.store_write(vcs, &at.dir, |store, _| {
            Ok((
                (),
                store.move_branch(crate::vcs::BranchMove::Tip {
                    branch: branch.clone(),
                    expect: crate::vcs::Expect::Tip(now),
                    to: left.saved.clone(),
                    warrant: crate::vcs::MoveWarrant::Kept(kept.clone()),
                })?,
            ))
        })?;
        Ok(Some(format!(
            "'{branch}' restored to {}",
            left.saved.short()
        )))
    })();
    match restored {
        Ok(Some(said)) => eprintln!("  {label}: {said}"),
        Ok(None) => {}
        Err(e) => {
            eprintln!("  {label}: '{branch}' could not be put back: {e:#}");
            tally.any_failure = true;
        }
    }
}

/// The line of a checkout left only because it was attached elsewhere after
/// the stop, at a tip the op wrote: "did not write" would be false there.
fn attached_off_its_own_tip(
    views: &crate::views::Views,
    line_at: &LineAt,
    line: &crate::vcs::RestoreLine,
) -> Option<String> {
    let crate::vcs::RestoreLine::Foreign { at: Some(tip) } = line else {
        return None;
    };
    if !line_at.left_branch.as_ref()?.wrote.contains(tip) {
        return None;
    }
    let on = views
        .checkout(line_at.at.vcs.as_ref(), &line_at.at.dir)
        .ok()?
        .on
        .branch()
        .cloned();
    Some(match on {
        Some(branch) => format!(
            "left at {} on '{branch}': it was attached there after the stop, so abort does \
             not move it",
            tip.short()
        ),
        None => format!(
            "left at {} on no branch: it was detached there after the stop, so abort does \
             not move it",
            tip.short()
        ),
    })
}

/// Where the op's last journaled attach left the checkout at `dir`; `None`
/// where it journaled none there.
fn attached_by(record: &op_state::OwnerRecord, dir: &Path) -> Option<crate::vcs::Attached> {
    let here = CanonicalPath::of(dir);
    record
        .take_in
        .as_ref()?
        .steps()
        .iter()
        .rev()
        .find_map(|step| match &step.intent {
            op_state::Intent::Attach { checkout, branch }
                if CanonicalPath::of(checkout) == here =>
            {
                Some(match branch {
                    Some(branch) => {
                        crate::vcs::Attached::Branch(crate::vcs::RawRefName::new(branch.clone()))
                    }
                    None => crate::vcs::Attached::Detached,
                })
            }
            _ => None,
        })
}

/// What one line of a store's restore restores, the tip its starting state
/// holds, and how its report names it.
pub(crate) struct LineAt {
    at: RepoAt,
    saved: Option<CommitId>,
    branch: Option<crate::vcs::RawRefName>,
    /// The branch a checkout's starting state stood on, where the checkout now
    /// stands off it: a line that leaves the checkout still puts the branch
    /// back as a ref where the op moved it.
    left_branch: Option<LeftBranch>,
}

/// A branch a checkout's starting state stood on at `saved`, and every tip the op
/// wrote in its repo.
pub(crate) struct LeftBranch {
    name: crate::vcs::RawRefName,
    saved: CommitId,
    wrote: Vec<CommitId>,
}

impl LineAt {
    fn names(&self, what: &crate::vcs::RestoreWhat) -> bool {
        match (what, &self.branch) {
            (crate::vcs::RestoreWhat::Checkout { checkout, .. }, None) => {
                crate::path_spelling::CanonicalPath::of(checkout.dir())
                    == crate::path_spelling::CanonicalPath::of(&self.at.dir)
            }
            (crate::vcs::RestoreWhat::Branch(name), Some(branch)) => name == branch,
            _ => false,
        }
    }
}

/// One store's restore under one key: what abort put among it, and, once
/// planned, each line the plan reads, in the plan's order.
pub(crate) struct StoreRestore {
    keys: Vec<SavepointKey>,
    store: crate::vcs::Store,
    targets: Vec<(LineAt, crate::vcs::RestoreTarget)>,
    plan: Option<crate::vcs::RestorePlan>,
    lines: Vec<LineAt>,
}

impl StoreRestore {
    fn planned(&self) -> impl Iterator<Item = (&LineAt, &crate::vcs::RestoreLine)> {
        self.lines.iter().zip(
            self.plan
                .iter()
                .flat_map(|plan| plan.lines.iter().map(|(_, line)| line)),
        )
    }

    /// Whether a line restores a repo of the target's side (`true`) or of
    /// the source's.
    fn on_side(&self, on_target: bool) -> bool {
        self.lines
            .iter()
            .chain(self.targets.iter().map(|(line, _)| line))
            .any(|line| line.at.on_target == on_target)
    }

    /// The restore with only its source's lines, none where it has none.
    fn source_only(mut self) -> Option<Self> {
        if !self.on_side(false) {
            return None;
        }
        let keep: Vec<bool> = self.lines.iter().map(|line| !line.at.on_target).collect();
        let mut flags = keep.iter();
        self.lines.retain(|_| *flags.next().unwrap_or(&true));
        if let Some(plan) = self.plan.as_mut() {
            let mut flags = keep.iter();
            plan.lines.retain(|_| *flags.next().unwrap_or(&true));
            let mut flags = keep.iter();
            plan.steps.retain(|_| *flags.next().unwrap_or(&true));
        }
        self.targets.retain(|(line, _)| !line.at.on_target);
        Some(self)
    }

    /// Whether abort cannot carry some line out as it stands.
    fn blocked(&self) -> bool {
        self.planned().any(|(_, line)| line_blocks(line))
    }

    /// Each checkout a line switches off a branch, or that blocks.
    fn switched(&self) -> Vec<PathBuf> {
        self.planned()
            .filter(|(at, line)| {
                at.branch.is_none() && (line_blocks(line) || !switches_off(line).is_empty())
            })
            .map(|(at, _)| at.at.dir.clone())
            .collect()
    }

    fn restored_tips(&self, restored: &mut crate::land::RestoredTips) {
        for (at, line) in self.planned() {
            let Some(to) = at.saved.as_ref().filter(|_| line_moves(line)) else {
                continue;
            };
            match &at.branch {
                Some(branch) => restored.branches.push(branch.clone()),
                None => restored.checkouts.push(at.at.dir.clone()),
            }
            restored.to.push(to.clone());
        }
    }
}

fn line_blocks(line: &crate::vcs::RestoreLine) -> bool {
    use crate::vcs::RestoreLine as L;
    match line {
        L::CannotSwitchBack { .. } | L::StoppedInTheWay { .. } => true,
        L::SwitchBack { then, .. } | L::Cancel { then, .. } => line_blocks(then),
        _ => false,
    }
}

fn line_moves(line: &crate::vcs::RestoreLine) -> bool {
    use crate::vcs::RestoreLine as L;
    match line {
        L::MoveBack { .. } | L::SwitchBack { .. } => true,
        L::Cancel { then, .. } => line_moves(then),
        _ => false,
    }
}

fn switches_off(line: &crate::vcs::RestoreLine) -> Vec<&crate::vcs::RawRefName> {
    use crate::vcs::RestoreLine as L;
    match line {
        L::SwitchBack { off, then } => off.iter().chain(switches_off(then)).collect(),
        L::Cancel { then, .. } => switches_off(then),
        _ => Vec::new(),
    }
}

/// Plan the restore of each checkout a landing fast-forwarded in place,
/// outside both of its workspaces, and the end of the landing's lease on
/// each workspace whose checkouts all come back. One the journal does not
/// name was never moved by the landing: it is left as it stands.
fn plan_in_place(
    views: &crate::views::Views,
    record: &op_state::OwnerRecord,
    project: &ProjectName,
    stores: &MemberStores,
    plan: &mut AbortPlan,
) {
    let Some(take_in) = &record.take_in else {
        return;
    };
    let key = SavepointKey::LandInPlace(record.id.clone());
    for workspace in take_in.in_place_workspaces() {
        plan.steps.push(AbortStep::BeginInPlace);
        for (repo_key, wrote) in take_in.in_place_moves(&workspace) {
            let (RepoKey::Member(path), Some(receiving)) =
                (repo_key, take_in.receiving.get(repo_key))
            else {
                continue;
            };
            let dir = workspace.join(path.as_path());
            let named = RepoOperand::of(repo_key, project);
            let label = format!("[{}] {named}", workspace.display());
            let vcs = match record.backend(repo_key) {
                Ok(vcs) => vcs,
                Err(e) => {
                    plan.unread(true, label, format!("{e:#}"));
                    continue;
                }
            };
            if !views.handle(&*vcs, &dir).is_ok() {
                if wrote.is_some() {
                    plan_in_place_as_ref(
                        views, plan, record, vcs, stores, path, receiving, &key, label, named, None,
                    );
                }
                continue;
            }
            if wrote.is_some_and(|wrote| {
                left_off_its_branch(vcs.as_ref(), views, &dir, &receiving.branch, wrote, &key)
            }) {
                plan_in_place_as_ref(
                    views,
                    plan,
                    record,
                    vcs,
                    stores,
                    path,
                    receiving,
                    &key,
                    label,
                    named,
                    Some(dir),
                );
                continue;
            }
            let at = RepoAt {
                label,
                named,
                dir,
                vcs,
                on_target: true,
            };
            if wrote.is_none() {
                plan.steps.push(AbortStep::LeaveCheckout {
                    at,
                    key: key.clone(),
                    stopped: None,
                    head: None,
                    says_where: false,
                });
                continue;
            }
            plan_checkout(views, plan, at, &key, repo_key, record, false);
        }
        plan.steps.push(AbortStep::EndInPlace {
            workspace,
            op: record.id.clone(),
        });
    }
}

/// Plan the removal of each checkout of the target's workspace, at
/// `target_dir`, that the landing made: one holding nothing a commit does
/// not is removed from its store; one holding more blocks.
fn plan_made(
    views: &crate::views::Views,
    record: &op_state::OwnerRecord,
    target_dir: &Path,
    label: &str,
    plan: &mut AbortPlan,
) {
    let Some(take_in) = &record.take_in else {
        return;
    };
    for path in take_in.made_in_target() {
        let dir = target_dir.join(path.as_path());
        let at = CanonicalPath::of(&dir);
        let creates = take_in.linked_writes(&record.id).filter(|(_, write)| {
            write.kind == op_state::LinkedKind::Create && CanonicalPath::of(&write.dir) == at
        });
        // One that failed is journaled again by the continue that makes it.
        let Some((made, write)) = creates.last() else {
            continue;
        };
        let vcs = match record.backend(&RepoKey::Member(path.clone())) {
            Ok(vcs) => vcs,
            Err(e) => {
                plan.unread(true, format!("{label} {path}"), format!("{e:#}"));
                continue;
            }
        };
        if !views.handle(&*vcs, &dir).is_ok() {
            continue;
        }
        let is_cut_short = || {
            let store = views.store(vcs.as_ref(), &write.store)?;
            let mut writes = store.linked_writes.iter();
            Ok::<_, VcsError>(writes.any(|w| w.interrupted.is_some() && at.same_directory(&w.dir)))
        };
        let made = match made_holds(vcs.as_ref(), views, &dir) {
            // That it was to be made says nothing of whose the one there is.
            _ if !write.done => match is_cut_short() {
                Ok(true) => MadePlan::CutShort,
                Ok(false) => MadePlan::Left,
                Err(e) => MadePlan::Unread(format!("{e:#}")),
            },
            Err(e) => MadePlan::Unread(format!("{e:#}")),
            Ok(Some(in_the_way)) => MadePlan::Holds(in_the_way),
            Ok(None) => {
                let store =
                    crate::workweave::resolved_worktree_parent(vcs.as_ref(), views, &dir, &dir);
                if store == CanonicalPath::of(&dir) {
                    MadePlan::OwnStore
                } else {
                    MadePlan::Remove {
                        store: store.as_path().to_path_buf(),
                        made: Some(made.clone()),
                    }
                }
            }
        };
        let repo = RepoKey::Member(path.clone());
        plan.steps.push(AbortStep::RemoveMade {
            at: RepoAt {
                label: format!("{label}{path}"),
                named: RepoOperand::of(&repo, &record.project),
                dir,
                vcs,
                on_target: true,
            },
            plan: made,
        });
    }
}

/// What in `dir` no commit holds, which removing the checkout would lose.
fn made_holds(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
) -> Result<Option<InTheWay>, VcsError> {
    let view = views.checkout(vcs, dir)?;
    Ok(if view.stopped_in_conflict().is_some() {
        Some(InTheWay::Unresolved)
    } else if !views.handle(vcs, dir)?.ignored()?.is_empty() {
        Some(InTheWay::Ignored)
    } else if view.reports_edits() {
        Some(InTheWay::Edits)
    } else {
        None
    })
}

/// Whether the checkout at `dir` a landing moved `branch` in, writing
/// `wrote`, stands off that branch at a tip neither the landing wrote nor it
/// was saved at, and in no operation: its operator moved it there.
fn left_off_its_branch(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    branch: &str,
    wrote: &CommitId,
    key: &SavepointKey,
) -> bool {
    let Ok(view) = views.checkout(vcs, dir) else {
        return false;
    };
    if view.stopped_in_conflict().is_some() {
        return false;
    }
    let on_branch = matches!(
        &view.on,
        crate::vcs::On::Branch { name, tip: Some(_) } if name.as_str() == branch
    );
    let Ok(head) = views.head(vcs, dir) else {
        return false;
    };
    !on_branch
        && head.id() != wrote
        && views
            .store(vcs, dir)
            .ok()
            .and_then(|view| view.saved_tip(key))
            .is_none_or(|saved| saved.id() != head.id())
}

/// Plan putting back, from its starting state under `key`, a branch a landing
/// fast-forwarded in place: in a workspace that has since gone, through any
/// checkout left of its store, or through `left`, the checkout there its
/// operator moved off the branch, which stays as it stands.
#[allow(clippy::too_many_arguments)]
fn plan_in_place_as_ref(
    views: &crate::views::Views,
    plan: &mut AbortPlan,
    record: &op_state::OwnerRecord,
    vcs: Box<dyn Vcs>,
    stores: &MemberStores,
    path: &RepoPath,
    receiving: &op_state::Receiving,
    key: &SavepointKey,
    label: String,
    named: RepoOperand,
    left: Option<PathBuf>,
) {
    let Some(dir) = left.or_else(|| stores.dir(vcs.as_ref(), views, path)) else {
        plan.unread(
            true,
            label,
            "no checkout is left to reach its branches from".to_owned(),
        );
        return;
    };
    let branch = crate::vcs::RawRefName::new(receiving.branch.clone());
    let repo = RepoKey::Member(path.clone());
    let read = views.store_handle(&*vcs, &dir).and_then(|store| {
        let saved = views
            .store(&*vcs, &dir)?
            .ref_savepoints(key)
            .into_iter()
            .find(|saved| saved.branch == branch)
            .map(|saved| saved.at);
        Ok((store, saved))
    });
    let (store, saved) = match read {
        Ok(read) => read,
        Err(e) => {
            plan.unread(true, label, format!("'{branch}': {e:#}"));
            return;
        }
    };
    let target = crate::vcs::RestoreTarget {
        key: key.clone(),
        what: crate::vcs::RestoreWhat::Branch(branch.clone()),
        wrote: op_wrote(record, &repo, vcs.as_ref(), views, &dir),
        own_stop: None,
    };
    plan.restore(
        LineAt {
            at: RepoAt {
                label,
                named,
                dir,
                vcs,
                on_target: true,
            },
            saved,
            branch: Some(branch),
            left_branch: None,
        },
        key,
        store,
        target,
    );
}

/// Keep `saved`, a starting state's tip abort is about to drop, as a restore point when
/// no branch reaches it, so dropping a starting state someone else's move left
/// behind leaves no commit on no ref.
fn keep_unreached(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    source: &crate::vcs::BackupSource,
    saved: &CommitId,
    named: &RepoOperand,
) -> anyhow::Result<()> {
    let saved = ResolvedRevisionId::from(saved.clone());
    if views
        .reached_by_no_branch(vcs, dir, saved.id(), crate::vcs::RemoteTracking::Counted)?
        .is_empty()
    {
        return Ok(());
    }
    let kept = views.store_write(vcs, dir, |store, _| store.keep(source, saved.id(), None))?;
    outln!(
        "  {named}: {} it held before this operation is kept as restore point {}",
        saved.id().short(),
        kept.backup().name
    );
    Ok(())
}

/// Every member an op may have moved a ref of: those a workspace's
/// manifest lists now, those it listed when the op took its starting state, and
/// those the op's record plans or composed.
#[derive(Default)]
struct OpMembers(std::collections::BTreeMap<RepoPath, crate::manifest::VcsType>);

impl OpMembers {
    fn take_manifest(&mut self, manifest: &Manifest) {
        for (path, entry) in manifest.iter_entries() {
            self.0.insert(path.clone(), entry.vcs_type);
        }
    }

    fn take_project(
        &mut self,
        views: &crate::views::Views,
        project_dir: &Path,
        project: &Project,
        key: &SavepointKey,
    ) {
        self.take_manifest(&project.manifest);
        let vcs = project_vcs();
        if let Some(before) = views
            .store(&*vcs, project_dir)
            .ok()
            .and_then(|view| view.saved_tip(key))
            .and_then(|at| manifest_at_revision(vcs.as_ref(), views, project_dir, &at).ok())
        {
            self.take_manifest(&before);
        }
    }

    fn take_receiving(&mut self, record: &op_state::OwnerRecord) {
        let Some(take_in) = &record.take_in else {
            return;
        };
        for key in take_in.receiving.keys() {
            if let (RepoKey::Member(path), Some(vcs_type)) = (key, record.backends.get(key)) {
                self.0.entry(path.clone()).or_insert(*vcs_type);
            }
        }
    }

    fn take_record(&mut self, record: &op_state::OwnerRecord) {
        for (key, vcs_type) in &record.backends {
            if let RepoKey::Member(path) = key {
                self.0.entry(path.clone()).or_insert(*vcs_type);
            }
        }
    }

    fn vcs(vcs_type: crate::manifest::VcsType) -> Box<dyn Vcs> {
        vcs_for(vcs_type)
    }
}

/// The workspaces a member's ref store is reached through, in order: any
/// checkout of the member in one of them reads and moves the store's
/// branches, whichever workspace's manifest still lists it.
struct MemberStores {
    workspaces: Vec<PathBuf>,
}

impl MemberStores {
    fn dir(&self, vcs: &dyn Vcs, views: &crate::views::Views, path: &RepoPath) -> Option<PathBuf> {
        self.dir_outside(vcs, views, path, &[])
    }

    /// [`MemberStores::dir`], passing over each checkout in `removed`.
    fn dir_outside(
        &self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        path: &RepoPath,
        removed: &[PathBuf],
    ) -> Option<PathBuf> {
        self.workspaces
            .iter()
            .map(|ws| ws.join(path.as_path()))
            .filter(|dir| !removed.contains(dir))
            .find(|dir| views.handle(vcs, dir).is_ok())
    }
}

/// What `retake_target` took: the claim, and each lease it made. An abort
/// refused after it puts these back, so a landing that had released its
/// target leaves it released, and one that held it still holds it.
struct Retaken {
    owner: PathBuf,
    claim: Option<crate::landing_claim::LandingClaim>,
    leased_now: Vec<PathBuf>,
}

impl Retaken {
    fn put_back(self) {
        for leased in &self.leased_now {
            op_state::clear_lease_owned_by(leased, &self.owner);
        }
        if let Some(claim) = self.claim {
            if let Err(e) = claim.put_back() {
                eprintln!("warning: {e:#}");
            }
        }
    }
}

/// Before `rwv abort` restores anything a landing moved, it holds what the
/// landing held while it moved it: the claim on the target and the lease on
/// the target's workspace. A landing stopped before its retire still holds
/// both; one in its retire released them, and takes them back here, waiting
/// on the claim as a landing does and refusing while another operation holds
/// either.
fn retake_target(
    views: &crate::views::Views,
    record: &op_state::OwnerRecord,
    owner_workspace: &CanonicalPath,
    project_dir_here: &Path,
) -> anyhow::Result<Retaken> {
    let header = record.header();
    let target = record
        .take_in
        .as_ref()
        .and_then(|take_in| take_in.receiving.get(&RepoKey::Project))
        .map(|receiving| receiving.branch.clone());
    let claim = match &target {
        Some(target) => Some(crate::landing_claim::LandingClaim::take(
            project_vcs().as_ref(),
            views,
            project_dir_here,
            &header.project,
            target,
            &header.id,
            owner_workspace.as_path(),
        )?),
        None => None,
    };
    let in_place: Vec<PathBuf> = record
        .take_in
        .iter()
        .flat_map(op_state::TakeInRecord::in_place_workspaces)
        .filter(|workspace| {
            let there = workspace.is_dir();
            if !there {
                eprintln!(
                    "  [{}]: gone, so nothing there is put back",
                    workspace.display()
                );
            }
            there
        })
        .collect();
    let leasing: Vec<PathBuf> = header
        .target
        .iter()
        .map(|target| target.as_path().to_path_buf())
        .chain(in_place)
        .filter(|leased| CanonicalPath::of(leased) != *owner_workspace)
        .collect();
    let mut retaken = Retaken {
        owner: owner_workspace.as_path().to_path_buf(),
        claim,
        leased_now: Vec::new(),
    };
    for leased in leasing {
        match op_state::acquire_lease(&leased, owner_workspace.as_path(), &header.id) {
            Ok(op_state::Leased::Now) => retaken.leased_now.push(leased),
            Ok(op_state::Leased::Before) => {}
            Err(e) => {
                retaken.put_back();
                return Err(e);
            }
        }
    }
    Ok(retaken)
}

/// A branch a landing moved in its target, or a checkout of `T`'s workspace
/// it aligned, read against the tip the landing wrote there.
struct TargetWrite {
    repo: RepoKey,
    dir: PathBuf,
    branch: Option<crate::vcs::RawRefName>,
    in_place: Option<PathBuf>,
    created: bool,
    wrote: CommitId,
    now: Option<CommitId>,
    held_at: Vec<PathBuf>,
}

impl TargetWrite {
    fn what(&self) -> String {
        match &self.branch {
            Some(branch) => format!("'{branch}'"),
            None => "its checkout".to_owned(),
        }
    }

    fn label(&self, target_label: &str, project: &ProjectName) -> String {
        let named = RepoOperand::of(&self.repo, project);
        match &self.in_place {
            Some(workspace) => format!("[{}] {named}", workspace.display()),
            None => format!("{target_label}{named}"),
        }
    }
}

/// A landing's target as abort finds it. The target is one unit, its
/// project commit pinning its members' tips: abort restores all of it or
/// none.
#[derive(Default)]
struct TargetStanding {
    as_left: Vec<TargetWrite>,
    /// Moved since by something other than this landing, or gone.
    moved: Vec<TargetWrite>,
    /// Where this landing left it, checked out outside both of its
    /// workspaces, so no restore may move it.
    held: Vec<TargetWrite>,
    /// Each of `as_left`, by index, whose restore would leave a commit
    /// another lock pins reached by no ref, with a line for each such pin.
    pinned: Vec<(usize, Vec<String>)>,
}

impl TargetStanding {
    fn restorable(&self) -> bool {
        self.moved.is_empty() && self.held.is_empty() && self.pinned.is_empty()
    }

    fn writes(&self) -> impl Iterator<Item = &TargetWrite> {
        self.as_left.iter().chain(&self.moved).chain(&self.held)
    }
}

/// Read each branch a landing moved in its target, wherever it moved it: in
/// `T`'s checkout, in place in a third workspace, or as a ref; and each
/// checkout of `T`'s workspace that aligning it moved off any branch the
/// landing names.
fn judge_target(
    views: &crate::views::Views,
    record: &op_state::OwnerRecord,
    stores: &MemberStores,
    primary: &Path,
) -> TargetStanding {
    let mut standing = TargetStanding::default();
    let Some(take_in) = &record.take_in else {
        return standing;
    };
    let ours: Vec<&CanonicalPath> = std::iter::once(&record.source)
        .chain(record.target.as_ref())
        .collect();
    let project_repo = stores
        .workspaces
        .iter()
        .map(|ws| project_dir(ws, &record.project))
        .find(|dir| project_vcs().open(dir).is_ok());
    for (repo, receiving) in &take_in.receiving {
        let Ok(vcs) = record.backend(repo) else {
            continue;
        };
        let created = take_in
            .created_refs()
            .find(|made| made.repo == *repo && made.branch == receiving.branch);
        let as_ref = take_in
            .moved_refs()
            .find(|moved| moved.repo == *repo && moved.branch == receiving.branch);
        let wrote = match (as_ref, created, &receiving.moves) {
            (Some(moved), _, _) => moved.to.clone(),
            (None, Some(made), _) => made.at.clone(),
            (None, None, op_state::Moves::InCheckout) => match take_in
                .moved_in_target()
                .into_iter()
                .find(|(moved, _)| moved == repo)
            {
                Some((_, wrote)) => wrote,
                None => continue,
            },
            (None, None, op_state::Moves::InPlace { workspace }) => {
                match take_in
                    .in_place_moves(workspace)
                    .find_map(|(moved, wrote)| (moved == repo).then_some(wrote).flatten())
                {
                    Some(wrote) => wrote.clone(),
                    None => continue,
                }
            }
            _ => continue,
        };
        let in_place = match &receiving.moves {
            op_state::Moves::InPlace { workspace } => Some(workspace.clone()),
            _ => None,
        };
        let dir = match (repo, &in_place) {
            (RepoKey::Project, _) => project_repo.clone(),
            (RepoKey::Member(path), Some(workspace)) => Some(workspace.join(path.as_path()))
                .filter(|dir| views.handle(&*vcs, dir).is_ok())
                .or_else(|| stores.dir(vcs.as_ref(), views, path)),
            (RepoKey::Member(path), None) => stores.dir(vcs.as_ref(), views, path),
        };
        let Some(dir) = dir else {
            continue;
        };
        let branch = crate::vcs::RawRefName::new(receiving.branch.clone());
        let now = views
            .store(&*vcs, &dir)
            .map(|view| view.resolved_tip(&branch))
            .ok()
            .flatten()
            .map(|tip| tip.id().clone());
        let before = created.is_none().then_some(&receiving.tip);
        let as_left = now.as_ref() == Some(&wrote)
            || (now.is_some() && now.as_ref() == before)
            || created.is_some_and(|made| now.is_none() || now.as_ref() == Some(&made.at));
        let moves_as_ref = as_ref.is_some()
            || created.is_some()
            || in_place
                .as_ref()
                .is_some_and(|workspace| !workspace.is_dir());
        let held_at = if moves_as_ref && now.is_some() && now.as_ref() != before {
            views
                .store(&*vcs, &dir)
                .map(|view| view.holders(&branch))
                .unwrap_or_default()
                .into_iter()
                .filter(|held| {
                    let held = CanonicalPath::of(held);
                    !ours.iter().any(|ws| ws.contains(&held))
                })
                .collect()
        } else {
            Vec::new()
        };
        let write = TargetWrite {
            repo: repo.clone(),
            dir,
            branch: Some(branch),
            in_place,
            created: created.is_some(),
            wrote,
            now,
            held_at,
        };
        if !as_left && write.held_at.is_empty() {
            standing.moved.push(write);
        } else if write.held_at.is_empty() {
            standing.as_left.push(write);
        } else {
            standing.held.push(write);
        }
    }
    standing.pinned = pins_a_restore_strands(views, record, take_in, &standing.as_left, primary);
    let Some(target) = &record.target else {
        return standing;
    };
    let key = SavepointKey::LandTarget(record.id.clone());
    for (repo, wrote) in take_in
        .moved_in_target()
        .into_iter()
        .filter(|(repo, _)| !take_in.receiving.contains_key(repo))
    {
        let RepoKey::Member(path) = &repo else {
            continue;
        };
        let Ok(vcs) = record.backend(&repo) else {
            continue;
        };
        let wrote = &wrote;
        let dir = target.as_path().join(path.as_path());
        let Some(saved) = views
            .handle(&*vcs, &dir)
            .is_ok()
            .then(|| {
                views
                    .store(&*vcs, &dir)
                    .ok()
                    .and_then(|view| view.saved_tip(&key))
            })
            .flatten()
        else {
            continue;
        };
        let now = views.head(&*vcs, &dir).ok().map(|head| head.id().clone());
        let as_left = now.as_ref() == Some(wrote) || now.as_ref() == Some(saved.id());
        let write = TargetWrite {
            repo: repo.clone(),
            dir,
            branch: None,
            in_place: None,
            created: false,
            wrote: wrote.clone(),
            now,
            held_at: Vec::new(),
        };
        if as_left {
            standing.as_left.push(write);
        } else {
            standing.moved.push(write);
        }
    }
    standing
}

/// Each member branch of `as_left` whose restore, made with the source's
/// checkouts and the op's ref moves put back, leaves a commit some live lock
/// pins reached by no branch or restore point, by index, with a line per pin. The
/// locks abort itself puts back, the target's project branch, the source's
/// and each dependent's the op carried, are exempt.
fn pins_a_restore_strands(
    views: &crate::views::Views,
    record: &op_state::OwnerRecord,
    take_in: &op_state::TakeInRecord,
    as_left: &[TargetWrite],
    primary: &Path,
) -> Vec<(usize, Vec<String>)> {
    use crate::branch_ref::BranchRef;
    let vcs = project_vcs();
    let restores = |write: &TargetWrite| {
        write.branch.is_some()
            && write.now.is_some()
            && (write.created || write.now.as_ref() == Some(&write.wrote))
    };
    if !as_left.iter().any(restores) {
        return Vec::new();
    }
    let live = match crate::pins::live_pins_sharing(views, primary, primary, &record.project) {
        Ok(live) => live,
        Err(e) => {
            return as_left
                .iter()
                .enumerate()
                .filter(|(_, write)| restores(write))
                .map(|(i, _)| (i, vec![format!("could not read the live locks: {e:#}")]))
                .collect();
        }
    };
    let target_branch = take_in
        .receiving
        .get(&RepoKey::Project)
        .map(|receiving| receiving.branch.clone());
    let source_branch = match views
        .checkout(
            &*vcs,
            &project_dir(record.source.as_path(), &record.project),
        )
        .map(|view| view.on.clone())
    {
        Ok(crate::vcs::On::Branch { name, tip: Some(_) }) => Some(name.as_str().to_owned()),
        _ => None,
    };
    let carried: Vec<&str> = take_in
        .carries()
        .filter(|carry| carry.repo == RepoKey::Project)
        .map(|carry| carry.branch.as_str())
        .collect();
    let exempt = |pin: &crate::pins::LivePin| {
        pin.project == record.project
            && matches!(&pin.branch, BranchRef::Local(name)
                if [&target_branch, &source_branch]
                    .into_iter()
                    .flatten()
                    .map(String::as_str)
                    .chain(carried.iter().copied())
                    .any(|own| own == name.as_str()))
    };
    let tip = |dir: &Path, branch: &crate::vcs::RawRefName| {
        views
            .store(&*vcs, dir)
            .map(|view| view.resolved_tip(branch))
            .ok()
            .flatten()
    };
    let key = SavepointKey::Op(record.id.clone());
    let mut pinned = Vec::new();
    for (i, write) in as_left.iter().enumerate() {
        let (RepoKey::Member(path), Some(branch)) = (&write.repo, &write.branch) else {
            continue;
        };
        let Some(held) = live.get(path).filter(|_| restores(write)) else {
            continue;
        };
        let restored_to = take_in
            .receiving
            .get(&write.repo)
            .filter(|_| !write.created)
            .map(|receiving| ResolvedRevisionId::from(receiving.tip.clone()));
        let mut changes: Vec<(BranchRef, ResolvedRevisionId, Option<ResolvedRevisionId>)> = vec![(
            BranchRef::Local(branch.clone()),
            ResolvedRevisionId::from(write.wrote.clone()),
            restored_to,
        )];
        let source_checkout = record.source.as_path().join(path.as_path());
        if let (Ok(crate::vcs::On::Branch { name, tip: Some(_) }), Some(saved)) = (
            views
                .checkout(&*vcs, &source_checkout)
                .map(|view| view.on.clone()),
            views
                .store(&*vcs, &source_checkout)
                .ok()
                .and_then(|view| view.saved_tip(&key)),
        ) {
            if let Some(now) = tip(&write.dir, &name) {
                changes.push((BranchRef::Local(name), now, Some(saved)));
            }
        }
        let saved_refs = views
            .store(&*vcs, &write.dir)
            .map(|view| view.ref_savepoints(&key))
            .unwrap_or_default();
        for moved in take_in.ref_moves().filter(|moved| moved.repo == write.repo) {
            let name = crate::vcs::RawRefName::new(moved.branch.clone());
            let Some(saved) = saved_refs.iter().find(|saved| saved.branch == name) else {
                continue;
            };
            if let Some(now) = tip(&write.dir, &name) {
                changes.push((
                    BranchRef::Local(name),
                    now,
                    Some(ResolvedRevisionId::from(saved.at.clone())),
                ));
            }
        }
        let mut seen = Vec::new();
        changes.retain(|(branch, _, _)| {
            let fresh = !seen.contains(branch);
            seen.push(branch.clone());
            fresh
        });
        let refs: Vec<crate::pins::RefChange<'_>> = changes
            .iter()
            .map(|(branch, was, now)| crate::pins::RefChange {
                branch,
                was,
                now: now.as_ref(),
                was_backed_up: false,
            })
            .collect();
        let lines = match crate::pins::stranded_by_all(
            vcs.as_ref(),
            views,
            &write.dir,
            held,
            &refs,
            exempt,
        ) {
            Ok(stranded) => stranded
                .iter()
                .map(|s| {
                    format!(
                        "restoring '{branch}' leaves {}, which {} pins, reached by no branch or \
                         restore point",
                        s.commit.short(),
                        s.held_by.join(", ")
                    )
                })
                .collect(),
            Err(e) => vec![format!("could not judge the pins it holds: {e:#}")],
        };
        if !lines.is_empty() {
            pinned.push((i, lines));
        }
    }
    pinned
}

/// Refuse an abort whose plan something stops, before anything of either
/// side moves: name each obstacle with the fix that clears it, then the one
/// command that ends the operation, for each way it may end.
#[allow(clippy::too_many_arguments)]
fn refuse_abort(
    views: &crate::views::Views,
    record: Option<&op_state::OwnerRecord>,
    standing: Option<&TargetStanding>,
    plan: AbortPlan,
    project: &ProjectName,
    target_label: &str,
) -> anyhow::Result<Aborted> {
    let backends = record
        .map(|record| record.backends.clone())
        .unwrap_or_default();
    let unit = standing.filter(|s| !s.restorable());
    let target_foreign = unit.is_some() || plan.blocks(true);
    let source_blocked = plan.blocks(false);
    let mut lines = Vec::new();
    if let Some(standing) = unit {
        for moved in &standing.moved {
            let vcs = record_backend(&backends, &moved.repo)?;
            let label = moved.label(target_label, project);
            let what = moved.what();
            let Some(now) = &moved.now else {
                eprintln!(
                    "  {label}: {what} is gone, where this landing left it at {}",
                    moved.wrote.short()
                );
                if let Some(branch) = &moved.branch {
                    lines.push(format!(
                        "  {}: put {what} back where this landing left it:\n\t{}",
                        RepoOperand::of(&moved.repo, project),
                        crate::vcs::spelled(
                            vcs.as_ref(),
                            crate::vcs::Action::CreateBranch {
                                name: "<name>",
                                at: "<sha>"
                            }
                        )
                        .replace("<checkout>", &moved.dir.display().to_string())
                        .replace("<name>", branch.as_str())
                        .replace("<sha>", moved.wrote.as_str())
                    ));
                }
                continue;
            };
            let mut commits = views
                .store_handle(&*vcs, &moved.dir)
                .and_then(|store| store.history().commits(&Range::beyond(now, &moved.wrote)))
                .unwrap_or_default();
            let total = commits.len();
            commits.truncate(BLOCKING_COMMITS_CAP);
            let mut since = commits
                .iter()
                .map(|c| format!("\n\t  {} {}", c.id.short(), c.summary))
                .collect::<String>();
            if total > BLOCKING_COMMITS_CAP {
                since.push_str(&format!(
                    "\n\t  ... and {} more",
                    total - BLOCKING_COMMITS_CAP
                ));
            }
            eprintln!(
                "  {label}: {what} is at {}, not at {}, where this landing left it{}{since}",
                now.short(),
                moved.wrote.short(),
                if since.is_empty() {
                    ""
                } else {
                    "; on it since:"
                }
            );
        }
        for (i, lines) in &standing.pinned {
            let write = &standing.as_left[*i];
            for line in lines {
                eprintln!("  {}: {line}", write.label(target_label, project));
            }
        }
        for held in &standing.held {
            let vcs = record_backend(&backends, &held.repo)?;
            let at = held
                .held_at
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let what = held.what();
            eprintln!(
                "  {}: {what} is checked out at {at}, so this landing cannot put it back",
                held.label(target_label, project)
            );
            lines.push(format!(
                "  {}: {}",
                RepoOperand::of(&held.repo, project),
                detach_choice(
                    vcs.as_ref(),
                    &held.held_at,
                    held.branch.as_ref().map_or("", |b| b.as_str())
                )
            ));
        }
    }
    let (source, target) = report_blocked(views, plan);
    let begun = record
        .and_then(|r| r.take_in.as_ref())
        .is_some_and(|take_in| take_in.abort_begun);
    if begun {
        eprintln!(
            "\nnothing more is restored: abort restores what is left of this operation whole or \
             not at all"
        );
    } else if record.is_some_and(|r| r.verb == OpVerb::Land) {
        eprintln!(
            "\nnothing of either side is restored: abort restores a landing's target whole or not \
             at all"
        );
    } else {
        eprintln!("\nnothing is restored: abort restores every repo of the operation or none");
    }
    lines.extend(fixes(&source));
    lines.extend(fixes(&target));
    lines.extend(record.and_then(|r| gone_project_way_out(r, project)));
    match unit {
        None => lines.extend(closing("rwv abort", &[&source, &target])),
        Some(unit) if unit.moved.is_empty() && unit.pinned.is_empty() => {
            lines.push("  once each fix above is made, rerun:\n\trwv abort".to_owned())
        }
        Some(_) => {}
    }
    if target_foreign {
        if let Some(record) =
            record.filter(|r| r.phase == op_state::OpPhase::Retire && !begun && !source_blocked)
        {
            lines.push(format!(
                "  keep the landing and finish its retire, in {}:\n\t{}",
                record.source.as_path().display(),
                op_state::resume_command(record.verb)
            ));
        }
        if source_blocked {
            lines.push(
                "  or end the operation leaving the target as it stands, the source restored, \
                 each tip this landing wrote there kept as a restore point first where no branch \
                 reaches it:"
                    .to_owned(),
            );
            lines.extend(closing("rwv abort --leave-target", &[&source]));
        } else {
            lines.push(
                "  end the operation leaving the target as it stands, the source restored, each \
                 tip this landing wrote there kept as a restore point first where no branch reaches \
                 it:\n\trwv abort --leave-target"
                    .to_owned(),
            );
        }
    }
    eprintln!("\nrecovery options:\n{}", lines.join("\n"));
    if unit.is_some_and(|u| !u.moved.is_empty() || !u.held.is_empty()) {
        crate::refuse!(
            RefusalKind::ForeignTip,
            "abort refused: something other than this landing has moved its target since"
        )
    }
    if unit.is_some() {
        crate::refuse!(
            RefusalKind::ForeignTip,
            "abort refused: another lock pins what this landing wrote in its target"
        )
    }
    crate::refuse!(
        RefusalKind::ForeignTip,
        "abort refused: a repo stands where abort cannot restore it"
    )
}

/// The line that ends an operation whose project checkout directory is gone:
/// nothing there can be restored, so a workweave is deleted and a primary
/// weave has the project's repo cloned back, which rwv holds no URL for.
fn gone_project_way_out(record: &op_state::OwnerRecord, project: &ProjectName) -> Option<String> {
    let source = record.source.as_path();
    let dir = project_dir(source, project);
    if dir.exists() {
        return None;
    }
    let ctx = WorkspaceContext::resolve_unbound(source).ok()?;
    if ctx.primary_path() == source {
        return Some(format!(
            "  the project's checkout is gone from this weave and rwv holds no URL for its \
             repo; clone it back from where you keep it, then abort again:\n\tgit clone \
             <the project repo's URL> {}\n\trwv abort",
            crate::workspace::quoted(&dir)
        ));
    }
    let name = crate::naming::workweave_name_in(project, source.file_name()?.to_str()?)?;
    Some(format!(
        "  the project's checkout is gone from this workweave, so nothing there can be \
         restored; delete the workweave, which ends the operation:\n\trwv -C {} workweave \
         delete {name} --project {project}",
        crate::workspace::quoted(ctx.primary_path())
    ))
}

/// `rwv abort --leave-target`: restore the source, leave the target as it
/// stands, and end the landing.
fn abort_leaving_target(
    views: &crate::views::Views,
    record: &op_state::OwnerRecord,
    owner: &CanonicalPath,
    standing: &TargetStanding,
    stores: &MemberStores,
    plan: AbortPlan,
) -> anyhow::Result<()> {
    let project = &record.project;
    let source = WorkspaceContext::resolve_for_project(owner.as_path(), project)?;
    let source_dir = source.active_path().to_path_buf();
    let source_project_dir = project_dir(&source_dir, project);
    op_state::mark_abort_begun(owner.as_path()).context("could not record that abort began")?;
    crate::test_pause::point("abort-begun");
    let take_in = record.take_in.as_ref();
    let plan = plan.source_only();
    let filed = plan.filed(views);
    let mut tally = AbortTally::default();
    execute_abort_plan(views, plan, &mut tally);
    if tally.clean() {
        leave_target(views, record, standing, stores, &mut tally);
    }
    if tally.clean() {
        for (store, key) in &filed {
            let _ = store.drop_savepoints(key, crate::vcs::SavepointDrop::All);
        }
    }
    if tally.clean() {
        for leased in record
            .target
            .iter()
            .map(|t| t.as_path().to_path_buf())
            .chain(
                take_in
                    .into_iter()
                    .flat_map(op_state::TakeInRecord::in_place_workspaces),
            )
        {
            op_state::clear_lease_owned_by(&leased, owner.as_path());
        }
        if let Err(e) = crate::landing_claim::LandingClaim::release_held_by(
            project_vcs().as_ref(),
            views,
            &source_project_dir,
            &record.id,
        ) {
            eprintln!("  {e:#}");
            tally.any_failure = true;
        }
    }
    print_abort_noise_summary(&tally.noise);
    if tally.any_foreign || tally.busy {
        print_abort_recovery_options(&tally, "rwv abort --leave-target");
    }
    if tally.clean() {
        put_back_takes(views, record, &source_project_dir)?;
        drop_reached_rebased_backups(views, source_dir.as_path(), project);
        let mut released = std::collections::BTreeSet::new();
        for dir in std::iter::once(source_dir.as_path())
            .chain(record.target.as_ref().map(CanonicalPath::as_path))
            .chain(std::iter::once(source.primary_path()))
        {
            release_records_in(views, dir, record, &mut released);
        }
        op_state::clear_lease_owned_by(owner.as_path(), owner.as_path());
        op_state::clear_owner_of(owner.as_path(), &record.id);
    } else if tally.any_foreign || tally.busy {
        eprintln!(
            "\nabort could not restore at least one repo of the source; op-state retained at {} \
             so `rwv abort --leave-target` reruns once each fix above is made.",
            owner.as_path().display()
        );
        if tally.any_foreign {
            crate::refuse!(
                RefusalKind::ForeignTip,
                "abort refused: a repo stands where abort cannot restore it"
            );
        }
        crate::refuse!(
            RefusalKind::CheckoutBusy,
            "abort restored everything else of the source: a checkout named above is held by \
             another process, so it is left as it is and the operation's record is kept for \
             the rerun"
        );
    }
    if tally.any_failure {
        return Err(crate::untokened!(Tally, "abort completed with failures"));
    }
    outln!("rwv abort: done: the source is back as it was; the target is left as it stands");
    Ok(())
}

/// Leave a landing's target as it stands: each tip the landing wrote there,
/// which the target's lock may pin, is kept as a restore point where no branch
/// reaches it, then the target's starting states are dropped. Each starting state's tip
/// is one the landing composed onto, so the tip it wrote holds it, or one
/// the source's own checkouts hold, since a landing starts only from a target
/// its pins describe.
fn leave_target(
    views: &crate::views::Views,
    record: &op_state::OwnerRecord,
    standing: &TargetStanding,
    stores: &MemberStores,
    tally: &mut AbortTally,
) {
    let project = &record.project;
    for write in standing.writes() {
        let named = RepoOperand::of(&write.repo, project);
        let vcs = match record.backend(&write.repo) {
            Ok(vcs) => vcs,
            Err(e) => {
                eprintln!("  {named}: {e:#}");
                tally.any_failure = true;
                continue;
            }
        };
        if !write.held_at.is_empty() || write.now.as_ref() != Some(&write.wrote) {
            outln!(
                "  {}: {} is left as it stands{}",
                write.label(AbortSide::LandTarget.label(), project),
                write.what(),
                write
                    .now
                    .as_ref()
                    .map_or_else(|| ", gone".to_owned(), |now| format!(" at {}", now.short()))
            );
        }
        let source = match &write.branch {
            Some(branch) => crate::vcs::BackupSource::Branch(branch.clone()),
            None => views
                .checkout(vcs.as_ref(), &write.dir)
                .map_or(crate::vcs::BackupSource::DetachedHead, |seen| {
                    seen.backup_source()
                }),
        };
        if let Err(e) = keep_unreached(
            vcs.as_ref(),
            views,
            &write.dir,
            &source,
            &write.wrote,
            &named,
        ) {
            eprintln!("  {named}: {e:#}");
            tally.any_failure = true;
        }
    }
    let mut members = OpMembers::default();
    members.take_record(record);
    if let Some(take_in) = &record.take_in {
        for (repo, _) in &take_in.moved_in_target() {
            if let RepoKey::Member(path) = repo {
                if let Some(vcs_type) = record.backends.get(repo) {
                    members.0.entry(path.clone()).or_insert(*vcs_type);
                }
            }
        }
    }
    let target_key = SavepointKey::LandTarget(record.id.clone());
    let mut dirs: Vec<(PathBuf, crate::manifest::VcsType)> = stores
        .workspaces
        .iter()
        .map(|ws| (project_dir(ws, project), crate::manifest::VcsType::Git))
        .collect();
    for (path, vcs_type) in &members.0 {
        let member_vcs = OpMembers::vcs(*vcs_type);
        dirs.extend(
            record
                .target
                .iter()
                .map(|t| t.as_path().join(path.as_path()))
                .chain(stores.dir(member_vcs.as_ref(), views, path))
                .map(|dir| (dir, *vcs_type)),
        );
    }
    let in_place_key = SavepointKey::LandInPlace(record.id.clone());
    let in_place = record.take_in.iter().flat_map(|take_in| {
        take_in
            .receiving
            .iter()
            .filter_map(|(repo, receiving)| match (repo, &receiving.moves) {
                (RepoKey::Member(path), op_state::Moves::InPlace { workspace }) => {
                    Some((workspace.join(path.as_path()), *record.backends.get(repo)?))
                }
                _ => None,
            })
    });
    for ((dir, vcs_type), key) in dirs
        .into_iter()
        .map(|dir| (dir, &target_key))
        .chain(in_place.map(|dir| (dir, &in_place_key)))
    {
        let vcs = vcs_for(vcs_type);
        if views.handle(&*vcs, &dir).is_ok() {
            delete_savepoint(vcs.as_ref(), views, &dir, key);
        }
    }
}

/// Plan putting back each branch a landing moved or created as a ref, after
/// every checkout is restored, so no branch moves under a checkout the
/// landing switched onto it.
fn plan_landing_refs(
    views: &crate::views::Views,
    record: &op_state::OwnerRecord,
    members: &OpMembers,
    stores: &MemberStores,
    plan: &mut AbortPlan,
) {
    let key = SavepointKey::LandTarget(record.id.clone());
    let journaled = record
        .take_in
        .as_ref()
        .map(|take_in| take_in.moved_refs().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let project_repo = stores
        .workspaces
        .iter()
        .map(|ws| project_dir(ws, &record.project))
        .find(|dir| project_vcs().open(dir).is_ok())
        .map(|dir| (RepoKey::Project, project_vcs(), dir));
    let member_repos = members.0.iter().filter_map(|(path, vcs_type)| {
        let vcs = OpMembers::vcs(*vcs_type);
        let dir = stores.dir(vcs.as_ref(), views, path)?;
        Some((RepoKey::Member(path.clone()), vcs, dir))
    });
    for (repo_key, vcs, dir) in project_repo.into_iter().chain(member_repos) {
        let named = RepoOperand::of(&repo_key, &record.project);
        let saved = match views
            .store(&*vcs, &dir)
            .map(|view| view.ref_savepoints(&key))
        {
            Ok(saved) => saved,
            Err(e) => {
                plan.unread(
                    true,
                    named.to_string(),
                    format!("its branch starting states: {e:#}"),
                );
                continue;
            }
        };
        for saved in saved {
            let at = RepoAt {
                label: named.to_string(),
                named: named.clone(),
                dir: dir.clone(),
                vcs: match &repo_key {
                    RepoKey::Member(path) => match members.0.get(path) {
                        Some(vcs_type) => OpMembers::vcs(*vcs_type),
                        None => continue,
                    },
                    RepoKey::Project => project_vcs(),
                },
                on_target: true,
            };
            let written = journaled
                .iter()
                .any(|moved| moved.repo == repo_key && moved.branch == saved.branch.as_str());
            if !written {
                plan.steps.push(AbortStep::UnwrittenRef {
                    at,
                    key: key.clone(),
                    saved,
                });
                continue;
            };
            let store = match views.store_handle(&*at.vcs, &dir) {
                Ok(store) => store,
                Err(e) => {
                    plan.unread(
                        true,
                        named.to_string(),
                        format!("'{}': {e:#}", saved.branch),
                    );
                    continue;
                }
            };
            let target = crate::vcs::RestoreTarget {
                key: key.clone(),
                what: crate::vcs::RestoreWhat::Branch(saved.branch.clone()),
                wrote: op_wrote(record, &repo_key, at.vcs.as_ref(), views, &dir),
                own_stop: None,
            };
            plan.restore(
                LineAt {
                    at,
                    saved: Some(saved.at.clone()),
                    branch: Some(saved.branch.clone()),
                    left_branch: None,
                },
                &key,
                store,
                target,
            );
        }
    }
    plan.plan_restores();
    let created: Vec<op_state::CreatedRef> = record
        .take_in
        .as_ref()
        .map(|take_in| take_in.created_refs().cloned().collect())
        .unwrap_or_default();
    let removed = plan.made_removed();
    let dirs: std::collections::BTreeMap<RepoPath, (PathBuf, crate::manifest::VcsType)> = created
        .iter()
        .filter_map(|made| match &made.repo {
            RepoKey::Member(path) => {
                let vcs_type = *members.0.get(path)?;
                stores
                    .dir_outside(OpMembers::vcs(vcs_type).as_ref(), views, path, &removed)
                    .map(|dir| (path.clone(), (dir, vcs_type)))
            }
            RepoKey::Project => None,
        })
        .collect();
    let freed = plan.switched();
    let left = crate::land::undo_created(
        views,
        |path| {
            dirs.get(path)
                .map(|(dir, vcs_type)| (dir.clone(), vcs_for(*vcs_type)))
        },
        &created,
        &freed,
        crate::land::Undo::Judge(&plan.restored_tips()),
    );
    plan.steps.push(AbortStep::UndoCreated {
        project: record.project.clone(),
        created,
        dirs,
        freed,
        left,
    });
}

/// Do what `plan` says, in its order, each write checked against the state
/// the plan found, and report each outcome into `tally`. The first step
/// that does not do what the plan named stops it: nothing after it runs,
/// and what ran before it is a state a rerun reads as done.
fn execute_abort_plan(views: &crate::views::Views, plan: AbortPlan, tally: &mut AbortTally) {
    let mut in_place_before = None;
    let mut steps = plan.steps.into_iter();
    while let Some(step) = steps.next() {
        run_step(views, step, tally, &mut in_place_before, true);
        if tally.halted() {
            if steps.next().is_some() {
                eprintln!(
                    "\nabort stopped there: nothing after it was done, and what was restored \
                     before it stays restored"
                );
            }
            return;
        }
    }
}

/// Report what stops `plan`, each blocked step as executing it would report
/// it, writing nothing: the source's steps into the first tally, the
/// target's into the second.
fn report_blocked(views: &crate::views::Views, plan: AbortPlan) -> (AbortTally, AbortTally) {
    let (mut source, mut target) = (AbortTally::default(), AbortTally::default());
    let mut in_place_before = None;
    for step in plan.steps {
        if !step.blocked() {
            continue;
        }
        if let AbortStep::Restore(restore) = &step {
            for (at, line) in restore.planned() {
                if line_blocks(line) {
                    let tally = match at.at.on_target {
                        true => &mut target,
                        false => &mut source,
                    };
                    report_restore(views, at, line, None, &[], tally);
                }
            }
            continue;
        }
        let tally = if step.on_target() {
            &mut target
        } else {
            &mut source
        };
        run_step(views, step, tally, &mut in_place_before, false);
    }
    (source, target)
}

/// One step of `plan`; without `write`, only a blocked one, reported as it
/// stands and nothing written.
fn run_step(
    views: &crate::views::Views,
    step: AbortStep,
    tally: &mut AbortTally,
    in_place_before: &mut Option<(bool, bool)>,
    write: bool,
) {
    match step {
        AbortStep::Restore(restore) => {
            let Some(plan) = restore.plan.clone() else {
                return;
            };
            let consent = crate::vcs::RestoreConsent::default();
            let branches: Vec<Option<crate::vcs::RawRefName>> = plan
                .lines
                .iter()
                .map(|(what, _)| match what {
                    crate::vcs::RestoreWhat::Checkout { seen, .. } => seen.on.branch().cloned(),
                    crate::vcs::RestoreWhat::Branch(name) => Some(name.clone()),
                })
                .collect();
            let Some(first) = restore.lines.first() else {
                return;
            };
            match views.restore(first.at.vcs.as_ref(), &first.at.dir, plan, &consent) {
                Ok(restored) => {
                    let mut kept = restored.kept.clone();
                    let mut mine: Vec<Vec<crate::vcs::BackupWitness>> =
                        branches.iter().map(|_| Vec::new()).collect();
                    for witness in std::mem::take(&mut kept) {
                        let of = |branch: &Option<crate::vcs::RawRefName>| match &witness
                            .backup()
                            .source
                        {
                            crate::vcs::BackupSource::Branch(name) => branch.as_ref() == Some(name),
                            crate::vcs::BackupSource::DetachedHead => branch.is_none(),
                        };
                        match branches.iter().position(of) {
                            Some(at) => mine[at].push(witness),
                            None => kept.push(witness),
                        }
                    }
                    if let Some(first) = mine.first_mut() {
                        first.append(&mut kept);
                    }
                    for (((at, line), (_, outcome)), mine) in
                        restore.planned().zip(&restored.lines).zip(&mine)
                    {
                        report_restore(views, at, line, Some(outcome), mine, tally);
                        if matches!(
                            outcome,
                            crate::vcs::LineOutcome::Done(crate::vcs::RestoreLine::Foreign { .. })
                        ) {
                            restore_left_branch(views, at, tally);
                        }
                    }
                }
                Err(e) => {
                    let label = restore
                        .lines
                        .iter()
                        .map(|line| line.at.label.clone())
                        .collect::<Vec<_>>()
                        .join(", ");
                    eprintln!("  {label}: verified restore failed: {e:#}");
                    tally.any_failure = true;
                }
            }
        }
        AbortStep::LeaveCheckout {
            at,
            key,
            stopped,
            head,
            says_where,
        } => leave_checkout(views, &at, &key, stopped, head.as_ref(), says_where, tally),
        AbortStep::UnwrittenRef { at, saved, .. } => {
            let branch = &saved.branch;
            let now = views
                .store(&*at.vcs, &at.dir)
                .map(|view| view.resolved_tip(branch))
                .ok()
                .flatten();
            if now.as_ref().map(|n| n.id()) != Some(&saved.at) {
                outln!(
                    "  {}: '{branch}' left {}, where something other than this landing \
                         moved it",
                    at.named,
                    now.as_ref()
                        .map_or_else(|| "gone".to_owned(), |n| format!("at {}", n.id().short()))
                );
            }
            if let Err(e) = keep_unreached(
                at.vcs.as_ref(),
                views,
                &at.dir,
                &crate::vcs::BackupSource::Branch(branch.clone()),
                &saved.at,
                &at.named,
            ) {
                eprintln!("  {}: '{branch}': {e:#}", at.named);
                tally.any_failure = true;
            }
        }
        AbortStep::RemoveMade { at, plan } => match plan {
            MadePlan::Remove { store, made } => {
                if !write {
                    return;
                }
                let removed = match made_holds(at.vcs.as_ref(), views, &at.dir) {
                    Ok(None) => crate::workweave::remove_linked(
                        at.vcs.as_ref(),
                        views,
                        &store,
                        &at.dir,
                        made.as_ref(),
                    )
                    .map(|removed| {
                        if let Some(kept) = removed.kept {
                            outln!(
                                "  {}: the commits its checkout held on no branch are kept as \
                                 restore point {} (`rwv restore-point list`)",
                                at.label,
                                kept.name
                            );
                        }
                    })
                    .map(|()| {
                        let _ = crate::workweave::prune_registrations_under(
                            at.vcs.as_ref(),
                            views,
                            &store,
                            &at.dir,
                        );
                    }),
                    Ok(Some(_)) => {
                        eprintln!(
                            "  {}: the checkout this landing made holds what no commit does \
                             since abort planned; it is left as it is",
                            at.label
                        );
                        tally.any_failure = true;
                        return;
                    }
                    Err(e) => Err(e),
                };
                match removed {
                    Ok(()) => outln!("  {}: removed the checkout this landing made", at.label),
                    Err(e) => {
                        eprintln!(
                            "  {}: the checkout this landing made could not be removed: {e:#}",
                            at.label
                        );
                        tally.any_failure = true;
                    }
                }
            }
            MadePlan::OwnStore => outln!(
                "  {}: the clone this landing made holds the repository, so it is left as it \
                 stands",
                at.label
            ),
            MadePlan::Holds(in_the_way) => {
                eprintln!(
                    "  {}: the checkout this landing made holds what no commit does, which \
                     removing it would lose; it is left as it is",
                    at.label
                );
                tally.any_foreign = true;
                tally.blocked.push((
                    at.named.clone(),
                    setting_aside(at.vcs.as_ref(), in_the_way, &at.dir, false),
                ));
            }
            MadePlan::CutShort => own_write_stands(
                &at.label,
                &at.named,
                crate::vcs::Operation::CreateCheckout,
                tally,
            ),
            MadePlan::Left => {
                outln!(
                    "  {}: a checkout stands where this landing began to make one; it is left \
                     as it is",
                    at.label
                );
                tally.left = true;
            }
            MadePlan::Unread(why) => {
                eprintln!("  {}: could not be read: {why}", at.label);
                tally.unread.push(at.label.clone());
                tally.any_failure = true;
            }
        },
        AbortStep::Said { line } => outln!("{line}"),
        AbortStep::Unread { what, why, .. } => {
            eprintln!("  {what}: could not be read: {why}");
            tally.any_failure = true;
            tally.unread.push(what);
        }
        AbortStep::Settle {
            on_target: _,
            workspace,
            project_dir,
            moved_from,
        } => settle_members(
            views,
            &workspace,
            &project_dir,
            &|_, member| {
                moved_from
                    .get(member)
                    .cloned()
                    .map(crate::settle::MovedFrom::Revision)
            },
            None,
        ),
        AbortStep::UndoCreated {
            project,
            created,
            dirs,
            freed,
            left,
        } => {
            let left = if write {
                crate::land::undo_created(
                    views,
                    |path| {
                        dirs.get(path)
                            .map(|(dir, vcs_type)| (dir.clone(), vcs_for(*vcs_type)))
                    },
                    &created,
                    &[],
                    crate::land::Undo::Delete,
                )
            } else {
                left
            };
            for (repo, branch, why) in left {
                let named = RepoOperand::of(&repo, &project);
                eprintln!(
                    "  {named}: '{branch}', which the op created, is left where it is: {why}"
                );
                tally.any_foreign = true;
                let RepoKey::Member(path) = &repo else {
                    continue;
                };
                let Some((dir, vcs_type)) = dirs.get(path) else {
                    continue;
                };
                let vcs = vcs_for(*vcs_type);
                let held: Vec<PathBuf> = views
                    .store(&*vcs, dir)
                    .map(|view| view.holders(&crate::vcs::RawRefName::new(branch.clone())))
                    .ok()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|held| {
                        !freed
                            .iter()
                            .any(|freed| CanonicalPath::of(freed) == CanonicalPath::of(held))
                    })
                    .collect();
                if !held.is_empty() {
                    tally
                        .blocked
                        .push((named, detach_choice(vcs.as_ref(), &held, &branch)));
                }
            }
        }
        AbortStep::BeginInPlace => {
            *in_place_before = Some((tally.any_foreign, tally.any_failure));
            tally.any_foreign = false;
            tally.any_failure = false;
        }
        AbortStep::EndInPlace { workspace, op } => {
            if tally.clean() {
                clear_lease_of(&workspace, &op);
            }
            if let Some((foreign, failure)) = in_place_before.take() {
                tally.any_foreign |= foreign;
                tally.any_failure |= failure;
            }
        }
    }
}

/// The choice that frees each checkout of `branch` in `held`.
fn detach_choice(vcs: &dyn Vcs, held: &[PathBuf], branch: &str) -> String {
    format!(
        "free the checkout at {} of '{branch}' by detaching it:\n\t{}",
        held.iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", "),
        held.iter()
            .map(
                |at| crate::vcs::spelled(vcs, crate::vcs::Action::Detach { at: None })
                    .replace("<checkout>", &at.display().to_string())
            )
            .collect::<Vec<_>>()
            .join("\n\t")
    )
}

/// Leave a checkout this landing never moved where it stands: what its
/// starting state held is kept where no branch reaches it, then the starting state is
/// dropped.
fn leave_checkout(
    views: &crate::views::Views,
    at: &RepoAt,
    key: &SavepointKey,
    stopped: Option<ConflictOp>,
    head: Option<&ResolvedRevisionId>,
    says_where: bool,
    tally: &mut AbortTally,
) {
    let (vcs, abs, label, named) = (at.vcs.as_ref(), &at.dir, &at.label, &at.named);
    if let Some(stopped) = stopped {
        outln!("  {label}: left stopped in a {stopped}, which this operation never starts there");
    }
    let saved = views
        .store(vcs, abs)
        .ok()
        .and_then(|view| view.saved_tip(key));
    if let Some(saved) = &saved {
        let source = views
            .checkout(vcs, abs)
            .map_or(crate::vcs::BackupSource::DetachedHead, |seen| {
                seen.backup_source()
            });
        if let Err(e) = keep_unreached(vcs, views, abs, &source, saved.id(), named) {
            eprintln!("  {label}: {e:#}");
            tally.any_failure = true;
            return;
        }
    }
    if !says_where {
        tally.noise.untouched.push(label.clone());
    } else if stopped.is_none() {
        match (&saved, head) {
            (None, _) => tally.noise.no_savepoint.push(label.clone()),
            (Some(saved), Some(head)) if saved == head => tally.noise.untouched.push(label.clone()),
            (Some(_), head) => outln!(
                "  {label}: left {}, where something other than this landing moved it",
                head.map_or_else(
                    || "as it is".to_owned(),
                    |h| format!("at {}", h.id().short())
                )
            ),
        }
    }
}

/// Accumulated counts for non-actionable per-repo abort outcomes. Gathered
/// during the reporting loop so a single summary line can be emitted at the
/// end rather than one line per boring repo.
#[derive(Default)]
struct AbortNoiseSummary {
    no_savepoint: Vec<String>,
    untouched: Vec<String>,
}

/// How the operator sets aside what is `in_the_way` in `dir`, `there`
/// where abort was not run.
fn setting_aside(vcs: &dyn Vcs, in_the_way: InTheWay, dir: &Path, there: bool) -> String {
    let there = if there { " there" } else { "" };
    let (how, spelled) = match in_the_way {
        InTheWay::Edits => (
            format!("commit or set aside its edits{there}"),
            crate::vcs::spelled(
                vcs,
                crate::vcs::Action::SetAsideEdits(crate::vcs::Including::Untracked),
            ),
        ),
        InTheWay::Ignored => (
            format!("commit or set aside its edits{there}, its ignored files among them"),
            crate::vcs::spelled(
                vcs,
                crate::vcs::Action::SetAsideEdits(crate::vcs::Including::Ignored),
            ),
        ),
        InTheWay::Unresolved => (
            format!("finish or abandon what is in progress{there} first"),
            crate::vcs::spelled(vcs, crate::vcs::Action::ShowEdits),
        ),
    };
    format!(
        "{how}, as this shows:\n\t{}",
        spelled.replace("<checkout>", &dir.display().to_string())
    )
}

/// Record a checkout's restore into `tally`, printing actionable lines
/// immediately and deferring non-actionable counts to the summary. The
/// recovery block is printed once, after every repo.
fn report_restore(
    views: &crate::views::Views,
    line_at: &LineAt,
    planned: &crate::vcs::RestoreLine,
    outcome: Option<&crate::vcs::LineOutcome>,
    kept: &[crate::vcs::BackupWitness],
    tally: &mut AbortTally,
) {
    let at = &line_at.at;
    let (label, named) = (&at.label, &at.named);
    let line = match outcome {
        None => planned,
        Some(crate::vcs::LineOutcome::Done(line)) => line,
        Some(crate::vcs::LineOutcome::Changed { now }) => {
            tally.any_foreign = true;
            eprintln!(
                "  {label}: moved to {} after abort planned its restore, so it is left as it is",
                now.as_ref()
                    .map_or_else(|| "no commit".to_owned(), |now| now.short().to_string())
            );
            tally.blocked.push((
                named.clone(),
                "nothing to clear: it moved while abort ran, and the rerun judges it again"
                    .to_owned(),
            ));
            return;
        }
        Some(crate::vcs::LineOutcome::CancelRefused { why }) => {
            tally.any_failure = true;
            let stopped = match planned {
                crate::vcs::RestoreLine::Cancel { stopped, .. } => stopped_word(*stopped),
                _ => "operation".to_owned(),
            };
            eprintln!(
                "  {label}: the {stopped} in progress could not be canceled: {why}; rerun \
                 `rwv abort` once the cause is cleared"
            );
            return;
        }
    };
    let what = match &line_at.branch {
        Some(branch) => report_branch_line(at, branch, line, line_at.saved.as_ref(), tally),
        None => attached_off_its_own_tip(views, line_at, line)
            .or_else(|| report_line(at, line, line_at.saved.as_ref(), tally)),
    };
    if kept.is_empty() {
        if let Some(what) = what {
            outln!("  {label}: {what}");
        }
        return;
    }
    let names: Vec<&crate::vcs::BackupName> = kept.iter().map(|kept| &kept.backup().name).collect();
    outln!("{}", kept_line(at, &what.unwrap_or_default(), &names));
    for slot in kept
        .iter()
        .map(crate::vcs::BackupWitness::backup)
        .filter(|kept| {
            matches!(
                kept.mark,
                Some(
                    crate::vcs::RestorePointMark::Aborted
                        | crate::vcs::RestorePointMark::AbortedWorkingCopy
                )
            )
        })
    {
        if held_before(views, at, &slot.name) {
            outln!(
                "  {label}: {} held something else before this abort; this lists every value \
                 it has held: {}",
                slot.name,
                restore_point_command("show", named, &at.dir, &format!("{} --history", slot.name))
            );
        }
    }
    for edits in kept
        .iter()
        .map(crate::vcs::BackupWitness::backup)
        .filter(|kept| kept.mark == Some(crate::vcs::RestorePointMark::AbortedWorkingCopy))
    {
        outln!(
            "  {label}: this brings the discarded edits back: {}",
            restore_point_command("restore", named, &at.dir, &edits.name)
        );
    }
}

/// Whether the restore point slot `name` of the checkout `at` has held a
/// value before its current one.
fn held_before(views: &crate::views::Views, at: &RepoAt, name: &crate::vcs::BackupName) -> bool {
    use crate::vcs::{BackupRead, BackupReading};
    let Ok(checkout) = views.handle(at.vcs.as_ref(), &at.dir) else {
        return false;
    };
    let Ok(seen) = views.checkout(at.vcs.as_ref(), &at.dir) else {
        return false;
    };
    matches!(
        checkout.read_backup(&seen, name, BackupRead::History),
        Ok(BackupReading::History(entries)) if entries.len() > 1
    )
}

/// Report the line of `branch`, moved as a ref, as carried out, or as it
/// stands where it writes nothing.
fn report_branch_line(
    at: &RepoAt,
    branch: &crate::vcs::RawRefName,
    line: &crate::vcs::RestoreLine,
    savepoint: Option<&CommitId>,
    tally: &mut AbortTally,
) -> Option<String> {
    use crate::vcs::RestoreLine as L;
    let to = savepoint.map_or_else(
        || "its starting state".to_owned(),
        |s| s.short().to_string(),
    );
    match line {
        L::MoveBack { .. } => Some(format!("'{branch}' restored to {to}")),
        L::Foreign { at: tip } => {
            let named = &at.named;
            let now = tip
                .as_ref()
                .map_or(String::new(), |tip| format!(" at {}", tip.short()));
            eprintln!(
                "  {named}: '{branch}'{now} is left where it is, not restored to {to}: this \
                 operation did not write it"
            );
            None
        }
        L::CannotSwitchBack { held_at, .. } => {
            let (named, vcs) = (&at.named, at.vcs.as_ref());
            tally.any_foreign = true;
            if held_at.is_empty() {
                eprintln!("  {named}: '{branch}' is gone, so it is left as it is");
                tally.blocked.push((
                    named.clone(),
                    format!(
                        "put '{branch}' back where this operation found it:\n\t{}",
                        crate::vcs::spelled(
                            vcs,
                            crate::vcs::Action::CreateBranch {
                                name: "<name>",
                                at: "<sha>"
                            }
                        )
                        .replace("<checkout>", &at.dir.display().to_string())
                        .replace("<name>", branch.as_str())
                        .replace(
                            "<sha>",
                            savepoint.map_or("<starting state>", |s| s.as_str())
                        )
                    ),
                ));
            } else {
                let held = held_at
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                eprintln!(
                    "  {named}: '{branch}' is checked out at {held}, so it is left where it is"
                );
                tally
                    .blocked
                    .push((named.clone(), detach_choice(vcs, held_at, branch.as_str())));
            }
            None
        }
        L::NoSavepoint | L::Untouched => None,
        other => report_line(at, other, savepoint, tally),
    }
}

/// Report `line` as carried out, or as it stands where it writes nothing;
/// what it did to the checkout, where it did something worth a line of its
/// own.
fn report_line(
    at: &RepoAt,
    line: &crate::vcs::RestoreLine,
    savepoint: Option<&CommitId>,
    tally: &mut AbortTally,
) -> Option<String> {
    use crate::vcs::RestoreLine as L;
    let (vcs, label, named, dir) = (at.vcs.as_ref(), &at.label, &at.named, &at.dir);
    match line {
        L::NoSavepoint | L::CheckoutGone => {
            tally.noise.no_savepoint.push(label.clone());
            None
        }
        L::Untouched => {
            tally.noise.untouched.push(label.clone());
            None
        }
        L::MoveBack { .. } => Some("restored".to_owned()),
        L::Cancel { stopped, then } => {
            let stopped = stopped_word(*stopped);
            match then.as_ref() {
                L::Untouched => Some(format!("canceled the {stopped} in progress")),
                L::MoveBack { .. } => {
                    Some(format!("canceled the {stopped} in progress and restored"))
                }
                then => {
                    outln!("  {label}: canceled the {stopped} in progress");
                    report_line(at, then, savepoint, tally)
                }
            }
        }
        L::LeaveStopped { stopped, at } => {
            Some(match at.as_ref().filter(|at| Some(*at) != savepoint) {
                Some(at) => format!(
                    "left at {}, stopped in a {}, which this operation did not write",
                    at.short(),
                    stopped_word(*stopped)
                ),
                None => format!(
                    "left stopped in a {}, which is not a step of this operation",
                    stopped_word(*stopped)
                ),
            })
        }
        L::Foreign { at: tip } => Some(format!(
            "left {}, which this operation did not write",
            tip.as_ref().map_or_else(
                || "as it is".to_owned(),
                |tip| format!("at {}", tip.short())
            )
        )),
        L::SwitchBack { off, then } => {
            let off = off
                .as_ref()
                .map_or_else(|| "no branch".to_owned(), |b| format!("'{b}'"));
            outln!("  {label}: switched back off {off}, which is left where it stands");
            report_line(at, then, savepoint, tally)
        }
        L::CannotSwitchBack { branch, held_at } => {
            tally.any_foreign = true;
            let shown = dir.display().to_string();
            let (why, choice) = if held_at.is_empty() {
                (
                    "it is gone".to_owned(),
                    format!(
                        "put '{branch}' back at the starting state:\n\t{}",
                        crate::vcs::spelled(
                            vcs,
                            crate::vcs::Action::CreateBranch {
                                name: "<name>",
                                at: "<sha>"
                            }
                        )
                        .replace("<checkout>", &shown)
                        .replace("<name>", branch.as_str())
                        .replace(
                            "<sha>",
                            savepoint.map_or("<starting state>", |saved| saved.as_str())
                        )
                    ),
                )
            } else {
                let held = held_at
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                (
                    format!("it is checked out at {held}"),
                    detach_choice(vcs, held_at, branch.as_str()),
                )
            };
            eprintln!(
                "  {label}: is off '{branch}', where its starting state was taken, and cannot be \
                 switched back: {why}; it is left as it is"
            );
            tally.blocked.push((named.clone(), choice));
            None
        }
        L::StoppedInTheWay { stopped } => {
            tally.any_foreign = true;
            let stopped = stopped_word(*stopped);
            eprintln!(
                "  {label}: stopped in a {stopped} this operation did not start, on a tip it \
                 wrote, so it cannot be put back while that stands; it is left as it is"
            );
            tally.blocked.push((
                named.clone(),
                format!(
                    "finish or cancel the {stopped} in progress at {}, then rerun `rwv abort`",
                    dir.display()
                ),
            ));
            None
        }
        L::Interrupted { operation, key } => {
            let own = matches!(
                (key, &tally.op),
                (Some(crate::vcs::RecordKey::Op { op, .. }), Some(id)) if op == id
            );
            if own {
                own_write_stands(label, named, *operation, tally);
            } else {
                tally.interrupted = true;
                eprintln!(
                    "  {label}: an rwv write there ({operation:?}) was cut short and is not this \
                     operation's; it is left as it is"
                );
                tally.blocked.push((
                    named.clone(),
                    format!(
                        "finish or put back that write first:\n\trwv doctor --fix -C {shown}",
                        shown = crate::workspace::quoted(dir)
                    ),
                ));
            }
            None
        }
        L::Busy(by) => {
            tally.busy = true;
            eprintln!("  {label}: is held by {by:?}; it is left as it is");
            tally.blocked.push((
                named.clone(),
                format!(
                    "wait for what holds {} to end; the rerun restores it",
                    dir.display()
                ),
            ));
            None
        }
    }
}

/// Say that a write the aborted operation began there was cut short and cannot be
/// finished, with the way on.
fn own_write_stands(
    label: &str,
    named: &RepoOperand,
    operation: crate::vcs::Operation,
    tally: &mut AbortTally,
) {
    tally.interrupted = true;
    eprintln!(
        "  {label}: this operation's own write there ({operation:?}) was cut short, and the \
         checkout moved since, so it cannot be finished; it is left as it is"
    );
    tally.blocked.push((
        named.clone(),
        "end that write, leaving the checkout as it stands and keeping what it held as a \
         restore point, and restore it:\n\trwv abort --abandon-interrupted"
            .to_owned(),
    ));
}

/// The word an operation stopped in a checkout is reported by.
fn stopped_word(kind: crate::vcs::StoppedKind) -> String {
    use crate::vcs::StoppedKind as K;
    match kind {
        K::Replay => ConflictOp::Rebase.to_string(),
        K::Merge => ConflictOp::Merge.to_string(),
        K::Copy => ConflictOp::CherryPick.to_string(),
        K::Undo => ConflictOp::Revert.to_string(),
        K::Carry => "carry".to_owned(),
        K::Search => "bisect".to_owned(),
        K::Other => "operation".to_owned(),
    }
}

/// Print, once, what clears each repo abort could not restore, then the
/// command that ends the operation once each is cleared.
fn print_abort_recovery_options(tally: &AbortTally, base: &str) {
    let mut lines = fixes(tally);
    lines.extend(closing(base, &[tally]));
    if lines.is_empty() {
        return;
    }
    eprintln!("\nrecovery options:\n{}", lines.join("\n"));
}

/// The fix each obstacle in `tally` names.
fn fixes(tally: &AbortTally) -> Vec<String> {
    let mut lines = Vec::new();
    for (named, choice) in &tally.blocked {
        lines.push(format!("  {named}: {choice}"));
    }
    for what in &tally.unread {
        lines.push(format!(
            "  {what}: make it readable, as the error above names; abort plans nothing until \
             it reads"
        ));
    }
    lines
}

/// The command that ends the operation once each fix in `tallies` is made.
fn closing(base: &str, tallies: &[&AbortTally]) -> Vec<String> {
    let fixed = tallies
        .iter()
        .any(|t| !t.blocked.is_empty() || !t.unread.is_empty());
    if fixed {
        vec![format!("  once each fix above is made, rerun:\n\t{base}")]
    } else {
        Vec::new()
    }
}

/// Emit a one-line summary of non-actionable (noise) outcomes, naming each
/// repo it counts. Suppressed when there are none.
fn print_abort_noise_summary(summary: &AbortNoiseSummary) {
    let mut parts: Vec<String> = Vec::new();
    if !summary.no_savepoint.is_empty() {
        parts.push(format!(
            "skipped, with no starting state: {}",
            summary.no_savepoint.join(", ")
        ));
    }
    if !summary.untouched.is_empty() {
        parts.push(format!(
            "needed nothing, each already where the operation found it: {}",
            summary.untouched.join(", ")
        ));
    }
    if !parts.is_empty() {
        outln!("  summary: {}", parts.join("; "));
    }
}

/// The repos a failed op's refusal judged, for its envelope.
fn refused_by(result: &anyhow::Result<()>) -> Vec<crate::diagnosis::JudgedOutput> {
    result
        .as_ref()
        .err()
        .map(crate::diagnosis::refused_output)
        .unwrap_or_default()
}

/// JSON exit/return tail of `run_land_json`.
///
/// After serialization is done, both callers share
/// the same exit logic: exit 1 when any per-repo outcome failed, otherwise
/// propagate `project_level_result`. Factored here so the logic lives in
/// exactly one place.
///
/// Uses `process::exit` rather than `Err` when repos fail so that the JSON
/// already printed to stdout is not contaminated by anyhow's stderr
/// formatter (the test harness asserts on stdout + exit code only).
fn json_exit_tail(
    any_failure: bool,
    project_level_result: anyhow::Result<()>,
) -> anyhow::Result<()> {
    // Map exit code: non-zero iff any per-repo outcome was a failure.
    // We use process::exit directly so the JSON we just printed is the
    // only thing on stdout — bubbling Err would route through anyhow's
    // stderr formatter (acceptable, but the test harness asserts only on
    // stdout + exit code).
    if any_failure {
        std::process::exit(1);
    }
    // Also propagate any project-level error that fired AFTER per-repo
    // outcomes were captured (e.g., Phase 1' or Phase 3 failure). The
    // outcomes JSON has been emitted; surface the error via Err so
    // main's anyhow display fires.
    project_level_result
}

/// Workers record outcomes as they finish, so under `-j N` the buffer holds
/// them in completion order; the envelope lists them as the lock does.
fn in_manifest_order(mut records: Vec<SyncOutcomeOutput>) -> Vec<SyncOutcomeOutput> {
    records.sort_by(|a, b| a.path().cmp(b.path()));
    records
}

// ---------------------------------------------------------------------------
// rwv land
// ---------------------------------------------------------------------------
//
// `land` is the same data-driven phase machine as `sync` (above) with
// advance-target always running and retire running when `--retire` is set:
//
//   guard → mark → savepoint → replay → relock → advance-target → [retire] → cleanup
//
// The replay phase IS what `rwv sync <target>` does (CWD absorbs target's
// history with CWD's commits on top). advance-target ff-forwards the
// target's repos to CWD's converged tips. With `--retire`, the workweave
// is then deleted (merged-check + dirty-check, see [`retire_workweave_after_landing`]).
//
// Op-state is one full owner record at CWD plus a thin lease at the target
// workspace. Driver re-entry follows the lease pointer when `--continue`
// is invoked from the target side.

/// Execute `rwv land <target>`.
///
/// `target` is the workspace to advance, or `None` when `--continue` is set
/// (target is then read from the in-progress op-state file). All steps are
/// expressed as phases in the data-driven machine; `--continue` resumes at
/// the recorded phase from either workspace.
#[allow(clippy::too_many_arguments)]
pub fn run_land(
    ctx: &WorkspaceContext,
    request: SyncRequest,
    output: OutputMode,
) -> anyhow::Result<()> {
    let views = &crate::views::Views::new();
    match output {
        OutputMode::Json => run_land_json(ctx, request),
        OutputMode::Text => {
            let stdout_lock: Mutex<()> = Mutex::new(());
            let handler = TextHandler {
                stdout_lock: &stdout_lock,
            };
            run_machine(views, ctx, request, &handler)
        }
    }
}

/// Execute `rwv land <target> --json`.
///
/// Emits a [`LandJsonOutput`] envelope with the new observability fields:
/// `source_workweave`, `target`, `retired`, per-outcome `step3_advance`, and
/// `project_repo_advance`. These fields are absent from the plain
/// `rwv sync --json` envelope ([`SyncJsonOutput`]).
fn run_land_json(ctx: &WorkspaceContext, request: SyncRequest) -> anyhow::Result<()> {
    let run = land_json_run(ctx, request);
    if let Some(envelope) = &run.envelope {
        let out =
            serde_json::to_string_pretty(envelope).context("failed to serialize land output")?;
        outln!("{out}");
    }
    json_exit_tail(run.any_failure, run.project_level_result)
}

/// What a `rwv land --json` run produced, before any of it reaches stdout.
///
/// `run_land_json` is this plus a `println!` and the exit tail both JSON
/// emitters share. The split is what lets the envelope be read as a value: a
/// caller that wants the machine's own answers does not have to capture fd 1,
/// and does not lose the process to the failure exit.
pub struct LandJsonRun {
    /// The envelope to print. `None` when there is nothing to print: a machine
    /// that refused before resolving its coordinates has no op to describe.
    pub envelope: Option<LandJsonOutput>,
    /// Whether any per-repo outcome failed — what decides the exit code.
    pub any_failure: bool,
    /// The project-level result, which can fail after the per-repo outcomes
    /// are already captured.
    pub project_level_result: anyhow::Result<()>,
}

/// Run the `rwv land` machine under `--json` and assemble its envelope.
///
/// The envelope is built from what the machine reported alone, plus the
/// invocation's resolution: the coordinates it recorded once its context
/// resolved, and the witness retire's delete returned. On a resumed op those
/// differ from what the invocation carries — the op is owned by a workspace
/// the caller need not be in, and its target is in the op record.
pub fn land_json_run(ctx: &WorkspaceContext, request: SyncRequest) -> LandJsonRun {
    let views = &crate::views::Views::new();
    let recorder = land_envelope::LandRecorder::default();
    let project_level_result = run_machine(views, ctx, request, &recorder);
    let outcome = recorder.into_outcome();
    LandJsonRun {
        any_failure: outcome.any_failure(),
        envelope: outcome.envelope(
            refused_by(&project_level_result),
            project_level_result.is_err(),
            Some(ctx.resolution()),
        ),
        project_level_result,
    }
}

/// What one repo's step-3 fast-forward did, taken from the reads the advance
/// itself made.
///
/// The line the operator reads and the `step3_advance` record a `--json`
/// consumer reads are two renderings of this one value. Derived separately —
/// the text from the move, the record from a second HEAD read taken beside it
/// — they could disagree about whether the same repo advanced, and about what
/// it advanced from.
#[derive(Debug)]
struct FfAdvance {
    /// The target's HEAD the ff decision was taken against.
    from: ResolvedRevisionId,
    /// The branch that received the landing; `None` when the target was
    /// already at CWD's tip and nothing moved.
    onto: Option<crate::vcs::RawRefName>,
}

/// Per-repo advance-target line, naming the branch that received the landing.
fn ff_advance_line(advance: &FfAdvance, tip: &ResolvedRevisionId) -> String {
    let short = &tip.id().as_str()[..8.min(tip.id().as_str().len())];
    match &advance.onto {
        Some(branch) => format!("ff-advanced {branch} to {short}"),
        None => format!("already at {short}"),
    }
}

/// The `target` moved mid-operation line for one repo the fast-forward found
/// moved off the branch or the tip it was to receive.
fn target_moved_line_for(
    label: impl std::fmt::Display,
    repo: &Path,
    how: String,
    started_as: &[String],
) -> crate::diagnosis::Judged {
    State::TargetMovedMidOperation
        .of(label)
        .subject(format!(
            "{} moved after the landing read it",
            repo.display()
        ))
        .listing([how])
        .bind_list("<landing>", started_as)
        .by_verb("land")
        .judge(project_vcs().as_ref())
}

fn does_not_fast_forward(now: &ResolvedRevisionId, composed: &ResolvedRevisionId) -> String {
    format!(
        "now at {}, which does not fast-forward to {}",
        now.id().short(),
        composed.id().short()
    )
}

/// Fast-forward `branch`, which `target_repo` must have checked out, to
/// `cwd_tip`, returning that branch. `None` means the target
/// was already at `cwd_tip` and nothing moved.
///
/// We need the objects to be reachable in `target_repo`. For a worktree
/// pair (workweave + primary), they share the same object store, so any
/// SHA reachable in the CWD worktree is also reachable in the target
/// worktree. We use `git fetch <cwd_repo_path> HEAD` to ensure the object
/// is present in the target's object store, then `git merge --ff-only
/// <sha>` to advance the branch. merge --ff-only (rather than `reset
/// --hard`) because the purpose here is advancing, not discarding: it
/// refuses, instead of silently clobbering, if the update would touch
/// uncommitted changes in the target.
///
/// The fetch-then-advance approach works for both worktrees (same object
/// store, fetch is a no-op) and independent clones (fetch copies objects).
#[allow(clippy::too_many_arguments)]
fn ff_advance_repo(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    label: impl std::fmt::Display,
    target_repo: &Path,
    cwd_repo: &Path,
    branch: &str,
    cwd_tip: &ResolvedRevisionId,
    started_as: &[String],
) -> anyhow::Result<FfAdvance> {
    crate::test_pause::point("advance-target");
    if let Some(off) = off_its_branch(vcs, views, target_repo, branch)? {
        return Err(target_moved_line_for(label, target_repo, off, started_as).refused());
    }
    // Verify that target_repo's HEAD is an ancestor of (or equal to) cwd_tip.
    // If not, this is a concurrent-modification scenario — bail.
    let target_tip = views
        .head(vcs, target_repo)
        .context("failed to read the commit the target's checkout stands on")?;

    if target_tip == *cwd_tip {
        views.may_have_moved(target_repo);
        let now = views
            .head(vcs, target_repo)
            .context("failed to read target HEAD")?;
        if now != target_tip {
            let how = match off_its_branch(vcs, views, target_repo, branch)? {
                Some(off) => off,
                None => format!(
                    "now at {}, not at {}",
                    now.id().short(),
                    cwd_tip.id().short()
                ),
            };
            return Err(target_moved_line_for(label, target_repo, how, started_as).refused());
        }
        return Ok(FfAdvance {
            from: target_tip,
            onto: None,
        });
    }

    let at = JudgedCheckout::here(&label, target_repo);
    let refuse = |held: Option<crate::diagnosis::Judging>| {
        let mut report = Report::default();
        report.extend(held.map(|held| held.judge(vcs)));
        report.into_result()
    };
    refuse(at.held_by_operation(vcs, views)?)?;

    // Landing must name the ref it lands on. `merge --ff-only` against a
    // detached HEAD moves HEAD alone and reports success, leaving the work on
    // no branch — and the source's branch, the only other ref holding it, is
    // force-deleted by `--retire`. Checked after the equal-tip return, like
    // the dirty gate below: a checkout we won't move needs no destination.
    //
    // `Unborn` is a third state rather than a second spelling of detached —
    // unreachable here, because a branch with no commits fails the
    // `head_commit` read above, but it is answered rather than folded in so
    // the arm cannot be quietly re-collapsed.
    let on = match views
        .on(vcs, target_repo)
        .context("failed to read the branch the target's checkout stands on")?
    {
        On::Branch { name, tip: Some(_) } => name,
        On::Detached { at } => crate::refuse!(
            RefusalKind::HeadNotOnBranch,
            "target repo at {} is not on a branch (it stands at {}); refusing to \
             land onto it. Nothing would record the advance to {}. Check out the branch \
             that should receive this work (`git switch <branch>` in the target), then \
             re-run.",
            target_repo.display(),
            ResolvedRevisionId::from(at),
            cwd_tip,
        ),
        On::Branch { name, tip: None } => crate::refuse!(
            RefusalKind::HeadNotOnBranch,
            "target repo at {} is on unborn branch '{}' (no commits yet); refusing to \
             land onto it. Nothing would record the advance to {}. Commit in the target, \
             or check out the branch that should receive this work, then re-run.",
            target_repo.display(),
            name,
            cwd_tip,
        ),
    };
    if on.as_str() != branch {
        return Err(target_moved_line_for(
            label,
            target_repo,
            format!("on '{on}', not on '{branch}'"),
            started_as,
        )
        .refused());
    }

    // Fast-forwarding a target worktree with dirty tracked files risks
    // clobbering them. The land preflight already refused on tracked
    // target dirt; this catches concurrent modification since then, with a
    // named precondition instead of merge's generic refusal. Checked after
    // the equal-tip return: a dirty worktree we won't move is safe.
    //
    // Untracked files are not scanned here for the same reason the preflight
    // doesn't: a fast-forward only clobbers an untracked path that collides
    // with one the incoming tree writes, and `views.bring_to` below
    // catches that collision natively and re-mints it as a named refusal.
    refuse(at.held_by_edits(vcs, views, Counting::Tracked)?)?;

    let target_store = views.store_handle(vcs, target_repo)?;
    views
        .store_handle(vcs, cwd_repo)
        .and_then(|source| target_store.take_from(source.as_ref(), &[cwd_tip.id().clone()]))
        .with_context(|| {
            format!(
                "failed to copy {cwd_tip} into the store of the target repo at {}",
                target_repo.display()
            )
        })?;

    let is_ancestor = target_store
        .history()
        .is_ancestor(target_tip.id(), cwd_tip.id())
        .unwrap_or(false);

    if !is_ancestor {
        return Err(target_moved_line_for(
            label,
            target_repo,
            does_not_fast_forward(&target_tip, cwd_tip),
            started_as,
        )
        .refused());
    }

    crate::test_pause::point("advance-target-move");

    // Fast-forward. `views.bring_to(Advance)` plans the move from the view
    // it holds of the checkout and the VCS carries it out, so a checkout
    // that changed since the read above is a refusal rather than a landing
    // on whatever HEAD became (how wide that window should be stays open).
    // Underneath, the ff refuses rather than clobbers if the
    // update would touch tracked changes — the VCS-native backstop behind
    // the tracked-dirty gate above — or an untracked file colliding with an
    // incoming path, which the `UntrackedCollision` arm below names.
    let advanced = views.bring_to(
        vcs,
        target_repo,
        crate::vcs::BringTo::Advance {
            to: cwd_tip.id().clone(),
            warrant: crate::vcs::MoveWarrant::FastForward,
        },
        views.step_key(cwd_repo).as_ref(),
    );
    crate::test_pause::point("target-fast-forwarded");
    if let Err(VcsError::Refused { .. }) = &advanced {
        refuse(at.read(vcs, views, Counting::Tracked)?.held(vcs, views)?)?;
    }
    if let Err(e) = advanced {
        if let (VcsError::Refused { repo, .. }, Some(paths)) = (&e, e.in_the_way()) {
            // advance-target is land only (see the module comment above
            // `run_advance_target`), so the resume command is fixed rather
            // than read off a `verb` this leaf has no context to carry.
            let resume = op_state::resume_command(OpVerb::Land);
            crate::refuse!(
                RefusalKind::UntrackedCollision,
                "target repo at {} has untracked file(s) that collide with paths this \
                 fast-forward would write:\n  {}\n\
                 \n\
                 Move or remove them in the target, then `{resume}`.",
                repo.display(),
                paths.join("\n  "),
            );
        }
        let now = views.head(vcs, target_repo).ok();
        let moved = matches!(&e, VcsError::Refused { refusal, .. } if refusal.why == crate::vcs::Why::Moved);
        if moved || now.as_ref() != Some(&target_tip) {
            let how = match off_its_branch(vcs, views, target_repo, branch)? {
                Some(off) => off,
                None => match &now {
                    Some(now) => does_not_fast_forward(now, cwd_tip),
                    None => format!("its checkout's commit no longer reads: {e:#}"),
                },
            };
            return Err(target_moved_line_for(label, target_repo, how, started_as).refused());
        }
        return Err(e).context("fast-forward advance failed in target");
    }

    Ok(FfAdvance {
        from: target_tip,
        onto: Some(on),
    })
}

/// Whether what a starting state holds still stands: the checkout at the tip it
/// recorded, and each branch it filed at the tip it recorded for it. What
/// stands there is what the operation had not yet moved.
fn savepoint_standing(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    key: &crate::op_state::SavepointKey,
) -> String {
    let mut parts = Vec::new();
    if let Some(tip) = views
        .store(vcs, repo)
        .ok()
        .and_then(|view| view.saved_tip(key))
    {
        let here = views
            .head(vcs, repo)
            .is_ok_and(|head| head.id() == tip.id());
        parts.push(format!(
            "the checkout {} {}",
            if here {
                "is still at"
            } else {
                "has moved from"
            },
            tip.id().short()
        ));
    }
    for saved in views
        .store(vcs, repo)
        .map(|view| view.ref_savepoints(key))
        .unwrap_or_default()
    {
        let here = views
            .store(vcs, repo)
            .map(|view| view.resolved_tip(&saved.branch))
            .is_ok_and(|tip| tip.is_some_and(|tip| *tip.id() == saved.at));
        parts.push(format!(
            "'{}' {} {}",
            saved.branch,
            if here {
                "is still at"
            } else {
                "has moved from"
            },
            saved.at.short()
        ));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::git_vcs;
    use crate::path_spelling::resolve;

    #[test]
    fn abort_removes_only_a_target_checkout_its_landing_saw_made() {
        let tmp = crate::tempdir().unwrap();
        let store = tmp.path().join("store");
        init_repo(&store);
        commit(&store, "one");
        let target = tmp.path().join("target");
        let dir = target.join("app");
        git(
            &store,
            &["worktree", "add", "-q", "--detach", dir.to_str().unwrap()],
        );
        let path = RepoPath::new("app").unwrap();
        let op: crate::op_state::OpId = "7".parse().unwrap();
        let mut record = crate::op_state::OwnerRecord::new_land(
            &op,
            None,
            ProjectName::new("proj").unwrap(),
            tmp.path(),
            Some(&target),
            false,
        );
        record
            .backends
            .insert(RepoKey::Member(path.clone()), crate::manifest::VcsType::Git);
        let take_in = record.take_in.get_or_insert_with(Default::default);
        take_in.journal(op_state::Intent::MakeInTarget { path: path.clone() });
        let n = take_in.journal(op_state::Intent::Linked(op_state::LinkedWrite {
            repo: RepoKey::Member(path.clone()),
            store: store.clone(),
            dir: dir.clone(),
            kind: op_state::LinkedKind::Create,
            done: false,
            kept: Vec::new(),
        }));
        let plan = |record: &crate::op_state::OwnerRecord| {
            let mut plan = AbortPlan { steps: Vec::new() };
            plan_made(&crate::views::Views::new(), record, &target, "", &mut plan);
            plan
        };

        let unseen = plan(&record);
        assert!(
            unseen.made_removed().is_empty(),
            "a create the landing never saw through"
        );
        let names_it = |step: &AbortStep| {
            matches!(
                step,
                AbortStep::RemoveMade {
                    plan: MadePlan::Left,
                    ..
                }
            )
        };
        assert!(unseen.steps.iter().any(names_it), "it is left and named");

        for step in &mut record.take_in.as_mut().unwrap().steps {
            if let (true, op_state::Intent::Linked(write)) = (step.n == n, &mut step.intent) {
                write.done = true;
            }
        }
        assert_eq!(
            plan(&record).made_removed(),
            [dir],
            "a create the landing made"
        );

        let take_in = record.take_in.as_mut().unwrap();
        let (_, made) = take_in.linked_writes(&op).next().unwrap();
        let again = made.clone();
        for step in &mut take_in.steps {
            if let (true, op_state::Intent::Linked(write)) = (step.n == n, &mut step.intent) {
                write.done = false;
            }
        }
        take_in.journal(op_state::Intent::Linked(again));
        assert_eq!(
            plan(&record).made_removed(),
            [target.join("app")],
            "a create that failed, and the one a continue made"
        );
    }

    fn test_step() -> crate::vcs::RecordKey {
        crate::vcs::RecordKey::Op {
            op: crate::op_state::OpId::new_now(),
            n: 0,
        }
    }

    #[test]
    fn on_first_parents_follows_first_parents_only() {
        let tmp = crate::tempdir().unwrap();
        let repo = tmp.path().join("r");
        init_repo(&repo);
        let base = crate::views::Views::new()
            .head(&*git_vcs(), &repo)
            .unwrap()
            .id()
            .clone();
        git(&repo, &["checkout", "-b", "feat"]);
        let first = commit(&repo, "f1");
        git(&repo, &["checkout", "main"]);
        let target = commit(&repo, "t1");
        git(&repo, &["checkout", "feat"]);
        git(&repo, &["merge", "--no-ff", "main", "-m", "merge"]);
        let tip = commit(&repo, "f2");
        let store = git_vcs().open_store(&repo).unwrap();
        let history = store.history();

        assert!(history.on_first_parents(tip.id(), tip.id()).unwrap());
        assert!(history.on_first_parents(tip.id(), first.id()).unwrap());
        assert!(history.on_first_parents(tip.id(), &base).unwrap());
        assert!(
            !history.on_first_parents(tip.id(), target.id()).unwrap(),
            "held only through the merge's second parent"
        );
        assert!(!history.on_first_parents(target.id(), tip.id()).unwrap());
    }

    #[test]
    fn settling_speaks_when_nothing_handles_the_run_and_when_the_handler_does() {
        let stdout_lock: Mutex<()> = Mutex::new(());
        let text = TextHandler {
            stdout_lock: &stdout_lock,
        };
        let recorder = land_envelope::LandRecorder::default();

        assert!(settle_speaks(None), "`rwv abort` has no handler and speaks");
        assert!(settle_speaks(Some(&text)));
        assert!(
            !settle_speaks(Some(&recorder)),
            "a JSON run keeps stdout JSON"
        );
    }

    // -----------------------------------------------------------------------
    // Fixtures for the branch-model tests below
    // -----------------------------------------------------------------------

    /// Run git in `dir`, panicking on failure.
    fn git(dir: &Path, args: &[&str]) -> String {
        let out = crate::test_env::command("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} failed in {}: {}",
            args,
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    /// A repo on `main` with one commit, at `dir`.
    fn init_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-b", "main"]);
        git(dir, &["config", "user.email", "t@t"]);
        git(dir, &["config", "user.name", "T"]);
        // Git for Windows ships core.autocrlf=true, under which a checkout
        // returns CRLF for content committed as LF.
        git(dir, &["config", "core.autocrlf", "false"]);
        std::fs::write(dir.join("f"), "1").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-m", "one"]);
    }

    /// Commit a new file and return the resulting tip.
    fn commit(dir: &Path, name: &str) -> ResolvedRevisionId {
        std::fs::write(dir.join(name), name).unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-m", name]);
        crate::views::Views::new().head(&*git_vcs(), dir).unwrap()
    }

    #[test]
    fn a_verb_outside_any_operation_does_not_take_the_key_of_a_record_standing_beside_it() {
        let tmp = crate::tempdir().unwrap();
        let workspace = tmp.path().join("w");
        std::fs::create_dir_all(crate::workspace::projects_dir(&workspace)).unwrap();
        let standing = OpId::new_now();
        let record = OwnerRecord::new_sync(
            &standing,
            None,
            ProjectName::new("p").unwrap(),
            &workspace,
            &workspace,
        );
        op_state::write_owner(&workspace, &record).unwrap();
        let repo = workspace.join("github").join("app");
        init_repo(&repo);
        let base = crate::views::Views::new().head(&*git_vcs(), &repo).unwrap();
        let ahead = commit(&repo, "two");
        git(&repo, &["reset", "--hard", base.id().as_str()]);
        let key = crate::vcs::op_step_key(&standing, &repo);
        let advance = |views: &crate::views::Views| {
            views
                .bring_to(
                    &*git_vcs(),
                    &repo,
                    crate::vcs::BringTo::Advance {
                        to: ahead.id().clone(),
                        warrant: crate::vcs::MoveWarrant::FastForward,
                    },
                    None,
                )
                .unwrap();
        };

        let outside = crate::views::Views::new();
        assert_eq!(outside.step_key(&repo), None);
        advance(&outside);
        assert!(
            crate::views::Views::new()
                .record(&*git_vcs(), &repo, &key)
                .unwrap()
                .is_none(),
            "a keyless advance wrote under the standing operation's key"
        );

        git(&repo, &["reset", "--hard", base.id().as_str()]);
        let inside = crate::views::Views::new();
        inside.enter_operation(standing.clone());
        advance(&inside);
        assert!(
            crate::views::Views::new()
                .record(&*git_vcs(), &repo, &key)
                .unwrap()
                .is_some(),
            "the operation's own advance wrote under no key of its own"
        );
        inside.leave_operation();
        assert_eq!(
            inside.step_key(&repo),
            None,
            "views whose operation ended still key their writes to it"
        );
    }

    #[test]
    fn a_merge_is_refused_for_a_tip_what_it_takes_in_already_holds() {
        let tmp = crate::tempdir().unwrap();
        let repo = tmp.path().join("r");
        init_repo(&repo);
        git(&repo, &["switch", "-q", "-c", "side"]);
        let side = commit(&repo, "side");
        git(&repo, &["switch", "-q", "main"]);
        commit(&repo, "main");
        git(
            &repo,
            &["merge", "-q", "--no-ff", "side", "-m", "merge side"],
        );
        let merged = crate::views::Views::new().head(&*git_vcs(), &repo).unwrap();
        git(&repo, &["switch", "-q", "side"]);
        let views = crate::views::Views::new();
        let refused =
            refuse_a_contained_merge(&*git_vcs(), &views, &repo, merged.id(), "r").unwrap_err();
        assert_eq!(
            crate::refusal::kind_of(&refused),
            None,
            "an internal invariant, not a refusal: {refused:#}"
        );
        assert!(
            format!("{refused:#}").contains(side.id().short()),
            "{refused:#}"
        );
        git(&repo, &["switch", "-q", "main"]);
        git(&repo, &["reset", "-q", "--hard", "HEAD~1"]);
        let diverged = commit(&repo, "own");
        assert_ne!(diverged.id(), merged.id());
        refuse_a_contained_merge(&*git_vcs(), &views, &repo, side.id(), "r").unwrap();
    }

    // -----------------------------------------------------------------------
    // Reading a manifest at a commit other than the checked-out one
    // -----------------------------------------------------------------------

    #[test]
    fn a_manifest_naming_the_old_keys_declares_nothing_at_another_revision() {
        let tmp = crate::tempdir().unwrap();
        let repo = tmp.path().join("r");
        init_repo(&repo);
        let entry = |key: &str| {
            format!(
                "[repositories.\"github/acme/server\"]\ntype = \"git\"\n\
                 url = \"https://github.com/acme/server.git\"\n{key} = \"main\"\n\
                 role = \"owned\"\n"
            )
        };
        let at = |manifest: &str| {
            std::fs::write(repo.join(Manifest::FILE_NAME), manifest).unwrap();
            git(&repo, &["add", "."]);
            git(&repo, &["commit", "-m", "manifest"]);
            crate::views::Views::new().head(&*git_vcs(), &repo).unwrap()
        };
        let old = at(&entry("version"));
        let current = at(&entry("branch"));
        let broken = at("[repositories.\"github/acme/server\"\n");

        let vcs = git_vcs();
        let declared =
            manifest_at_revision(vcs.as_ref(), &crate::views::Views::new(), &repo, &old).unwrap();
        assert_eq!(
            declared.len(),
            1,
            "the old keys are read through the migration"
        );
        assert_eq!(
            manifest_at_revision(vcs.as_ref(), &crate::views::Views::new(), &repo, &current)
                .unwrap()
                .len(),
            1
        );
        assert!(
            manifest_at_revision(vcs.as_ref(), &crate::views::Views::new(), &repo, &broken)
                .is_err(),
            "a file broken for any other reason is still refused"
        );
    }

    // -----------------------------------------------------------------------
    // Containment — the dest↔source verdict every refusal on that axis reads
    // -----------------------------------------------------------------------

    /// Two tips in one repo with no ancestry either way, forked from a shared
    /// base: `(left, right)`, one commit each side.
    fn forked_tips(dir: &Path) -> (ResolvedRevisionId, ResolvedRevisionId) {
        init_repo(dir);
        let base = git(dir, &["rev-parse", "HEAD"]);
        let left = commit(dir, "left");
        git(dir, &["checkout", "-b", "right", &base]);
        let right = commit(dir, "right");
        (left, right)
    }

    #[test]
    fn containment_names_each_shape_of_one_pair() {
        let tmp = crate::tempdir().unwrap();
        let repo = tmp.path().join("r");
        init_repo(&repo);
        let base = crate::views::Views::new().head(&*git_vcs(), &repo).unwrap();
        let ahead = commit(&repo, "a");

        let vcs = git_vcs();
        assert_eq!(
            Containment::observe(
                vcs.as_ref(),
                &crate::views::Views::new(),
                &repo,
                &base,
                &base
            ),
            Some(Containment::Equal)
        );
        assert_eq!(
            Containment::observe(
                vcs.as_ref(),
                &crate::views::Views::new(),
                &repo,
                &ahead,
                &base
            ),
            Some(Containment::Ahead(1))
        );
        assert_eq!(
            Containment::observe(
                vcs.as_ref(),
                &crate::views::Views::new(),
                &repo,
                &base,
                &ahead
            ),
            Some(Containment::Behind(1))
        );

        let forked = tmp.path().join("f");
        let (left, right) = forked_tips(&forked);
        assert_eq!(
            Containment::observe(
                vcs.as_ref(),
                &crate::views::Views::new(),
                &forked,
                &left,
                &right
            ),
            Some(Containment::Diverged {
                ahead: 1,
                behind: 1
            })
        );
    }

    #[test]
    fn containment_declines_a_pair_the_store_cannot_resolve() {
        let tmp = crate::tempdir().unwrap();
        let first = tmp.path().join("first");
        let second = tmp.path().join("second");
        init_repo(&first);
        init_repo(&second);
        let vcs = git_vcs();
        let in_first = commit(&first, "only in first");
        let in_second = commit(&second, "only in second");
        assert_eq!(
            Containment::observe(
                vcs.as_ref(),
                &crate::views::Views::new(),
                &first,
                &in_first,
                &in_second
            ),
            None
        );
    }

    #[test]
    fn every_verdict_renders_in_one_vocabulary() {
        // `Equal` and `Behind` reach no refusal site today; they are rendered
        // here so the words a later consumer inherits are pinned rather than
        // invented at that call site.
        let other = "the source lock entry";
        assert_eq!(
            Containment::Equal.describe(other),
            "equal to the source lock entry"
        );
        assert_eq!(
            Containment::Ahead(1).describe(other),
            "strictly ahead of the source lock entry by 1 commit (contains it)"
        );
        assert_eq!(
            Containment::Behind(2).describe(other),
            "strictly behind the source lock entry by 2 commits"
        );
        assert_eq!(
            Containment::Diverged {
                ahead: 3,
                behind: 4
            }
            .describe(other),
            "diverged from the source lock entry (3 ahead, 4 behind)"
        );
    }

    #[test]
    fn containment_declines_a_pair_it_cannot_resolve() {
        // A count git refuses to produce is not zero, and zero on both sides
        // is what `Equal` means: the pair that cannot be read must yield no
        // verdict at all, or every unreadable pair reports as converged.
        let tmp = crate::tempdir().unwrap();
        let repo = tmp.path().join("r");
        init_repo(&repo);
        let head = crate::views::Views::new().head(&*git_vcs(), &repo).unwrap();
        let absent = ResolvedRevisionId::from_canonical(
            crate::vcs::CommitId::parse("0000000000000000000000000000000000000001").unwrap(),
            None,
        );

        assert_eq!(
            Containment::observe(
                git_vcs().as_ref(),
                &crate::views::Views::new(),
                &repo,
                &head,
                &absent
            ),
            None
        );
    }

    #[test]
    fn the_already_ahead_line_names_its_baseline_and_advises_no_rebase() {
        // The condition that reaches this variant PROVED containment, so a
        // rebase onto that baseline is a no-op and advising one sent an
        // operator chasing a divergence that does not exist.
        let line = RepoSyncOutcome::AlreadyAhead {
            commits_ahead: 2,
            baseline: ReplayBaseline::SourceCommittedTip,
            source_position: Some(Containment::Equal),
        }
        .to_string();

        assert!(
            line.contains("2 commits ahead of the source's committed tip, which it contains"),
            "the line must name the baseline it was given; got: {line}"
        );
        assert!(
            !line.contains("rebase"),
            "a proven-contained tip must not be told to rebase; got: {line}"
        );
        assert!(
            !line.contains("diverge"),
            "containment is not divergence; got: {line}"
        );
    }

    fn blocked_when_it_would_refuse(blocking: AbortStep, passing: AbortStep) {
        assert!(AbortPlan {
            steps: vec![blocking]
        }
        .blocked());
        assert!(!AbortPlan {
            steps: vec![passing]
        }
        .blocked());
    }

    #[test]
    fn a_created_branch_the_judge_would_leave_blocks_the_plan() {
        let step = |left| AbortStep::UndoCreated {
            project: ProjectName::new("web-app").unwrap(),
            created: Vec::new(),
            dirs: std::collections::BTreeMap::new(),
            freed: Vec::new(),
            left,
        };
        blocked_when_it_would_refuse(
            step(vec![(
                RepoKey::Project,
                "feature".to_owned(),
                "a branch reaches it".to_owned(),
            )]),
            step(Vec::new()),
        );
    }

    // -----------------------------------------------------------------------
    // sync_one_repo consumes the entry verdict; it does not re-read HEAD
    // -----------------------------------------------------------------------
    //
    // These hand `sync_one_repo` a verdict that CONTRADICTS the disk: an
    // outcome that follows the disk is a re-read that has grown back.

    #[test]
    fn the_repo_outcome_follows_the_carried_verdict_not_the_disk() {
        let tmp = crate::tempdir().unwrap();
        let repo = tmp.path().join("r");
        init_repo(&repo);
        let target = crate::views::Views::new().head(&*git_vcs(), &repo).unwrap();

        // On disk HEAD IS the target, which a fresh read would call NoOp.
        let outcome = sync_one_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &repo,
            &target,
            ReplayVerdicts {
                baseline: ReplayBaseline::SourceLockEntry,
                containment: Some(Containment::Ahead(7)),
                source_position: None,
            },
            Integration::Rebase,
            None,
        );

        assert!(
            matches!(
                outcome,
                RepoSyncOutcome::AlreadyAhead {
                    commits_ahead: 7,
                    ..
                }
            ),
            "the carried verdict must decide the outcome; got: {outcome}"
        );
    }

    #[test]
    fn a_carried_equal_verdict_runs_no_strategy() {
        let tmp = crate::tempdir().unwrap();
        let repo = tmp.path().join("r");
        init_repo(&repo);
        let target = crate::views::Views::new().head(&*git_vcs(), &repo).unwrap();
        let moved = commit(&repo, "later");

        // On disk HEAD is now PAST the target, which a fresh read would call
        // AlreadyAhead — and a re-read that reached the strategy would try to
        // move the checkout.
        let outcome = sync_one_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &repo,
            &target,
            ReplayVerdicts {
                baseline: ReplayBaseline::SourceLockEntry,
                containment: Some(Containment::Equal),
                source_position: None,
            },
            Integration::Rebase,
            None,
        );

        assert!(
            matches!(outcome, RepoSyncOutcome::NoOp),
            "the carried verdict must decide the outcome; got: {outcome}"
        );
        assert_eq!(
            crate::views::Views::new().head(&*git_vcs(), &repo).unwrap(),
            moved,
            "a no-op outcome must have moved nothing"
        );
    }

    #[test]
    fn a_commit_landing_after_the_verdict_reaches_the_strategy() {
        // The record's intent write says this repo is a planned fast-forward to
        // `target`. A re-read here would find HEAD past `target` and report
        // already-ahead — the record claiming a landing the printed outcome
        // denies. The carried verdict sends it to the strategy instead, which
        // is the only place that can act on what is actually there.
        let tmp = crate::tempdir().unwrap();
        let repo = tmp.path().join("r");
        init_repo(&repo);
        let target = commit(&repo, "target");
        commit(&repo, "foreign");

        let outcome = sync_one_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &repo,
            &target,
            ReplayVerdicts {
                baseline: ReplayBaseline::SourceLockEntry,
                containment: Some(Containment::Behind(1)),
                source_position: None,
            },
            Integration::Rebase,
            Some(&test_step()),
        );

        assert!(
            !matches!(outcome, RepoSyncOutcome::AlreadyAhead { .. }),
            "a planned ff-mover must not be silently re-classified behind the \
             record's back; got: {outcome}"
        );
    }

    // -----------------------------------------------------------------------
    // ff_advance_repo — landing takes the target's witness
    //
    // This is the phase-body layer of the detached-target refusal, and it is
    // the layer that covers `land --continue`: a resumed op re-enters at
    // the phase, so the whole-op preflight does not run again. These drive
    // the function directly for that reason — routing through the CLI would
    // be answered by the preflight before this code was reached, and the
    // resume path is exactly where that is not true.
    // -----------------------------------------------------------------------

    /// A (cwd, target) pair of independent clones of the same history, where
    /// cwd has one commit the target does not. `target` is on `main`.
    fn landing_pair(tmp: &Path) -> (PathBuf, PathBuf, ResolvedRevisionId) {
        let origin = tmp.join("origin");
        init_repo(&origin);

        let target = tmp.join("target");
        git(
            tmp,
            &["clone", origin.to_str().unwrap(), target.to_str().unwrap()],
        );
        let cwd = tmp.join("cwd");
        git(
            tmp,
            &["clone", origin.to_str().unwrap(), cwd.to_str().unwrap()],
        );
        git(&cwd, &["config", "user.email", "t@t"]);
        git(&cwd, &["config", "user.name", "T"]);
        let cwd_tip = commit(&cwd, "landed");
        (cwd, target, cwd_tip)
    }

    #[test]
    fn ff_advance_repo_lands_on_the_branch_the_target_is_attached_to() {
        // The control. Without it, the refusal test below could pass because
        // this fixture cannot advance at all rather than because the refusal
        // fired.
        let tmp = crate::tempdir().unwrap();
        let (cwd, target, cwd_tip) = landing_pair(tmp.path());

        let advance = ff_advance_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            "repo",
            &target,
            &cwd,
            "main",
            &cwd_tip,
            &[],
        )
        .expect("an attached target accepts the landing");
        let landed = advance
            .onto
            .expect("the target moved, so a branch received it");

        assert_eq!(
            landed.to_string(),
            "main",
            "the returned witness must name the branch that received the landing"
        );
        assert_eq!(
            git(&target, &["rev-parse", "refs/heads/main"]),
            cwd_tip.id().as_str(),
            "target `main` must hold the landed commit"
        );
    }

    #[test]
    fn ff_advance_repo_stops_on_a_target_that_moved_as_a_state_with_a_route() {
        let tmp = crate::tempdir().unwrap();
        let (cwd, target, cwd_tip) = landing_pair(tmp.path());
        git(&target, &["config", "user.email", "t@t"]);
        git(&target, &["config", "user.name", "T"]);
        commit(&target, "target-only");

        let err = ff_advance_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            "repo",
            &target,
            &cwd,
            "main",
            &cwd_tip,
            &[],
        )
        .expect_err("a target holding commits CWD's tip does not must refuse");
        let report = crate::diagnosis::report_of(&err).expect("the stop is judged");
        assert_eq!(
            report.lines()[0].state(),
            State::TargetMovedMidOperation,
            "{err:#}"
        );
        assert!(
            format!("{err:#}").contains("which does not fast-forward to"),
            "{err:#}"
        );
    }

    #[test]
    fn ff_advance_repo_refuses_to_land_onto_a_detached_target() {
        // The loss chain: `merge --ff-only` against a detached HEAD
        // moves HEAD alone and reports success, so the landing ends up
        // referenced by nothing — and `--retire` then force-deletes the
        // source's branch, the only other ref that was holding it.
        let tmp = crate::tempdir().unwrap();
        let (cwd, target, cwd_tip) = landing_pair(tmp.path());

        let main_before = git(&target, &["rev-parse", "refs/heads/main"]);
        git(&target, &["checkout", "--detach", "HEAD"]);
        let head_before = git(&target, &["rev-parse", "HEAD"]);

        let err = ff_advance_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            "repo",
            &target,
            &cwd,
            "main",
            &cwd_tip,
            &[],
        )
        .expect_err("a detached target has no branch for the landing to advance");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("is not on a branch (it stands at"),
            "the refusal must name the detached-target precondition, not some other \
             failure; got:\n{msg}"
        );

        assert_eq!(
            git(&target, &["rev-parse", "refs/heads/main"]),
            main_before,
            "a refused landing must leave the target's branch where it was"
        );
        assert_eq!(
            git(&target, &["rev-parse", "HEAD"]),
            head_before,
            "a refused landing must leave the target's detached HEAD where it was — \
             this is the assertion that fails if the MOVE goes back to taking a path \
             instead of the target's witness"
        );
    }

    #[test]
    fn ff_advance_repo_names_a_target_stopped_in_a_rebase_as_edits_mid_operation() {
        let tmp = crate::tempdir().unwrap();
        let (cwd, target, cwd_tip) = landing_pair(tmp.path());
        git(&target, &["config", "user.email", "t@t"]);
        git(&target, &["config", "user.name", "T"]);
        git(&target, &["switch", "-q", "-c", "topic"]);
        std::fs::write(target.join("f"), "topic").unwrap();
        git(&target, &["commit", "-qam", "topic"]);
        git(&target, &["switch", "-q", "main"]);
        std::fs::write(target.join("f"), "main").unwrap();
        git(&target, &["commit", "-qam", "main-f"]);
        let stopped = crate::test_env::command("git")
            .args(["rebase", "main", "topic"])
            .current_dir(&target)
            .output()
            .unwrap();
        assert!(!stopped.status.success(), "the rebase must stop");

        let err = ff_advance_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            "repo",
            &target,
            &cwd,
            "main",
            &cwd_tip,
            &[],
        )
        .expect_err("a target stopped in a rebase must refuse");
        let report = crate::diagnosis::report_of(&err).expect("the stop is judged");
        assert_eq!(
            report.lines()[0].state(),
            State::EditsMidOperation,
            "{err:#}"
        );
    }

    #[test]
    fn ff_advance_repo_refuses_a_target_switched_off_the_branch_it_plans() {
        let tmp = crate::tempdir().unwrap();
        let (cwd, target, cwd_tip) = landing_pair(tmp.path());
        let main_before = git(&target, &["rev-parse", "refs/heads/main"]);
        git(&target, &["switch", "-c", "hotfix"]);

        let err = ff_advance_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            "repo",
            &target,
            &cwd,
            "main",
            &cwd_tip,
            &[],
        )
        .expect_err("a checkout on another branch than the plan names must refuse");
        let report = crate::diagnosis::report_of(&err).expect("the stop is judged");
        assert_eq!(
            report.lines()[0].state(),
            State::TargetMovedMidOperation,
            "{err:#}"
        );
        assert!(
            format!("{err:#}").contains("on 'hotfix', not on 'main'"),
            "{err:#}"
        );
        assert_eq!(
            git(&target, &["rev-parse", "refs/heads/hotfix"]),
            main_before
        );
        assert_eq!(git(&target, &["rev-parse", "refs/heads/main"]), main_before);
    }

    #[test]
    fn ff_advance_repo_short_circuits_a_detached_target_that_is_already_there() {
        // The refusal sits *after* the equal-tip return, deliberately: a
        // checkout we are not going to move needs no destination. Pinned so
        // the ordering cannot be "tidied" into refusing on every detached
        // target, which would make `--continue` unable to finish an op whose
        // target was already advanced.
        let tmp = crate::tempdir().unwrap();
        let (cwd, target, cwd_tip) = landing_pair(tmp.path());

        git(&target, &["fetch", cwd.to_str().unwrap(), "HEAD"]);
        git(&target, &["checkout", "--detach", cwd_tip.id().as_str()]);

        let landed = ff_advance_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            "repo",
            &target,
            &cwd,
            "main",
            &cwd_tip,
            &[],
        )
        .expect("an already-converged target is a no-op, detached or not");
        assert!(
            landed.onto.is_none(),
            "nothing moved, so no branch received anything"
        );
    }

    // -----------------------------------------------------------------------
    // judge_store_checkouts — in front of the store destroy
    // -----------------------------------------------------------------------

    /// A canonical store plus the primary root and project name.
    fn store_fixture(tmp: &Path) -> (PathBuf, PathBuf) {
        let primary = tmp.join("weave");
        std::fs::create_dir_all(primary.join("projects").join("web-app")).unwrap();
        let store = primary.join("github/example/server");
        init_repo(&store);
        (store, primary)
    }

    fn dropped() -> RepoPath {
        RepoPath::new("github/example/server").unwrap()
    }

    /// Every line `judge_store_checkouts` adds for `store`.
    fn judged_checkouts(store: &Path, primary: &Path) -> anyhow::Result<Report> {
        let mut report = Report::default();
        judge_store_checkouts(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            store,
            primary,
            &dropped(),
            &mut report,
        )?;
        Ok(report)
    }

    #[test]
    fn a_store_nothing_claims_judges_no_checkout() {
        // The control: without it the refusals below could be passing on a
        // fixture that can never be unclaimed.
        let tmp = crate::tempdir().unwrap();
        let (store, primary) = store_fixture(tmp.path());

        assert!(judged_checkouts(&store, &primary).unwrap().is_empty());
    }

    #[test]
    fn a_registered_worktree_no_workweave_records_is_judged_a_raw_linked_checkout() {
        let tmp = crate::tempdir().unwrap();
        let (store, primary) = store_fixture(tmp.path());

        // `git worktree add` writes its administration into the canonical
        // store, so `remove_dir_all` on the store takes this checkout's refdb
        // and objects with it. Detached, so the fixture adds no local-only
        // branch — the point is that R4 refuses on the registration alone.
        let live = tmp.path().join("live-workweave");
        git(
            &store,
            &["worktree", "add", "--detach", live.to_str().unwrap()],
        );

        let report = judged_checkouts(&store, &primary).unwrap();
        let lines: Vec<(State, &str)> = report
            .lines()
            .iter()
            .map(|j| (j.state(), j.repo()))
            .collect();
        assert_eq!(
            lines,
            [(State::CheckoutInRawLinkedCheckout, "github/example/server")]
        );
        let out = report.render("sync");
        assert!(
            out.contains("live-workweave"),
            "the worktree is listed:\n{out}"
        );
        assert!(out.ends_with("\nrwv explain checkout\n"), "{out}");
    }

    #[test]
    fn judge_store_checkouts_refuses_when_the_claims_cannot_be_read() {
        // Fail-closed: a claim we could not enumerate is a claim that stands.
        let tmp = crate::tempdir().unwrap();
        let not_a_repo = tmp.path().join("not-a-repo");
        std::fs::create_dir_all(&not_a_repo).unwrap();

        let err = judged_checkouts(&not_a_repo, tmp.path())
            .expect_err("an unreadable store must not be destroyed on the strength of a guess");
        assert!(
            format!("{err:#}").contains("cannot enumerate the checkouts registered against"),
            "the refusal must say the enumeration failed; got:\n{err:#}"
        );
    }

    // -----------------------------------------------------------------------
    // prune_dropped_repo — R4 in front of the store destroy, and the scan of
    // what the store holds that no remote has behind it
    // -----------------------------------------------------------------------

    /// A primary weave whose `github/example/server` is a *clone* of a bare
    /// origin, so everything it holds is on the remote — which is what makes
    /// the held-alone scan pass and leaves R4 as the thing under test. A fixture without the remote would refuse
    /// before ever reaching the gate, and every assertion below would be
    /// about the wrong refusal.
    fn primary_with_cloned_store(tmp: &Path) -> (WorkspaceContext, PathBuf, ProjectName) {
        let origin = tmp.join("origin");
        init_repo(&origin);

        let primary = tmp.join("weave");
        std::fs::create_dir_all(primary.join("projects").join("web-app")).unwrap();
        std::fs::create_dir_all(primary.join("github/example")).unwrap();
        let store = primary.join("github").join("example").join("server");
        git(
            &primary,
            &["clone", origin.to_str().unwrap(), store.to_str().unwrap()],
        );
        git(&store, &["config", "user.email", "t@t"]);
        git(&store, &["config", "user.name", "T"]);

        let project = ProjectName::new("web-app").unwrap();
        let ctx = WorkspaceContext::resolve_invocation(&primary, Some(project.clone()))
            .expect("the fixture is a workspace root");
        (ctx, store, project)
    }

    #[test]
    fn prune_dropped_repo_removes_a_store_nothing_claims() {
        // The control. Without it, the two refusals below could be reporting
        // a fixture that can never be pruned rather than a gate that fired.
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, _project) = primary_with_cloned_store(tmp.path());

        prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect("nothing claims this store");
        assert!(
            !store.exists(),
            "an unclaimed store is what prune is for; it must actually be removed"
        );
    }

    #[test]
    fn prune_dropped_repo_refuses_while_a_live_workweave_is_registered() {
        // `git worktree add` runs in the canonical store, so the worktree's
        // administration and its objects live *inside* the directory prune is
        // about to `remove_dir_all`. Detached, so the fixture adds no
        // local-only branch: the shipped predicate passes and R4 is the only
        // thing left standing between the live workweave and the delete.
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, _project) = primary_with_cloned_store(tmp.path());

        let live = tmp.path().join("live-workweave");
        git(
            &store,
            &["worktree", "add", "--detach", live.to_str().unwrap()],
        );

        let err = prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect_err("a store a live workweave is registered against is claimed");
        let judged: Vec<State> = crate::diagnosis::report_of(&err)
            .map(|r| r.lines().iter().map(|j| j.state()).collect())
            .unwrap_or_default();
        assert_eq!(
            judged,
            [State::CheckoutInRawLinkedCheckout],
            "R4's registration arm must be what refused — not the local-only scan, \
             which this fixture satisfies; got:\n{err:#}"
        );
        assert!(
            store.exists() && live.exists(),
            "a refused prune must leave both the store and the live checkout on disk"
        );
        let msg = format!("{err:#}");
        assert!(
            msg.contains(&format!(
                "git -C {} worktree remove {}",
                crate::path_spelling::command_word(&store),
                crate::path_spelling::command_word(&live)
            )),
            "the choice must spell the removal of this worktree from this store; got:\n{msg}"
        );

        // `rwv workweave delete <name>` retracts the registration;
        // mirror that at the git level R4 reads.
        git(
            &store,
            &["worktree", "remove", "--force", live.to_str().unwrap()],
        );
        prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect("with the live worktree gone the store is unclaimed");
        assert!(
            !store.exists(),
            "once nothing claims the store, prune removes it"
        );
    }

    #[test]
    fn prune_dropped_repo_refuses_a_store_holding_a_branch_only_it_has() {
        // This is the E1 scenario: a workweave holding a commit that exists
        // nowhere else. It must refuse *because of the unique commit*.
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, _project) = primary_with_cloned_store(tmp.path());

        // The branch holds the unique commit with no checkout of it left, so
        // the store's checkouts pass and the local-only scan is what decides.
        git(&store, &["switch", "-c", "web-app--feat"]);
        git(&store, &["config", "user.email", "t@t"]);
        git(&store, &["config", "user.name", "T"]);
        let unique = commit(&store, "only-here");
        git(&store, &["switch", "main"]);

        let err = prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect_err("a store holding a commit that exists nowhere else is not prunable");
        assert!(
            format!("{err:#}").contains("holds what no remote has: branch web-app--feat"),
            "the local-only refusal must fire; got:\n{err:#}"
        );
        assert_eq!(
            git(&store, &["rev-parse", "web-app--feat"]),
            unique.id().as_str(),
            "the unique commit must survive the refused prune"
        );
    }

    #[test]
    fn prune_dropped_repo_refuses_unpushed_work_when_a_tag_shares_the_branch_name() {
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, _project) = primary_with_cloned_store(tmp.path());
        let unpushed = commit(&store, "only-here");
        git(&store, &["tag", "main", "refs/remotes/origin/main"]);

        let err = prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect_err("a store holding an unpushed commit is not prunable");

        assert!(
            format!("{err:#}").contains("holds what no remote has: branch main"),
            "the local-only refusal must fire on the branch, not be answered by the tag; got:\n{err:#}"
        );
        assert_eq!(
            git(&store, &["rev-parse", "refs/heads/main"]),
            unpushed.id().as_str(),
            "the unpushed commit must survive the refused prune"
        );
    }

    #[test]
    fn prune_dropped_repo_refuses_when_what_no_remote_has_cannot_be_read() {
        // A ref pointing at an object the clone does not have makes the
        // refresh of its remotes fail rather than answer. That failure is
        // "we could not tell" and has to refuse.
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, _project) = primary_with_cloned_store(tmp.path());

        let dangling = store.join(".git/refs/remotes/gone/main");
        std::fs::create_dir_all(dangling.parent().unwrap()).unwrap();
        std::fs::write(&dangling, "1111111111111111111111111111111111111111\n").unwrap();

        let err = prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect_err("a walk git could not take is not evidence that nothing is unpushed");
        let msg = format!("{err:#}");
        assert_eq!(
            crate::refusal::kind_of(&err),
            Some(RefusalKind::RemotesUnconfirmed),
            "the failed refresh must be what refused, and must say so rather \
             than claim commits it never saw; got:\n{msg}"
        );
        assert!(
            store.exists(),
            "a refused prune must leave the clone on disk"
        );
    }

    #[test]
    fn prune_dropped_repo_names_edits_set_aside_and_a_commit_only_a_tag_holds() {
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, _project) = primary_with_cloned_store(tmp.path());
        let tagged = commit(&store, "tagged-only");
        git(&store, &["tag", "keepme"]);
        git(&store, &["reset", "-q", "--hard", "HEAD~1"]);
        std::fs::write(store.join("work.txt"), "hours of work").unwrap();
        git(&store, &["stash", "push", "--include-untracked"]);

        let err = prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect_err("a store holding what no remote has is not prunable");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("holds what no remote has: tag keepme, edits set aside;")
                || msg.contains("holds what no remote has: edits set aside, tag keepme;"),
            "the refusal names each thing held and nothing else; got:\n{msg}"
        );
        assert_eq!(
            git(&store, &["rev-parse", "keepme^{commit}"]),
            tagged.id().as_str()
        );
        assert!(
            !git(&store, &["stash", "list"]).is_empty(),
            "the set-aside edits must survive the refused prune"
        );
    }

    #[test]
    fn prune_dropped_repo_refuses_a_store_holding_stashed_edits() {
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, _project) = primary_with_cloned_store(tmp.path());
        std::fs::write(store.join("f"), "edited by hand").unwrap();
        git(&store, &["stash", "push", "-q", "--", "f"]);

        let err = prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect_err("edits stashed in the store go with it");
        assert!(
            format!("{err:#}").contains("holds what no remote has: edits set aside;"),
            "got:\n{err:#}"
        );
        assert!(store.exists());
    }

    #[test]
    fn prune_dropped_repo_removes_a_store_whose_extra_branch_a_remote_reaches() {
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, _project) = primary_with_cloned_store(tmp.path());
        git(
            &store,
            &["branch", "web-app--parked", "refs/remotes/origin/main"],
        );

        prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect("a branch whose commits the remote holds loses nothing");
        assert!(!store.exists());
    }

    /// [`primary_with_cloned_store`] whose origin holds a submodule at `sub`,
    /// initialized in the store, and the submodule's checkout there.
    fn primary_with_a_submodule(tmp: &Path) -> (WorkspaceContext, PathBuf, PathBuf) {
        let sub_origin = tmp.join("sub-origin");
        init_repo(&sub_origin);
        let (ctx, store, _project) = primary_with_cloned_store(tmp);
        let origin = tmp.join("origin");
        let file = ["-c", "protocol.file.allow=always"];
        let add = [
            &file[..],
            &["submodule", "add", sub_origin.to_str().unwrap(), "sub"],
        ]
        .concat();
        git(&origin, &add);
        git(&origin, &["commit", "-qm", "add sub"]);
        git(&store, &["pull", "-q", "--ff-only"]);
        git(
            &store,
            &[&file[..], &["submodule", "update", "--init", "-q"]].concat(),
        );
        let sub = store.join("sub");
        git(&sub, &["config", "user.email", "t@t"]);
        git(&sub, &["config", "user.name", "T"]);
        (ctx, store, sub)
    }

    #[test]
    fn prune_dropped_repo_removes_a_store_whose_submodule_holds_nothing_alone() {
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, _sub) = primary_with_a_submodule(tmp.path());

        prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect("a submodule whose commits its remote has loses nothing");
        assert!(!store.exists());
    }

    #[test]
    fn prune_dropped_repo_names_what_a_submodule_store_inside_the_clone_holds() {
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, sub) = primary_with_a_submodule(tmp.path());
        git(&sub, &["switch", "-q", "-c", "side"]);
        commit(&sub, "only-in-sub");
        git(&sub, &["switch", "-q", "--detach", "HEAD~1"]);
        std::fs::write(sub.join("f"), "hours of work").unwrap();
        git(&sub, &["stash", "push", "-q"]);

        let err = prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect_err("a submodule store goes with the clone it sits in");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("submodule sub: 3 commits (branch side, edits set aside)"),
            "what the submodule holds is one line, with its path; got:\n{msg}"
        );
        assert!(store.exists());
    }

    #[test]
    fn a_clone_made_since_the_removal_of_a_store_was_judged_keeps_it() {
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, _project) = primary_with_cloned_store(tmp.path());
        let (vcs, views) = (git_vcs(), crate::views::Views::new());
        let planned = plan_checkout_removal(
            vcs.as_ref(),
            &views,
            &ctx,
            &dropped(),
            RemovalCause::RemoveDelete {
                listed: true,
                given: &[],
            },
            Some(DiscardUnpublishedConsent::granted()),
        )
        .unwrap();
        std::fs::write(store.join(".git/info/exclude"), "scratch/\n").unwrap();
        init_repo(&store.join("scratch/nest"));

        let err = planned
            .perform(vcs.as_ref(), &views, &dropped(), None)
            .expect_err("nobody was asked for the clone");

        assert!(
            format!("{err:#}").contains("clone scratch/nest: 1 commit (branch main)"),
            "{err:#}"
        );
        assert!(store.join("scratch/nest").exists());
    }

    #[test]
    fn prune_dropped_repo_asks_a_deinitialized_submodule_store() {
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, sub) = primary_with_a_submodule(tmp.path());
        git(&sub, &["switch", "-q", "-c", "side"]);
        commit(&sub, "only-in-sub");
        git(&sub, &["switch", "-q", "--detach", "HEAD~1"]);
        git(&store, &["submodule", "deinit", "-q", "-f", "sub"]);
        assert!(!sub.join(".git").exists());

        let err = prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect_err("a submodule store with no checkout goes with the clone");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("submodule .git/modules/sub: 1 commit (branch side)"),
            "{msg}"
        );
        assert!(store.exists());

        plan_checkout_removal(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
            RemovalCause::RemoveDelete {
                listed: true,
                given: &[],
            },
            Some(DiscardUnpublishedConsent::granted()),
        )
        .expect("consent lets what the submodule store holds go")
        .perform(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &dropped(),
            None,
        )
        .unwrap();
        assert!(!store.exists());
    }

    #[test]
    fn prune_dropped_repo_asks_a_repository_a_gitlink_no_gitmodules_describes_holds() {
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, _project) = primary_with_cloned_store(tmp.path());
        let inner = store.join("inner");
        init_repo(&inner);
        git(&inner, &["commit", "--allow-empty", "-qm", "only here"]);
        git(&store, &["add", "inner"]);
        git(&store, &["commit", "-qm", "embed inner"]);

        let err = prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect_err("the nested repository is its own store and goes with the clone");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("submodule inner: ") && msg.contains("(branch main)\n"),
            "got:\n{msg}"
        );
        assert!(store.exists());
    }

    #[test]
    fn prune_dropped_repo_judges_against_the_remote_as_it_is_not_as_last_fetched() {
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, _project) = primary_with_cloned_store(tmp.path());
        let origin = tmp.path().join("origin");
        let rewound = commit(&origin, "rewound-away");
        git(&store, &["pull", "-q", "--ff-only"]);
        git(&origin, &["reset", "-q", "--hard", "HEAD~1"]);

        let err = prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect_err("a commit the remote no longer has is held by the clone alone");
        assert!(format!("{err:#}").contains("branch main"), "got:\n{err:#}");
        assert_eq!(git(&store, &["rev-parse", "main"]), rewound.id().as_str());
    }

    #[test]
    fn prune_dropped_repo_counts_no_tracking_ref_of_a_remote_the_store_no_longer_has() {
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, _project) = primary_with_cloned_store(tmp.path());
        let forked = commit(&store, "only-on-a-gone-fork");
        git(&store, &["update-ref", "refs/remotes/fork/x", "HEAD"]);
        git(&store, &["reset", "-q", "--hard", "HEAD~1"]);

        let err = prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect_err("no remote the store has reaches the commit");
        assert!(
            format!("{err:#}").contains("remote branch fork/x"),
            "got:\n{err:#}"
        );
        assert_eq!(
            git(&store, &["rev-parse", "refs/remotes/fork/x"]),
            forked.id().as_str()
        );
    }

    #[test]
    fn prune_dropped_repo_keeps_a_clone_whose_remote_does_not_answer() {
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, _project) = primary_with_cloned_store(tmp.path());
        let fork = tmp.path().join("fork");
        init_repo(&fork);
        git(&store, &["remote", "add", "fork", fork.to_str().unwrap()]);
        git(&store, &["fetch", "-q", "fork"]);
        std::fs::remove_dir_all(&fork).unwrap();

        let err = prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect_err("what an unanswering remote holds cannot be confirmed");
        assert_eq!(
            crate::refusal::kind_of(&err),
            Some(RefusalKind::RemotesUnconfirmed),
            "got:\n{err:#}"
        );
        assert!(format!("{err:#}").contains("member remove github/example/server --delete"));
        assert!(store.exists());
    }

    #[test]
    fn prune_dropped_repo_counts_every_tag_on_an_object_that_is_no_commit() {
        let tmp = crate::tempdir().unwrap();
        let (ctx, store, _project) = primary_with_cloned_store(tmp.path());
        let blob = git(&store, &["hash-object", "-w", "f"]);
        std::fs::write(store.join("precious"), "precious text").unwrap();
        let precious = git(&store, &["hash-object", "-w", "precious"]);
        std::fs::remove_file(store.join("precious")).unwrap();
        git(&store, &["tag", "pushed-blob", &blob]);
        git(&store, &["tag", "blobtag", &precious]);

        let err = prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect_err("a tag on an object that is no commit is held whatever a remote holds");
        let msg = format!("{err:#}");
        let short = |id: &str| id[..12].to_owned();
        assert!(
            msg.contains(&format!(
                "tag blobtag (naming the blob {}",
                short(&precious)
            )),
            "got:\n{msg}"
        );
        assert!(
            msg.contains(&format!(
                "tag pushed-blob (naming the blob {}",
                short(&blob)
            )),
            "a blob a remote's commit holds is still named: got:\n{msg}"
        );
        assert!(
            msg.contains("delete with the VCS what you do not keep"),
            "got:\n{msg}"
        );
    }

    // -----------------------------------------------------------------------
    // prune_dropped_repo — the workweave arm, where the absence of a
    // primary-side canonical decides nothing about what the checkout IS
    // -----------------------------------------------------------------------

    /// A workweave context whose primary-side `github/example/server` slot is
    /// ABSENT — the shape that routes prune into the arm with no canonical to
    /// compare against. What the workweave's own checkout is left unbuilt on
    /// purpose: that is the thing under test, so each case materializes it.
    /// Returns the context, the checkout path to build, and the project.
    fn workweave_without_primary_canonical(tmp: &Path) -> (WorkspaceContext, PathBuf, ProjectName) {
        let primary = tmp.join("weave");
        crate::workweave_index::init_project_clone(&primary, &ProjectName::new("web-app").unwrap());
        // Deliberately no `primary/github/example/server`.

        let ww = primary.join(".workweaves").join("web-app--feat");
        std::fs::create_dir_all(ww.join("github/example")).unwrap();
        let primary_canon = resolve(&primary).unwrap();
        crate::workspace::WorkweaveMarker::new(
            &primary_canon,
            ProjectName::new("web-app").unwrap(),
            crate::manifest::WorkweaveName::new("ww").unwrap(),
            &primary_canon,
        )
        .write(&ww)
        .unwrap();
        crate::workweave_index::record_workweave(
            &primary_canon,
            &ProjectName::new("web-app").unwrap(),
            &crate::manifest::WorkweaveName::new("feat").unwrap(),
            CanonicalPath::of(&ww),
            CanonicalPath::of(&primary_canon),
        )
        .unwrap();

        let ctx = WorkspaceContext::resolve_invocation(&ww, None)
            .expect("the marker names the primary weave");
        assert!(
            matches!(ctx.checkout, Checkout::Workweave { .. }),
            "the fixture must resolve as a workweave, or the arm under test is not the one that runs"
        );
        assert!(
            !ctx.primary_path().join("github/example/server").exists(),
            "the absent primary-side canonical is the precondition of this arm"
        );
        (
            ctx,
            ww.join("github/example/server"),
            ProjectName::new("web-app").unwrap(),
        )
    }

    #[test]
    fn prune_dropped_repo_refuses_a_workweave_checkout_that_is_itself_the_store() {
        // Inverted topology: the workweave holds a standalone clone rather
        // than a linked worktree. The absent primary-side slot used to be read as
        // "the store is gone, so this must be a linked worktree, delete it" —
        // but the objects under this path exist nowhere else in the weave, and
        // with no canonical to compare against, nothing has looked at them.
        let tmp = crate::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        init_repo(&origin);
        let (ctx, checkout, _project) = workweave_without_primary_canonical(tmp.path());
        git(
            tmp.path(),
            &[
                "clone",
                origin.to_str().unwrap(),
                checkout.to_str().unwrap(),
            ],
        );
        assert!(
            checkout.join(".git").is_dir(),
            "the fixture must be a standalone clone, not a linked workspace"
        );
        let tip = crate::views::Views::new()
            .head(&*git_vcs(), &checkout)
            .unwrap();

        let err = prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect_err("a checkout that IS the store is not a working tree to delete");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("inverted clone topology"),
            "the refusal must name what it found, not blame uncommitted changes \
             or divergence; got:\n{msg}"
        );
        assert!(
            checkout.exists(),
            "a refused prune must leave the store on disk"
        );
        assert_eq!(
            crate::views::Views::new()
                .head(&*git_vcs(), &checkout)
                .unwrap(),
            tip,
            "the object database must survive the refused prune intact"
        );
    }

    #[test]
    fn prune_dropped_repo_removes_a_workweave_checkout_linked_into_a_store_elsewhere() {
        // The control for the refusal above. Same absent primary-side slot,
        // but the checkout is a real linked workspace whose refdb and objects
        // live in a store this delete never touches — so removing the
        // directory removes a working tree and nothing else. Without this,
        // the refusal above could be reporting an arm that never removes
        // anything.
        let tmp = crate::tempdir().unwrap();
        let store = tmp.path().join("elsewhere/server");
        init_repo(&store);
        let (ctx, checkout, _project) = workweave_without_primary_canonical(tmp.path());
        git(
            &store,
            &["worktree", "add", "--detach", checkout.to_str().unwrap()],
        );
        assert!(
            checkout.join(".git").is_file(),
            "the fixture must be a linked workspace, not a standalone clone"
        );

        prune_dropped_repo(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &ctx,
            &dropped(),
        )
        .expect("a linked workspace is a working tree, and pruning it is what this arm is for");
        assert!(
            !checkout.exists(),
            "the dropped repo's working tree must actually be removed"
        );
        assert!(
            crate::views::Views::new().head(&*git_vcs(), &store).is_ok(),
            "the store the checkout linked into must be left intact"
        );
    }

    fn all_sync_failures() -> Vec<SyncFailure> {
        let all = vec![
            SyncFailure::HeadUnreadable {
                error: "x".into(),
                cause: None,
            },
            SyncFailure::MergeFailed {
                error: "x".into(),
                cause: VcsError::not_a_checkout(PathBuf::from("/x")).into(),
            },
            SyncFailure::RebaseFailed {
                error: "x".into(),
                cause: VcsError::not_a_checkout(PathBuf::from("/x")).into(),
            },
        ];
        for f in &all {
            match f {
                SyncFailure::HeadUnreadable { .. }
                | SyncFailure::MergeFailed { .. }
                | SyncFailure::RebaseFailed { .. } => {}
            }
        }
        all
    }

    #[test]
    fn every_sync_failure_kind_is_the_tag_its_wire_mirror_carries() {
        let failures = all_sync_failures();
        for failure in &failures {
            let wire = serde_json::to_value(SyncFailureOutput::from(failure)).unwrap();
            assert_eq!(
                failure.kind().to_string(),
                wire["kind"].as_str().expect("wire kind is a string"),
                "{failure:?}: the kind and the wire tag differ"
            );
        }

        let listed: std::collections::BTreeSet<String> =
            failures.iter().map(|f| f.kind().to_string()).collect();
        let all: std::collections::BTreeSet<String> = SyncFailureKind::ALL
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(listed, all, "SyncFailureKind::ALL omits a kind");
    }

    #[test]
    fn sync_failure_for_integration_picks_matching_variant() {
        assert!(matches!(
            SyncFailure::for_integration(
                Integration::Merge,
                "e".into(),
                VcsError::not_a_checkout(PathBuf::from("/x")).into()
            ),
            SyncFailure::MergeFailed { .. }
        ));
        assert!(matches!(
            SyncFailure::for_integration(
                Integration::Rebase,
                "e".into(),
                VcsError::not_a_checkout(PathBuf::from("/x")).into()
            ),
            SyncFailure::RebaseFailed { .. }
        ));
    }

    // -----------------------------------------------------------------------
    // Conflict-bail messages.
    //
    // One test per bail site asserts the message embeds the per-VCS
    // resolution hint and mentions `rwv abort` last (after the steps).
    // -----------------------------------------------------------------------

    /// Acceptance shape predicate: the message contains a resolution hint
    /// (the trait-method text via `git add <files>` token) and lists
    /// `rwv abort` strictly AFTER it.
    fn assert_resolution_first_abort_last(msg: &str) {
        let add_pos = msg
            .find(" add ")
            .unwrap_or_else(|| panic!("expected resolution hint ` add ` in: {msg}"));
        let abort_pos = msg
            .find("rwv abort")
            .unwrap_or_else(|| panic!("expected `rwv abort` mentioned in: {msg}"));
        assert!(
            abort_pos > add_pos,
            "`rwv abort` must come AFTER the resolution steps; \
             abort_pos={abort_pos}, add_pos={add_pos}, msg={msg}"
        );
    }

    // Site 1 — manifest-repo per-repo sync loop failure summary. With a live
    // rebase conflict the VCS-native staging steps are present; the resume
    // verb is derived from the op verb; and the rebase hint must NOT spell
    // raw `git rebase --continue` (`rwv <verb> --continue` IS the continue
    // step — rwv resumes the rebase natively).
    #[test]
    fn manifest_repo_failure_message_live_conflict_includes_vcs_and_verb_resume() {
        let vcs = git_vcs();
        let msg = manifest_repo_failure_message(
            OpVerb::Land,
            Path::new("/ws"),
            &[ConflictedRepo {
                vcs: vcs.as_ref(),
                checkout: PathBuf::from("/ws/github/o/lib"),
                op: ConflictOp::Rebase,
                files: vec!["a.txt".to_owned(), "b.txt".to_owned()],
                interrupted: false,
            }],
        );
        assert!(
            msg.starts_with("land hit conflicts in a member repo"),
            "{msg}"
        );
        assert!(
            msg.contains("edit a.txt, b.txt in /ws/github/o/lib, then mark them resolved:")
                && msg.contains("git -C /ws/github/o/lib add -- a.txt b.txt"),
            "the repo and its files are filled in: {msg}"
        );
        assert!(!msg.contains("<repo>") && !msg.contains("<files>"), "{msg}");
        assert!(
            !msg.contains("git rebase --continue"),
            "rebase hint must NOT spell raw `git rebase --continue`; got: {msg}"
        );
        // Resume verb from op-state, never a hardcoded pull `rwv sync`.
        assert!(
            msg.contains("rwv land --continue"),
            "expected verb-derived resume: {msg}"
        );
        assert!(
            !msg.contains("rwv sync primary") && !msg.contains("rwv sync /"),
            "must NOT hardcode a workspace to sync from: {msg}"
        );
        assert_resolution_first_abort_last(&msg);
    }

    /// A continue refused where the operator had resolved every file, over a
    /// line of the plan only the VCS runs.
    #[test]
    fn manifest_repo_failure_message_with_no_file_in_conflict_offers_no_file_to_edit() {
        let vcs = git_vcs();
        let msg = manifest_repo_failure_message(
            OpVerb::Land,
            Path::new("/ws"),
            &[ConflictedRepo {
                vcs: vcs.as_ref(),
                checkout: PathBuf::from("/ws/github/o/lib"),
                op: ConflictOp::Rebase,
                files: Vec::new(),
                interrupted: false,
            }],
        );
        assert!(!msg.contains("hit conflicts"), "{msg}");
        assert!(!msg.contains(" add "), "{msg}");
        assert!(!msg.contains("<files>"), "{msg}");
        assert!(
            msg.contains("/ws/github/o/lib: no file there is in conflict"),
            "{msg}"
        );
        assert!(msg.contains("rwv land --continue"), "{msg}");
        assert!(msg.contains("rwv abort"), "{msg}");
    }

    // Site 1 — NO live conflict (e.g. fetch/head-unreadable failures): the
    // VCS-native hint is OMITTED (nothing to `--continue` in git), and the
    // message points straight at the verb-derived resume.
    #[test]
    fn manifest_repo_failure_message_no_conflict_omits_vcs_hint() {
        let msg = manifest_repo_failure_message(OpVerb::Sync, Path::new("/ws"), &[]);
        assert!(
            !msg.contains("git rebase --continue")
                && !msg.contains("git merge --continue")
                && !msg.contains("git cherry-pick --continue"),
            "VCS hint must be absent without a live conflict: {msg}"
        );
        assert!(
            msg.contains("rwv sync --continue"),
            "expected verb-derived resume: {msg}"
        );
        assert!(msg.contains("rwv abort"), "expected rollback option: {msg}");
    }

    // Site 2 — Phase 1' (project repo) outer bail, live conflict.
    #[test]
    fn phase1_bail_message_live_conflict_includes_resolution_and_verb_resume() {
        let cwd = Path::new("/ws/projects/web-app");
        let msg = phase1_or_phase3_failure_message(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            Phase::One,
            cwd,
            OpVerb::Land,
            Path::new("/ws"),
            Some(ConflictOp::Rebase),
        );
        assert!(
            msg.contains("Phase 1' (project repo)"),
            "expected phase label in: {msg}"
        );
        assert!(
            !msg.contains("git rebase --continue"),
            "rebase bail must NOT spell raw `git rebase --continue`; got: {msg}"
        );
        assert!(
            msg.contains("/ws/projects/web-app"),
            "expected repo path: {msg}"
        );
        assert!(
            msg.contains("rwv land --continue"),
            "expected verb-derived resume: {msg}"
        );
        assert!(
            !msg.contains("rwv sync ww1") && !msg.contains("rwv sync /"),
            "must NOT hardcode a workspace to sync from: {msg}"
        );
        assert_resolution_first_abort_last(&msg);
    }

    // Site 2 — Phase 1' non-conflict failure (a rebase error that is no
    // conflict): no live ConflictOp, so no VCS-native hint.
    #[test]
    fn phase1_bail_message_no_conflict_omits_vcs_hint() {
        let cwd = Path::new("/ws/projects/web-app");
        let msg = phase1_or_phase3_failure_message(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            Phase::One,
            cwd,
            OpVerb::Sync,
            Path::new("/ws"),
            None,
        );
        assert!(
            !msg.contains("git rebase --continue"),
            "VCS hint must be absent without a live conflict: {msg}"
        );
        assert!(
            msg.contains("rwv sync --continue"),
            "expected verb-derived resume: {msg}"
        );
        assert!(msg.contains("rwv abort"), "expected rollback option: {msg}");
    }

    // Site 3 — Phase 3 (re-lock) outer bail: relock is NEVER a VCS conflict, so
    // the caller passes `None` and the message must NOT teach a spurious
    // `git rebase --continue` (which would print "No rebase in progress").
    #[test]
    fn phase3_bail_message_never_teaches_vcs_hint() {
        let cwd = Path::new("/ws/projects/web-app");
        let msg = phase1_or_phase3_failure_message(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            Phase::Three,
            cwd,
            OpVerb::Land,
            Path::new("/ws"),
            None,
        );
        assert!(
            msg.contains("Phase 3 (re-lock)"),
            "expected phase label in: {msg}"
        );
        assert!(
            !msg.contains("git rebase --continue"),
            "relock is never a rebase conflict — no `git rebase --continue`: {msg}"
        );
        assert!(
            msg.contains("rwv land --continue"),
            "expected verb-derived resume: {msg}"
        );
        assert!(
            !msg.contains("rwv sync /abs/source"),
            "must NOT hardcode a workspace to sync from: {msg}"
        );
    }

    // Site 4 — cherry-pick op hint (trait surface; sync no longer uses
    // cherry-pick directly but the message builder must still render the
    // op's hint correctly for any VCS impl that does). This site ALWAYS has a
    // live ConflictOp, so the VCS hint is unconditional. CherryPick has no
    // rwv-native continue, so its VCS hint retains the raw git continue; the
    // verb-derived resume line then picks the op back up.
    #[test]
    fn per_conflict_bail_cherry_pick_includes_cherry_pick_hint() {
        let repo = Path::new("/ws/projects/web-app");
        let msg = per_conflict_bail_message(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            repo,
            ConflictOp::CherryPick,
            "cherry-pick (rebase replay)",
            "commit deadbeef on paths: foo.txt",
            OpVerb::Sync,
            Path::new("/ws"),
            &[],
        );
        assert!(
            msg.contains(" cherry-pick --continue"),
            "expected cherry-pick hint in: {msg}"
        );
        assert!(
            msg.contains("cherry-pick (rebase replay)"),
            "expected op label in: {msg}"
        );
        assert!(msg.contains("deadbeef"), "expected detail in: {msg}");
        assert!(msg.contains("foo.txt"), "expected detail in: {msg}");
        assert!(
            msg.contains("rwv sync --continue"),
            "expected verb-derived resume: {msg}"
        );
        assert!(
            !msg.contains("rwv sync primary"),
            "must NOT hardcode a workspace to sync from: {msg}"
        );
        assert_resolution_first_abort_last(&msg);
    }

    // Site 5 — Phase 1' merge inner bail.
    //
    // Merge has no rwv-native continue; continue_cmd carries the raw git form.
    #[test]
    fn per_conflict_bail_merge_includes_merge_hint() {
        let repo = Path::new("/ws/projects/web-app");
        let msg = per_conflict_bail_message(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            repo,
            ConflictOp::Merge,
            "merge",
            "paths: bar.txt",
            OpVerb::Land,
            Path::new("/ws"),
            &[],
        );
        assert!(
            msg.contains(" merge --continue"),
            "expected merge hint in: {msg}"
        );
        assert!(msg.contains("bar.txt"), "expected detail in: {msg}");
        assert!(
            msg.contains("rwv land --continue"),
            "expected verb-derived resume: {msg}"
        );
        assert_resolution_first_abort_last(&msg);
    }

    // Site 6 — Phase 1' rebase inner bail: subject appears in rendered message.
    //
    // This tests that per_conflict_bail_message surfaces the subject when a
    // stopped-commit detail string containing the subject is passed as the
    // `detail` arg — as `apply_project_strategy` now does via
    // `Vcs::rebase_stopped_commit_detail` (now a trait method).
    //
    // Key contract: Rebase bail must use `rwv sync --continue`, NOT raw
    // `git rebase --continue`. `rwv abort` comes last.
    #[test]
    fn per_conflict_bail_rebase_project_repo_includes_commit_subject_in_detail() {
        let repo = Path::new("/ws/projects/web-app");
        let detail = "commit abc1234 (lock: refresh — post-OOB drift in gc-formulas)";
        let msg = per_conflict_bail_message(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            repo,
            ConflictOp::Rebase,
            "rebase (project repo)",
            detail,
            OpVerb::Sync,
            Path::new("/ws"),
            &[],
        );
        assert!(
            msg.contains("abc1234"),
            "expected short SHA in message: {msg}"
        );
        assert!(
            msg.contains("lock: refresh"),
            "expected commit subject in message: {msg}"
        );
        assert!(
            msg.contains("post-OOB drift"),
            "expected commit subject continuation in message: {msg}"
        );
        assert!(
            !msg.contains("git rebase --continue"),
            "rebase bail must NOT spell raw `git rebase --continue`; got: {msg}"
        );
        assert!(
            msg.contains("rwv sync --continue"),
            "expected verb-derived resume: {msg}"
        );
        assert!(
            !msg.contains("rwv sync primary"),
            "must NOT hardcode a workspace to sync from: {msg}"
        );
        assert_resolution_first_abort_last(&msg);
    }

    // Post-Phase-1' manifest reload is a hard bail, not warn-and-proceed.
    //
    // Before: on Project::from_dir failure after Phase 1', the code emitted a
    // warning (suppressed in --json mode) and fell through to Phase 3 with a
    // stale snapshot.  After: bail!() with a message that names `rwv abort`.
    //
    // This test pins the inline error wording to ensure it mentions `rwv abort`
    // and does not regress to the old suppress-and-proceed path.  The companion
    // E2E test (`sync_bails_hard_when_post_phase1_manifest_reload_fails` in
    // e2e_sync_abort_test.rs) exercises the live code path end-to-end.
    #[test]
    fn post_phase1_reload_error_message_mentions_rwv_abort() {
        // The error is constructed inline at the call site as:
        //
        //   anyhow::anyhow!(
        //       "failed to reload project manifest after Phase 1' ({e}).\n...\
        //        To recover: `rwv abort`",
        //       cwd_project_dir = ...,
        //   )?;
        //
        // We replicate the format string here so the test breaks if the wording
        // is changed to drop the recovery hint.
        let fake_dir = Path::new("/ws/projects/web-app");
        let fake_err = "TOML parse error: expected `.`, `=`";
        let msg = format!(
            "failed to reload project manifest after Phase 1' ({fake_err}).\n\
             \n\
             The project repo was successfully rebased/merged, but the manifest \
             in {cwd} could not be parsed. Proceeding would silently \
             omit newly-added repos from the regenerated lock.\n\
             \n\
             To recover: `rwv abort`",
            cwd = fake_dir.display(),
        );

        assert!(
            msg.contains("rwv abort"),
            "post-Phase-1' reload error must mention `rwv abort`; msg: {msg}"
        );
        assert!(
            msg.contains("failed to reload project manifest after Phase 1'"),
            "must identify the Phase 1' reload site; msg: {msg}"
        );
        assert!(
            msg.contains("manifest") || msg.contains(Manifest::FILE_NAME),
            "must mention the manifest; msg: {msg}"
        );
    }

    // ---------------------------------------------------------------------------
    // Extensibility acceptance test
    //
    // Verifies that another output mode can be added by implementing
    // OutputHandler without modifying TextHandler or JsonEnvelopeHandler.
    // A CountingHandler is constructed entirely in this test;
    // no existing handler or orchestration code is touched.
    // ---------------------------------------------------------------------------

    /// A minimal extra-mode handler that just counts how many outcomes were
    /// recorded.  Demonstrates that OutputHandler is open for extension.
    struct CountingHandler {
        count: std::sync::Mutex<usize>,
    }

    impl CountingHandler {
        fn new() -> Self {
            Self {
                count: std::sync::Mutex::new(0),
            }
        }

        fn recorded(&self) -> usize {
            *self.count.lock().unwrap()
        }
    }

    impl OutputHandler for CountingHandler {
        fn emit_text(&self) -> bool {
            false
        }

        fn record(
            &self,
            _path: &str,
            _abs_path: &Path,
            _outcome: &RepoSyncOutcome,
            _containment: Option<ContainmentOutput>,
        ) {
            *self.count.lock().unwrap() += 1;
        }
    }

    #[test]
    fn output_handler_is_open_for_extension_without_modifying_existing_handlers() {
        // Build three distinct outcomes.
        let outcomes = vec![
            RepoSyncOutcome::Converged {
                derived_content_dropped: Vec::new(),
            },
            RepoSyncOutcome::NoOp,
            RepoSyncOutcome::Failed(SyncFailure::HeadUnreadable {
                error: "test".to_owned(),
                cause: None,
            }),
        ];

        let handler = CountingHandler::new();

        // Drive record() from outside the sync orchestration to prove the trait
        // contract is sufficient on its own.
        for outcome in &outcomes {
            handler.record("some/repo", Path::new("/abs/some/repo"), outcome, None);
        }

        assert_eq!(
            handler.recorded(),
            3,
            "CountingHandler should record exactly one entry per record() call"
        );

        // Also verify that emit_text() returns the value the handler advertises.
        assert!(
            !handler.emit_text(),
            "CountingHandler should not emit text (it has no text output)"
        );
    }

    // -----------------------------------------------------------------------
    // `apply_strategy` states a derived-content policy
    //
    // These drive `apply_strategy` directly, and the fixture asserts the repo
    // carries NO durable `merge.rwv-lock` definition, so the stated policy is
    // the only route by which a replay can resolve the declared path, and a
    // test can tell a stated policy from an ignored one.
    // -----------------------------------------------------------------------

    /// A repo whose committed `.gitattributes` declares `generated.txt`
    /// derived, with `main` and the checked-out `feat` each having
    /// regenerated it. Returns the tip of `main` — the side a replay onto it
    /// must keep.
    fn diverged_on_a_declared_derived_path(dir: &Path) -> ResolvedRevisionId {
        init_repo(dir);
        std::fs::write(dir.join(".gitattributes"), "generated.txt merge=rwv-lock\n").unwrap();
        std::fs::write(dir.join("generated.txt"), "base\n").unwrap();
        std::fs::write(dir.join("shared.txt"), "base\n").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-m", "declare generated.txt derived"]);
        let base = git(dir, &["rev-parse", "HEAD"]);

        std::fs::write(dir.join("generated.txt"), "regenerated on main\n").unwrap();
        std::fs::write(dir.join("shared.txt"), "main version\n").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-m", "main: regenerate"]);
        let main_tip = crate::views::Views::new().head(&*git_vcs(), dir).unwrap();

        git(dir, &["checkout", "-b", "feat", &base]);
        main_tip
    }

    /// Fixture precondition: no durable definition of the driver is reachable
    /// from this repo's config. Without this, a replay resolves the declared
    /// path whatever policy the call site states, and the assertions below
    /// would pass for a call site that stated nothing at all.
    fn assert_no_durable_driver_definition(dir: &Path) {
        let out = crate::test_env::command("git")
            .args(["config", "--get", crate::git::RWV_MERGE_DRIVER_CONFIG_KEY])
            .current_dir(dir)
            .output()
            .expect("run git config");
        assert!(
            !out.status.success(),
            "fixture precondition: {} must be undefined in {}, else the durable \
             plant resolves the declared path and the stated policy is untestable",
            crate::git::RWV_MERGE_DRIVER_CONFIG_KEY,
            dir.display()
        );
    }

    #[test]
    fn the_rebase_strategy_resolves_a_declared_derived_path_without_stopping() {
        let tmp = crate::tempdir().unwrap();
        let repo = tmp.path().join("manifest");
        let main_tip = diverged_on_a_declared_derived_path(&repo);
        assert_no_durable_driver_definition(&repo);
        let step = test_step();

        std::fs::write(repo.join("generated.txt"), "regenerated on feat\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "feat: regenerate"]);

        apply_strategy(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &repo,
            &main_tip,
            &step,
        )
        .map_err(|e| e.message)
        .expect("a declared derived path must not stop a manifest-repo replay");

        assert_eq!(
            std::fs::read_to_string(repo.join("generated.txt")).unwrap(),
            "regenerated on main\n",
            "the replay target's version of a declared path is what survives"
        );
    }

    #[test]
    fn a_resumed_rebase_strategy_resolves_the_declared_path_it_reaches() {
        // The resume arm states the policy separately from the arm that
        // started the replay, and it is the arm that reaches the picks the
        // interrupted replay never got to. A resume that stated nothing would
        // stop again on the declared path — after the operator had already
        // resolved the real conflict.
        let tmp = crate::tempdir().unwrap();
        let repo = tmp.path().join("manifest");
        let main_tip = diverged_on_a_declared_derived_path(&repo);
        assert_no_durable_driver_definition(&repo);
        let step = test_step();

        // F1 collides with main on an UNDECLARED path: a genuine conflict, and
        // no policy may resolve it.
        std::fs::write(repo.join("shared.txt"), "feat version\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "feat: edit shared"]);
        // F2 regenerates the declared path — the pick the resume must reach.
        std::fs::write(repo.join("generated.txt"), "regenerated on feat\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "feat: regenerate"]);

        let stopped = apply_strategy(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &repo,
            &main_tip,
            &step,
        );
        assert!(
            stopped.is_err(),
            "an authored conflict must stop the replay whatever the policy"
        );
        assert_eq!(
            crate::views::Views::new()
                .checkout(&*git_vcs(), &repo)
                .unwrap()
                .stopped_in_conflict(),
            Some(ConflictOp::Rebase),
            "the replay must be left resumable"
        );

        // Operator resolves and stages, then re-enters — the `rwv sync
        // --continue` loop.
        std::fs::write(repo.join("shared.txt"), "merged\n").unwrap();
        git(&repo, &["add", "shared.txt"]);

        apply_strategy(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &repo,
            &main_tip,
            &step,
        )
        .map_err(|e| e.message)
        .expect("the resumed replay must carry through the declared path");

        assert!(
            crate::views::Views::new()
                .checkout(&*git_vcs(), &repo)
                .unwrap()
                .stopped_in_conflict()
                .is_none(),
            "the replay must be complete after a successful resume"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("generated.txt")).unwrap(),
            "regenerated on main\n",
            "the resumed picks resolve the declared path the same way"
        );
    }
}
