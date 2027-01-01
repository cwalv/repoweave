//! One sample of every finding `rwv doctor` can report, and the token that
//! names it, over both channels: `CheckViolation` for rwv's own scans and
//! `Issue` for what an integration raised.
//!
//! Shared because more than one instrument needs to walk the whole finding
//! space, and a second copy of the walk is a second thing to keep complete.
//! [`case_token`] and [`issue_kind_token`] match exhaustively, so a new
//! variant, sub-kind or issue kind stops every dependent test compiling until
//! a sample is added here.
//!
//! Held constant across every [`Issue`] sample: `severity` is always
//! `Warning`, `safe_to_fix` is always `true`, `integration` is always
//! `"go-work"`. The one [`CheckViolation::OpStopped`] sample carries
//! `OpVerb::Land` — no other verb is sampled here.
//! `tests/docs/schema_conformance_test.rs`'s `doctor_corpus_supplement` produces
//! the values this corpus never does — `Severity::Error`, `safe_to_fix:
//! false`, `OpVerb::Sync` — for that file's schema conformance only; nothing
//! here inherits them.
//!
//! [`case_token`] is verb-free, so a second `OpStopped` sample would
//! silently overwrite the first wherever a consumer keys on it —
//! `tests/doctor/doctor_fix_authority_test.rs`'s `register()` collects samples into
//! a `BTreeMap<String, _>`.

use repoweave::check::{
    AlignmentKind, CheckViolation, CheckoutBusyKind, CheckoutInterruptedKind, CloneTopologyKind,
    DeadOpLeaseKind, DriftKind, InterruptedCheckoutWriteKind, MissingLockMergeDriverKind,
    NextChoice, OpOfWrite, OrphanedStartingStateKind, PermissionsKind, PinKind,
    PlacementConvergence, ProvenanceKind, RecordDriftKind, RegistrationDirectoryKind,
    SubmoduleCommitKind, UnparseableProjectKind, UnreadableIndexKind,
    WeaveRootIdentityConflictKind, WorkingTreeDriftKind, WorkweaveTreeIntegrityKind,
};
use repoweave::integration::{Issue, IssueKind, IssueSource, Severity};
use repoweave::integration::{MemberIncompatibility, Observed};
use repoweave::integrations::cargo_workspace::CargoSkewOccurrence;
use repoweave::integrations::GoWork;
use repoweave::manifest::{ProjectName, RepoPath, Role, WorkweaveId, WorkweaveName};
use repoweave::migrate::{Arm, Earlier, Standing, Subject, Unmigrated};
use repoweave::op_state::{OpVerb, SavepointKey};
use repoweave::path_spelling::WirePath;
use repoweave::vcs::ResolvedRevisionId;
use repoweave::workspace::MarkerDefect;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The `--json` document a run holding exactly `violations` and `issues`
/// would print.
///
/// Assembled here from the per-record renderers and the shared envelope type,
/// because the report renderer takes only what the findings pipeline builds:
/// a test can hand it no corpus. The envelope is the one `rwv doctor --json`
/// serializes, so its bytes are still the wire's.
pub fn wire_document(
    violations: Vec<CheckViolation>,
    issues: Vec<Issue>,
    workspace_dir: &Path,
    workweave_dirs: &HashMap<WorkweaveId, PathBuf>,
    resolution: Option<repoweave::workspace::Resolution>,
    plugins: Vec<repoweave::plugins::PluginRecord>,
    advisories: Vec<repoweave::workspace::AdvisoryOutput>,
) -> repoweave::check::DoctorJsonOutput {
    use repoweave::check::{IssueOutput, ViolationOutput, DOCTOR_SCHEMA_URL};
    repoweave::check::DoctorJsonOutput {
        schema_url: DOCTOR_SCHEMA_URL.to_owned(),
        violations: violations
            .into_iter()
            .map(|v| ViolationOutput::from_violation(v, workspace_dir, workweave_dirs))
            .collect(),
        issues: issues.into_iter().map(IssueOutput::from_issue).collect(),
        advisories,
        plugins,
        resolution,
    }
}

pub fn project() -> ProjectName {
    ProjectName::new("proj").unwrap()
}

pub fn repo() -> RepoPath {
    RepoPath::new("github/acme/repo").unwrap()
}

pub fn workweave() -> WorkweaveId {
    WorkweaveId {
        project: project(),
        name: WorkweaveName::new("feat-a").unwrap(),
    }
}

pub fn sha() -> String {
    "a".repeat(40)
}

pub fn commit() -> repoweave::vcs::CommitId {
    repoweave::vcs::CommitId::parse(&sha()).unwrap()
}

pub fn moved_under() -> repoweave::uncommitted::MovedUnder {
    repoweave::uncommitted::MovedUnder {
        from: repoweave::vcs::CommitId::parse(&"b".repeat(40)).unwrap(),
        to: commit(),
        ahead: 3,
    }
}

pub fn rev() -> ResolvedRevisionId {
    ResolvedRevisionId::from_canonical(commit(), None)
}

pub fn other_rev() -> ResolvedRevisionId {
    ResolvedRevisionId::from_canonical(
        repoweave::vcs::CommitId::parse(&"b".repeat(40)).unwrap(),
        None,
    )
}

pub fn path(p: &str) -> PathBuf {
    PathBuf::from(p)
}

/// The test's own identifier for one sample — not a wire value, though it is
/// spelled like one so a failure reads against the `--json` output.
///
/// The match is exhaustive on purpose: a new variant or sub-kind stops this
/// file compiling until whoever added it also adds a sample to [`corpus`].
pub fn case_token(v: &CheckViolation) -> String {
    match v {
        CheckViolation::OrphanedClone { .. } => "orphaned-clone".into(),
        CheckViolation::UnknownSegmentClone { .. } => "unknown-segment-clone".into(),
        CheckViolation::ConfusableSiblings { .. } => "confusable-siblings".into(),
        CheckViolation::DanglingReference { .. } => "dangling-reference".into(),
        CheckViolation::MemberPermissions { kind, .. } => match kind {
            PermissionsKind::WritableReference => "member-permissions/writable-reference".into(),
            PermissionsKind::ReadOnlyMember => "member-permissions/read-only-member".into(),
        },
        CheckViolation::RoleDisagreement { .. } => "role-disagreement".into(),
        CheckViolation::HistoryDisagreement { .. } => "history-disagreement".into(),
        CheckViolation::Pin { sub_kind, .. } => {
            let tail = match sub_kind {
                PinKind::None => "none",
                PinKind::Unreachable => "unreachable",
                PinKind::Behind => "behind",
                PinKind::Ahead => "ahead",
                PinKind::Unpinned => "unpinned",
                PinKind::Diverged => "diverged",
            };
            format!("pin/{tail}")
        }
        CheckViolation::WorkweaveDrift { kind, .. } => match kind {
            DriftKind::Missing => "workweave-drift/missing".into(),
            DriftKind::MissingUnfetched => "workweave-drift/missing-unfetched".into(),
            DriftKind::LinkInPlace => "workweave-drift/link-in-place".into(),
            DriftKind::Extra => "workweave-drift/extra".into(),
            DriftKind::DanglingLink => "workweave-drift/dangling-link".into(),
            DriftKind::DanglingLinkUnfetched => "workweave-drift/dangling-link-unfetched".into(),
        },
        CheckViolation::RecordDrift { kind, .. } => match kind {
            RecordDriftKind::SafeToFix => "record-drift/safe-to-fix".into(),
            RecordDriftKind::LiveRecorded => "record-drift/live-recorded".into(),
        },
        CheckViolation::WorkingTreeDrift { kind, .. } => match kind {
            WorkingTreeDriftKind::SafeToFix => "working-tree-drift/safe-to-fix".into(),
            WorkingTreeDriftKind::LiveEdits => "working-tree-drift/live-edits".into(),
        },
        CheckViolation::MissingLockMergeDriver { sub_kind, .. } => match sub_kind {
            MissingLockMergeDriverKind::AttributeAbsent => {
                "missing-lock-merge-driver/attribute-absent".into()
            }
            MissingLockMergeDriverKind::ConfigAbsent => {
                "missing-lock-merge-driver/config-absent".into()
            }
        },
        CheckViolation::LockMergeDriverUnreadable { .. } => "lock-merge-driver-unreadable".into(),
        CheckViolation::HeadUnreadable { .. } => "head-unreadable".into(),
        CheckViolation::MarkedBare { .. } => "marked-bare".into(),
        CheckViolation::ProjectsDirUnreadable { .. } => "projects-dir-unreadable".into(),
        CheckViolation::ProjectlessDir { .. } => "projectless-dir".into(),
        CheckViolation::AbandonedTrash { .. } => "abandoned-trash".into(),
        CheckViolation::InterruptedClone { .. } => "interrupted-clone".into(),
        CheckViolation::UnnameableProject { .. } => "unnameable-project".into(),
        CheckViolation::IgnoredManifestKey { .. } => "ignored-manifest-key".into(),
        CheckViolation::ListedKnownKey { .. } => "listed-known-key".into(),
        CheckViolation::DanglingActiveProject { .. } => "dangling-active-project".into(),
        CheckViolation::UnreadableActiveProject { .. } => "unreadable-active-project".into(),
        CheckViolation::WeaveRootIdentityConflict { sub_kind, .. } => match sub_kind {
            WeaveRootIdentityConflictKind::RegisteredWorkweave { .. } => {
                "weave-root-identity-conflict/registered-workweave".into()
            }
            WeaveRootIdentityConflictKind::MarkerUnverifiable { .. } => {
                "weave-root-identity-conflict/marker-unverifiable".into()
            }
            WeaveRootIdentityConflictKind::Unwitnessed { .. } => {
                "weave-root-identity-conflict/unwitnessed".into()
            }
        },
        CheckViolation::Unmigrated { site } => {
            format!(
                "unmigrated/{}",
                serde_json::to_value(site.sub_kind)
                    .unwrap()
                    .as_str()
                    .unwrap()
            )
        }
        CheckViolation::UnreadableHolder { .. } => "unreadable-holder".into(),
        CheckViolation::UnreadableOwnedState { .. } => "unreadable-owned-state".into(),
        CheckViolation::UnreadableWorkweaveIndex { sub_kind, .. } => match sub_kind {
            UnreadableIndexKind::Rebuildable => "unreadable-workweave-index/rebuildable".into(),
            UnreadableIndexKind::Newer => "unreadable-workweave-index/newer".into(),
        },
        CheckViolation::UnparseableProject { sub_kind, .. } => match sub_kind {
            UnparseableProjectKind::UnknownKey => "unparseable-project/unknown-key".into(),
            UnparseableProjectKind::Malformed => "unparseable-project/malformed".into(),
        },
        CheckViolation::WorkweaveTreeIntegrity { sub_kind, .. } => {
            let tail = match sub_kind {
                WorkweaveTreeIntegrityKind::DanglingParent { .. } => "dangling-parent",
                WorkweaveTreeIntegrityKind::ParentChainAnomaly { .. } => "parent-chain-anomaly",
                WorkweaveTreeIntegrityKind::UnregisteredDir => "unregistered-dir",
                WorkweaveTreeIntegrityKind::ForeignPrimary { .. } => "foreign-primary",
                WorkweaveTreeIntegrityKind::ForeignPrimaryOtherWorkspace { .. } => {
                    "foreign-primary-other-workspace"
                }
                WorkweaveTreeIntegrityKind::StaleRegistryEntry { .. } => "stale-registry-entry",
                WorkweaveTreeIntegrityKind::UnregisteredWorkweave { .. } => {
                    "unregistered-workweave"
                }
                WorkweaveTreeIntegrityKind::UnreadableMarker { .. } => "unreadable-marker",
                WorkweaveTreeIntegrityKind::MisnamedDir { .. } => "misnamed-dir",
                WorkweaveTreeIntegrityKind::DuplicateName { .. } => "duplicate-name",
                WorkweaveTreeIntegrityKind::ProjectCheckoutGone { .. } => "project-checkout-gone",
                WorkweaveTreeIntegrityKind::NestedWorkweaveDir { .. } => "nested-workweave-dir",
            };
            format!("workweave-tree-integrity/{tail}")
        }
        CheckViolation::Provenance { sub_kind, .. } => {
            let tail = match sub_kind {
                ProvenanceKind::RemoteUrlMismatch { .. } => "remote-url-mismatch",
                ProvenanceKind::RelativeRemote { .. } => "relative-remote",
                ProvenanceKind::UnresolvableUrl { .. } => "unresolvable-url",
                ProvenanceKind::PlacementDisagreement { .. } => "placement-disagreement",
            };
            format!("provenance/{tail}")
        }
        CheckViolation::CloneTopology { sub_kind, .. } => {
            let tail = match sub_kind {
                CloneTopologyKind::StandaloneInWorkweave { .. } => "standalone-in-workweave",
                CloneTopologyKind::DisconnectedWeaveClone { .. } => "disconnected-weave-clone",
                CloneTopologyKind::WrongParentWorktree { .. } => "wrong-parent-worktree",
                CloneTopologyKind::WeaveCloneIsWorktree { .. } => "weave-clone-is-worktree",
            };
            format!("clone-topology/{tail}")
        }
        CheckViolation::Alignment { sub_kind, .. } => {
            let tail = match sub_kind {
                AlignmentKind::OnBranch => "on-branch",
                AlignmentKind::OnBranchWithStrayCommits => "on-branch-with-stray-commits",
                AlignmentKind::Detached => "detached",
                AlignmentKind::DetachedWithUnpushedCommits => "detached-with-unpushed-commits",
                AlignmentKind::Unaligned => "unaligned",
                AlignmentKind::ProjectDetached => "project-detached",
            };
            format!("alignment/{tail}")
        }
        CheckViolation::StaleCheckoutRegistration { sub_kind, .. } => match sub_kind {
            RegistrationDirectoryKind::DirectoryGone => {
                "stale-checkout-registration/directory-gone".into()
            }
            RegistrationDirectoryKind::RecordHeld => {
                "stale-checkout-registration/record-held".into()
            }
            RegistrationDirectoryKind::DirectoryStands => {
                "stale-checkout-registration/directory-stands".into()
            }
            RegistrationDirectoryKind::DirectoryMoved => {
                "stale-checkout-registration/directory-moved".into()
            }
            RegistrationDirectoryKind::WorkweaveDirectoryGone => {
                "stale-checkout-registration/workweave-directory-gone".into()
            }
            RegistrationDirectoryKind::HeldByOperation => {
                "stale-checkout-registration/held-by-operation".into()
            }
        },
        CheckViolation::OpStopped { .. } => "op-stopped".into(),
        CheckViolation::UnreadableOpRecord { .. } => "unreadable-op-record".into(),
        CheckViolation::EntryUnreadable { .. } => "entry-unreadable".into(),
        CheckViolation::DeadOpLease { sub_kind, .. } => match sub_kind {
            DeadOpLeaseKind::OwnerRecordAbsent => "dead-op-lease/owner-record-absent".into(),
            DeadOpLeaseKind::OwnerOpIdMismatch { .. } => {
                "dead-op-lease/owner-op-id-mismatch".into()
            }
        },
        CheckViolation::ClaimOwnerUnreachable { .. } => "claim-owner-unreachable".into(),
        CheckViolation::ClaimUnreadable { .. } => "claim-unreadable".into(),
        CheckViolation::ClaimHolderUnreachable { .. } => "claim-holder-unreachable".into(),
        CheckViolation::ClaimUnopenable { .. } => "claim-unopenable".into(),
        CheckViolation::InterruptedCheckoutWrite { sub_kind, .. } => match sub_kind {
            InterruptedCheckoutWriteKind::Create => "interrupted-checkout-write/create".into(),
            InterruptedCheckoutWriteKind::Remove => "interrupted-checkout-write/remove".into(),
            InterruptedCheckoutWriteKind::CreateInAnOperation => {
                "interrupted-checkout-write/create-in-an-operation".into()
            }
            InterruptedCheckoutWriteKind::RemoveInAnOperation => {
                "interrupted-checkout-write/remove-in-an-operation".into()
            }
        },
        CheckViolation::CheckoutUnrecordedClean { .. } => "checkout-unrecorded-clean".into(),
        CheckViolation::CheckoutBusy { sub_kind, .. } => match sub_kind {
            CheckoutBusyKind::Rwv => "checkout-busy/rwv".into(),
            CheckoutBusyKind::OtherHost => "checkout-busy/other-host".into(),
            CheckoutBusyKind::LeftRunning => "checkout-busy/left-running".into(),
            CheckoutBusyKind::VcsMark => "checkout-busy/vcs-mark".into(),
            CheckoutBusyKind::CutShort => "checkout-busy/cut-short".into(),
        },
        CheckViolation::CheckoutInterrupted { sub_kind, .. } => match sub_kind {
            CheckoutInterruptedKind::Keyless => "checkout-interrupted/keyless".into(),
            CheckoutInterruptedKind::InAnOperation => "checkout-interrupted/in-an-operation".into(),
        },
        CheckViolation::OrphanedStartingState { sub_kind, .. } => match sub_kind {
            OrphanedStartingStateKind::Redundant => "orphaned-starting-state/redundant".into(),
            OrphanedStartingStateKind::Live => "orphaned-starting-state/live".into(),
        },
        CheckViolation::OrphanedRecord { .. } => "orphaned-record".into(),
        CheckViolation::EndedOutsideRecord { .. } => "ended-outside-record".into(),
        CheckViolation::UnrecognizedStartingStateRef { .. } => {
            "unrecognized-starting-state-ref".into()
        }
        CheckViolation::UnanchoredRestorePoint { .. } => "unanchored-restore-point".into(),
        CheckViolation::CargoVersionSkew { .. } => "cargo-version-skew".into(),
        CheckViolation::CargoPatchShadowing { .. } => "cargo-patch-shadowing".into(),
        CheckViolation::MissingCanonicalClone { .. } => "missing-canonical-clone".into(),
        CheckViolation::UninitializedSubmodule { sub_kind, .. } => match sub_kind {
            SubmoduleCommitKind::Fetched => "uninitialized-submodule/fetched".into(),
            SubmoduleCommitKind::Unfetched => "uninitialized-submodule/unfetched".into(),
        },
        CheckViolation::PhantomMergeDriver { .. } => "phantom-merge-driver".into(),
        CheckViolation::StaleBranchRecord { .. } => "stale-branch-record".into(),
    }
}

/// One sample per token [`case_token`] can produce.
///
/// Rebuilt on each call rather than cloned: `CheckViolation` is deliberately
/// not `Clone`, and both renderers consume what they are handed.
fn is_a_mark(kind: CheckoutBusyKind) -> bool {
    matches!(kind, CheckoutBusyKind::VcsMark | CheckoutBusyKind::CutShort)
}

pub fn corpus() -> Vec<CheckViolation> {
    let mut v = vec![
        CheckViolation::OrphanedClone {
            path: repo(),
            workweave: None,
        },
        CheckViolation::UnknownSegmentClone { path: repo() },
        CheckViolation::DanglingReference {
            project: project(),
            repo: repo(),
            clone_at_placement: None,
        },
        CheckViolation::RoleDisagreement {
            repo: repo(),
            roles: vec![
                (project(), Role::Reference),
                (ProjectName::new("other").unwrap(), Role::Owned),
                (ProjectName::new("third").unwrap(), Role::Fork),
                (ProjectName::new("fourth").unwrap(), Role::Dependency),
            ],
        },
        CheckViolation::HistoryDisagreement {
            repo: repo(),
            histories: vec![
                repoweave::alignment::RecordedHistory {
                    project: project(),
                    branch: "main".into(),
                    history: repoweave::manifest::History::Linear,
                },
                repoweave::alignment::RecordedHistory {
                    project: ProjectName::new("other").unwrap(),
                    branch: "main".into(),
                    history: repoweave::manifest::History::Merge,
                },
                repoweave::alignment::RecordedHistory {
                    project: ProjectName::new("other").unwrap(),
                    branch: "stable".into(),
                    history: repoweave::manifest::History::FfOnly,
                },
            ],
        },
        CheckViolation::Pin {
            project: project(),
            repo: repo(),
            sub_kind: PinKind::None,
            locked: None,
            actual: None,
            listed: Vec::new(),
            landing_records: false,
            why_left: None,
        },
        CheckViolation::Pin {
            project: project(),
            repo: repo(),
            sub_kind: PinKind::Unreachable,
            locked: None,
            actual: None,
            listed: Vec::new(),
            landing_records: false,
            why_left: None,
        },
        CheckViolation::Pin {
            project: project(),
            repo: repo(),
            sub_kind: PinKind::Behind,
            locked: Some(rev()),
            actual: Some(other_rev()),
            listed: Vec::new(),
            landing_records: false,
            why_left: None,
        },
        CheckViolation::Pin {
            project: project(),
            repo: repo(),
            sub_kind: PinKind::Ahead,
            locked: Some(rev()),
            actual: Some(other_rev()),
            listed: Vec::new(),
            landing_records: false,
            why_left: None,
        },
        CheckViolation::Pin {
            project: project(),
            repo: repo(),
            sub_kind: PinKind::Unpinned,
            locked: Some(rev()),
            actual: Some(other_rev()),
            listed: vec!["bbbbbbbbbbbb a commit nothing else holds".into()],
            landing_records: false,
            why_left: None,
        },
        CheckViolation::Pin {
            project: project(),
            repo: repo(),
            sub_kind: PinKind::Diverged,
            locked: Some(rev()),
            actual: Some(other_rev()),
            listed: Vec::new(),
            landing_records: false,
            why_left: None,
        },
        CheckViolation::MemberPermissions {
            workweave: Some(workweave()),
            repo: repo(),
            kind: PermissionsKind::WritableReference,
            files: 3,
        },
        CheckViolation::MemberPermissions {
            workweave: None,
            repo: repo(),
            kind: PermissionsKind::ReadOnlyMember,
            files: 1,
        },
        CheckViolation::WorkweaveDrift {
            workweave: Some(workweave()),
            kind: DriftKind::Missing,
            repo: repo(),
            dir: path("/ws/github/o/r"),
        },
        CheckViolation::WorkweaveDrift {
            workweave: Some(workweave()),
            kind: DriftKind::MissingUnfetched,
            repo: repo(),
            dir: path("/ws/github/o/r"),
        },
        CheckViolation::WorkweaveDrift {
            workweave: Some(workweave()),
            kind: DriftKind::Extra,
            repo: repo(),
            dir: path("/ws/github/o/r"),
        },
        CheckViolation::WorkweaveDrift {
            workweave: Some(workweave()),
            kind: DriftKind::LinkInPlace,
            repo: repo(),
            dir: path("/ws/github/o/r"),
        },
        CheckViolation::WorkweaveDrift {
            workweave: Some(workweave()),
            kind: DriftKind::DanglingLink,
            repo: repo(),
            dir: path("/ws/github/o/r"),
        },
        CheckViolation::WorkweaveDrift {
            workweave: Some(workweave()),
            kind: DriftKind::DanglingLinkUnfetched,
            repo: repo(),
            dir: path("/ws/github/o/r"),
        },
        CheckViolation::RecordDrift {
            workweave: Some(workweave()),
            repo: repo(),
            kind: RecordDriftKind::SafeToFix,
            moved: Some(moved_under()),
        },
        CheckViolation::RecordDrift {
            workweave: None,
            repo: repo(),
            kind: RecordDriftKind::LiveRecorded,
            moved: None,
        },
        CheckViolation::WorkingTreeDrift {
            workweave: Some(workweave()),
            repo: repo(),
            kind: WorkingTreeDriftKind::SafeToFix,
            moved: Some(moved_under()),
        },
        CheckViolation::WorkingTreeDrift {
            workweave: None,
            repo: repo(),
            kind: WorkingTreeDriftKind::LiveEdits,
            moved: None,
        },
        CheckViolation::MissingLockMergeDriver {
            project: project(),
            sub_kind: MissingLockMergeDriverKind::AttributeAbsent,
        },
        CheckViolation::MissingLockMergeDriver {
            project: project(),
            sub_kind: MissingLockMergeDriverKind::ConfigAbsent,
        },
        CheckViolation::LockMergeDriverUnreadable {
            project: project(),
            error: "permission denied".into(),
        },
        CheckViolation::HeadUnreadable {
            repo: repo(),
            error: "not a git repository".into(),
        },
        CheckViolation::MarkedBare {
            repo: repoweave::manifest::RepoKey::Member(repo()),
            clone: path("/ws/github/acme/lib"),
        },
        CheckViolation::ProjectsDirUnreadable {
            path: path("/ws/projects"),
            error: "permission denied".into(),
        },
        CheckViolation::AbandonedTrash {
            trash: path("/ws/.rwv-trash"),
            trees: vec![path("/ws/.rwv-trash/lib-1-2")],
        },
        CheckViolation::InterruptedClone {
            folder: path("/ws/github/.rwv-brought-17-a1b2c3"),
            bytes: 3_100_000,
        },
        CheckViolation::ProjectlessDir {
            dir: path("/ws/projects/scaffold"),
            entry_count: 1,
            first_entries: vec!["notes.txt".into()],
        },
        CheckViolation::UnnameableProject {
            dir: path("/ws/projects/bad--name"),
            derived: "bad--name".into(),
            error: "'bad--name' is not a valid project name: contains `--` or starts/ends \
                    with `-`, ambiguous against the `--` that joins project to workweave."
                .into(),
        },
        CheckViolation::IgnoredManifestKey {
            project: project(),
            key: repoweave::manifest::Manifest::from_toml_str(
                "ignore-if-unknown = [\"workweave.linkk\"]\n[repositories]\n\n\
                 [workweave]\nlinkk = [\".env\"]\n",
            )
            .unwrap()
            .ignored()[0]
                .clone(),
        },
        CheckViolation::ListedKnownKey {
            project: project(),
            entry: "repositories.*.history".into(),
            key: "repositories.\"local/lib\".history".into(),
        },
        CheckViolation::DanglingActiveProject {
            project: project(),
            missing_dir: path("/ws/projects/proj"),
        },
        CheckViolation::UnreadableActiveProject {
            path: path("/ws/.rwv-active"),
            detail: "the file is empty".into(),
        },
        CheckViolation::WeaveRootIdentityConflict {
            root: path("/ws"),
            pointer_project: Some(project()),
            sub_kind: WeaveRootIdentityConflictKind::RegisteredWorkweave {
                project: project(),
                workweave_name: WorkweaveName::new("feat-a").unwrap(),
            },
        },
        CheckViolation::WeaveRootIdentityConflict {
            root: path("/ws"),
            pointer_project: Some(project()),
            sub_kind: WeaveRootIdentityConflictKind::MarkerUnverifiable {
                marker_path: path("/ws/.rwv-workweave"),
                defect: MarkerDefect::Unmigrated {
                    earlier: Earlier::Arm(Arm::MarkerName),
                    primary: path("/ws"),
                },
            },
        },
        CheckViolation::WeaveRootIdentityConflict {
            root: path("/ws"),
            pointer_project: None,
            sub_kind: WeaveRootIdentityConflictKind::Unwitnessed {
                detail: "no registry entry".into(),
            },
        },
        CheckViolation::Unmigrated {
            site: Unmigrated {
                sub_kind: Earlier::Arm(Arm::MarkerName),
                place: WirePath::of(&path("/ws-seats/proj--w1/.rwv-workweave")),
                standing: Standing::ToDo,
            },
        },
        CheckViolation::Unmigrated {
            site: Unmigrated {
                sub_kind: repoweave::migrate::recognize(Subject::Manifest("[lock]\n"))
                    .expect("the ledger holds the `[lock]` table"),
                place: WirePath::of(&path("/ws/projects/proj/rwv.toml")),
                standing: Standing::ToDo,
            },
        },
        CheckViolation::Unmigrated {
            site: Unmigrated {
                sub_kind: Earlier::Arm(Arm::MemberKeys),
                place: WirePath::of(&path("/ws/projects/proj/rwv.toml")),
                standing: Standing::ToDo,
            },
        },
        CheckViolation::Unmigrated {
            site: Unmigrated {
                sub_kind: Earlier::Arm(Arm::DiscardUnrecognized),
                place: WirePath::of(&path("/ws/projects/proj/rwv.toml")),
                standing: Standing::ToDo,
            },
        },
        CheckViolation::Unmigrated {
            site: Unmigrated {
                sub_kind: Earlier::Arm(Arm::GitaIntegration),
                place: WirePath::of(&path("/ws/projects/proj/rwv.toml")),
                standing: Standing::ToDo,
            },
        },
        CheckViolation::Unmigrated {
            site: Unmigrated {
                sub_kind: Earlier::Arm(Arm::LockDriver),
                place: WirePath::of(&path("/ws/projects/proj/rwv.toml")),
                standing: Standing::ToDo,
            },
        },
        CheckViolation::Unmigrated {
            site: Unmigrated {
                sub_kind: Earlier::Arm(Arm::DigestsFormat),
                place: WirePath::of(&path("/ws/projects/proj/rwv.toml")),
                standing: Standing::ToDo,
            },
        },
        CheckViolation::Unmigrated {
            site: Unmigrated {
                sub_kind: Earlier::Arm(Arm::OpRecordSchema),
                place: WirePath::of(&path("/ws/projects/proj/rwv.toml")),
                standing: Standing::Choice {
                    line: "rwv doctor --migrate".into(),
                },
            },
        },
        CheckViolation::Unmigrated {
            site: Unmigrated {
                sub_kind: Earlier::Arm(Arm::StartingStateRefs),
                place: WirePath::of(&path("/ws/projects/proj/rwv.toml")),
                standing: Standing::ToDo,
            },
        },
        CheckViolation::Unmigrated {
            site: Unmigrated {
                sub_kind: Earlier::Arm(Arm::BranchRecords),
                place: WirePath::of(&path("/ws/projects/proj/rwv.toml")),
                standing: Standing::ToDo,
            },
        },
        CheckViolation::Unmigrated {
            site: Unmigrated {
                sub_kind: Earlier::Arm(Arm::HistoryUnset),
                place: WirePath::of(&path("/ws/projects/proj/rwv.toml")),
                standing: Standing::Choice {
                    line: "rwv doctor --migrate".into(),
                },
            },
        },
        CheckViolation::Unmigrated {
            site: Unmigrated {
                sub_kind: Earlier::Arm(Arm::IndexPath),
                place: WirePath::of(&path("/ws/projects/proj/.rwv-workweave-index")),
                standing: Standing::ToDo,
            },
        },
        CheckViolation::UnreadableHolder {
            why: "the directory /ws-seats/proj--w1 a checkout of project `proj`'s clone is \
                  registered in is not there"
                .into(),
            line: "rwv -C /ws doctor --fix --forget-gone-workspace /ws-seats/proj--w1".into(),
            withholds: true,
            unreadable_index_of: None,
        },
        CheckViolation::UnreadableOwnedState {
            project: project(),
            state_path: path("/ws/projects/proj/.rwv-owned-digests"),
            error: "parse failed: expected value at line 1 column 1".into(),
            active: true,
            newer: false,
        },
        CheckViolation::UnreadableWorkweaveIndex {
            project: project(),
            index_path: path("/ws/projects/proj/.rwv-workweave-index"),
            error: "expected value at line 1 column 1".into(),
            sub_kind: UnreadableIndexKind::Rebuildable,
        },
        CheckViolation::UnreadableWorkweaveIndex {
            project: project(),
            index_path: path("/ws/projects/proj/.git/rwv-workweave-index"),
            error: "holds the field `later`, which this rwv does not know".into(),
            sub_kind: UnreadableIndexKind::Newer,
        },
        CheckViolation::UnparseableProject {
            project: project(),
            manifest_path: path("/ws/projects/proj/rwv.toml"),
            message: "bad yaml".into(),
            sub_kind: UnparseableProjectKind::Malformed,
        },
        CheckViolation::UnparseableProject {
            project: project(),
            manifest_path: path("/ws/projects/proj/rwv.toml"),
            message: "takes no `branh` in member github/o/lib".into(),
            sub_kind: UnparseableProjectKind::UnknownKey,
        },
        CheckViolation::WorkweaveTreeIntegrity {
            workweave_dir: path("/ws/.workweaves/proj--feat-a"),
            sub_kind: WorkweaveTreeIntegrityKind::DanglingParent {
                parent_path: path("/gone"),
            },
        },
        CheckViolation::WorkweaveTreeIntegrity {
            workweave_dir: path("/ws/.workweaves/proj--feat-a"),
            sub_kind: WorkweaveTreeIntegrityKind::ParentChainAnomaly {
                detail: "cycle".into(),
            },
        },
        CheckViolation::WorkweaveTreeIntegrity {
            workweave_dir: path("/ws/.workweaves/proj--feat-a"),
            sub_kind: WorkweaveTreeIntegrityKind::UnregisteredDir,
        },
        CheckViolation::WorkweaveTreeIntegrity {
            workweave_dir: path("/ws/.workweaves/proj--feat-a"),
            sub_kind: WorkweaveTreeIntegrityKind::ForeignPrimary {
                marker_primary: path("/other"),
            },
        },
        CheckViolation::WorkweaveTreeIntegrity {
            workweave_dir: path("/ws/.workweaves/proj--feat-a"),
            sub_kind: WorkweaveTreeIntegrityKind::ForeignPrimaryOtherWorkspace {
                marker_primary: path("/other"),
            },
        },
        CheckViolation::WorkweaveTreeIntegrity {
            workweave_dir: path("/ws/.workweaves/proj--feat-a"),
            sub_kind: WorkweaveTreeIntegrityKind::StaleRegistryEntry {
                project: project(),
                workweave_name: WorkweaveName::new("feat-a").unwrap(),
                recorded_path: path("/gone"),
                reason: "absent".into(),
            },
        },
        CheckViolation::WorkweaveTreeIntegrity {
            workweave_dir: path("/ws/.workweaves/proj--feat-a"),
            sub_kind: WorkweaveTreeIntegrityKind::UnregisteredWorkweave {
                project: project(),
                workweave_name: WorkweaveName::new("feat-a").unwrap(),
            },
        },
        CheckViolation::WorkweaveTreeIntegrity {
            workweave_dir: path("/ws/.workweaves/proj--feat-a"),
            sub_kind: WorkweaveTreeIntegrityKind::UnreadableMarker {
                detail: "/ws/.workweaves/proj--feat-a/.rwv-workweave is not a workweave \
                         marker this release reads. `rwv doctor --fix` restores it where the \
                         project's workweave index lists the directory"
                    .into(),
            },
        },
        CheckViolation::WorkweaveTreeIntegrity {
            workweave_dir: path("/ws/.workweaves/other--feat-a"),
            sub_kind: WorkweaveTreeIntegrityKind::MisnamedDir {
                expected_dir_name: Some("proj--feat-a".into()),
                detail: "the marker records project `proj` and the name the registry \
                         records for this path is `feat-a`, so the records expect \
                         `proj--feat-a`"
                    .into(),
            },
        },
        CheckViolation::WorkweaveTreeIntegrity {
            workweave_dir: path("/ws/.workweaves/proj--feat-a"),
            sub_kind: WorkweaveTreeIntegrityKind::ProjectCheckoutGone {
                project: ProjectName::new("proj").unwrap(),
            },
        },
        CheckViolation::WorkweaveTreeIntegrity {
            workweave_dir: path("/elsewhere/b"),
            sub_kind: WorkweaveTreeIntegrityKind::DuplicateName {
                project: project(),
                workweave_name: WorkweaveName::new("feat-a").unwrap(),
                claimants: vec![path("/ws/.workweaves/proj--feat-a"), path("/elsewhere/b")],
                settle: vec![
                    "rwv -C /ws workweave create b --project proj --dir /elsewhere/b".into(),
                ],
                removable: vec![],
            },
        },
        CheckViolation::WorkweaveTreeIntegrity {
            workweave_dir: path("/ws/.workweaves/chatly/web-app--feat-a"),
            sub_kind: WorkweaveTreeIntegrityKind::NestedWorkweaveDir {
                project: ProjectName::new("chatly/web-app").unwrap(),
                workweave_name: WorkweaveName::new("feat-a").unwrap(),
                expected_dir_name: "chatly+web-app--feat-a".into(),
            },
        },
        CheckViolation::ConfusableSiblings {
            parent: "projects".into(),
            first: "Chatly".into(),
            second: "chatly".into(),
        },
        CheckViolation::Provenance {
            project: project(),
            repo: repo(),
            sub_kind: ProvenanceKind::RemoteUrlMismatch {
                manifest_url: "https://example.invalid/a".into(),
                actual_url: "https://example.invalid/b".into(),
                is_reference_role: false,
            },
        },
        CheckViolation::Provenance {
            project: project(),
            repo: repo(),
            sub_kind: ProvenanceKind::RelativeRemote {
                path: "../../up.git".into(),
                remote: "origin".into(),
                manifest_remote: Some("https://example.invalid/a".into()),
            },
        },
        CheckViolation::Provenance {
            project: project(),
            repo: repo(),
            sub_kind: ProvenanceKind::UnresolvableUrl {
                manifest_url: "/srv/repos/a".into(),
            },
        },
        CheckViolation::Provenance {
            project: project(),
            repo: repo(),
            sub_kind: ProvenanceKind::PlacementDisagreement {
                expected_path: "github/other/repo".into(),
                converge: PlacementConvergence::Here {
                    retire_first: vec![workweave()],
                },
            },
        },
        CheckViolation::CloneTopology {
            workspace_path: path("/ws"),
            repo: repo(),
            sub_kind: CloneTopologyKind::StandaloneInWorkweave {
                store_path: path("/ws/github/acme/repo"),
                link: None,
                linked_checkouts: vec![path("/linked")],
            },
        },
        CheckViolation::CloneTopology {
            workspace_path: path("/ws"),
            repo: repo(),
            sub_kind: CloneTopologyKind::DisconnectedWeaveClone {
                weave_store_path: path("/ws/github/acme/repo/.git"),
                other_store_path: path("/other/.git"),
            },
        },
        CheckViolation::CloneTopology {
            workspace_path: path("/ws"),
            repo: repo(),
            sub_kind: CloneTopologyKind::WrongParentWorktree {
                expected_store_path: path("/ws/github/acme/repo/.git"),
                actual_store_path: path("/other/.git"),
            },
        },
        CheckViolation::CloneTopology {
            workspace_path: path("/ws"),
            repo: repo(),
            sub_kind: CloneTopologyKind::WeaveCloneIsWorktree {
                actual_store_path: path("/other/.git"),
            },
        },
        CheckViolation::Alignment {
            repo_path: path("/ws/github/acme/repo"),
            project: project(),
            sub_kind: AlignmentKind::OnBranch,
            branch: Some("wip".into()),
            listed: Vec::new(),
            next: None,
        },
        CheckViolation::Alignment {
            repo_path: path("/ws/github/acme/repo"),
            project: project(),
            sub_kind: AlignmentKind::OnBranchWithStrayCommits,
            branch: Some("wip".into()),
            listed: vec!["abc1234 wip commit".into()],
            next: Some(NextChoice::at(
                Path::new("/ws"),
                "keep this work on a branch, then return to the expected branch",
                [
                    "git -C /ws/github/acme/repo branch <name> <sha>",
                    "rwv update",
                ],
            )),
        },
        CheckViolation::Alignment {
            repo_path: path("/ws/github/acme/repo"),
            project: project(),
            sub_kind: AlignmentKind::Detached,
            branch: None,
            listed: Vec::new(),
            next: None,
        },
        CheckViolation::Alignment {
            repo_path: path("/ws/github/acme/repo"),
            project: project(),
            sub_kind: AlignmentKind::DetachedWithUnpushedCommits,
            branch: None,
            listed: vec!["abc1234 wip commit".into()],
            next: Some(NextChoice::at(
                Path::new("/ws"),
                "keep this work on a branch, then return to the expected branch",
                [
                    "git -C /ws/github/acme/repo branch <name> <sha>",
                    "rwv update",
                ],
            )),
        },
        CheckViolation::Alignment {
            repo_path: path("/ws/github/acme/repo"),
            project: project(),
            sub_kind: AlignmentKind::Unaligned,
            branch: None,
            listed: Vec::new(),
            next: None,
        },
        CheckViolation::Alignment {
            repo_path: path("/ws/projects/proj"),
            project: project(),
            sub_kind: AlignmentKind::ProjectDetached,
            branch: None,
            listed: Vec::new(),
            next: None,
        },
        CheckViolation::StaleCheckoutRegistration {
            workweave: Some(workweave()),
            repo: repo(),
            worktree_path: path("/gone"),
            recorded_in: None,
            stands_at: None,
            held_by: None,
            sub_kind: RegistrationDirectoryKind::DirectoryGone,
        },
        CheckViolation::StaleCheckoutRegistration {
            workweave: None,
            repo: repo(),
            worktree_path: path("/far/repo"),
            recorded_in: Some(workweave()),
            stands_at: None,
            held_by: None,
            sub_kind: RegistrationDirectoryKind::WorkweaveDirectoryGone,
        },
        CheckViolation::StaleCheckoutRegistration {
            workweave: Some(workweave()),
            repo: repo(),
            worktree_path: path("/held/repo"),
            recorded_in: None,
            stands_at: None,
            held_by: None,
            sub_kind: RegistrationDirectoryKind::HeldByOperation,
        },
        CheckViolation::StaleCheckoutRegistration {
            workweave: Some(workweave()),
            repo: repo(),
            worktree_path: path("/locked"),
            recorded_in: None,
            stands_at: None,
            held_by: Some("its record is locked".into()),
            sub_kind: RegistrationDirectoryKind::RecordHeld,
        },
        CheckViolation::StaleCheckoutRegistration {
            workweave: Some(workweave()),
            repo: repo(),
            worktree_path: path("/unlinked"),
            recorded_in: None,
            stands_at: None,
            held_by: None,
            sub_kind: RegistrationDirectoryKind::DirectoryStands,
        },
        CheckViolation::StaleCheckoutRegistration {
            workweave: Some(workweave()),
            repo: repo(),
            worktree_path: path("/was"),
            recorded_in: None,
            stands_at: Some(path("/is")),
            held_by: None,
            sub_kind: RegistrationDirectoryKind::DirectoryMoved,
        },
        CheckViolation::OpStopped {
            workspace_dir: path("/ws"),
            verb: OpVerb::Land,
            started_at: "2026-01-01T00:00:00Z".into(),
            manifest_unsettled: true,
        },
        CheckViolation::UnreadableOpRecord {
            workspace_dir: path("/ws"),
            error: "the operation record at /ws/.rwv-op cannot be read".into(),
        },
        CheckViolation::EntryUnreadable {
            file: path("/ws/.rwv-entries/1735400000000-0badcafe.json"),
            id: "1735400000000-0badcafe".into(),
            error: "EOF while parsing an object at line 1 column 1".into(),
            to_end: "To end it with everything where it stands".into(),
        },
        CheckViolation::DeadOpLease {
            workspace_dir: path("/ws"),
            op_id: "op-1".into(),
            recorded_owner: path("/ws"),
            sub_kind: DeadOpLeaseKind::OwnerRecordAbsent,
            created_at: None,
        },
        CheckViolation::DeadOpLease {
            workspace_dir: path("/ws"),
            op_id: "op-1".into(),
            recorded_owner: path("/ws"),
            sub_kind: DeadOpLeaseKind::OwnerOpIdMismatch {
                owner_op_id: "op-2".into(),
            },
            created_at: Some("2026-01-01T00:00:00Z".into()),
        },
        CheckViolation::ClaimOwnerUnreachable {
            claim_dir: path("/store/rwv-landings/0"),
            op_id: "op-1".into(),
            recorded_owner: path("/elsewhere/ws"),
        },
        CheckViolation::ClaimUnreadable {
            file: path("/store/rwv-landings/0/.rwv-landing.lock"),
            seen: b"{\"holder\": 4242}".to_vec(),
        },
        CheckViolation::ClaimHolderUnreachable {
            file: path("/store/.rwv-fetch.lock"),
            held_by: "pid 4242 host elsewhere".into(),
        },
        CheckViolation::ClaimUnopenable {
            file: path("/store/rwv-landings/0/.rwv-landing.lock"),
            error: "Permission denied (os error 13)".into(),
        },
        CheckViolation::InterruptedCheckoutWrite {
            store: path("/store"),
            checkout: path("/ws/w/repo"),
            sub_kind: InterruptedCheckoutWriteKind::Create,
            failed: Some("hook refused".into()),
            op: None,
        },
        CheckViolation::InterruptedCheckoutWrite {
            store: path("/store"),
            checkout: path("/ws/w/repo"),
            sub_kind: InterruptedCheckoutWriteKind::Remove,
            failed: None,
            op: None,
        },
        CheckViolation::InterruptedCheckoutWrite {
            store: path("/store"),
            checkout: path("/ws/w/repo"),
            sub_kind: InterruptedCheckoutWriteKind::CreateInAnOperation,
            failed: None,
            op: None,
        },
        CheckViolation::InterruptedCheckoutWrite {
            store: path("/store"),
            checkout: path("/ws/w/repo"),
            sub_kind: InterruptedCheckoutWriteKind::RemoveInAnOperation,
            failed: None,
            op: Some(OpOfWrite {
                id: "7".into(),
                verb: OpVerb::Land,
                held_in: Some(repoweave::path_spelling::WirePath::of(&path("/ws/w"))),
                unread: None,
            }),
        },
        CheckViolation::CheckoutUnrecordedClean {
            workweave: Some(workweave()),
            repo: repo(),
            dir: path("/ws/github/owner/repo"),
        },
    ];
    v.extend(
        CheckoutBusyKind::ALL.map(|sub_kind| CheckViolation::CheckoutBusy {
            workweave: Some(workweave()),
            repo: repo(),
            dir: path("/ws/github/owner/repo"),
            sub_kind,
            operation: (!is_a_mark(sub_kind)).then_some(repoweave::vcs::Operation::Commit),
            process: (!is_a_mark(sub_kind)).then_some(4242),
            host: (sub_kind == CheckoutBusyKind::OtherHost).then(|| "elsewhere".into()),
        }),
    );
    v.extend(
        CheckoutInterruptedKind::ALL.map(|sub_kind| CheckViolation::CheckoutInterrupted {
            workweave: Some(workweave()),
            repo: repo(),
            dir: path("/ws/github/owner/repo"),
            sub_kind,
            operation: repoweave::vcs::Operation::Commit,
            op: (sub_kind == CheckoutInterruptedKind::InAnOperation).then(|| {
                repoweave::check::OpOfWrite {
                    id: "0123456789abcdef".into(),
                    verb: repoweave::op_state::OpVerb::Land,
                    held_in: None,
                    unread: Some("rwv -C /ws workweave delete w --project app".into()),
                }
            }),
            failed: None,
        }),
    );
    v.extend([
        CheckViolation::OrphanedStartingState {
            workweave: Some(workweave()),
            repo: repo(),
            key: SavepointKey::Op("op-1".parse().unwrap()),
            sub_kind: OrphanedStartingStateKind::Redundant,
        },
        CheckViolation::OrphanedStartingState {
            workweave: None,
            repo: repo(),
            key: SavepointKey::Op("op-1".parse().unwrap()),
            sub_kind: OrphanedStartingStateKind::Live,
        },
        CheckViolation::OrphanedRecord {
            workweave: Some(workweave()),
            repo: repo(),
            op: "op-1".parse().unwrap(),
            steps: vec![1, 2],
        },
        CheckViolation::EndedOutsideRecord {
            workweave: Some(workweave()),
            repo: repo(),
            key: repoweave::vcs::RecordKey::Checkout {
                dir: path("/ws/.workweaves/p--w/github/acme/repo"),
                id: repoweave::vcs::RecordId(1),
            },
        },
        CheckViolation::UnanchoredRestorePoint {
            workweave: Some(workweave()),
            repo: repo(),
            restore_points: vec![repoweave::vcs::BackupName::new("main/carry-1")],
        },
        CheckViolation::UnrecognizedStartingStateRef {
            workweave: Some(workweave()),
            repo: repo(),
            holder: path("/ws/.workweaves/p--w/github/acme/repo"),
            ref_name: "refs/rwv/pre-op/not.a.key".into(),
        },
        CheckViolation::CargoVersionSkew {
            crate_name: "serde".into(),
            occurrences: vec![CargoSkewOccurrence {
                member: "github/acme/repo".into(),
                requirement: "1.0".into(),
            }],
        },
        CheckViolation::CargoPatchShadowing {
            weave_config: path("/ws/Cargo.toml"),
            member_config: path("/ws/github/acme/repo/Cargo.toml"),
            registry: "crates-io".into(),
            crate_name: "serde".into(),
        },
        CheckViolation::MissingCanonicalClone {
            workweave: workweave(),
            repo: repo(),
            canonical_path: path("/ws/github/acme/repo"),
        },
        CheckViolation::UninitializedSubmodule {
            workweave: workweave(),
            repo: repo(),
            sub_kind: SubmoduleCommitKind::Fetched,
            empty_paths: vec!["vendor/dep".into()],
        },
        CheckViolation::UninitializedSubmodule {
            workweave: workweave(),
            repo: repo(),
            sub_kind: SubmoduleCommitKind::Unfetched,
            empty_paths: vec!["vendor/dep".into()],
        },
        CheckViolation::PhantomMergeDriver {
            repo: repo(),
            pattern: "rwv.lock".into(),
            driver: "rwv-nope".into(),
        },
        CheckViolation::StaleBranchRecord {
            project: project(),
            branches: vec!["gone".into()],
        },
    ]);
    v
}

// ---------------------------------------------------------------------------
// The other finding channel: `Issue`
// ---------------------------------------------------------------------------

/// One sample of every [`IssueKind`], the discriminant integration findings
/// travel under on `rwv doctor --json`'s `issues` array.
///
/// Same construction as [`corpus`] and for the same reason: a new kind stops
/// [`issue_kind_token`] compiling until a sample is added here.
pub fn issue_corpus() -> Vec<Issue> {
    [
        IssueKind::ToolMissing,
        IssueKind::ManagedFileMissing,
        IssueKind::ManagedFileDrift(path("/ws/projects/proj/go.work")),
        IssueKind::ManagedFileUserHeld,
        IssueKind::Surfacing,
        IssueKind::ConfigRejected,
        IssueKind::MalformedSettings,
        IssueKind::MemberIncompatibility(Box::new(MemberIncompatibility::new(
            &GoWork,
            &path("/ws/projects/proj/go.work"),
            Observed {
                key: "go",
                on_disk: "1.21",
                required: "1.23",
                required_by: "github/acme/repo/go.mod",
            },
        ))),
        IssueKind::DerivedStateStale,
        IssueKind::DisabledIntegrationArtifact,
        IssueKind::IntegrationFailed,
        IssueKind::CoreFinding,
    ]
    .into_iter()
    .map(|kind| Issue {
        source: IssueSource::integration("go-work"),
        severity: Severity::Warning,
        message: format!("sample finding for `{}`", kind.tag()).into(),
        kind,
        safe_to_fix: true,
    })
    .collect()
}

/// The wire tag one sample must arrive under, taken from [`IssueKind::tag`]
/// rather than retyped — the published tag and the token this compares it
/// against would otherwise be two spellings of one value.
///
/// The match is exhaustive for the same reason [`case_token`]'s is.
pub fn issue_kind_token(kind: &IssueKind) -> String {
    match kind {
        IssueKind::ToolMissing
        | IssueKind::ManagedFileMissing
        | IssueKind::ManagedFileDrift(_)
        | IssueKind::ManagedFileUserHeld
        | IssueKind::Surfacing
        | IssueKind::ConfigRejected
        | IssueKind::MalformedSettings
        | IssueKind::MemberIncompatibility(_)
        | IssueKind::DerivedStateStale
        | IssueKind::DisabledIntegrationArtifact
        | IssueKind::IntegrationFailed
        | IssueKind::CoreFinding => kind.tag().to_string(),
    }
}
