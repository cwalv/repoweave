//! Convention checks: orphaned clones, dangling refs, pins that disagree with their checkouts, record drift, working-tree drift, etc.
//!
//! `rwv doctor` builds a workspace-wide inventory from all projects, then runs
//! a series of checks. Integration check hooks are run separately.

use crate::git::RWV_MERGE_DRIVER_PREFIX;
use crate::integration::{IntegrationContextBase, Issue, IssueKind, IssueSource};
use crate::manifest::{
    LockFile, Manifest, Project, ProjectName, RepoKey, RepoPath, Role, WorkweaveId, WorkweaveName,
};
use crate::op_state::SavepointKey;
use crate::path_spelling::{CanonicalPath, WirePath};
use crate::reach::Reach;
use crate::refusal::{refusal, RefusalKind};
use crate::vcs::{CommitId, Holds, LeftBehind, PathStanding, ResolvedRevisionId, VcsError};
use crate::workspace::{project_dir, project_rel_path, projects_dir, PointerContent, Resolution};
use anyhow::Context;
use schemars::JsonSchema;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The kinds of convention violations `rwv doctor` can find.
///
/// Each variant carries enough data to produce a useful message.
/// Separating the description (this enum) from execution (the checker)
/// makes results testable without touching the filesystem.
#[derive(Debug, Clone)]
pub enum CheckViolation {
    /// A directory under a registry path not listed in any project's `rwv.toml`,
    /// or, in a workweave, not listed in that workweave's project's.
    OrphanedClone {
        path: RepoPath,
        workweave: Option<WorkweaveId>,
    },

    /// A VCS repo under a top-level directory that is neither a built-in
    /// registry segment nor named by any project manifest under the weave
    /// root — so it is not just unregistered, it sits somewhere
    /// [`crate::workspace::scan_repos_on_disk`] never looks, unlike
    /// [`OrphanedClone`](Self::OrphanedClone), which the same walk does
    /// reach.
    UnknownSegmentClone { path: RepoPath },

    /// An `rwv.toml` entry pointing to a path not present on disk.
    DanglingReference {
        project: ProjectName,
        repo: RepoPath,
        /// The path the entry's URL places it at, when a clone of that remote
        /// stands there and no entry of the project names the path: the
        /// entry's checkout, moved to its placement ahead of `rwv member place`.
        clone_at_placement: Option<RepoPath>,
    },

    /// A member checkout whose tracked regular files do not hold the
    /// permissions its role asks for: writable in a `reference` member, or
    /// read-only in any other. `files` counts them.
    MemberPermissions {
        /// `None` for the primary weave.
        workweave: Option<WorkweaveId>,
        repo: RepoPath,
        kind: PermissionsKind,
        files: usize,
    },

    /// A canonical clone of the primary that some projects listing it declare
    /// `reference` and others do not. Its files hold the role other than
    /// `reference`, so the projects declaring `reference` get a writable clone.
    RoleDisagreement {
        repo: RepoPath,
        /// Every project listing the clone, with the role it declares.
        roles: Vec<(ProjectName, Role)>,
    },

    /// A member two projects list, whose live weave branches record
    /// different `history` for it.
    HistoryDisagreement {
        repo: RepoPath,
        /// Every live weave branch recording a `history` for the member.
        histories: Vec<crate::alignment::RecordedHistory>,
    },

    /// A member's checkout does not stand at the commit a project's lock pins
    /// for it, or the lock pins it at no commit that can be stood at.
    ///
    /// Raised for an entry the *resolved* lock carries, for a manifest member
    /// the raw lock has no entry for, and for an entry the clone cannot
    /// resolve. An entry whose repo is absent from disk is dropped before the
    /// scan runs and is reported by [`run_check_locked`] instead; both
    /// surfaces name the same two revisions in the same spelling for every
    /// entry both of them see.
    Pin {
        project: ProjectName,
        repo: RepoPath,
        sub_kind: PinKind,
        /// The commit the lock pins, for the sub-kinds that compare it with
        /// the checkout's.
        locked: Option<ResolvedRevisionId>,
        /// The commit the checkout is at, for the same sub-kinds.
        actual: Option<ResolvedRevisionId>,
        /// The commits only the checkout holds, for `unpinned`.
        listed: Vec<String>,
        /// The checked-out branch is a feature whose landing records the
        /// member's tip, the checkout on a branch, so `rwv land` pins what
        /// it holds.
        landing_records: bool,
    },

    /// A workweave without the worktree a member its `rwv.lock` pins needs —
    /// nothing at the slot, or a symlink there — or, for [`DriftKind::Extra`],
    /// a checkout the lock still names and the manifest no longer does.
    WorkweaveDrift {
        /// `None` for the canonical clone in the primary weave, which only
        /// [`DriftKind::Extra`] reports.
        workweave: Option<WorkweaveId>,
        kind: DriftKind,
        repo: RepoPath,
        /// Where the member's checkout is, or would be.
        dir: PathBuf,
    },

    /// What the VCS records for a repo's paths does not match its HEAD tree: stale entries a
    /// shared-ref advance from a sibling worktree left, or staged changes.
    RecordDrift {
        /// `None` for repos in the primary weave.
        workweave: Option<WorkweaveId>,
        repo: RepoPath,
        kind: RecordDriftKind,
        moved: Option<MovedUnder>,
    },

    /// A git repo's working-tree files do not match its HEAD tree: stale files
    /// a shared-ref advance from a sibling worktree left, or edits.
    WorkingTreeDrift {
        workweave: Option<WorkweaveId>,
        repo: RepoPath,
        kind: WorkingTreeDriftKind,
        moved: Option<MovedUnder>,
    },

    /// A project repo's lock merge driver is not set up as this release sets
    /// it up. Every verb that writes the project repo or its lock refuses the
    /// same state.
    MissingLockMergeDriver {
        project: ProjectName,
        sub_kind: MissingLockMergeDriverKind,
    },

    /// Reading a project repo's lock merge driver setup failed, so it is
    /// neither confirmed nor reported missing.
    LockMergeDriverUnreadable { project: ProjectName, error: String },

    /// A member's clone in the primary weave holds a working copy, and its
    /// repository is recorded as having none, so the VCS refuses every
    /// command there that needs one. `--fix` records that it has one.
    MarkedBare { repo: RepoKey, clone: PathBuf },

    /// A repo present under a registry directory whose HEAD `rwv doctor` could
    /// not read. Every freshness comparison for that repo is unevaluated, so
    /// suppressing it would leave the repo looking healthy.
    HeadUnreadable { repo: RepoPath, error: String },

    /// The `projects/` directory exists but `rwv doctor` could not list it —
    /// a permissions problem, most plausibly. Every project under it is
    /// invisible to this scan, which without this finding reads the same as
    /// a workspace that genuinely has none.
    ProjectsDirUnreadable { path: PathBuf, error: String },

    /// A directory under `projects/` holding no `rwv.toml` at any depth below
    /// it. It is not a project and contains none, so every enumeration walks
    /// past it in silence — which is what an operator who created it by hand
    /// reads as rwv having accepted it. `--fix` removes one that holds
    /// nothing at all.
    ProjectlessDir {
        dir: PathBuf,
        /// How many entries the directory holds directly.
        entry_count: usize,
        /// The first of their names, in order.
        first_entries: Vec<String>,
    },

    /// The weave's trash holds trees a removal moved out of their paths and
    /// was killed before deleting. `--fix` deletes them.
    AbandonedTrash { trash: PathBuf, trees: Vec<PathBuf> },

    /// A directory under `projects/` that holds an `rwv.toml` but whose path
    /// relative to `projects/` is not a name [`ProjectName::new`] accepts.
    /// The manifest is there and no verb can address it, because every verb
    /// takes the name through the validator first.
    ///
    /// Raised whatever `--project` narrows to: the derived name is one the
    /// validator refuses, so it can never equal a scope, and a scope filter
    /// would silence it everywhere instead of narrowing it.
    UnnameableProject {
        dir: PathBuf,
        derived: String,
        error: String,
    },

    /// A key of `rwv.toml` this release does not know, read as absent because
    /// `ignore-if-unknown` lists it. Report-only: a newer rwv wrote it, or the
    /// list names a typo, which only an edit of the file corrects.
    IgnoredManifestKey {
        project: ProjectName,
        key: crate::manifest::UnknownKey,
    },

    /// An `ignore-if-unknown` entry naming a key this release reads: an older
    /// release that reads the list ignores the key. Report-only: the next
    /// write of `rwv.toml` removes the entry.
    ListedKnownKey {
        project: ProjectName,
        entry: String,
        key: String,
    },

    /// `.rwv-active` names a project whose `projects/<name>/` directory does
    /// not exist on disk. Any action verb that reads the active project will
    /// fail with a confusing downstream error. Auto-fixable: clear
    /// `.rwv-active` (or prompt to pick from existing projects under
    /// `--fix`).
    DanglingActiveProject {
        /// The project name recorded in `.rwv-active`.
        project: ProjectName,
        /// The `projects/` directory that does not exist on disk.
        missing_dir: PathBuf,
    },

    /// The primary's `.rwv-active` is empty, unreadable, or holds text that is
    /// not a project name. A verb that falls through to the pointer refuses on
    /// it. Auto-fixable: the file selects nothing, so removing it loses
    /// nothing.
    UnreadableActiveProject {
        /// The `.rwv-active` file.
        path: PathBuf,
        /// What is wrong with what it holds.
        detail: String,
    },

    /// A weave root carries BOTH `.rwv-active` and `.rwv-workweave`.
    ///
    /// The two files name the same fact — which project this tree belongs to
    /// — and are mutually exclusive by design, occupying one tier of the
    /// resolution chain rather than two: a primary root carries the pointer,
    /// a workweave root carries the marker. A tree holding both holds two
    /// copies of its own identity with nothing keeping them in agreement.
    ///
    /// Fixability turns on evidence held OUTSIDE the tree, because the two
    /// files are themselves the ambiguity — see
    /// [`WeaveRootIdentityConflictKind`].
    WeaveRootIdentityConflict {
        /// The weave root carrying both files.
        root: PathBuf,
        /// The project named by `.rwv-active`, when that file is non-empty.
        /// `None` for an empty or unreadable pointer, which is still a
        /// present file and still a conflict.
        pointer_project: Option<ProjectName>,
        /// Whether anything outside the tree settles its identity.
        sub_kind: WeaveRootIdentityConflictKind<PathBuf>,
    },

    /// A workspace that may hold an operation cannot be read: an index that
    /// does not parse, a directory a record or registration names that is
    /// not there, or a record that names no operation this rwv reads. While
    /// it stands, `--fix` drops no starting state that no readable record claims,
    /// prunes no registration in it, and leaves every lease and claim it
    /// may own; `line` is what ends it.
    UnreadableHolder {
        why: String,
        line: String,
        /// Whether starting states no readable record claims stand, kept for it.
        withholds: bool,
        unreadable_index_of: Option<ProjectName>,
    },

    /// State an earlier release wrote, which `rwv doctor --migrate` migrates,
    /// or older than any arm migrates.
    Unmigrated { site: crate::migrate::Unmigrated },

    /// A workweave index that exists but does not parse, so nothing derived from it is evaluated: the
    /// recorded placements.
    ///
    /// Reported so the state names itself. Without it every marker-bearing
    /// workweave in the project reads as
    /// [`UnregisteredWorkweave`](WorkweaveTreeIntegrityKind::UnregisteredWorkweave)
    /// — a finding whose repair reads the same file and dies on the same
    /// parse error, so the operator is handed a remedy that cannot run.
    ///
    /// No repair: the file is either hand-edited or truncated by a crashed
    /// writer, and rwv cannot tell which entries a corrupt one meant to hold.
    /// rwv's record of the generations it accepted for a project is present
    /// and does not parse as that record.
    ///
    /// Absence is not this: a weave that has never stamped has nothing to
    /// record, and the axes reading it are right to stay quiet. Bytes that are
    /// there and are not the record are different in kind — the managed-file
    /// drift and derived-state staleness checks both decide from it, both read
    /// an unparseable one as "nothing is attested", and both then report
    /// nothing. Without this finding that silence is indistinguishable from a
    /// clean project, including for files that had already drifted.
    ///
    /// No repair: rebuilding the record means re-deriving the generated files
    /// and attesting whatever results, and what was accepted before is exactly
    /// what has been lost, so nothing here can check one against the other.
    UnreadableOwnedState {
        /// The project whose record does not parse.
        project: ProjectName,
        /// Absolute path to the record.
        state_path: PathBuf,
        /// Rendered read/parse error.
        error: String,
        /// Whether `project` is the project the scanned root presents.
        /// `rwv materialize` takes no project argument — it acts on
        /// whichever project that is — so the remedy differs when it is not.
        active: bool,
        /// A newer rwv wrote it: the remedy is the upgrade, and rebuilding
        /// would discard what that rwv recorded.
        newer: bool,
    },

    UnreadableWorkweaveIndex {
        /// The project whose index does not parse.
        project: ProjectName,
        /// Absolute path to the index file.
        index_path: PathBuf,
        /// Rendered read/parse error chain.
        error: String,
        sub_kind: UnreadableIndexKind,
    },

    /// A project directory exists but does not load: either its `rwv.toml`
    /// or its `rwv.lock` failed to parse.
    ///
    /// Reported as an `Error`-severity violation so the operator is not
    /// left with zero violations (i.e. an apparent "clean" result) for a
    /// project rwv cannot see into. The remedy differs between the two files,
    /// so `message` carries the one the failing loader minted rather than this
    /// variant naming either.
    UnparseableProject {
        /// Relative project path (e.g. `my-app`, `org/repo`).
        project: ProjectName,
        /// Absolute path to the project's `rwv.toml`. Locates the project;
        /// the file that failed is named in `message` and is not always
        /// this one.
        manifest_path: PathBuf,
        /// Rendered error chain, remedy included. Free-form: no structured
        /// parse-error type survives to this boundary.
        message: String,
        /// Whether the file failed for keys an earlier release wrote.
        sub_kind: UnparseableProjectKind,
    },

    /// A `.rwv-workweave` marker tree anomaly: dangling parent, chain anomaly,
    /// unregistered directory, or foreign-primary marker.
    ///
    /// Whether `--fix` acts turns on the sub-kind, and the sub-kinds that
    /// carry no repair carry none because choosing one needs operator input.
    WorkweaveTreeIntegrity {
        /// Absolute path to the workweave directory (or the marker file for
        /// file-level violations).
        workweave_dir: PathBuf,
        /// Discriminator for the specific anomaly detected.
        sub_kind: WorkweaveTreeIntegrityKind<PathBuf>,
    },

    /// A provenance violation: where a member's url, remote or path disagrees
    /// with what the manifest says of it.
    ///
    /// The `remote-url-mismatch` case needs the operator to decide whether
    /// the manifest or the remote is the source of truth; reference-role
    /// repos may intentionally diverge.
    Provenance {
        /// The project the affected repo belongs to.
        project: ProjectName,
        /// Manifest-relative path to the affected repo.
        repo: RepoPath,
        /// Discriminator for the specific provenance anomaly.
        sub_kind: ProvenanceKind,
    },

    /// A clone-topology violation: one of the manifest repos is on disk in a
    /// shape that breaks tier-0 invariants from
    /// `docs/explanation/joints/clone-topology.md`.
    ///
    /// All four sub-kinds are silent for every higher-tier `rwv doctor`
    /// check (those operate on revisions and content; this one operates on
    /// the physical object-store topology).
    CloneTopology {
        /// Absolute path of the workspace that exhibits the violation. For
        /// `WeaveCloneIsWorktree` and `DisconnectedWeaveClone`, this is the
        /// canonical slot `<weave>/<repo_path>`. For `StandaloneInWorkweave`
        /// and `WrongParentWorktree`, this is the offending workweave
        /// checkout `<workweave>/<repo_path>`.
        workspace_path: PathBuf,
        /// Manifest-relative repo path involved in the violation.
        repo: RepoPath,
        /// Discriminator for the specific topology violation.
        sub_kind: CloneTopologyKind<PathBuf>,
    },
    /// A member's checkout is not where the checked-out branch of its
    /// workspace says it should be.
    Alignment {
        /// Absolute path to the checkout.
        repo_path: PathBuf,
        /// The project whose workspace the checkout belongs to.
        project: ProjectName,
        sub_kind: AlignmentKind,
        /// The branch the checkout is on, where it is on one.
        branch: Option<String>,
        /// The commits listed beneath the state: those only the checkout holds.
        listed: Vec<String>,
        /// What the state's first choice runs, as `rwv status` prints it.
        next: Option<NextChoice>,
    },
    /// A worktree registration in a repo that no longer leads to a
    /// worktree: its directory is gone, stands without its link back to the
    /// repo, or moved. [`RegistrationDirectoryKind`] says which.
    StaleCheckoutRegistration {
        /// The workweave the *registering* repo (the one that holds the
        /// stale `.git/worktrees/` entry) lives in; `None` when it is in the
        /// primary weave.
        workweave: Option<WorkweaveId>,
        /// The registering repo's manifest-relative path.
        repo: RepoPath,
        /// Absolute path of the registered worktree, as recorded in the
        /// VCS's worktree list.
        worktree_path: PathBuf,
        /// The workweave whose recorded directory holds the registered path,
        /// for [`RegistrationDirectoryKind::WorkweaveDirectoryGone`].
        recorded_in: Option<WorkweaveId>,
        /// Where the checkout the registration records now stands, for
        /// [`RegistrationDirectoryKind::DirectoryMoved`].
        stands_at: Option<PathBuf>,
        sub_kind: RegistrationDirectoryKind,
    },

    /// A `.rwv-op` file is present at a workspace root. Reports the file's
    /// age, the path, and the verb that started the op so the operator can
    /// inspect, resume, or roll back (`rwv abort`). **Never auto-fixed**:
    /// another terminal may be mid-conflict-resolution; rwv has no daemon to
    /// know which workspace the op-state legitimately belongs to.
    OpStopped {
        /// Absolute path to the workspace dir that holds the `.rwv-op` file.
        workspace_dir: PathBuf,
        /// The verb that started the stalled op. `--continue` only resumes
        /// under the verb that started the op, so a report that omitted it
        /// could only guess which command to name.
        verb: crate::op_state::OpVerb,
        /// Raw `started_at` string from the op-state file (RFC3339 UTC),
        /// preserved verbatim so the operator sees the same value
        /// `op_state::read_owner` would.
        started_at: String,
        /// The op is stopped at the check of a text merge of `rwv.toml`,
        /// which stands until `--continue --keep` settles it.
        manifest_unsettled: bool,
    },

    /// A `.rwv-op` file this rwv cannot read: not even the op it names
    /// parses, or another release's schema wrote it. Every verb that reads it
    /// refuses with the same token. While one stands no starting state whose op it
    /// may name is reported as orphaned, so `--fix` drops none of them.
    UnreadableOpRecord {
        /// Absolute path to the workspace dir that holds the `.rwv-op` file.
        workspace_dir: PathBuf,
        /// The refusal a verb reading it prints, naming the verb that ends
        /// the operation.
        error: String,
    },

    /// A `.rwv-op-lease` file whose recorded owner workspace has no matching
    /// `.rwv-op` with the same op id — the **structural dead-lease** case.
    ///
    /// Unlike [`CheckViolation::OpStopped`], this **is** auto-fixable: the classification
    /// is by *structural comparison* — the lease pointer resolves to no
    /// paired owner record (either because the owner file is gone or because
    /// it now belongs to a different op id). No wall-clock input; no timeout;
    /// no daemon-required liveness guess. Dropping a lease whose owner is
    /// provably absent unblocks the workspace without any risk of clobbering
    /// an in-flight op (there is no such op to clobber). See
    /// [`crate::op_state::detect_dead_lease`] for the classification.
    ///
    /// Reports the age of the lease as informational context (RFC3339 +
    /// humanized) so the operator can gauge how long the shared-state
    /// bookkeeping has been off — never as a decision input.
    DeadOpLease {
        /// Absolute path to the workspace dir that holds the dangling lease.
        workspace_dir: PathBuf,
        /// Op id recorded in the lease.
        op_id: String,
        /// Owner workspace the lease pointed at.
        recorded_owner: PathBuf,
        /// Discriminator for the specific dead-lease shape.
        sub_kind: DeadOpLeaseKind,
        /// RFC3339 UTC timestamp at which the lease was written (from the
        /// lease file's `created_at` field). `None` for old lease files
        /// written before this field was added. Observability-only.
        created_at: Option<String>,
    },

    /// A landing claim whose owner workspace is not here to read: on another
    /// mount, outside a sandbox, or deleted. Whether its op still stands
    /// cannot be told, so no landing takes it over; `--fix` releases it, the
    /// operator's word that the op is gone.
    ClaimOwnerUnreachable {
        /// The directory holding the claim file.
        claim_dir: PathBuf,
        /// Op id the claim names.
        op_id: String,
        /// Owner workspace the claim names.
        recorded_owner: PathBuf,
    },

    /// A landing claim, or a takeover guard beside one, holding bytes this rwv
    /// does not read: an rwv of another release wrote it, or it is corrupt.
    /// Never judged dead, so no landing takes it over; `--fix
    /// --release-unreadable-claims` releases it, the operator's word that no
    /// operation of another release holds it.
    ClaimUnreadable {
        file: PathBuf,
        /// The bytes it held when it was reported; the release removes it only
        /// while it still holds them.
        seen: Vec<u8>,
    },

    /// A fetch, workweave-index or owned-digest claim file on a filesystem
    /// with no advisory locks, held by a process on another host or by none
    /// this one can name. This host cannot tell whether it still runs, so no
    /// run takes it over; `--fix --release-unreachable-claims` releases it,
    /// the operator's word that the holder's host is gone.
    ClaimHolderUnreachable {
        file: PathBuf,
        /// What the file records about its holder when it was reported.
        held_by: String,
    },

    /// A create or remove of a linked checkout that stopped part way, its
    /// marker standing in the store's shared state with no live holder.
    /// `--fix` finishes one no operation keyed, as the marker says, keeping
    /// first as a restore point whatever was written there since; one whose HEAD
    /// moved is left. One a step of an operation keyed is that operation's
    /// own `--continue` or `rwv abort` to finish, and `--fix` leaves it.
    InterruptedCheckoutWrite {
        store: PathBuf,
        checkout: PathBuf,
        sub_kind: InterruptedCheckoutWriteKind,
        /// The VCS's own account of the step that failed, where one failed
        /// without a kill.
        failed: Option<String>,
        /// The operation a step of which the write is.
        op: Option<OpOfWrite>,
    },

    /// A checkout whose record of its moves was cleared and that holds no
    /// tracked edit, so its files are provably its tip's: `--fix` records it
    /// so, as does the next verb that leases its workspace.
    CheckoutUnrecordedClean {
        workweave: Option<WorkweaveId>,
        repo: RepoPath,
        dir: PathBuf,
    },

    /// A checkout another process is writing: a live rwv call holds it, the
    /// VCS process a killed call started still runs there, or the VCS's own
    /// in-use mark stands. Nothing writes it until that ends.
    CheckoutBusy {
        workweave: Option<WorkweaveId>,
        repo: RepoPath,
        dir: PathBuf,
        sub_kind: CheckoutBusyKind,
        /// What the holder runs, where rwv's marker names it.
        operation: Option<crate::vcs::Operation>,
        /// The process that holds it or still runs there.
        process: Option<u32>,
        /// The holder's host, where it is not this one.
        host: Option<String>,
    },

    /// A checkout an rwv write was cut short in, by a kill or a failed step,
    /// its marker standing with no process left to finish it. The verb that
    /// finishes it is named; a keyless one `--fix --abandon-interrupted`
    /// ends, leaving the checkout as it stands and keeping what it held.
    CheckoutInterrupted {
        workweave: Option<WorkweaveId>,
        repo: RepoPath,
        dir: PathBuf,
        sub_kind: CheckoutInterruptedKind,
        operation: crate::vcs::Operation,
        /// The operation the write is a step of, and the workspace that holds
        /// its record.
        op: Option<OpOfWrite>,
        /// The VCS's own account of the step that failed, where one failed
        /// without a kill.
        failed: Option<String>,
        /// The restore point an interrupted restore-point restore was putting back.
        restoring: Option<crate::vcs::BackupName>,
    },

    /// A landing claim, or a takeover guard beside one, that this rwv cannot
    /// read at all: a file this user may not read, or something that is not a
    /// file. Whose it is cannot be told and its bytes cannot be compared, so
    /// nothing in rwv releases it.
    ClaimUnopenable {
        file: PathBuf,
        /// Rendered read error.
        error: String,
    },

    /// Two recorded sibling identities that differ only by ASCII case fold.
    ///
    /// A portability lint over the record, not an identity equivalence:
    /// rwv holds the two as distinct names and keeps resolving them
    /// byte-exactly. What it reports is that a filesystem which folds case
    /// cannot hold both, so a clone or fetch of this weave onto macOS or
    /// Windows collides — which is why it fires on case-sensitive hosts too,
    /// where the pair is perfectly legal and nothing else would notice.
    ///
    /// Report-only, and deliberately: renaming a recorded identity is the
    /// operator's call, and on the host that raised the warning nothing is
    /// broken yet.
    ///
    /// Residue: an ASCII fold does not see non-ASCII confusables (`ß`/`SS`,
    /// precomposed against decomposed). Those are the same class one size
    /// down, and only a filesystem that folds them reports them.
    ConfusableSiblings {
        /// The namespace the two names share, as an operator would name it.
        parent: String,
        /// The two spellings, ordered so the pair reads the same however the
        /// scan happened to find it.
        first: String,
        second: String,
    },

    /// A `refs/rwv/pre-op/<op-id>` starting state whose op-id is not present
    /// in any `.rwv-op` file in this workspace tree. Sub-kind picks the
    /// classification — starting state tip reachable from current HEAD
    /// (redundant, safely droppable) vs unreachable (the starting state is
    /// the last pointer to discarded work; `--fix` converts it to a restore point).
    OrphanedStartingState {
        /// The workweave the holding repo lives in; `None` for the primary.
        workweave: Option<WorkweaveId>,
        /// The holding repo's manifest-relative path.
        repo: RepoPath,
        /// The key read from the starting state ref's trailing path component.
        key: SavepointKey,
        /// Safe-vs-live classification.
        sub_kind: OrphanedStartingStateKind,
    },

    /// The step records an operation filed in a store, where no operation
    /// record in this workspace tree names the operation: it was killed and
    /// its record discarded, so nothing will release them. `--fix` keeps each
    /// commit they hold that no branch reaches as a restore point, then releases
    /// them.
    OrphanedRecord {
        /// The workweave the holding repo lives in; `None` for the primary.
        workweave: Option<WorkweaveId>,
        /// The holding repo's manifest-relative path.
        repo: RepoPath,
        op: crate::op_state::OpId,
        /// The steps whose records stand, in order.
        steps: Vec<u32>,
    },

    /// A stop a checkout's record holds, which the checkout no longer stands
    /// at: the operator moved HEAD with git while the stop waited, so no verb
    /// continues it. `--fix` run in the checkout's own workspace releases the
    /// record; the restore points the operation kept stay in `rwv restore-point list`.
    EndedOutsideRecord {
        /// The workweave the checkout lives in; `None` for the primary.
        workweave: Option<WorkweaveId>,
        /// The checkout's manifest-relative path.
        repo: RepoPath,
        key: crate::vcs::RecordKey,
    },
    /// A carry's stop or interrupted write in a checkout names a restore point
    /// whose name the store no longer holds, while what it kept is still in
    /// the store, where nothing keeps it from being pruned. `--fix` names it
    /// again at the commit the carry recorded.
    UnanchoredRestorePoint {
        /// The workweave the checkout lives in; `None` for the primary.
        workweave: Option<WorkweaveId>,
        /// The checkout's manifest-relative path.
        repo: RepoPath,
        restore_points: Vec<crate::vcs::BackupName>,
    },

    /// A ref under the starting state namespace that no op id names. rwv filed
    /// none of it: a hand-made ref, a damaged name, or one written by a
    /// different rwv. `--fix --drop-unrecognized-refs` keeps what it points at as
    /// a restore point where no branch reaches it, then removes the ref.
    UnrecognizedStartingStateRef {
        /// The workweave the holding repo lives in; `None` for the primary.
        workweave: Option<WorkweaveId>,
        /// The holding repo's manifest-relative path.
        repo: RepoPath,
        /// The holding repo's directory on disk.
        holder: PathBuf,
        /// The reference, spelled as the VCS spells it.
        ref_name: String,
    },

    /// Version skew across cargo workspace members: the same crate name is
    /// required at different version-req strings by two or more members
    /// (post `workspace = true` indirection). Always **warning** severity
    /// and report-only — the observatory is informational; rwv cannot
    /// mandate versions across sovereign repos.
    CargoVersionSkew {
        /// The registry crate name (e.g. `serde`, `tokio`).
        crate_name: String,
        /// Per-member requirement strings, sorted for stable output.
        occurrences: Vec<crate::integrations::cargo_workspace::CargoSkewOccurrence>,
    },

    /// A member's `.cargo/config.toml` declares a `[patch.<registry>].<crate>`
    /// key that would silently defeat a weave-level entry for the same key
    /// (cargo's closest-config-wins per-key shadowing). Warning severity,
    /// report-only. Doubles as the mandatory precheck for derived-patch
    /// generation: cargo's mismatch diagnostic actively misleads (blames
    /// crates.io) when a patch silently doesn't apply, so surfacing the
    /// shadow at scan time preserves the operator's ability to diagnose the
    /// actual cause.
    CargoPatchShadowing {
        /// Weave-level file that carries the (would-be) inert patch entry.
        weave_config: PathBuf,
        /// Member-level `.cargo/config.toml` that wins (closest-wins per key).
        member_config: PathBuf,
        /// Registry sub-table name (typically `crates-io`; git-source
        /// patches use the git URL).
        registry: String,
        /// The specific crate name whose key collides.
        crate_name: String,
    },

    /// A workweave worktree whose canonical clone (the primary-weave clone it
    /// was linked from via `git worktree add`) no longer exists on disk.
    ///
    /// When the canonical clone directory is removed out-of-band, git commands
    /// in the dependent worktree fail silently or with opaque errors — in
    /// particular, `git diff-index HEAD` fails and the drift reading would
    /// misattribute the failure as `LiveEdits`. This variant surfaces the true
    /// root cause instead.
    ///
    /// Repair: `rwv update --project <p>` at the primary weave clones it again,
    /// and `rwv doctor --fix` there relinks this worktree. No auto-fix of the
    /// clone itself — doctor never clones (network stays behind explicit verbs).
    MissingCanonicalClone {
        /// This finding only fires for workweave worktrees, never for
        /// primary-weave repos.
        workweave: WorkweaveId,
        /// Manifest-relative path to the affected repo.
        repo: RepoPath,
        /// Absolute path of the canonical clone directory that is missing.
        canonical_path: PathBuf,
    },

    /// A member checkout in a workweave whose manifest entry does not opt
    /// out with `recurse-submodules = false` has a `.gitmodules` file, and one or
    /// more of its listed submodule paths that git does not decline are
    /// empty directories (or absent).
    ///
    /// Warning severity. Detection reads only local data. The paths are
    /// split by [`SubmoduleCommitKind`] into one finding per sub-kind.
    UninitializedSubmodule {
        workweave: WorkweaveId,
        /// Manifest-relative path to the repo that has uninitialized submodules.
        repo: RepoPath,
        sub_kind: SubmoduleCommitKind,
        /// Submodule paths (relative to the repo root) that are empty on disk.
        empty_paths: Vec<String>,
    },

    /// A `.gitattributes` line in a managed repo assigns an `rwv-`-prefixed
    /// merge driver that rwv does not define.
    ///
    /// The line reads like a working derived-content declaration and does
    /// nothing: git resolves `merge=<name>` through `merge.<name>.driver`
    /// config, and falls back to a textual 3-way merge — silently — when no
    /// config defines the name. The `rwv-` prefix is what makes this
    /// diagnosable rather than presumptuous: that namespace is rwv's, so a
    /// name inside it that rwv does not define is one nothing will ever
    /// define. Warning severity, report-only.
    PhantomMergeDriver {
        /// Manifest-relative path to the repo whose `.gitattributes` carries
        /// the line (a member repo, or `projects/<name>` for a project repo).
        repo: RepoPath,
        /// The path pattern the line assigns the driver to.
        pattern: String,
        /// The `rwv-`-prefixed driver name that resolves to nothing.
        driver: String,
    },
}

/// What `rwv doctor --fix` does about a finding.
/// The first choice an alignment state offers: its phrase, and each command
/// it runs against the workspace the checkout is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextChoice {
    phrase: String,
    run: Vec<crate::workspace::RunLine>,
}

impl NextChoice {
    pub fn at<'a>(workspace: &Path, phrase: &str, run: impl IntoIterator<Item = &'a str>) -> Self {
        Self {
            phrase: phrase.to_owned(),
            run: run
                .into_iter()
                .map(|command| crate::workspace::RunLine::at(workspace, command))
                .collect(),
        }
    }
}

impl std::fmt::Display for NextChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let commands = self
            .run
            .iter()
            .map(|line| format!("`{line}`"))
            .collect::<Vec<_>>()
            .join(", then ");
        write!(f, "{}: {commands}", self.phrase)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixDisposition {
    /// `--fix` repairs it with no further input.
    Auto,
    /// `--fix` repairs it only when the operator also passes this flag; bare
    /// `--fix` reports it and moves nothing.
    Consented(&'static str),
    /// `--fix` does not touch it; `rwv doctor --migrate` migrates it.
    Migrate,
    /// `--fix` does not touch it.
    ReportOnly,
}

impl CheckViolation {
    /// The one place that says which findings `rwv doctor --fix` repairs.
    ///
    /// The match is exhaustive down to the sub-kind, so a finding added
    /// without a disposition does not compile. Every other statement of the
    /// set — the `--fix` flag help, `rwv explain doctor`, and the per-`kind`
    /// entries in `docs/reference/doctor-findings.md` — is checked against
    /// this one rather than maintained beside it.
    ///
    /// Answering here is not the same as repairing here: an
    /// [`Auto`](FixDisposition::Auto) finding may be repaired by a workspace
    /// pass that runs before collection, in which case the finding is never
    /// raised at all.
    pub fn fix_disposition(&self) -> FixDisposition {
        use FixDisposition::{Auto, Consented, ReportOnly};
        match self {
            CheckViolation::OrphanedClone { .. }
            | CheckViolation::UnknownSegmentClone { .. }
            | CheckViolation::DanglingReference { .. }
            | CheckViolation::RoleDisagreement { .. }
            | CheckViolation::HistoryDisagreement { .. }
            | CheckViolation::OpStopped { .. }
            | CheckViolation::UnreadableOpRecord { .. }
            | CheckViolation::CargoVersionSkew { .. }
            | CheckViolation::CargoPatchShadowing { .. }
            | CheckViolation::MissingCanonicalClone { .. }
            | CheckViolation::LockMergeDriverUnreadable { .. }
            | CheckViolation::HeadUnreadable { .. }
            | CheckViolation::ProjectsDirUnreadable { .. }
            | CheckViolation::UnnameableProject { .. }
            | CheckViolation::IgnoredManifestKey { .. }
            | CheckViolation::ListedKnownKey { .. }
            | CheckViolation::UnreadableOwnedState { .. }
            | CheckViolation::PhantomMergeDriver { .. } => ReportOnly,

            CheckViolation::ProjectlessDir { .. } | CheckViolation::AbandonedTrash { .. } => Auto,

            CheckViolation::UnreadableWorkweaveIndex { sub_kind, .. } => sub_kind.fix_disposition(),

            CheckViolation::DanglingActiveProject { .. }
            | CheckViolation::UnreadableActiveProject { .. }
            | CheckViolation::DeadOpLease { .. }
            | CheckViolation::ClaimOwnerUnreachable { .. }
            | CheckViolation::MarkedBare { .. }
            | CheckViolation::MemberPermissions { .. } => Auto,

            CheckViolation::Unmigrated { site } => match site.sub_kind {
                crate::migrate::Earlier::Arm(_) => FixDisposition::Migrate,
                crate::migrate::Earlier::BelowFloor(_) => ReportOnly,
            },

            CheckViolation::ClaimUnreadable { .. } => Consented("--release-unreadable-claims"),
            CheckViolation::ClaimHolderUnreachable { .. } => {
                Consented("--release-unreachable-claims")
            }
            CheckViolation::ClaimUnopenable { .. } => ReportOnly,
            CheckViolation::InterruptedCheckoutWrite { sub_kind, .. } => sub_kind.fix_disposition(),
            CheckViolation::CheckoutBusy {
                sub_kind: CheckoutBusyKind::OtherHost,
                ..
            } => Consented("--release-unreachable-claims"),
            CheckViolation::CheckoutBusy { .. } => ReportOnly,
            CheckViolation::CheckoutUnrecordedClean { .. } => Auto,
            CheckViolation::CheckoutInterrupted { sub_kind, .. } => sub_kind.fix_disposition(),
            CheckViolation::UnreadableHolder { .. } => Consented("--forget-gone-workspace"),

            CheckViolation::UnparseableProject { sub_kind, .. } => sub_kind.fix_disposition(),
            CheckViolation::Pin { sub_kind, .. } => sub_kind.fix_disposition(),
            CheckViolation::MissingLockMergeDriver { sub_kind, .. } => sub_kind.fix_disposition(),
            CheckViolation::UninitializedSubmodule { sub_kind, .. } => match sub_kind {
                SubmoduleCommitKind::Fetched => Auto,
                SubmoduleCommitKind::Unfetched => ReportOnly,
            },
            CheckViolation::StaleCheckoutRegistration { sub_kind, .. } => match sub_kind {
                RegistrationDirectoryKind::DirectoryGone
                | RegistrationDirectoryKind::DirectoryMoved => Auto,
                RegistrationDirectoryKind::DirectoryStands
                | RegistrationDirectoryKind::WorkweaveDirectoryGone
                | RegistrationDirectoryKind::HeldByOperation => ReportOnly,
            },
            CheckViolation::WorkweaveDrift { kind, .. } => match kind {
                DriftKind::Missing | DriftKind::DanglingLink => Auto,
                DriftKind::MissingUnfetched | DriftKind::Extra => ReportOnly,
                DriftKind::DanglingLinkUnfetched => Consented("--abandon-lost-pins"),
            },
            CheckViolation::RecordDrift { kind, .. } => match kind {
                RecordDriftKind::SafeToFix => Auto,
                RecordDriftKind::LiveRecorded => ReportOnly,
            },
            CheckViolation::WorkingTreeDrift { kind, .. } => match kind {
                WorkingTreeDriftKind::SafeToFix => Auto,
                WorkingTreeDriftKind::LiveEdits => ReportOnly,
            },
            CheckViolation::WeaveRootIdentityConflict { sub_kind, .. } => match sub_kind {
                WeaveRootIdentityConflictKind::RegisteredWorkweave { .. } => Auto,
                WeaveRootIdentityConflictKind::MarkerUnverifiable { .. }
                | WeaveRootIdentityConflictKind::Unwitnessed { .. } => ReportOnly,
            },
            CheckViolation::WorkweaveTreeIntegrity { sub_kind, .. } => match sub_kind {
                WorkweaveTreeIntegrityKind::DanglingParent { .. }
                | WorkweaveTreeIntegrityKind::StaleRegistryEntry { .. }
                | WorkweaveTreeIntegrityKind::UnregisteredWorkweave { .. } => Auto,
                WorkweaveTreeIntegrityKind::ParentChainAnomaly { .. }
                | WorkweaveTreeIntegrityKind::UnregisteredDir
                | WorkweaveTreeIntegrityKind::ForeignPrimary { .. }
                | WorkweaveTreeIntegrityKind::ForeignPrimaryOtherWorkspace { .. }
                | WorkweaveTreeIntegrityKind::UnreadableMarker { .. }
                | WorkweaveTreeIntegrityKind::NestedWorkweaveDir { .. }
                | WorkweaveTreeIntegrityKind::MisnamedDir { .. } => ReportOnly,
                WorkweaveTreeIntegrityKind::DuplicateName { .. }
                | WorkweaveTreeIntegrityKind::UnfinishedDelete { .. } => Auto,
            },
            CheckViolation::Provenance { sub_kind, .. } => match sub_kind {
                ProvenanceKind::RemoteUrlMismatch { .. }
                | ProvenanceKind::RelativeRemote { .. }
                | ProvenanceKind::UnresolvableUrl { .. }
                | ProvenanceKind::PlacementDisagreement { .. } => ReportOnly,
            },
            CheckViolation::CloneTopology { sub_kind, .. } => match sub_kind {
                CloneTopologyKind::StandaloneInWorkweave { .. } => Auto,
                CloneTopologyKind::DisconnectedWeaveClone { .. }
                | CloneTopologyKind::WrongParentWorktree { .. }
                | CloneTopologyKind::WeaveCloneIsWorktree { .. } => ReportOnly,
            },
            CheckViolation::Alignment { sub_kind, .. } => sub_kind.fix_disposition(),
            CheckViolation::OrphanedStartingState { sub_kind, .. } => match sub_kind {
                OrphanedStartingStateKind::Redundant | OrphanedStartingStateKind::Live => Auto,
            },
            CheckViolation::OrphanedRecord { .. } => Auto,
            CheckViolation::EndedOutsideRecord { .. } => Auto,
            CheckViolation::UnrecognizedStartingStateRef { .. } => {
                Consented("--drop-unrecognized-refs")
            }
            CheckViolation::UnanchoredRestorePoint { .. } => Auto,
            CheckViolation::ConfusableSiblings { .. } => ReportOnly,
        }
    }

    /// The severity this violation carries toward `rwv doctor`'s exit code
    /// and toward the `Issue` it renders as in text output.
    ///
    /// Mirrors [`fix_disposition`](Self::fix_disposition) in shape: the one
    /// place the per-(kind, sub-kind) severity table lives, matched
    /// exhaustively down to sub-kind so a finding added without an entry
    /// here does not compile. `--json`'s `violations` array carries no
    /// severity field of its own — `docs/reference/doctor-findings.md`
    /// states the same table for a reader without this method.
    pub fn severity(&self) -> crate::integration::Severity {
        use crate::integration::Severity::{Error, Warning};
        match self {
            CheckViolation::OrphanedClone { .. }
            | CheckViolation::UnknownSegmentClone { .. }
            | CheckViolation::DanglingReference { .. }
            | CheckViolation::HeadUnreadable { .. }
            | CheckViolation::MarkedBare { .. }
            | CheckViolation::ProjectsDirUnreadable { .. }
            | CheckViolation::DanglingActiveProject { .. }
            | CheckViolation::UnreadableActiveProject { .. }
            | CheckViolation::WeaveRootIdentityConflict { .. }
            | CheckViolation::UnreadableWorkweaveIndex { .. }
            | CheckViolation::UnreadableOwnedState { .. }
            | CheckViolation::Unmigrated { .. }
            | CheckViolation::CloneTopology { .. }
            | CheckViolation::CheckoutInterrupted { .. } => Error,

            CheckViolation::MemberPermissions { .. }
            | CheckViolation::RoleDisagreement { .. }
            | CheckViolation::HistoryDisagreement { .. }
            | CheckViolation::RecordDrift { .. }
            | CheckViolation::WorkingTreeDrift { .. }
            | CheckViolation::MissingLockMergeDriver { .. }
            | CheckViolation::LockMergeDriverUnreadable { .. }
            | CheckViolation::ProjectlessDir { .. }
            | CheckViolation::AbandonedTrash { .. }
            | CheckViolation::UnnameableProject { .. }
            | CheckViolation::IgnoredManifestKey { .. }
            | CheckViolation::ListedKnownKey { .. }
            | CheckViolation::WorkweaveTreeIntegrity { .. }
            | CheckViolation::Alignment { .. }
            | CheckViolation::StaleCheckoutRegistration { .. }
            | CheckViolation::OpStopped { .. }
            | CheckViolation::UnreadableOpRecord { .. }
            | CheckViolation::DeadOpLease { .. }
            | CheckViolation::ClaimOwnerUnreachable { .. }
            | CheckViolation::ClaimUnreadable { .. }
            | CheckViolation::ClaimHolderUnreachable { .. }
            | CheckViolation::ClaimUnopenable { .. }
            | CheckViolation::CheckoutBusy { .. }
            | CheckViolation::CheckoutUnrecordedClean { .. }
            | CheckViolation::OrphanedStartingState { .. }
            | CheckViolation::OrphanedRecord { .. }
            | CheckViolation::EndedOutsideRecord { .. }
            | CheckViolation::UnrecognizedStartingStateRef { .. }
            | CheckViolation::UnanchoredRestorePoint { .. }
            | CheckViolation::ConfusableSiblings { .. }
            | CheckViolation::CargoVersionSkew { .. }
            | CheckViolation::CargoPatchShadowing { .. }
            | CheckViolation::MissingCanonicalClone { .. }
            | CheckViolation::UninitializedSubmodule { .. }
            | CheckViolation::PhantomMergeDriver { .. }
            | CheckViolation::UnreadableHolder { .. } => Warning,

            CheckViolation::UnparseableProject { sub_kind, .. } => sub_kind.severity(),
            CheckViolation::InterruptedCheckoutWrite { sub_kind, .. } => sub_kind.severity(),
            CheckViolation::Pin {
                sub_kind: PinKind::Unpinned,
                landing_records: true,
                ..
            } => crate::integration::Severity::Warning,
            CheckViolation::Pin { sub_kind, .. } => sub_kind.severity(),
            CheckViolation::WorkweaveDrift { kind, .. } => match kind {
                DriftKind::Extra => Warning,
                DriftKind::Missing
                | DriftKind::MissingUnfetched
                | DriftKind::DanglingLink
                | DriftKind::DanglingLinkUnfetched => Error,
            },
            CheckViolation::Provenance { sub_kind, .. } => match sub_kind {
                ProvenanceKind::RemoteUrlMismatch { .. }
                | ProvenanceKind::RelativeRemote { .. }
                | ProvenanceKind::PlacementDisagreement { .. } => Warning,
                ProvenanceKind::UnresolvableUrl { .. } => Error,
            },
        }
    }

    pub fn kind(&self) -> ViolationKind {
        match self {
            CheckViolation::OrphanedClone { .. } => ViolationKind::OrphanedClone,
            CheckViolation::UnknownSegmentClone { .. } => ViolationKind::UnknownSegmentClone,
            CheckViolation::DanglingReference { .. } => ViolationKind::DanglingReference,
            CheckViolation::MemberPermissions { .. } => ViolationKind::MemberPermissions,
            CheckViolation::RoleDisagreement { .. } => ViolationKind::RoleDisagreement,
            CheckViolation::HistoryDisagreement { .. } => ViolationKind::HistoryDisagreement,
            CheckViolation::Pin { .. } => ViolationKind::Pin,
            CheckViolation::WorkweaveDrift { .. } => ViolationKind::WorkweaveDrift,
            CheckViolation::RecordDrift { .. } => ViolationKind::RecordDrift,
            CheckViolation::WorkingTreeDrift { .. } => ViolationKind::WorkingTreeDrift,
            CheckViolation::MissingLockMergeDriver { .. } => ViolationKind::MissingLockMergeDriver,
            CheckViolation::LockMergeDriverUnreadable { .. } => {
                ViolationKind::LockMergeDriverUnreadable
            }
            CheckViolation::HeadUnreadable { .. } => ViolationKind::HeadUnreadable,
            CheckViolation::MarkedBare { .. } => ViolationKind::MarkedBare,
            CheckViolation::ProjectsDirUnreadable { .. } => ViolationKind::ProjectsDirUnreadable,
            CheckViolation::ProjectlessDir { .. } => ViolationKind::ProjectlessDir,
            CheckViolation::AbandonedTrash { .. } => ViolationKind::AbandonedTrash,
            CheckViolation::UnnameableProject { .. } => ViolationKind::UnnameableProject,
            CheckViolation::IgnoredManifestKey { .. } => ViolationKind::IgnoredManifestKey,
            CheckViolation::ListedKnownKey { .. } => ViolationKind::ListedKnownKey,
            CheckViolation::DanglingActiveProject { .. } => ViolationKind::DanglingActiveProject,
            CheckViolation::UnreadableActiveProject { .. } => {
                ViolationKind::UnreadableActiveProject
            }
            CheckViolation::WeaveRootIdentityConflict { .. } => {
                ViolationKind::WeaveRootIdentityConflict
            }
            CheckViolation::Unmigrated { .. } => ViolationKind::Unmigrated,
            CheckViolation::UnreadableHolder { .. } => ViolationKind::UnreadableHolder,
            CheckViolation::UnreadableOwnedState { .. } => ViolationKind::UnreadableOwnedState,
            CheckViolation::UnreadableWorkweaveIndex { .. } => {
                ViolationKind::UnreadableWorkweaveIndex
            }
            CheckViolation::UnparseableProject { .. } => ViolationKind::UnparseableProject,
            CheckViolation::WorkweaveTreeIntegrity { .. } => ViolationKind::WorkweaveTreeIntegrity,
            CheckViolation::Provenance { .. } => ViolationKind::Provenance,
            CheckViolation::CloneTopology { .. } => ViolationKind::CloneTopology,
            CheckViolation::Alignment { .. } => ViolationKind::Alignment,
            CheckViolation::StaleCheckoutRegistration { .. } => {
                ViolationKind::StaleCheckoutRegistration
            }
            CheckViolation::OpStopped { .. } => ViolationKind::OpStopped,
            CheckViolation::UnreadableOpRecord { .. } => ViolationKind::UnreadableOpRecord,
            CheckViolation::DeadOpLease { .. } => ViolationKind::DeadOpLease,
            CheckViolation::ClaimOwnerUnreachable { .. } => ViolationKind::ClaimOwnerUnreachable,
            CheckViolation::ClaimUnreadable { .. } => ViolationKind::ClaimUnreadable,
            CheckViolation::ClaimHolderUnreachable { .. } => ViolationKind::ClaimHolderUnreachable,
            CheckViolation::ClaimUnopenable { .. } => ViolationKind::ClaimUnopenable,
            CheckViolation::InterruptedCheckoutWrite { .. } => {
                ViolationKind::InterruptedCheckoutWrite
            }
            CheckViolation::CheckoutBusy { .. } => ViolationKind::CheckoutBusy,
            CheckViolation::CheckoutUnrecordedClean { .. } => {
                ViolationKind::CheckoutUnrecordedClean
            }
            CheckViolation::CheckoutInterrupted { .. } => ViolationKind::CheckoutInterrupted,
            CheckViolation::OrphanedStartingState { .. } => ViolationKind::OrphanedStartingState,
            CheckViolation::OrphanedRecord { .. } => ViolationKind::OrphanedRecord,
            CheckViolation::EndedOutsideRecord { .. } => ViolationKind::EndedOutsideRecord,
            CheckViolation::UnrecognizedStartingStateRef { .. } => {
                ViolationKind::UnrecognizedStartingStateRef
            }
            CheckViolation::UnanchoredRestorePoint { .. } => ViolationKind::UnanchoredRestorePoint,
            CheckViolation::ConfusableSiblings { .. } => ViolationKind::ConfusableSiblings,
            CheckViolation::CargoVersionSkew { .. } => ViolationKind::CargoVersionSkew,
            CheckViolation::CargoPatchShadowing { .. } => ViolationKind::CargoPatchShadowing,
            CheckViolation::MissingCanonicalClone { .. } => ViolationKind::MissingCanonicalClone,
            CheckViolation::UninitializedSubmodule { .. } => ViolationKind::UninitializedSubmodule,
            CheckViolation::PhantomMergeDriver { .. } => ViolationKind::PhantomMergeDriver,
        }
    }
}

/// Which [`CheckViolation`] variant a finding is, as the `kind` it carries in
/// `rwv doctor --json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ViolationKind {
    OrphanedClone,
    UnknownSegmentClone,
    DanglingReference,
    MemberPermissions,
    RoleDisagreement,
    HistoryDisagreement,
    Pin,
    WorkweaveDrift,
    RecordDrift,
    WorkingTreeDrift,
    MissingLockMergeDriver,
    LockMergeDriverUnreadable,
    HeadUnreadable,
    MarkedBare,
    ProjectsDirUnreadable,
    ProjectlessDir,
    AbandonedTrash,
    UnnameableProject,
    IgnoredManifestKey,
    ListedKnownKey,
    DanglingActiveProject,
    UnreadableActiveProject,
    WeaveRootIdentityConflict,
    Unmigrated,
    UnreadableHolder,
    UnreadableOwnedState,
    UnreadableWorkweaveIndex,
    UnparseableProject,
    WorkweaveTreeIntegrity,
    Provenance,
    CloneTopology,
    Alignment,
    StaleCheckoutRegistration,
    OpStopped,
    UnreadableOpRecord,
    DeadOpLease,
    ClaimOwnerUnreachable,
    ClaimUnreadable,
    ClaimHolderUnreachable,
    ClaimUnopenable,
    InterruptedCheckoutWrite,
    CheckoutBusy,
    CheckoutUnrecordedClean,
    CheckoutInterrupted,
    OrphanedStartingState,
    OrphanedRecord,
    EndedOutsideRecord,
    UnrecognizedStartingStateRef,
    UnanchoredRestorePoint,
    ConfusableSiblings,
    CargoVersionSkew,
    CargoPatchShadowing,
    MissingCanonicalClone,
    UninitializedSubmodule,
    PhantomMergeDriver,
}

impl ViolationKind {
    pub const ALL: [Self; 55] = [
        Self::OrphanedClone,
        Self::UnknownSegmentClone,
        Self::DanglingReference,
        Self::MemberPermissions,
        Self::RoleDisagreement,
        Self::HistoryDisagreement,
        Self::Pin,
        Self::WorkweaveDrift,
        Self::RecordDrift,
        Self::WorkingTreeDrift,
        Self::MissingLockMergeDriver,
        Self::LockMergeDriverUnreadable,
        Self::HeadUnreadable,
        Self::MarkedBare,
        Self::ProjectsDirUnreadable,
        Self::ProjectlessDir,
        Self::AbandonedTrash,
        Self::UnnameableProject,
        Self::IgnoredManifestKey,
        Self::ListedKnownKey,
        Self::DanglingActiveProject,
        Self::UnreadableActiveProject,
        Self::WeaveRootIdentityConflict,
        Self::Unmigrated,
        Self::UnreadableHolder,
        Self::UnreadableOwnedState,
        Self::UnreadableWorkweaveIndex,
        Self::UnparseableProject,
        Self::WorkweaveTreeIntegrity,
        Self::Provenance,
        Self::CloneTopology,
        Self::Alignment,
        Self::StaleCheckoutRegistration,
        Self::OpStopped,
        Self::UnreadableOpRecord,
        Self::DeadOpLease,
        Self::ClaimOwnerUnreachable,
        Self::ClaimUnreadable,
        Self::ClaimHolderUnreachable,
        Self::ClaimUnopenable,
        Self::InterruptedCheckoutWrite,
        Self::CheckoutBusy,
        Self::CheckoutUnrecordedClean,
        Self::CheckoutInterrupted,
        Self::OrphanedStartingState,
        Self::OrphanedRecord,
        Self::EndedOutsideRecord,
        Self::UnrecognizedStartingStateRef,
        Self::UnanchoredRestorePoint,
        Self::ConfusableSiblings,
        Self::CargoVersionSkew,
        Self::CargoPatchShadowing,
        Self::MissingCanonicalClone,
        Self::UninitializedSubmodule,
        Self::PhantomMergeDriver,
    ];
}

impl std::fmt::Display for ViolationKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&crate::wire_token::wire_token(self))
    }
}

/// Classification of an orphaned starting state, controlling `--fix` policy.
#[derive(Debug, Serialize, JsonSchema, Clone)]
#[serde(rename_all = "kebab-case")]
pub enum OrphanedStartingStateKind {
    /// Every tip filed under the key, the checkout's and each branch's, is
    /// reached by a branch, so dropping the starting states loses no commit.
    Redundant,
    /// Some tip filed under the key is reached by no branch: a starting state
    /// is the last pointer to it. `--fix` keeps each such tip as a restore point,
    /// then drops the key's starting states.
    Live,
}

/// Why a project's workweave index did not read, controlling `--fix` policy.
#[derive(Debug, Serialize, JsonSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum UnreadableIndexKind {
    /// It does not parse, or it stands at the path an earlier release kept
    /// it at.
    Rebuildable,
    /// It names a field or a value this rwv does not know: a newer rwv wrote
    /// it, and rebuilding it would discard what that rwv recorded.
    Newer,
}

impl UnreadableIndexKind {
    pub fn fix_disposition(self) -> FixDisposition {
        match self {
            Self::Rebuildable => FixDisposition::Auto,
            Self::Newer => FixDisposition::ReportOnly,
        }
    }
}

/// Why a project directory did not load, controlling `--fix` policy.
#[derive(Debug, Serialize, JsonSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum UnparseableProjectKind {
    /// `rwv.toml` holds keys it does not take, and nothing else. `--fix`
    /// with `--drop-unknown-keys` removes them, keeping the checkout as a
    /// restore point first, and commits only that removal.
    UnknownKey,
    /// Anything else: a file that is not TOML, a value the schema does not
    /// take, or a lock that is not JSON. The file is the operator's to edit,
    /// or the lock's to regenerate.
    Malformed,
}

impl UnparseableProjectKind {
    pub const ALL: [Self; 2] = [Self::UnknownKey, Self::Malformed];

    pub fn severity(self) -> crate::integration::Severity {
        match self {
            Self::UnknownKey | Self::Malformed => crate::integration::Severity::Error,
        }
    }

    pub fn fix_disposition(self) -> FixDisposition {
        match self {
            Self::UnknownKey => FixDisposition::Consented("--drop-unknown-keys"),
            Self::Malformed => FixDisposition::ReportOnly,
        }
    }

    /// `failure`, a project that did not load, as the refusal its kind is:
    /// state a release wrote earlier as the refusal that names its migration,
    /// anything else judged `unparseable-project` `malformed`, listing the
    /// parser's words.
    pub(crate) fn refusal(
        failure: anyhow::Error,
        project: &crate::manifest::ProjectName,
        vcs: &dyn crate::vcs::Vcs,
    ) -> anyhow::Error {
        if crate::refusal::kind_of(&failure) == Some(crate::refusal::RefusalKind::Unmigrated) {
            return failure;
        }
        match Self::of(&failure) {
            Self::UnknownKey => failure,
            Self::Malformed => {
                let listing = format!("{failure:#}");
                crate::diagnosis::State::UnparseableProjectMalformed
                    .of(crate::workspace::project_rel_path(project))
                    .listing(listing.lines())
                    .judge(vcs)
                    .refused()
            }
        }
    }

    pub(crate) fn of(failure: &anyhow::Error) -> Self {
        if failure
            .chain()
            .any(|link| link.is::<crate::manifest::UnknownManifestKeys>())
        {
            Self::UnknownKey
        } else {
            Self::Malformed
        }
    }
}

/// How a member's pin stands against its checkout, or whether it has one.
#[derive(Debug, Serialize, JsonSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum PinKind {
    /// The lock has a file but no entry for the member.
    None,
    /// The lock pins a commit this clone cannot resolve.
    Unreachable,
    /// The checkout is at an ancestor of the pin.
    Behind,
    /// The checkout holds commits beyond the pin, each pushed or pinned by
    /// another project's live lock.
    Ahead,
    /// The checkout holds commits beyond the pin that nothing else holds.
    Unpinned,
    /// Neither the checkout nor the pin is an ancestor of the other.
    Diverged,
}

impl PinKind {
    pub const ALL: [Self; 6] = [
        Self::None,
        Self::Unreachable,
        Self::Behind,
        Self::Ahead,
        Self::Unpinned,
        Self::Diverged,
    ];

    pub fn severity(self) -> crate::integration::Severity {
        match self {
            Self::Ahead => crate::integration::Severity::Warning,
            Self::None | Self::Unreachable | Self::Behind | Self::Unpinned | Self::Diverged => {
                crate::integration::Severity::Error
            }
        }
    }

    pub fn fix_disposition(self) -> FixDisposition {
        FixDisposition::ReportOnly
    }

    pub fn entry(self) -> &'static str {
        match self {
            Self::None => {
                "The lock has no entry for a member the manifest lists. Only raised for a \
                 project that has a lock file; a project with no lock yet is a separate, \
                 unlocked state. **What to do:** `rwv member pin <repo> <rev> --commit` gives \
                 the member its pin, or `rwv update --remote --repo <repo> --commit` pins its \
                 upstream's tip. `rwv lock` gives a member no first pin."
            }
            Self::Unreachable => {
                "The lock pins a commit this clone cannot resolve: a lock written against \
                 history that was never fetched here. The entry is kept as a finding rather \
                 than dropped, because dropping it would leave the repo with no pin to \
                 compare against, which reads as healthy. **What to do:** `rwv fetch` brings \
                 in the history that may hold it, or `rwv member pin <repo> <rev>` pins a \
                 reachable commit if the lock is the stale side."
            }
            Self::Behind => {
                "The checkout is at an ancestor of its pin: the lock records commits the \
                 checkout lacks. **What to do:** `rwv update` moves the checkout to the pin, \
                 or `rwv member pin <repo> <rev>` with the checkout's commit pins it by \
                 name, moving the pin back."
            }
            Self::Ahead => {
                "The checkout holds commits beyond its pin, and each is pushed or pinned by \
                 another project's live lock: the ordinary state between committing and \
                 `rwv lock`, so `rwv doctor` warns and exits as it does for any warning. \
                 **What to do:** `rwv lock` records the checkout's commit."
            }
            Self::Unpinned => {
                "The checkout holds commits beyond its pin that no remote-tracking branch \
                 and no live lock reaches, listed: nothing but this checkout holds them. An \
                 error, except for an `owned` or `fork` member on a branch in a feature \
                 checked out, whose landing records the checkout's commit: there it is a \
                 warning. \
                 **What to do:** `rwv lock --commit` records them; in a feature, `rwv land` \
                 records them as it lands."
            }
            Self::Diverged => {
                "Neither the checkout nor its pin is an ancestor of the other. **What to \
                 do:** `rwv member pin <repo> <rev>` pins the checkout's commit, or another \
                 commit you choose, by name, or `rwv update` \
                 moves the checkout to the pin once its own commits are kept on a branch."
            }
        }
    }
}

/// How a member's checkout stands against where its workspace expects it.
#[derive(Debug, Serialize, JsonSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AlignmentKind {
    /// On a branch other than the expected one, and nothing it holds would be
    /// left on no other ref if it moved off.
    OnBranch,
    /// On a branch other than the expected one, holding commits no other
    /// branch, remote-tracking branch or restore point reaches.
    OnBranchWithStrayCommits,
    /// Detached where it is not expected to be, holding nothing a branch
    /// lacks.
    Detached,
    /// Detached, holding commits no branch or remote-tracking branch reaches.
    DetachedWithUnpushedCommits,
    /// The lock has no entry for the member and its expected branch is found
    /// nowhere.
    Unaligned,
    /// The project repo is on no branch, and its workspace was not made
    /// detached.
    ProjectDetached,
}

impl AlignmentKind {
    pub const ALL: [Self; 6] = [
        Self::OnBranch,
        Self::OnBranchWithStrayCommits,
        Self::Detached,
        Self::DetachedWithUnpushedCommits,
        Self::Unaligned,
        Self::ProjectDetached,
    ];

    pub fn severity(self) -> crate::integration::Severity {
        crate::integration::Severity::Warning
    }

    pub fn fix_disposition(self) -> FixDisposition {
        FixDisposition::ReportOnly
    }

    pub fn state(self) -> crate::diagnosis::State {
        use crate::diagnosis::State;
        match self {
            Self::OnBranch => State::AlignmentOnBranch,
            Self::OnBranchWithStrayCommits => State::AlignmentOnBranchWithStrayCommits,
            Self::Detached => State::AlignmentDetachedElsewhere,
            Self::DetachedWithUnpushedCommits => State::AlignmentDetachedUnpushed,
            Self::Unaligned => State::AlignmentUnaligned,
            Self::ProjectDetached => State::AlignmentProjectDetached,
        }
    }

    pub fn entry(self) -> &'static str {
        match self {
            Self::OnBranch => {
                "The checkout is on a branch the workspace does not expect, and moving it to \
                 the expected state leaves every commit it holds on some other ref. \
                 **What to do:** `rwv update`, which moves it."
            }
            Self::OnBranchWithStrayCommits => {
                "The checkout is on a branch the workspace does not expect, and it holds \
                 commits that no other branch, remote-tracking branch or restore point reaches, \
                 listed. `rwv update` leaves it. **What to do:** copy the commits onto the \
                 expected branch, or keep them on a branch of their own and run `rwv update`; \
                 the message names the command."
            }
            Self::Detached => {
                "The checkout is detached where the workspace expects it on a branch, or at \
                 another commit than its pin, and no commit reaches it that a branch lacks. \
                 **What to do:** `rwv update`, which returns it."
            }
            Self::DetachedWithUnpushedCommits => {
                "The checkout is detached and holds commits no branch or remote-tracking \
                 branch reaches, listed. `rwv update` leaves it. **What to do:** keep the \
                 commits on a branch, then run `rwv update`; the message names the command."
            }
            Self::Unaligned => {
                "The lock has no entry for the member and its expected branch exists \
                 nowhere, so it stays where it is. **What to do:** pin it at a commit you \
                 choose, or start its branch at one."
            }
            Self::ProjectDetached => {
                "The project repo's checkout is on no branch, and the workspace was not made \
                 detached, so no record says how its members should sit. The commits it \
                 holds that no branch reaches are listed. **What to do:** keep them on a \
                 branch if there are any, then switch the project repo back to a branch."
            }
        }
    }
}

/// Discriminator for [`CheckViolation::DeadOpLease`] findings. Both shapes
/// share the same `--fix` disposition (safe to remove the lease file) but
/// name distinct root causes so the human-facing message can be specific.
#[derive(Debug, Serialize, JsonSchema, Clone)]
#[serde(rename_all = "kebab-case")]
pub enum DeadOpLeaseKind {
    /// The recorded owner workspace has no `.rwv-op` file at all — either
    /// the owner workspace was deleted, or the owner record was
    /// hand-removed while the lease survived. The classical
    /// crash-between-acquire-and-mark shape.
    OwnerRecordAbsent,
    /// The recorded owner workspace has an `.rwv-op` file, but with a
    /// *different* op id than the lease references. The owner cleared and
    /// a new op started while this stale lease survived — the lease
    /// points at a completed op, not an in-flight one.
    OwnerOpIdMismatch {
        /// Op id of the record currently living at the owner workspace.
        owner_op_id: String,
    },
}

/// Which way a member's tracked files disagree with its role.
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionsKind {
    /// A `reference` member's tracked file carries a write bit.
    WritableReference,
    /// A tracked file of a member of any other role is not writable by its
    /// owner.
    ReadOnlyMember,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DriftKind {
    /// No checkout at the slot (nothing, or a link), and the canonical clone
    /// holds the pinned revision.
    Missing,
    /// No checkout at the slot (nothing, or a link), and the canonical clone
    /// does not hold the pinned
    /// revision, or is not on disk.
    MissingUnfetched,
    /// A checkout exists for a path `rwv.lock` names and the manifest does
    /// not: a member removed by hand from `rwv.toml`.
    Extra,
    /// A checkout at the slot whose link to the canonical clone names a git
    /// directory that is not there, so git cannot open it; the canonical
    /// clone holds what relinking it needs — its registration, the
    /// workweave's branch, or the pinned revision.
    DanglingLink,
    /// A checkout at the slot whose link dangles, and the canonical clone is
    /// not on disk, or holds neither the workweave's branch nor the pinned
    /// revision.
    DanglingLinkUnfetched,
}

/// Which write of a linked checkout stopped part way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum InterruptedCheckoutWriteKind {
    /// Making the checkout.
    Create,
    /// Removing it.
    Remove,
    /// Making it, as a step of an operation.
    CreateInAnOperation,
    /// Removing it, as a step of an operation.
    RemoveInAnOperation,
}

impl InterruptedCheckoutWriteKind {
    pub const ALL: [Self; 4] = [
        Self::Create,
        Self::Remove,
        Self::CreateInAnOperation,
        Self::RemoveInAnOperation,
    ];

    pub fn severity(self) -> crate::integration::Severity {
        crate::integration::Severity::Error
    }

    pub fn fix_disposition(self) -> FixDisposition {
        match self {
            Self::Create | Self::Remove => FixDisposition::Auto,
            Self::CreateInAnOperation | Self::RemoveInAnOperation => FixDisposition::ReportOnly,
        }
    }

    pub(crate) fn state(self) -> crate::diagnosis::State {
        use crate::diagnosis::State;
        match self {
            Self::Create | Self::CreateInAnOperation => State::InterruptedCheckoutWriteCreate,
            Self::Remove | Self::RemoveInAnOperation => State::InterruptedCheckoutWriteRemove,
        }
    }

    pub(crate) fn of(operation: crate::vcs::Operation, in_an_operation: bool) -> Option<Self> {
        match (operation, in_an_operation) {
            (crate::vcs::Operation::CreateCheckout, false) => Some(Self::Create),
            (crate::vcs::Operation::RemoveCheckout, false) => Some(Self::Remove),
            (crate::vcs::Operation::CreateCheckout, true) => Some(Self::CreateInAnOperation),
            (crate::vcs::Operation::RemoveCheckout, true) => Some(Self::RemoveInAnOperation),
            _ => None,
        }
    }

    pub fn entry(self) -> &'static str {
        match self {
            Self::Create => {
                "A create of a checkout stopped part way: rwv was killed, or the VCS failed, \
                 after the checkout was registered and before every file was written. Its \
                 marker stands in the store's shared state, and the path reads as no \
                 checkout any verb can use.\n\n\
                 **What to do:** `rwv doctor --fix`. It writes each file the create had not \
                 yet written and leaves every file that stands there as it is; anything there \
                 that differs from the commit the create was making is kept first as a \
                 restore point it names. A checkout whose HEAD has moved since the create started \
                 is left as it stands and reported again: the commit made there is not the \
                 create's to finish over."
            }
            Self::Remove => {
                "A remove of a checkout stopped part way: rwv was killed, or the VCS failed, \
                 after it kept the checkout's work and began deleting it. Its marker stands in \
                 the store's shared state.\n\n\
                 **What to do:** `rwv doctor --fix`. It finishes the removal, first keeping \
                 as a restore point it names anything written there since the remove kept its own. \
                 A checkout whose HEAD has moved since the remove started is left as it \
                 stands and reported again: a commit made there after the remove began is \
                 not the remove's to delete."
            }
            Self::CreateInAnOperation | Self::RemoveInAnOperation => {
                "A create or remove of a checkout that a step of an operation began stopped part \
                 way: rwv was killed, or the VCS failed, in the middle of it. Its marker names \
                 the operation, and the finding names it and the workspace that holds its \
                 record.\n\n\
                 **What to do:** that operation's own `--continue` or `rwv abort`, run in the \
                 workspace the finding names. Each first finishes the write by the per-path \
                 rule, keeping first as a restore point it names whatever was written there since; an \
                 abort then makes again any checkout the operation removed. `rwv doctor --fix` \
                 leaves it, from any workspace."
            }
        }
    }
}

/// What holds a checkout another process is writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CheckoutBusyKind {
    /// A live rwv call on this host.
    Rwv,
    /// An rwv call on a host this one cannot check.
    OtherHost,
    /// The VCS process a killed rwv call started, still running.
    LeftRunning,
    /// The VCS's own in-use mark.
    VcsMark,
}

impl CheckoutBusyKind {
    pub const ALL: [Self; 4] = [Self::Rwv, Self::OtherHost, Self::LeftRunning, Self::VcsMark];
}

/// Whose write a kill or a failed step cut short in a checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CheckoutInterruptedKind {
    /// No operation's: the verb that makes writes of its kind there finishes
    /// it, and `--fix --abandon-interrupted` ends it.
    Keyless,
    /// A step of an operation: only that operation's `--continue` or `rwv
    /// abort` finishes it.
    InAnOperation,
}

impl CheckoutInterruptedKind {
    pub const ALL: [Self; 2] = [Self::Keyless, Self::InAnOperation];

    pub fn fix_disposition(self) -> FixDisposition {
        match self {
            Self::Keyless => FixDisposition::Consented("--abandon-interrupted"),
            Self::InAnOperation => FixDisposition::ReportOnly,
        }
    }
}

/// The verbs that finish a write of `operation` a kill cut short, by the
/// recovery table; `op` where it is a step of an operation.
pub(crate) fn finishing_verbs(
    operation: crate::vcs::Operation,
    op: Option<&OpOfWrite>,
    restore: Option<&str>,
    checkout: &Path,
) -> String {
    use crate::vcs::Operation as O;
    if let Some(op) = op {
        return match &op.held_in {
            Some(workspace) => {
                let workspace = &crate::path_spelling::printed_path(workspace.as_str());
                format!(
                    "a step of operation {}, held in {}: its `{}` or `{}` finishes it",
                    op.id,
                    workspace.display(),
                    crate::op_state::resume_command_at(op.verb, workspace),
                    crate::op_state::abort_command_at(workspace)
                )
            }
            None => format!(
                "a step of operation {}, whose record no workspace of this weave holds",
                op.id
            ),
        };
    }
    let rwv = |args: &str| crate::workspace::rwv_line_for(checkout, args);
    let by = match operation {
        O::BringUp => format!(
            "any verb that brings up checkouts (`{}`, `{}`, `{}`, `{}`, `{}`, `{}`) finishes it, \
             as does `{}`",
            rwv("sync"),
            rwv("land"),
            rwv("pull"),
            rwv("switch"),
            rwv("update"),
            rwv("lock --commit"),
            rwv("doctor --fix"),
        ),
        O::Advance | O::Switch | O::Detach => format!(
            "`{}`, or aligning outside an operation (`{}`), finishes it",
            rwv("switch"),
            rwv("update"),
        ),
        O::Commit => format!("`{}` finishes it", rwv("lock --commit")),
        O::Carry => format!(
            "`{}` finishes it",
            crate::consent_lines::merge_edited_drift(checkout)
        ),
        O::SetAside => format!(
            "`{}` finishes it",
            crate::consent_lines::set_aside_edited_drift(checkout)
        ),
        O::RestoreBackup => match restore {
            Some(command) => format!("`{command}` finishes it"),
            None => format!(
                "the same `{}`, run again, finishes it",
                rwv("restore-point restore")
            ),
        },
        _ => "the verb that began it, run again, finishes it".to_owned(),
    };
    with_abandon(&by, checkout)
}

fn with_abandon(by: &str, checkout: &Path) -> String {
    format!(
        "{by}; `{}` ends it instead, leaving the checkout as it stands and keeping what it \
         held as a restore point",
        crate::workspace::rwv_line_for(checkout, "doctor --fix --abandon-interrupted")
    )
}

/// What a checkout another process is writing reads as, and what to do.
pub(crate) fn busy_text(
    dir: &Path,
    sub_kind: CheckoutBusyKind,
    operation: Option<crate::vcs::Operation>,
    process: Option<u32>,
    host: Option<&str>,
) -> String {
    let what = operation.map_or_else(
        || "an rwv call".to_owned(),
        |o| format!("a {} ", crate::wire_token::wire_token(&o)) + "write",
    );
    let pid = process.map_or_else(String::new, |p| p.to_string());
    match sub_kind {
        CheckoutBusyKind::Rwv => format!(
            "{what} by process {pid} is running in {}; run this again when it ends",
            dir.display()
        ),
        CheckoutBusyKind::OtherHost => format!(
            "{what} by process {pid} on {} holds {}, a host this one cannot check; rerun from \
             that host, or, if it is gone, `{}` releases it",
            host.unwrap_or("another host"),
            dir.display(),
            crate::consent_lines::release_unreachable_claims(dir)
        ),
        CheckoutBusyKind::LeftRunning => format!(
            "{what} was cut short, and the VCS process it started ({pid}) still runs in {}; \
             run this again when it ends",
            dir.display()
        ),
        CheckoutBusyKind::VcsMark => format!(
            "the VCS's in-use mark stands in {}; remove it once no VCS command runs there, \
             then run the same command",
            dir.display()
        ),
    }
}

/// What the checkout at `dir`, written by `by`, reads as, and what to do.
pub(crate) fn busy_by_text(dir: &Path, by: &crate::vcs::BusyBy) -> String {
    let (sub_kind, operation, process, host) = busy_parts(by);
    busy_text(dir, sub_kind, operation, process, host.as_deref())
}

fn busy_parts(
    by: &crate::vcs::BusyBy,
) -> (
    CheckoutBusyKind,
    Option<crate::vcs::Operation>,
    Option<u32>,
    Option<String>,
) {
    match by {
        crate::vcs::BusyBy::Rwv { operation, holder } => (
            match holder.reachable {
                true => CheckoutBusyKind::Rwv,
                false => CheckoutBusyKind::OtherHost,
            },
            Some(*operation),
            Some(holder.pid),
            (!holder.reachable).then(|| holder.host.clone()),
        ),
        crate::vcs::BusyBy::LeftRunning { operation, process } => (
            CheckoutBusyKind::LeftRunning,
            Some(*operation),
            Some(*process),
            None,
        ),
        crate::vcs::BusyBy::VcsMark => (CheckoutBusyKind::VcsMark, None, None, None),
    }
}

/// The restore-point restore an interrupted one names, as the operands of the
/// `rwv restore-point restore` that finishes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize, JsonSchema)]
pub struct RestoringRestorePoint {
    /// The repo, by its workspace-relative path, as `rwv restore-point restore`
    /// takes it.
    pub path: String,
    /// The restore point, as `rwv restore-point list` names it.
    pub restore_point: String,
}

/// What a checkout an rwv write was cut short in reads as, and the verbs
/// that end it.
pub(crate) fn interrupted_text(
    operation: crate::vcs::Operation,
    op: Option<&OpOfWrite>,
    failed: Option<&str>,
    restore: Option<&str>,
    checkout: &Path,
) -> String {
    let failed = failed
        .map(|said| format!(" (the VCS said: {})", said.trim()))
        .unwrap_or_default();
    format!(
        "a {} write was cut short there{failed}; {}",
        crate::wire_token::wire_token(&operation),
        finishing_verbs(operation, op, restore, checkout)
    )
}

/// The command that finishes an interrupted restore of restore point `name` in the
/// checkout at `dir`, the repo `repo` of the workspace `dir` is in.
pub(crate) fn restore_command(dir: &Path, repo: &str, name: &crate::vcs::BackupName) -> String {
    let depth = repo.split('/').filter(|c| !c.is_empty()).count();
    let root = dir.ancestors().nth(depth).unwrap_or(dir);
    format!(
        "rwv -C {} restore-point restore {repo} {name}",
        crate::workspace::quoted(&crate::path_spelling::plain_path(root))
    )
}

/// What holds a checkout: another process writing it, or an rwv write cut
/// short there.
pub(crate) enum Hold {
    Busy {
        sub_kind: CheckoutBusyKind,
        operation: Option<crate::vcs::Operation>,
        process: Option<u32>,
        host: Option<String>,
    },
    Interrupted {
        sub_kind: CheckoutInterruptedKind,
        operation: crate::vcs::Operation,
        op: Option<OpOfWrite>,
        failed: Option<String>,
        restoring: Option<crate::vcs::BackupName>,
    },
}

impl Hold {
    /// The restore-point restore an interrupted one was putting back, in the repo
    /// `repo`.
    pub(crate) fn restoring(&self, repo: &str) -> Option<RestoringRestorePoint> {
        match self {
            Hold::Interrupted {
                restoring: Some(name),
                ..
            } => Some(RestoringRestorePoint {
                path: repo.to_owned(),
                restore_point: name.to_string(),
            }),
            _ => None,
        }
    }

    /// The state's name and what it says of the checkout at `dir`, the repo
    /// `repo` of its workspace.
    pub(crate) fn text(&self, dir: &Path, repo: &str) -> (&'static str, String) {
        match self {
            Hold::Busy {
                sub_kind,
                operation,
                process,
                host,
            } => (
                "busy",
                busy_text(dir, *sub_kind, *operation, *process, host.as_deref()),
            ),
            Hold::Interrupted {
                operation,
                op,
                failed,
                restoring,
                ..
            } => (
                "interrupted",
                interrupted_text(
                    *operation,
                    op.as_ref(),
                    failed.as_deref(),
                    restoring
                        .as_ref()
                        .map(|name| restore_command(dir, repo, name))
                        .as_deref(),
                    dir,
                ),
            ),
        }
    }
}

/// What holds the checkout at `dir` of the weave at `primary`; `None` where
/// nothing does.
pub(crate) fn read_hold(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    primary: &Path,
    dir: &Path,
) -> Option<Hold> {
    let view = views.checkout(vcs, dir).ok()?;
    if let Some(busy) = &view.busy {
        let (sub_kind, operation, process, host) = busy_parts(&busy.by);
        return Some(Hold::Busy {
            sub_kind,
            operation,
            process,
            host,
        });
    }
    let interrupted = view
        .interrupted
        .clone()
        .filter(|i| InterruptedCheckoutWriteKind::of(i.operation, false).is_none())?;
    let op = match &interrupted.key {
        Some(crate::vcs::RecordKey::Op { op, .. }) => Some(op_of_write(views, primary, op.clone())),
        _ => None,
    };
    Some(Hold::Interrupted {
        sub_kind: match op {
            Some(_) => CheckoutInterruptedKind::InAnOperation,
            None => CheckoutInterruptedKind::Keyless,
        },
        operation: interrupted.operation,
        op,
        failed: interrupted.failed.map(|failed| failed.vcs_said),
        restoring: interrupted.restoring,
    })
}

/// A checkout another process is writing, or an rwv write was cut short
/// in, as doctor reports it; `None` where neither stands.
pub(crate) fn checkout_hold_finding(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    primary: &Path,
    workweave: Option<WorkweaveId>,
    repo: RepoPath,
    dir: &Path,
) -> Option<CheckViolation> {
    Some(match read_hold(vcs, views, primary, dir)? {
        Hold::Busy {
            sub_kind,
            operation,
            process,
            host,
        } => CheckViolation::CheckoutBusy {
            workweave,
            repo,
            dir: dir.to_path_buf(),
            sub_kind,
            operation,
            process,
            host,
        },
        Hold::Interrupted {
            sub_kind,
            operation,
            op,
            failed,
            restoring,
        } => CheckViolation::CheckoutInterrupted {
            workweave,
            repo,
            dir: dir.to_path_buf(),
            sub_kind,
            operation,
            op,
            failed,
            restoring,
        },
    })
}

/// Which part of a project repo's lock merge driver setup is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum MissingLockMergeDriverKind {
    /// The checked-out commit's `.gitattributes` assigns `rwv.lock` no driver.
    AttributeAbsent,
    /// The clone's config does not define the driver's command.
    ConfigAbsent,
}

impl MissingLockMergeDriverKind {
    pub const ALL: [Self; 2] = [Self::AttributeAbsent, Self::ConfigAbsent];

    pub fn severity(self) -> crate::integration::Severity {
        crate::integration::Severity::Warning
    }

    pub fn fix_disposition(self) -> FixDisposition {
        FixDisposition::Auto
    }

    pub(crate) fn state(self) -> crate::diagnosis::State {
        use crate::diagnosis::State;
        match self {
            Self::AttributeAbsent => State::MissingLockMergeDriverAttributeAbsent,
            Self::ConfigAbsent => State::MissingLockMergeDriverConfigAbsent,
        }
    }

    /// Every part of `setup` that is missing. A part an earlier release set
    /// up is the registry's, not this kind's.
    pub(crate) fn of(setup: crate::vcs::LockDriverSetup) -> Vec<Self> {
        use crate::vcs::LockDriverPart;
        let declaration =
            (setup.declaration == LockDriverPart::Absent).then_some(Self::AttributeAbsent);
        let definition = (setup.definition == LockDriverPart::Absent).then_some(Self::ConfigAbsent);
        declaration.into_iter().chain(definition).collect()
    }

    pub fn entry(self) -> &'static str {
        match self {
            Self::AttributeAbsent => {
                "As of the checked-out commit, `rwv.lock` is not assigned the `rwv-lock` merge \
                 driver (the `.gitattributes` line `rwv.lock merge=rwv-lock`, or another line or \
                 attribute source outranking it), so a merge rwv does not make merges the lock \
                 as text.\n\n\
                 **What to do:** `rwv doctor --fix`, run in the project's checkout. It puts the \
                 line last in the working file and in the checked-out commit's file and commits \
                 only that line; an attribute source outside the file that still outranks it is \
                 named and left for you to remove; any other edit to `.gitattributes` stays uncommitted, and anything \
                 else marked for the next commit stays marked. It declines, changing nothing, while a merge, rebase or \
                 cherry-pick is in progress in the project repo. Another branch carries its own \
                 file and is migrated where it is checked out."
            }
            Self::ConfigAbsent => {
                "The clone's config does not define `merge.rwv-lock.driver`. Config does not \
                 travel with a clone, so a clone rwv did not make has none; every workweave \
                 shares its clone's.\n\n\
                 **What to do:** `rwv doctor --fix`. It sets `merge.rwv-lock.driver` to \
                 `rwv lock --merge-driver %O %A %B`, which git runs by finding `rwv` on `PATH`; a \
                 configuration scope that outranks the clone's own and defines it otherwise is \
                 named and left for you to remove. A definition an earlier release wrote is \
                 `unmigrated` `lock-driver`, which `rwv doctor --migrate` replaces."
            }
        }
    }
}

/// Whether an uninitialized submodule's recorded commit is on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SubmoduleCommitKind {
    /// The canonical clone's copy of the submodule holds it. Auto-fixable:
    /// `--fix` checks the submodule out from there without the network.
    Fetched,
    /// Nothing local holds it. Report-only: `rwv update` in the workweave
    /// fetches it into the canonical clone and checks it out.
    Unfetched,
}

/// What stands at a stale worktree registration's path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RegistrationDirectoryKind {
    /// Nothing. Auto-fixable: `--fix` drops the registration, which points
    /// at nothing.
    DirectoryGone,
    /// A directory without the file that links it to the repo. Report-only:
    /// its files may be the operator's work, so `--fix` keeps the
    /// registration until the directory is moved away.
    DirectoryStands,
    /// Nothing, while the checkout the registration records stands in a
    /// workweave elsewhere, its directory moved by hand. Auto-fixable:
    /// `--fix` records the checkout where it stands, keeping what the
    /// registration holds of it.
    DirectoryMoved,
    /// Nothing, at a path inside the directory a workweave of this weave is
    /// recorded at, which is gone too. Report-only: the workweave may have
    /// moved where no scan finds it, and the registration holds the
    /// checkout's commit and the changes marked for its next commit, so
    /// `--fix` keeps it until the workweave is recorded where it stands
    /// (`rwv doctor --fix` inside it) or deleted (`rwv workweave delete`).
    WorkweaveDirectoryGone,
    /// Nothing, at a path inside a workspace whose operation record or lease
    /// stands. Report-only: what is left of the checkout is what that
    /// operation's abort or `--continue` reads, so `--fix` keeps the
    /// registration while the operation stands.
    HeldByOperation,
}

/// How stale recorded content should be treated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RecordDriftKind {
    /// The checkout's branch moved forward under it, and a path the move
    /// changed still has the moved-from tip's content recorded. `--fix` gives
    /// it HEAD's; the moved-from tip, an ancestor of HEAD, keeps what it held.
    SafeToFix,
    /// What the VCS records for a path differs from HEAD for a reason no move
    /// under the checkout shows: a change recorded for the next commit, a path
    /// both the move and the user changed, or an old tip's record nothing
    /// says was left behind.
    /// `--fix` must not touch it.
    LiveRecorded,
}

/// How stale working-tree files should be treated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum WorkingTreeDriftKind {
    /// The checkout's branch moved forward under it, and a file the move
    /// changed, with its record, still holds the moved-from tip's
    /// content. `--fix` gives it HEAD's; no work is lost.
    SafeToFix,
    /// A file differs from HEAD for a reason no move under the checkout
    /// shows: an edit, whatever commit already holds its content, a file both
    /// the move and the user changed, or an old tip's file nothing records was
    /// left behind. `--fix` must not touch it.
    LiveEdits,
}

/// Discriminator for [`CheckViolation::WeaveRootIdentityConflict`] findings:
/// whether anything outside the tree settles which of its two identity files
/// is the true one.
///
/// The split is not symmetric, and deliberately so. The naive reading — "a
/// workweave's stray pointer is safe to delete, a primary's stray marker is
/// not" — cannot be implemented, because it presumes we already know which
/// kind of root this is, and the marker's presence is the only witness of
/// that. Primary-ness has no independent signature: a primary root and a
/// workweave root both hold `projects/` and registry directories. So the
/// question "which file is the stray?" is exactly the question the conflict
/// makes unanswerable from the tree alone, and the discriminator has to come
/// from somewhere else.
///
/// The registry is that somewhere else. It lives in the primary's project
/// clone, is written only by `rwv workweave create`, and records the absolute
/// path of every workweave it made. A tree the registry names is a workweave on the authority of a
/// file the tree does not contain and could not have forged by being copied.
///
/// Note what is deliberately NOT used as the discriminator: whether the tree
/// itself holds a workweave index. A workweave's project checkout shares its
/// clone's index with the primary, so holding one says nothing about identity.
/// Keying on it would classify real workweaves as unwitnessed and leave their stray
/// pointers unfixable.
#[derive(Debug, Serialize, JsonSchema, Clone)]
#[serde(rename_all = "kebab-case")]
#[schemars(rename = "WeaveRootIdentityConflictKind")]
pub enum WeaveRootIdentityConflictKind<P> {
    /// The marker names THIS workspace's primary, and that primary's registry
    /// for the marker's project records THIS exact directory. External
    /// evidence settles it: the tree is a workweave, so `.rwv-active` is the
    /// redundant copy and deleting it destroys nothing the marker and the
    /// registry do not already say. Auto-fixable — `--fix` deletes the
    /// pointer and leaves the marker.
    RegisteredWorkweave {
        /// Project the marker names (and under whose registry it is recorded).
        project: ProjectName,
        /// Name the registry records this directory under.
        workweave_name: WorkweaveName,
    },
    /// The marker itself cannot witness the identity it claims — unreadable,
    /// missing a required field, or naming a `primary:` that
    /// verifies as no workspace at all. `observe_root` classifies a root like this
    /// `MarkerUnverifiable` rather than `Disputed` even with `.rwv-active`
    /// present alongside: a marker that cannot prove its own claim cannot
    /// prove which of the two files is the stray either, so this is
    /// report-only for the same reason `Unwitnessed` is. Never auto-fixed —
    /// repairing the marker (`rwv doctor --migrate` names a nameless one; a
    /// dangling or unreadable one needs a hand edit) is a separate step from
    /// clearing a pointer whose redundancy the marker cannot yet vouch for.
    MarkerUnverifiable {
        /// Absolute path to the `.rwv-workweave` file.
        marker_path: P,
        /// Why the marker cannot witness its own claim.
        defect: crate::workspace::MarkerDefect<P>,
    },
    /// The marker is readable and verifies, but names a different primary,
    /// or names this primary with no registry entry pointing back at this
    /// directory. Report-only. Deleting either file here would be a guess,
    /// and the wrong guess destroys operator state — the marker in
    /// particular carries `primary` and `parent` values that exist nowhere
    /// else.
    ///
    /// The most likely cause of the last shape is a workweave copied
    /// out-of-band (`cp -r`): the copy carries both files, and the registry
    /// still names only the original.
    Unwitnessed {
        /// Why no external evidence was found, in operator-facing terms.
        detail: String,
    },
}

impl WeaveRootIdentityConflictKind<PathBuf> {
    pub fn into_wire(self) -> WeaveRootIdentityConflictKind<WirePath> {
        match self {
            Self::RegisteredWorkweave {
                project,
                workweave_name,
            } => WeaveRootIdentityConflictKind::RegisteredWorkweave {
                project,
                workweave_name,
            },
            Self::MarkerUnverifiable {
                marker_path,
                defect,
            } => WeaveRootIdentityConflictKind::MarkerUnverifiable {
                marker_path: WirePath::of(&marker_path),
                defect: defect.into_wire(),
            },
            Self::Unwitnessed { detail } => WeaveRootIdentityConflictKind::Unwitnessed { detail },
        }
    }
}

/// Discriminator for [`CheckViolation::WorkweaveTreeIntegrity`] findings.
#[derive(Debug, Serialize, JsonSchema, Clone)]
#[serde(rename_all = "kebab-case")]
#[schemars(rename = "WorkweaveTreeIntegrityKind")]
pub enum WorkweaveTreeIntegrityKind<P> {
    /// The marker's `parent:` path no longer exists on disk. The workweave's
    /// parent was retired or deleted out-of-band (a crash mid-adopt, or a
    /// hand-deletion) while this child remained. The parent is provenance
    /// only. Auto-fixable: `rwv doctor --fix` re-points `parent` to primary
    /// (which always exists). Normal retire/delete adopts children before the
    /// parent is destroyed, so this only arises off the happy path.
    DanglingParent {
        /// The missing parent path recorded in the marker.
        parent_path: P,
    },
    /// A parent-chain anomaly: cycle, parent==self, or the parent marker's
    /// project differs from this workweave's project. Cannot arise from
    /// `rwv workweave create`; can arise from hand-edited markers or
    /// directory copies. Report-only.
    ParentChainAnomaly {
        /// Short human-readable description of the anomaly.
        detail: String,
    },
    /// A directory under `.workweaves/` that has no `.rwv-workweave` marker
    /// file at all. It may be an orphaned directory from a failed create, a
    /// manually placed directory, or a remnant of a deleted workweave.
    /// Report-only.
    UnregisteredDir,
    /// The marker's `primary:` path does not resolve to the workspace this
    /// scan was started from, and the path itself resolves to no workspace
    /// either (missing, or exists but is not a weave root) — e.g. an
    /// rsync'd workweave whose marker still points at the origin machine's
    /// absolute path. Report-only.
    ForeignPrimary {
        /// The primary path recorded in the marker (unresolved).
        marker_primary: P,
    },
    /// The marker's `primary:` path does not match this workspace, but
    /// resolves to a different, valid weave root — the normal shape
    /// when several weaves share one workweave container. Not a defect in
    /// this workweave, so excluded from the default text report: every
    /// sibling weave's doctor would otherwise repeat this about every other
    /// sibling. Still enumerated under `--json`.
    ForeignPrimaryOtherWorkspace {
        /// The other workspace's primary path (resolved).
        marker_primary: P,
    },
    /// A registered workweave entry whose recorded path is not a valid
    /// workweave (missing directory, missing marker, or marker validation
    /// fails). Auto-fixable: `rwv doctor --fix` prunes the stale entry.
    ///
    /// This surfaces both "workweave was deleted out-of-band with the
    /// registry left behind" and "index committed to VCS carries paths that
    /// are wrong on this machine" — the design's advisory-index doctrine
    /// depends on doctor catching both.
    StaleRegistryEntry {
        /// Project the stale entry belongs to.
        project: ProjectName,
        /// The recorded name of the workweave.
        workweave_name: WorkweaveName,
        /// The recorded absolute path (which no longer round-trips).
        recorded_path: P,
        /// Human-readable reason the entry failed validation.
        reason: String,
    },
    /// A marker-bearing directory in a workweave container whose
    /// `(project, name)` are NOT recorded in that project's workweave index.
    /// The workweave exists on disk but the
    /// primary-side registry does not know about it. Auto-fixable via
    /// `rwv doctor --fix` (adopts the entry into the registry) — the design
    /// requires operator-consented adoption, so read paths (`list`,
    /// `delete`) deliberately do NOT auto-adopt on the fly.
    UnregisteredWorkweave {
        /// Project this orphan workweave records in its marker.
        project: ProjectName,
        /// Workweave name parsed from the directory basename.
        workweave_name: WorkweaveName,
    },
    /// A `.rwv-workweave` marker that parses as neither current JSON nor a
    /// repairable legacy shape — YAML with no `primary:`
    /// for the migration to backfill from, or no valid `project:` for it
    /// to construct from. Every marker rwv has ever written carries all
    /// three fields, so this is hand-corruption or a truncated write rather
    /// than a shape upgrading produces. Report-only: there is no value here
    /// to guess a repair from.
    UnreadableMarker {
        /// Why the marker cannot be read, and what to write in its place.
        detail: String,
    },
    /// A recorded workweave whose directory lies *below* a workweave
    /// container rather than directly in it: a multi-segment project name
    /// rendered with its `/` intact, as `chatly/web-app` + `wtest` at
    /// `<container>/chatly/web-app--wtest`, which leaves `chatly` behind as a
    /// directory the container scan reads as a stray. rwv renders that `/` as
    /// `+`, so the records spell `<container>/chatly+web-app--wtest`.
    ///
    /// The scan enumerates a container's immediate children, so nothing else
    /// in this check sees such a directory at all; this finding is emitted
    /// from the registry side, which records the path.
    ///
    /// Report-only, and the remedy is retire-and-recreate rather than a
    /// rename: the move crosses a directory boundary, which invalidates the
    /// worktree back-pointers of every checkout inside and the recorded path
    /// that found it. Workweaves are ephemeral by design; rwv does not
    /// migrate one in place.
    NestedWorkweaveDir {
        /// Project the entry belongs to.
        project: ProjectName,
        /// The recorded name of the workweave.
        workweave_name: WorkweaveName,
        /// The single-segment directory name the records spell today.
        expected_dir_name: String,
    },
    /// A marker-bearing workweave directory whose basename disagrees with
    /// its records: it does not spell `{marker project}--{name}`, where the
    /// name is the one the project's registry records for this path.
    ///
    /// Only a hand-rename produces this — `rwv workweave create` derives
    /// the directory name from the same (project, name) pair it writes into
    /// the marker and the registry. Identity is by record, so the scans keep
    /// working from the records; what this finding reports is that the
    /// directory's own name now lies about them, which misleads operators
    /// and collides with any future workweave whose records genuinely mint
    /// this basename. Where no registry entry names the path there is no
    /// recorded name to disagree with, and the question narrows to whether
    /// the basename is one the marker's project could have rendered at all:
    /// when it is not, identity is unrecoverable and the scans skip the
    /// directory entirely — this finding is then the only signal.
    ///
    /// Report-only: renaming the directory back is the operator's one-step
    /// remedy (the checkouts inside were registered under the recorded
    /// name, so restoring it also restores their worktree back-pointers),
    /// and when no record exists the intended name is not derivable from
    /// the directory itself.
    MisnamedDir {
        /// The basename the records expect (`{project}--{name}`), when the
        /// records pin one. `null` when no registry entry names this path
        /// and the basename is not one the marker's project renders.
        expected_dir_name: Option<String>,
        /// What disagrees: which half, and with which record.
        detail: String,
    },
    /// The markers of more than one directory claim one workweave name, as
    /// a hand-copied or hand-edited marker leaves. Report-only: which
    /// directory is the workweave is the operator's to say, so nothing is
    /// adopted, rebuilt into the index or deleted by that name meanwhile.
    DuplicateName {
        project: ProjectName,
        workweave_name: WorkweaveName,
        /// Every directory whose marker claims the name.
        claimants: Vec<P>,
        /// The verbs that name each claimant the index does not record
        /// otherwise, which settles it.
        settle: Vec<String>,
        /// The claimants proven copies of another directory's workweave
        /// that hold no uncommitted or untracked work; `--fix` removes
        /// these and no others.
        removable: Vec<P>,
    },
    /// A registered workweave whose project checkout is gone, as a
    /// `rwv workweave delete` or retiring landing cut short after removing
    /// its checkouts leaves it. `--fix` runs the delete, which refuses where
    /// anything unlanded is at stake.
    UnfinishedDelete {
        project: ProjectName,
        workweave_name: WorkweaveName,
    },
}

impl WorkweaveTreeIntegrityKind<PathBuf> {
    pub fn into_wire(self) -> WorkweaveTreeIntegrityKind<WirePath> {
        use WorkweaveTreeIntegrityKind as Wire;
        match self {
            Self::DanglingParent { parent_path } => Wire::DanglingParent {
                parent_path: WirePath::of(&parent_path),
            },
            Self::ParentChainAnomaly { detail } => Wire::ParentChainAnomaly { detail },
            Self::UnregisteredDir => Wire::UnregisteredDir,
            Self::ForeignPrimary { marker_primary } => Wire::ForeignPrimary {
                marker_primary: WirePath::of(&marker_primary),
            },
            Self::ForeignPrimaryOtherWorkspace { marker_primary } => {
                Wire::ForeignPrimaryOtherWorkspace {
                    marker_primary: WirePath::of(&marker_primary),
                }
            }
            Self::StaleRegistryEntry {
                project,
                workweave_name,
                recorded_path,
                reason,
            } => Wire::StaleRegistryEntry {
                project,
                workweave_name,
                recorded_path: WirePath::of(&recorded_path),
                reason,
            },
            Self::UnregisteredWorkweave {
                project,
                workweave_name,
            } => Wire::UnregisteredWorkweave {
                project,
                workweave_name,
            },
            Self::UnreadableMarker { detail } => Wire::UnreadableMarker { detail },
            Self::NestedWorkweaveDir {
                project,
                workweave_name,
                expected_dir_name,
            } => Wire::NestedWorkweaveDir {
                project,
                workweave_name,
                expected_dir_name,
            },
            Self::MisnamedDir {
                expected_dir_name,
                detail,
            } => Wire::MisnamedDir {
                expected_dir_name,
                detail,
            },
            Self::DuplicateName {
                project,
                workweave_name,
                claimants,
                settle,
                removable,
            } => Wire::DuplicateName {
                project,
                workweave_name,
                claimants: claimants.iter().map(|dir| WirePath::of(dir)).collect(),
                settle,
                removable: removable.iter().map(|dir| WirePath::of(dir)).collect(),
            },
            Self::UnfinishedDelete {
                project,
                workweave_name,
            } => Wire::UnfinishedDelete {
                project,
                workweave_name,
            },
        }
    }
}

/// Discriminator for [`CheckViolation::Provenance`] findings.
#[derive(Debug, Serialize, JsonSchema, Clone)]
#[serde(rename_all = "kebab-case")]
pub enum ProvenanceKind {
    /// None of the clone's remotes names the remote the manifest's `url`
    /// does. Until reconciled, pushes may publish to the wrong remote.
    /// Warning severity; report-only.
    ///
    /// Note: reference-role repos may intentionally point at a different
    /// remote (e.g. a local mirror). `is_reference_role` is `true` when the
    /// manifest records `role: reference` so the human-facing message can
    /// call out this nuance.
    RemoteUrlMismatch {
        /// The URL recorded in the manifest (`rwv.toml`).
        manifest_url: String,
        /// The fetch URL of the first remote on disk.
        actual_url: String,
        /// `true` when the manifest entry carries `role: reference`.
        /// Reference-role repos may intentionally use a different remote
        /// (e.g. a local mirror), so the violation message notes this to
        /// help the operator decide whether to act.
        is_reference_role: bool,
    },
    /// The clone records its remote as a relative path. git reads one from
    /// the top of whichever checkout it runs in, and every workweave checkout
    /// of the member shares the canonical clone's record, so the path names a
    /// different remote from each. Warning severity; report-only.
    RelativeRemote {
        /// The path as the clone records it.
        path: String,
        /// The name the backend gives the remote, for the repair command.
        remote: String,
        /// The URL the manifest's `url` resolves to, when it resolves.
        manifest_remote: Option<String>,
    },
    /// The manifest's `url` is neither a URL nor registry shorthand, so it
    /// names no remote and no clone of the member can be made. Error
    /// severity; report-only.
    UnresolvableUrl {
        /// The `url` as `rwv.toml` spells it.
        manifest_url: String,
    },
    /// The manifest key disagrees with `placement(entry.url)` — the path the
    /// entry's own URL derives to under the canonical layout. Warning
    /// severity; report-only.
    ///
    /// Exempt by role rather than by survey: `reference` entries may point at
    /// a mirror on purpose (the same exemption `RemoteUrlMismatch` already
    /// carries), and `fork` entries may key on the upstream's coordinates
    /// while the URL names the fork (`docs/reference/roles.md` §`fork`, "The
    /// path may name either"). Neither role reaches this variant at all —
    /// the scan skips them before deriving `expected_path`.
    PlacementDisagreement {
        /// The path `placement(entry.url)` derives — where the manifest key
        /// would need to be for the two to agree.
        expected_path: String,
        /// Where `rwv member place` runs, and what goes first.
        converge: PlacementConvergence,
    },
}

/// Where a [`ProvenanceKind::PlacementDisagreement`] is converged. Moving a
/// canonical clone strands every workweave worktree of it, so the move runs
/// in the primary weave, after each such workweave is landed and retired.
#[derive(Debug, Serialize, JsonSchema, Clone)]
#[serde(rename_all = "kebab-case")]
pub enum PlacementConvergence {
    /// In this primary weave, once each workweave listed is retired.
    Here { retire_first: Vec<WorkweaveId> },
    /// From the primary weave; this is a workweave.
    FromPrimary,
}

/// Discriminator for [`CheckViolation::CloneTopology`] findings.
///
/// The four sub-kinds enumerate the ways the bottom tier of the stability
/// stack
/// ([clone-topology.md](../../docs/explanation/joints/clone-topology.md))
/// can break: a member repo's slot at `<weave>/<repo_path>` must be a
/// "canonical store" (a full clone), and every workweave checkout
/// `<workweave>/<repo_path>` must be a linked workspace whose VCS common
/// store resolves to that canonical store. Each variant names a distinct
/// way the on-disk shape diverges from that spec.
#[derive(Debug, Serialize, JsonSchema, Clone)]
#[serde(rename_all = "kebab-case")]
#[schemars(rename = "CloneTopologyKind")]
pub enum CloneTopologyKind<P> {
    /// A full clone (its own canonical store) is hosted under `.workweaves/`
    /// instead of at the manifest's canonical slot. The inverted-primary
    /// case: the canonical store has migrated into one workweave and other
    /// workweaves' checkouts link into *it*, not into `<weave>/<repo_path>`.
    ///
    /// A member slot holding a symlink is not scanned: read through the link
    /// it is the canonical store itself. It is reported as `workweave-drift`.
    ///
    /// `--fix` replaces the clone with a worktree of the canonical clone on
    /// the workweave's ephemeral branch, at the commit the clone has checked
    /// out, unless the clone holds something the canonical clone would not
    /// give back: commits no canonical ref reaches, uncommitted, untracked or
    /// ignored files, or worktrees of its own.
    StandaloneInWorkweave {
        /// Absolute path of the standalone canonical store under
        /// `.workweaves/`.
        store_path: P,
    },
    /// The workspace at `<weave>/<repo_path>` is a full clone (its
    /// canonical store sits under itself), but one or more of this weave's
    /// workweave checkouts of the same repo resolve to a *different*
    /// canonical store. The weave-path clone publishes a separate object
    /// DAG nobody syncs to; push/pull becomes asymmetric and silent.
    DisconnectedWeaveClone {
        /// Absolute path of the canonical store at the weave slot (the
        /// "disconnected" one).
        weave_store_path: P,
        /// Absolute path of a representative store one of the workweave
        /// checkouts actually uses (the one this weave clone is
        /// disconnected from).
        other_store_path: P,
    },
    /// A linked worktree under `.workweaves/<workweave>/<repo_path>` whose
    /// canonical store is not the weave canonical at `<weave>/<repo_path>`.
    /// The shared-DAG invariant between the canonical and the workweave is
    /// broken: commits made here land in a different object store than the
    /// canonical, and merged-checks across the two answer "no" silently.
    WrongParentWorktree {
        /// Absolute path of the canonical store this workweave checkout
        /// should be linked into (`<weave>/<repo_path>/.git`).
        expected_store_path: P,
        /// Absolute path of the canonical store this workweave checkout
        /// is actually linked into.
        actual_store_path: P,
    },
    /// The weave path `<weave>/<repo_path>` itself is a linked worktree of
    /// some other clone — full inversion: there is no canonical store at
    /// the manifest slot, and the workspace there shares its DAG with
    /// whichever clone hosts the actual store.
    WeaveCloneIsWorktree {
        /// Absolute path of the canonical store this slot is linked into.
        actual_store_path: P,
    },
}

impl CloneTopologyKind<PathBuf> {
    pub fn into_wire(self) -> CloneTopologyKind<WirePath> {
        use CloneTopologyKind as Wire;
        match self {
            Self::StandaloneInWorkweave { store_path } => Wire::StandaloneInWorkweave {
                store_path: WirePath::of(&store_path),
            },
            Self::DisconnectedWeaveClone {
                weave_store_path,
                other_store_path,
            } => Wire::DisconnectedWeaveClone {
                weave_store_path: WirePath::of(&weave_store_path),
                other_store_path: WirePath::of(&other_store_path),
            },
            Self::WrongParentWorktree {
                expected_store_path,
                actual_store_path,
            } => Wire::WrongParentWorktree {
                expected_store_path: WirePath::of(&expected_store_path),
                actual_store_path: WirePath::of(&actual_store_path),
            },
            Self::WeaveCloneIsWorktree { actual_store_path } => Wire::WeaveCloneIsWorktree {
                actual_store_path: WirePath::of(&actual_store_path),
            },
        }
    }
}
/// How a detached HEAD stands against its workweave's existing branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DetachedAncestry {
    /// HEAD is at the branch's tip.
    Equal,
    /// The branch carries HEAD and commits HEAD lacks: switching to it
    /// strands nothing.
    HeadBehind,
    /// HEAD carries the branch and commits the branch lacks: only a
    /// fast-forward of the branch to HEAD strands nothing.
    HeadAhead,
    /// Each carries commits the other lacks, or their ancestry could not be
    /// read: switching strands HEAD's, and moving the branch strands its own.
    Diverged,
}

// ---------------------------------------------------------------------------
// ViolationOutput — wire-format mirror of CheckViolation for `--json`
// ---------------------------------------------------------------------------
//
// The internal `CheckViolation` enum carries a `RepoPath` (manifest-relative).
// The wire shape needs both `path` (manifest-relative string) and
// `absolute_path` (resolved against the workspace root or workweave dir),
// which the internal type cannot supply alone. We mirror the variants here
// and convert at serialize time via [`ViolationOutput::from_violation`].
//
// The tag is the kebab-cased variant name, and `ViolationKind` lists the same
// names for the internal type.

/// One violation as it appears in `rwv doctor --json` output.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ViolationOutput {
    OrphanedClone {
        path: String,
        absolute_path: WirePath,
        /// The workweave's identity, `<project>--<name>`; `null` for the primary weave.
        workweave: Option<WorkweaveId>,
    },
    UnknownSegmentClone {
        path: String,
        absolute_path: WirePath,
    },
    DanglingReference {
        path: String,
        absolute_path: WirePath,
        project: ProjectName,
        /// The path the entry's URL places it at, when a clone of the same
        /// remote stands there and no entry of the project names it; `null`
        /// otherwise. Present, the repair is `rwv member place` of the entry; absent, it is `rwv update`.
        clone_at_placement: Option<String>,
    },
    MemberPermissions {
        path: String,
        absolute_path: WirePath,
        /// The workweave's identity, `<project>--<name>`; `null` for the primary weave.
        workweave: Option<WorkweaveId>,
        #[serde(rename = "sub_kind")]
        sub_kind: PermissionsKind,
        /// How many tracked regular files disagree with the member's role.
        files: usize,
    },
    RoleDisagreement {
        path: String,
        absolute_path: WirePath,
        /// Every project listing the clone, with the role it declares.
        roles: Vec<ProjectRoleOutput>,
    },
    HistoryDisagreement {
        path: String,
        absolute_path: WirePath,
        /// Every live weave branch, of every project listing the member, that
        /// records a `history` for it, with that value.
        histories: Vec<BranchHistoryOutput>,
    },
    Pin {
        path: String,
        absolute_path: WirePath,
        project: ProjectName,
        #[serde(rename = "sub_kind")]
        sub_kind: PinKind,
        /// The commit the lock pins; absent for `none` and `unreachable`.
        #[serde(skip_serializing_if = "Option::is_none")]
        locked: Option<String>,
        /// The commit the checkout is at; absent for `none` and `unreachable`.
        #[serde(skip_serializing_if = "Option::is_none")]
        actual: Option<String>,
        /// The commits only the checkout holds; empty unless `unpinned`.
        listed: Vec<String>,
    },
    WorkweaveDrift {
        path: String,
        absolute_path: WirePath,
        /// The workweave's identity, `<project>--<name>`; `null` for the canonical clone in the
        /// primary weave.
        workweave: Option<WorkweaveId>,
        #[serde(rename = "sub_kind")]
        sub_kind: DriftKind,
    },
    RecordDrift {
        path: String,
        absolute_path: WirePath,
        /// The workweave's identity, `<project>--<name>`; `null` for the primary weave.
        workweave: Option<WorkweaveId>,
        #[serde(rename = "sub_kind")]
        sub_kind: RecordDriftKind,
        /// Where the checkout's branch moved without its files; `null` when it did not.
        moved: Option<MovedUnder>,
    },
    WorkingTreeDrift {
        path: String,
        absolute_path: WirePath,
        /// The workweave's identity, `<project>--<name>`; `null` for the primary weave.
        workweave: Option<WorkweaveId>,
        #[serde(rename = "sub_kind")]
        sub_kind: WorkingTreeDriftKind,
        /// Where the checkout's branch moved without its files; `null` when it did not.
        moved: Option<MovedUnder>,
    },
    MissingLockMergeDriver {
        project: ProjectName,
        #[serde(rename = "sub_kind")]
        sub_kind: MissingLockMergeDriverKind,
    },
    LockMergeDriverUnreadable {
        project: ProjectName,
        error: String,
    },
    HeadUnreadable {
        path: String,
        absolute_path: WirePath,
        error: String,
    },
    MarkedBare {
        path: String,
        absolute_path: WirePath,
    },
    ProjectsDirUnreadable {
        path: WirePath,
        error: String,
    },
    ProjectlessDir {
        absolute_path: WirePath,
        /// How many entries the directory holds directly.
        entry_count: usize,
        /// The first of their names, in order.
        first_entries: Vec<String>,
    },
    AbandonedTrash {
        absolute_path: WirePath,
        /// The trees left in it, each an absolute path.
        trees: Vec<WirePath>,
    },
    UnnameableProject {
        absolute_path: WirePath,
        derived: String,
        error: String,
    },
    IgnoredManifestKey {
        project: ProjectName,
        /// The key's path in `rwv.toml`, as a TOML reader writes it.
        key: String,
        /// The key this release knows that it is nearest to, if any.
        nearest: Option<String>,
    },
    ListedKnownKey {
        project: ProjectName,
        /// The `ignore-if-unknown` entry, as the file spells it.
        entry: String,
        /// The path of the key it names, which this release reads.
        key: String,
    },
    DanglingActiveProject {
        project: ProjectName,
        missing_dir: WirePath,
    },
    UnreadableActiveProject {
        /// Absolute path of the `.rwv-active` file.
        path: WirePath,
        /// What is wrong with what it holds.
        detail: String,
    },
    WeaveRootIdentityConflict {
        /// Absolute path of the weave root carrying both identity files.
        root: WirePath,
        /// The project named by `.rwv-active`; absent when that file is
        /// empty or unreadable.
        pointer_project: Option<String>,
        #[serde(rename = "sub_kind")]
        sub_kind: WeaveRootIdentityConflictKind<WirePath>,
    },
    Unmigrated {
        sub_kind: crate::migrate::Earlier,
        place: WirePath,
        standing: crate::migrate::Standing,
    },
    UnreadableHolder {
        why: String,
        line: String,
        withholds: bool,
    },
    UnreadableOwnedState {
        project: ProjectName,
        state_path: WirePath,
        error: String,
        active: bool,
    },
    UnreadableWorkweaveIndex {
        project: ProjectName,
        index_path: WirePath,
        error: String,
        sub_kind: UnreadableIndexKind,
    },
    UnparseableProject {
        project: ProjectName,
        manifest_path: WirePath,
        /// Free-form display string of the parse error. Named `message`
        /// (not `error`) to signal this is display text, not a typed discriminant.
        message: String,
        #[serde(rename = "sub_kind")]
        sub_kind: UnparseableProjectKind,
    },
    WorkweaveTreeIntegrity {
        /// Absolute path to the workweave directory (or its marker file for
        /// file-level findings).
        workweave_dir: WirePath,
        /// Discriminator for the specific anomaly detected.
        #[serde(rename = "sub_kind")]
        sub_kind: WorkweaveTreeIntegrityKind<WirePath>,
    },
    Provenance {
        /// Manifest-relative path to the affected repo.
        path: String,
        /// Absolute path to the affected repo on disk.
        absolute_path: WirePath,
        /// Project the affected repo belongs to.
        project: ProjectName,
        /// Discriminator for the specific provenance anomaly.
        #[serde(rename = "sub_kind")]
        sub_kind: ProvenanceKind,
    },
    CloneTopology {
        /// Manifest-relative repo path (e.g. `github/cwalv/tmuxcc-broker`).
        path: String,
        /// Absolute path of the offending workspace (canonical slot or
        /// workweave checkout, per sub-kind semantics).
        absolute_path: WirePath,
        /// Discriminator for the specific topology anomaly.
        #[serde(rename = "sub_kind")]
        sub_kind: CloneTopologyKind<WirePath>,
    },
    Alignment {
        /// Absolute path to the checkout.
        repo_path: WirePath,
        project: ProjectName,
        #[serde(rename = "sub_kind")]
        sub_kind: AlignmentKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        listed: Vec<String>,
        /// What the state's first choice runs, as the text report prints it
        /// after the finding: its phrase, then each command in backticks.
        #[serde(skip_serializing_if = "Option::is_none")]
        next: Option<String>,
    },
    StaleCheckoutRegistration {
        path: String,
        absolute_path: WirePath,
        /// The workweave's identity, `<project>--<name>`; `null` for the primary weave.
        workweave: Option<WorkweaveId>,
        /// Absolute path of the registered worktree.
        worktree_path: WirePath,
        /// Where the checkout now stands, for `directory-moved`.
        #[serde(skip_serializing_if = "Option::is_none")]
        stands_at: Option<WirePath>,
        /// The workweave whose recorded directory holds the registered path,
        /// `<project>--<name>`, for `workweave-directory-gone`.
        #[serde(skip_serializing_if = "Option::is_none")]
        recorded_in: Option<WorkweaveId>,
        #[serde(rename = "sub_kind")]
        sub_kind: RegistrationDirectoryKind,
    },
    OpStopped {
        /// Absolute path to the workspace dir that holds the `.rwv-op` file.
        workspace_dir: WirePath,
        /// The verb that started the stalled op — the one `--continue`
        /// resumes it under.
        verb: crate::op_state::OpVerb,
        /// Raw `started_at` string from the op-state file (RFC3339 UTC).
        started_at: String,
        /// The op is stopped at the check of a text merge of `rwv.toml`,
        /// which stands until `--continue --keep` settles it.
        manifest_unsettled: bool,
    },
    UnreadableOpRecord {
        /// Absolute path to the workspace dir that holds the `.rwv-op` file.
        workspace_dir: WirePath,
        /// Why it cannot be read, naming the verb that ends the operation.
        error: String,
    },
    DeadOpLease {
        /// Absolute path to the workspace dir holding the dangling lease.
        workspace_dir: WirePath,
        /// Op id recorded in the lease.
        op_id: String,
        /// Owner workspace the lease pointed at.
        recorded_owner: WirePath,
        /// Discriminator for the specific dead-lease shape.
        #[serde(rename = "sub_kind")]
        sub_kind: DeadOpLeaseKind,
        /// RFC3339 UTC timestamp at which the lease was written.
        /// Observability-only — never a decision input.
        #[serde(skip_serializing_if = "Option::is_none")]
        created_at: Option<String>,
    },
    ClaimOwnerUnreachable {
        /// Absolute path to the directory holding the claim file.
        claim_dir: WirePath,
        /// Op id the claim names.
        op_id: String,
        /// Owner workspace the claim names.
        recorded_owner: WirePath,
    },
    ClaimUnreadable {
        /// Absolute path to the claim or takeover guard.
        file: WirePath,
        /// What it holds, as text, invalid UTF-8 replaced.
        content: String,
    },
    ClaimHolderUnreachable {
        /// Absolute path to the claim file.
        file: WirePath,
        /// What it records about its holder: a pid and a host.
        held_by: String,
    },
    ClaimUnopenable {
        /// Absolute path to the claim or takeover guard.
        file: WirePath,
        /// Rendered read error.
        error: String,
    },
    InterruptedCheckoutWrite {
        /// Absolute path to the store the checkout is linked to.
        store: WirePath,
        /// Absolute path to the checkout.
        checkout: WirePath,
        #[serde(rename = "sub_kind")]
        sub_kind: InterruptedCheckoutWriteKind,
        /// The VCS's own account of the step that failed, where one failed
        /// without a kill.
        #[serde(skip_serializing_if = "Option::is_none")]
        failed: Option<String>,
        /// The operation a step of which the write is: only its own
        /// `--continue` or `rwv abort` finishes it.
        #[serde(skip_serializing_if = "Option::is_none")]
        op: Option<OpOfWrite>,
    },
    CheckoutUnrecordedClean {
        path: String,
        absolute_path: WirePath,
        workweave: Option<WorkweaveId>,
    },
    CheckoutBusy {
        path: String,
        absolute_path: WirePath,
        workweave: Option<WorkweaveId>,
        #[serde(rename = "sub_kind")]
        sub_kind: CheckoutBusyKind,
        /// What the holder runs, where rwv's marker names it.
        #[serde(skip_serializing_if = "Option::is_none")]
        operation: Option<crate::vcs::Operation>,
        /// The process that holds it or still runs there.
        #[serde(skip_serializing_if = "Option::is_none")]
        process: Option<u32>,
        /// The holder's host, where this one cannot check it.
        #[serde(skip_serializing_if = "Option::is_none")]
        host: Option<String>,
    },
    CheckoutInterrupted {
        path: String,
        absolute_path: WirePath,
        workweave: Option<WorkweaveId>,
        #[serde(rename = "sub_kind")]
        sub_kind: CheckoutInterruptedKind,
        operation: crate::vcs::Operation,
        /// The operation the write is a step of.
        #[serde(skip_serializing_if = "Option::is_none")]
        op: Option<OpOfWrite>,
        /// The VCS's own account of the step that failed, where one failed
        /// without a kill.
        #[serde(skip_serializing_if = "Option::is_none")]
        failed: Option<String>,
        /// The restore point an interrupted restore-point restore was putting back, which
        /// `rwv restore-point restore <path> <restore-point>` finishes.
        #[serde(skip_serializing_if = "Option::is_none")]
        restoring: Option<RestoringRestorePoint>,
    },
    OrphanedStartingState {
        path: String,
        absolute_path: WirePath,
        /// The workweave's identity, `<project>--<name>`; `null` for the primary weave.
        workweave: Option<WorkweaveId>,
        /// Opaque op-id from the starting state ref's trailing path component.
        op_id: String,
        /// Safe-vs-live classification.
        #[serde(rename = "sub_kind")]
        sub_kind: OrphanedStartingStateKind,
    },
    /// See [`CheckViolation::OrphanedRecord`].
    OrphanedRecord {
        path: String,
        absolute_path: WirePath,
        /// The workweave's identity, `<project>--<name>`; `null` for the primary weave.
        workweave: Option<WorkweaveId>,
        op_id: String,
        steps: Vec<u32>,
    },
    /// See [`CheckViolation::EndedOutsideRecord`].
    EndedOutsideRecord {
        path: String,
        absolute_path: WirePath,
        /// The workweave's identity, `<project>--<name>`; `null` for the primary weave.
        workweave: Option<WorkweaveId>,
    },
    /// A ref under the starting state namespace that no op id names. `--fix`
    /// keeps what it points at as a restore point and removes the ref.
    UnrecognizedStartingStateRef {
        path: String,
        absolute_path: WirePath,
        /// The workweave's identity, `<project>--<name>`; `null` for the primary weave.
        workweave: Option<WorkweaveId>,
        /// The reference, spelled as the VCS spells it.
        ref_name: String,
    },
    /// A carry's stop or interrupted write names these restore points, whose names
    /// the store no longer holds. `--fix` names them again.
    UnanchoredRestorePoint {
        path: String,
        absolute_path: WirePath,
        /// The workweave's identity, `<project>--<name>`; `null` for the primary weave.
        workweave: Option<WorkweaveId>,
        restore_points: Vec<String>,
    },
    /// See [`CheckViolation::ConfusableSiblings`].
    ConfusableSiblings {
        /// The namespace the two names share.
        parent: String,
        /// The two spellings, in a stable order.
        first: String,
        second: String,
    },
    /// See [`CheckViolation::CargoVersionSkew`].
    CargoVersionSkew {
        /// Registry crate name.
        crate_name: String,
        /// Per-member requirement strings (post-`workspace = true`
        /// indirection). Sorted for stable output.
        occurrences: Vec<CargoSkewOccurrenceOutput>,
    },
    /// See [`CheckViolation::CargoPatchShadowing`].
    CargoPatchShadowing {
        /// Weave-level file (Cargo.toml or .cargo/config.toml) that
        /// carries the shadowed patch entry.
        weave_config: WirePath,
        /// Member-level `.cargo/config.toml` that wins per cargo's
        /// closest-config-wins-per-key shadowing.
        member_config: WirePath,
        /// Registry sub-table name (e.g. `crates-io`).
        registry: String,
        /// The specific crate name whose key collides.
        crate_name: String,
    },
    /// See [`CheckViolation::MissingCanonicalClone`].
    MissingCanonicalClone {
        /// Manifest-relative path to the affected repo (same value as
        /// the violation's `repo`).
        path: String,
        /// Absolute path of the worktree checkout in the workweave.
        absolute_path: WirePath,
        /// The workweave's identity, `<project>--<name>`.
        workweave: WorkweaveId,
        /// Absolute path of the canonical clone directory that is absent.
        canonical_path: WirePath,
    },

    /// See [`CheckViolation::UninitializedSubmodule`].
    UninitializedSubmodule {
        /// Absolute path to the repo worktree that has uninitialized submodules.
        absolute_path: WirePath,
        /// Manifest-relative path to the repo.
        path: String,
        /// The workweave's identity, `<project>--<name>`.
        workweave: WorkweaveId,
        #[serde(rename = "sub_kind")]
        sub_kind: SubmoduleCommitKind,
        /// Submodule paths (relative to the repo root) that are empty on disk.
        empty_paths: Vec<String>,
    },

    /// See [`CheckViolation::PhantomMergeDriver`].
    PhantomMergeDriver {
        /// Manifest-relative path to the repo carrying the `.gitattributes`.
        path: String,
        /// Absolute path to that repo on disk.
        absolute_path: WirePath,
        /// The path pattern the offending line assigns the driver to.
        pattern: String,
        /// The `rwv-`-prefixed driver name that resolves to nothing.
        driver: String,
    },
}

/// One project's declared role for a member.
#[derive(Debug, Serialize, JsonSchema, Clone)]
pub struct ProjectRoleOutput {
    pub project: ProjectName,
    pub role: Role,
}

/// The `history` one project's live weave branch records for a member.
#[derive(Debug, Serialize, JsonSchema, Clone)]
pub struct BranchHistoryOutput {
    pub project: ProjectName,
    pub branch: String,
    pub history: crate::manifest::History,
}

/// Wire representation of [`crate::integrations::cargo_workspace::CargoSkewOccurrence`].
///
/// Kept separate so the internal type stays free of serde/schemars deps
/// and the wire shape is a single-source-of-truth definition here.
#[derive(Debug, Serialize, JsonSchema, Clone)]
pub struct CargoSkewOccurrenceOutput {
    /// Weave-relative member path.
    pub member: String,
    /// Requirement string (post `workspace = true` indirection).
    pub requirement: String,
}

impl ViolationOutput {
    /// The name `rwv explain` takes for this finding: its `kind`, or
    /// `<kind>/<sub-kind>` for a finding that carries a `sub_kind`.
    pub fn token(&self) -> String {
        let wire = serde_json::to_value(self).expect("a violation serializes");
        let kind = wire["kind"]
            .as_str()
            .expect("every violation carries a kind");
        match wire.get("sub_kind") {
            None | Some(serde_json::Value::Null) => kind.to_owned(),
            Some(sub_kind) => format!("{kind}/{}", crate::wire_token::wire_token(sub_kind)),
        }
    }

    /// Convert an internal [`CheckViolation`] into its wire-format
    /// counterpart, resolving `path` against `workspace_dir` for
    /// non-workweave variants and against `workweave_dirs` for
    /// workweave-scoped variants.
    pub fn from_violation(
        violation: CheckViolation,
        workspace_dir: &Path,
        workweave_dirs: &std::collections::HashMap<WorkweaveId, std::path::PathBuf>,
    ) -> Self {
        fn abs(workspace_dir: &Path, repo: &RepoPath) -> WirePath {
            WirePath::of(&workspace_dir.join(repo.as_path()))
        }
        fn abs_in(
            workweave: &Option<WorkweaveId>,
            workspace_dir: &Path,
            workweave_dirs: &std::collections::HashMap<WorkweaveId, std::path::PathBuf>,
            repo: &RepoPath,
        ) -> WirePath {
            let root = workweave
                .as_ref()
                .and_then(|ww| workweave_dirs.get(ww))
                .map(std::path::PathBuf::as_path)
                .unwrap_or(workspace_dir);
            WirePath::of(&root.join(repo.as_path()))
        }

        match violation {
            CheckViolation::OrphanedClone { path, workweave } => Self::OrphanedClone {
                absolute_path: abs_in(&workweave, workspace_dir, workweave_dirs, &path),
                path: path.to_string(),
                workweave,
            },
            CheckViolation::UnknownSegmentClone { path } => Self::UnknownSegmentClone {
                absolute_path: abs(workspace_dir, &path),
                path: path.to_string(),
            },
            CheckViolation::ConfusableSiblings {
                parent,
                first,
                second,
            } => Self::ConfusableSiblings {
                parent,
                first,
                second,
            },
            CheckViolation::DanglingReference {
                project,
                repo,
                clone_at_placement,
            } => Self::DanglingReference {
                absolute_path: abs(workspace_dir, &repo),
                path: repo.to_string(),
                project: project.clone(),
                clone_at_placement: clone_at_placement.map(|placed| placed.to_string()),
            },
            CheckViolation::MemberPermissions {
                workweave,
                repo,
                kind,
                files,
            } => Self::MemberPermissions {
                absolute_path: abs_in(&workweave, workspace_dir, workweave_dirs, &repo),
                path: repo.to_string(),
                workweave: workweave.clone(),
                sub_kind: kind,
                files,
            },
            CheckViolation::HistoryDisagreement { repo, histories } => Self::HistoryDisagreement {
                absolute_path: abs(workspace_dir, &repo),
                path: repo.to_string(),
                histories: histories
                    .into_iter()
                    .map(|recorded| BranchHistoryOutput {
                        project: recorded.project,
                        branch: recorded.branch,
                        history: recorded.history,
                    })
                    .collect(),
            },
            CheckViolation::RoleDisagreement { repo, roles } => Self::RoleDisagreement {
                absolute_path: abs(workspace_dir, &repo),
                path: repo.to_string(),
                roles: roles
                    .into_iter()
                    .map(|(project, role)| ProjectRoleOutput {
                        project: project.clone(),
                        role,
                    })
                    .collect(),
            },
            CheckViolation::Pin {
                project,
                repo,
                sub_kind,
                locked,
                actual,
                listed,
                ..
            } => Self::Pin {
                absolute_path: abs(workspace_dir, &repo),
                path: repo.to_string(),
                project: project.clone(),
                sub_kind,
                locked: locked.map(|rev| rev.display_str().to_owned()),
                actual: actual.map(|rev| rev.display_str().to_owned()),
                listed,
            },
            CheckViolation::WorkweaveDrift {
                workweave,
                kind,
                repo,
                ..
            } => Self::WorkweaveDrift {
                absolute_path: abs_in(&workweave, workspace_dir, workweave_dirs, &repo),
                path: repo.to_string(),
                workweave: workweave.clone(),
                sub_kind: kind,
            },
            CheckViolation::RecordDrift {
                workweave,
                repo,
                kind,
                moved,
            } => Self::RecordDrift {
                absolute_path: abs_in(&workweave, workspace_dir, workweave_dirs, &repo),
                path: repo.to_string(),
                workweave: workweave.clone(),
                sub_kind: kind,
                moved,
            },
            CheckViolation::WorkingTreeDrift {
                workweave,
                repo,
                kind,
                moved,
            } => Self::WorkingTreeDrift {
                absolute_path: abs_in(&workweave, workspace_dir, workweave_dirs, &repo),
                path: repo.to_string(),
                workweave: workweave.clone(),
                sub_kind: kind,
                moved,
            },
            CheckViolation::MissingLockMergeDriver { project, sub_kind } => {
                Self::MissingLockMergeDriver {
                    project: project.clone(),
                    sub_kind,
                }
            }
            CheckViolation::LockMergeDriverUnreadable { project, error } => {
                Self::LockMergeDriverUnreadable {
                    project: project.clone(),
                    error,
                }
            }
            CheckViolation::HeadUnreadable { repo, error } => Self::HeadUnreadable {
                absolute_path: abs(workspace_dir, &repo),
                path: repo.to_string(),
                error,
            },
            CheckViolation::MarkedBare { repo, clone } => Self::MarkedBare {
                absolute_path: WirePath::of(&clone),
                path: repo.to_string(),
            },
            CheckViolation::ProjectsDirUnreadable { path, error } => Self::ProjectsDirUnreadable {
                path: WirePath::of(&path),
                error,
            },
            CheckViolation::ProjectlessDir {
                dir,
                entry_count,
                first_entries,
            } => Self::ProjectlessDir {
                absolute_path: WirePath::of(&dir),
                entry_count,
                first_entries,
            },
            CheckViolation::AbandonedTrash { trash, trees } => Self::AbandonedTrash {
                absolute_path: WirePath::of(&trash),
                trees: trees.iter().map(|tree| WirePath::of(tree)).collect(),
            },
            CheckViolation::UnnameableProject {
                dir,
                derived,
                error,
            } => Self::UnnameableProject {
                absolute_path: WirePath::of(&dir),
                derived,
                error,
            },
            CheckViolation::IgnoredManifestKey { project, key } => Self::IgnoredManifestKey {
                project: project.clone(),
                key: key.listed_path(),
                nearest: key.nearest(),
            },
            CheckViolation::ListedKnownKey {
                project,
                entry,
                key,
            } => Self::ListedKnownKey {
                project: project.clone(),
                entry: entry.clone(),
                key: key.clone(),
            },
            CheckViolation::DanglingActiveProject {
                project,
                missing_dir,
            } => Self::DanglingActiveProject {
                project: project.clone(),
                missing_dir: WirePath::of(&missing_dir),
            },
            CheckViolation::UnreadableActiveProject { path, detail } => {
                Self::UnreadableActiveProject {
                    path: WirePath::of(&path),
                    detail: detail.clone(),
                }
            }
            CheckViolation::WeaveRootIdentityConflict {
                root,
                pointer_project,
                sub_kind,
            } => Self::WeaveRootIdentityConflict {
                root: WirePath::of(&root),
                pointer_project: pointer_project.map(|p| p.to_string()),
                sub_kind: sub_kind.into_wire(),
            },
            CheckViolation::Unmigrated { site } => Self::Unmigrated {
                sub_kind: site.sub_kind,
                place: site.place,
                standing: site.standing,
            },
            CheckViolation::UnreadableHolder {
                why,
                line,
                withholds,
                ..
            } => Self::UnreadableHolder {
                why,
                line,
                withholds,
            },
            CheckViolation::UnreadableOwnedState {
                project,
                state_path,
                error,
                active,
                ..
            } => Self::UnreadableOwnedState {
                project: project.clone(),
                state_path: WirePath::of(&state_path),
                error,
                active,
            },
            CheckViolation::UnreadableWorkweaveIndex {
                project,
                index_path,
                error,
                sub_kind,
            } => Self::UnreadableWorkweaveIndex {
                project: project.clone(),
                index_path: WirePath::of(&index_path),
                error,
                sub_kind,
            },
            CheckViolation::UnparseableProject {
                project,
                manifest_path,
                message,
                sub_kind,
            } => Self::UnparseableProject {
                project: project.clone(),
                manifest_path: WirePath::of(&manifest_path),
                message,
                sub_kind,
            },
            CheckViolation::WorkweaveTreeIntegrity {
                workweave_dir,
                sub_kind,
            } => Self::WorkweaveTreeIntegrity {
                workweave_dir: WirePath::of(&workweave_dir),
                sub_kind: sub_kind.into_wire(),
            },
            CheckViolation::Provenance {
                project,
                repo,
                sub_kind,
            } => Self::Provenance {
                absolute_path: abs(workspace_dir, &repo),
                path: repo.to_string(),
                project: project.clone(),
                sub_kind,
            },
            CheckViolation::CloneTopology {
                workspace_path,
                repo,
                sub_kind,
            } => Self::CloneTopology {
                absolute_path: WirePath::of(&workspace_path),
                path: repo.to_string(),
                sub_kind: sub_kind.into_wire(),
            },
            CheckViolation::Alignment {
                repo_path,
                project,
                sub_kind,
                branch,
                listed,
                next,
            } => Self::Alignment {
                repo_path: WirePath::of(&repo_path),
                project,
                sub_kind,
                branch,
                listed,
                next: next.map(|next| next.to_string()),
            },
            CheckViolation::StaleCheckoutRegistration {
                workweave,
                repo,
                worktree_path,
                recorded_in,
                stands_at,
                sub_kind,
            } => Self::StaleCheckoutRegistration {
                absolute_path: abs_in(&workweave, workspace_dir, workweave_dirs, &repo),
                path: repo.to_string(),
                workweave: workweave.clone(),
                worktree_path: WirePath::of(&worktree_path),
                stands_at: stands_at.as_deref().map(WirePath::of),
                recorded_in,
                sub_kind,
            },
            CheckViolation::OpStopped {
                workspace_dir: ws_dir,
                verb,
                started_at,
                manifest_unsettled,
            } => Self::OpStopped {
                workspace_dir: WirePath::of(&ws_dir),
                verb,
                started_at,
                manifest_unsettled,
            },
            CheckViolation::UnreadableOpRecord {
                workspace_dir: ws_dir,
                error,
            } => Self::UnreadableOpRecord {
                workspace_dir: WirePath::of(&ws_dir),
                error,
            },
            CheckViolation::DeadOpLease {
                workspace_dir: ws_dir,
                op_id,
                recorded_owner,
                sub_kind,
                created_at,
            } => Self::DeadOpLease {
                workspace_dir: WirePath::of(&ws_dir),
                op_id,
                recorded_owner: WirePath::of(&recorded_owner),
                sub_kind,
                created_at,
            },
            CheckViolation::ClaimOwnerUnreachable {
                claim_dir,
                op_id,
                recorded_owner,
            } => Self::ClaimOwnerUnreachable {
                claim_dir: WirePath::of(&claim_dir),
                op_id,
                recorded_owner: WirePath::of(&recorded_owner),
            },
            CheckViolation::ClaimUnreadable { file, seen } => Self::ClaimUnreadable {
                file: WirePath::of(&file),
                content: unreadable_claim_text(&seen),
            },
            CheckViolation::ClaimHolderUnreachable { file, held_by } => {
                Self::ClaimHolderUnreachable {
                    file: WirePath::of(&file),
                    held_by,
                }
            }
            CheckViolation::ClaimUnopenable { file, error } => Self::ClaimUnopenable {
                file: WirePath::of(&file),
                error,
            },
            CheckViolation::InterruptedCheckoutWrite {
                store,
                checkout,
                sub_kind,
                failed,
                op,
            } => Self::InterruptedCheckoutWrite {
                store: WirePath::of(&store),
                checkout: WirePath::of(&checkout),
                sub_kind,
                failed,
                op,
            },
            CheckViolation::CheckoutUnrecordedClean {
                workweave,
                repo,
                dir,
            } => Self::CheckoutUnrecordedClean {
                path: repo.to_string(),
                absolute_path: WirePath::of(&dir),
                workweave,
            },
            CheckViolation::CheckoutBusy {
                workweave,
                repo,
                dir,
                sub_kind,
                operation,
                process,
                host,
            } => Self::CheckoutBusy {
                path: repo.to_string(),
                absolute_path: WirePath::of(&dir),
                workweave,
                sub_kind,
                operation,
                process,
                host,
            },
            CheckViolation::CheckoutInterrupted {
                workweave,
                repo,
                dir,
                sub_kind,
                operation,
                op,
                failed,
                restoring,
            } => Self::CheckoutInterrupted {
                path: repo.to_string(),
                absolute_path: WirePath::of(&dir),
                workweave,
                sub_kind,
                operation,
                op,
                failed,
                restoring: restoring.map(|name| RestoringRestorePoint {
                    path: repo.to_string(),
                    restore_point: name.to_string(),
                }),
            },
            CheckViolation::OrphanedStartingState {
                workweave,
                repo,
                key,
                sub_kind,
            } => Self::OrphanedStartingState {
                absolute_path: abs_in(&workweave, workspace_dir, workweave_dirs, &repo),
                path: repo.to_string(),
                workweave: workweave.clone(),
                op_id: key.to_string(),
                sub_kind,
            },
            CheckViolation::OrphanedRecord {
                workweave,
                repo,
                op,
                steps,
            } => Self::OrphanedRecord {
                absolute_path: abs_in(&workweave, workspace_dir, workweave_dirs, &repo),
                path: repo.to_string(),
                workweave: workweave.clone(),
                op_id: op.to_string(),
                steps,
            },
            CheckViolation::EndedOutsideRecord {
                workweave, repo, ..
            } => Self::EndedOutsideRecord {
                absolute_path: abs_in(&workweave, workspace_dir, workweave_dirs, &repo),
                path: repo.to_string(),
                workweave: workweave.clone(),
            },
            CheckViolation::UnrecognizedStartingStateRef {
                workweave,
                repo,
                ref_name,
                ..
            } => Self::UnrecognizedStartingStateRef {
                absolute_path: abs_in(&workweave, workspace_dir, workweave_dirs, &repo),
                path: repo.to_string(),
                workweave: workweave.clone(),
                ref_name,
            },
            CheckViolation::UnanchoredRestorePoint {
                workweave,
                repo,
                restore_points,
            } => Self::UnanchoredRestorePoint {
                absolute_path: abs_in(&workweave, workspace_dir, workweave_dirs, &repo),
                path: repo.to_string(),
                workweave: workweave.clone(),
                restore_points: restore_points
                    .iter()
                    .map(|b| b.as_str().to_owned())
                    .collect(),
            },
            CheckViolation::CargoVersionSkew {
                crate_name,
                occurrences,
            } => Self::CargoVersionSkew {
                crate_name,
                occurrences: occurrences
                    .into_iter()
                    .map(|o| CargoSkewOccurrenceOutput {
                        member: o.member,
                        requirement: o.requirement,
                    })
                    .collect(),
            },
            CheckViolation::CargoPatchShadowing {
                weave_config,
                member_config,
                registry,
                crate_name,
            } => Self::CargoPatchShadowing {
                weave_config: WirePath::of(&weave_config),
                member_config: WirePath::of(&member_config),
                registry,
                crate_name,
            },
            CheckViolation::MissingCanonicalClone {
                workweave,
                repo,
                canonical_path,
            } => {
                let ww_dir = workweave_dirs
                    .get(&workweave)
                    .cloned()
                    .unwrap_or_else(|| workspace_dir.to_path_buf());
                Self::MissingCanonicalClone {
                    absolute_path: WirePath::of(&ww_dir.join(repo.as_path())),
                    path: repo.to_string(),
                    workweave: workweave.clone(),
                    canonical_path: WirePath::of(&canonical_path),
                }
            }
            CheckViolation::UninitializedSubmodule {
                workweave,
                repo,
                sub_kind,
                empty_paths,
            } => {
                let ww_dir = workweave_dirs.get(&workweave);
                let absolute_path = WirePath::of(
                    &ww_dir
                        .unwrap_or(&workspace_dir.to_path_buf())
                        .join(repo.as_path()),
                );
                Self::UninitializedSubmodule {
                    absolute_path,
                    path: repo.to_string(),
                    workweave: workweave.clone(),
                    sub_kind,
                    empty_paths,
                }
            }
            CheckViolation::PhantomMergeDriver {
                repo,
                pattern,
                driver,
            } => Self::PhantomMergeDriver {
                absolute_path: abs(workspace_dir, &repo),
                path: repo.to_string(),
                pattern,
                driver,
            },
        }
    }
}

// ---------------------------------------------------------------------------
// IssueOutput — wire-format mirror of Issue for `--json`
// ---------------------------------------------------------------------------
//
// Same split as `CheckViolation` -> `ViolationOutput`, and for the same
// reason: `Issue` is the integration contract's type, carried across a trait
// boundary third-party integrations implement, and the wire format is owned
// here. Nothing in `crate::integration` derives serde.

/// [`crate::integration::Severity`] on the wire.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SeverityOutput {
    Warning,
    Error,
}

/// [`IssueKind`] on the wire.
///
/// Externally tagged, which is the shape the findings page already documents
/// for `sub_kind`: a kind with no fields of its own is a plain string, and one
/// that carries fields is a single-key object whose key is the tag.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum IssueKindOutput {
    ToolMissing,
    ManagedFileMissing,
    ManagedFileDrift,
    ManagedFileUserHeld,
    Surfacing,
    ConfigRejected,
    MalformedSettings,
    MemberIncompatibility(MemberIncompatibilityOutput),
    DerivedStateStale,
    DisabledIntegrationArtifact,
    IntegrationFailed,
    CoreFinding,
}

/// The four facts a `member-incompatibility` predicate established, as fields
/// rather than as the sentence they are also rendered into.
#[derive(Debug, Serialize, JsonSchema)]
pub struct MemberIncompatibilityOutput {
    /// The managed file holding the incompatible value.
    pub path: WirePath,
    /// Display form of the `DefaultOnly` key.
    pub key: String,
    /// The value currently on disk.
    pub on_disk: String,
    /// The strongest value the members require.
    pub required: String,
    /// The member file carrying that requirement.
    pub required_by: String,
}

impl IssueKindOutput {
    fn from_kind(kind: &IssueKind) -> Self {
        match kind {
            IssueKind::ToolMissing => Self::ToolMissing,
            IssueKind::ManagedFileMissing => Self::ManagedFileMissing,
            IssueKind::ManagedFileDrift => Self::ManagedFileDrift,
            IssueKind::ManagedFileUserHeld => Self::ManagedFileUserHeld,
            IssueKind::Surfacing => Self::Surfacing,
            IssueKind::ConfigRejected => Self::ConfigRejected,
            IssueKind::MalformedSettings => Self::MalformedSettings,
            IssueKind::MemberIncompatibility(observation) => {
                Self::MemberIncompatibility(MemberIncompatibilityOutput {
                    path: WirePath::of(observation.path()),
                    key: observation.key().to_owned(),
                    on_disk: observation.on_disk().to_owned(),
                    required: observation.required().to_owned(),
                    required_by: observation.required_by().to_owned(),
                })
            }
            IssueKind::DerivedStateStale => Self::DerivedStateStale,
            IssueKind::DisabledIntegrationArtifact => Self::DisabledIntegrationArtifact,
            IssueKind::IntegrationFailed => Self::IntegrationFailed,
            IssueKind::CoreFinding => Self::CoreFinding,
        }
    }
}

impl IssueKind {
    /// The kebab-case tag this kind travels under: what [`IssueKindOutput`]
    /// serializes it as, and what `--kind` names.
    pub fn tag(&self) -> String {
        crate::wire_token::wire_token(&IssueKindOutput::from_kind(self))
    }
}

/// One integration-reported finding as it appears in `rwv doctor --json`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct IssueOutput {
    pub kind: IssueKindOutput,
    /// The integration that raised it, or `core` for a finding raised by
    /// `rwv doctor` itself while driving the integrations.
    pub integration: String,
    pub severity: SeverityOutput,
    /// Operator-facing prose. Everything a consumer routes on is a field —
    /// matching on this string is what `kind` exists to replace.
    pub message: String,
    /// Whether `rwv doctor --fix` acts on this finding. `false` for every
    /// finding of a kind `--fix` never repairs, and for content you hold the
    /// pen on that auto-repair would destroy.
    pub safe_to_fix: bool,
}

impl IssueOutput {
    /// Convert an internal [`Issue`] into its wire-format counterpart.
    pub fn from_issue(issue: Issue) -> Self {
        let safe_to_fix = issue.fix_permitted();
        Self {
            kind: IssueKindOutput::from_kind(&issue.kind),
            integration: issue.source.name().to_string(),
            severity: match issue.severity {
                crate::integration::Severity::Warning => SeverityOutput::Warning,
                crate::integration::Severity::Error => SeverityOutput::Error,
            },
            message: issue.message.to_string(),
            safe_to_fix,
        }
    }
}

/// Enumerate the distinct workweave containers to scan for reconciliation.
///
/// Every project records its own basedir in its workweave index; the
/// default `<parent-of-primary>/.workweaves` is also always scanned so that
/// a workspace without any registered containers (bootstrap case for a
/// pre-registry workspace) still surfaces on-disk workweaves. Duplicates are
/// collapsed by path to avoid double-reporting.
/// Findings for marker-bearing directories one level below `dir`, which is
/// itself a marker-less child of a workweave container.
///
/// That shape is what a multi-segment project name used to produce: the `/`
/// rendered through into the directory name, so the workweave landed a level
/// down and its first segment was left behind as a directory carrying no
/// marker. The container scan reads immediate children only, so without this
/// the workweave is invisible and the leftover segment is reported as a stray
/// an operator is told to remove — advice that would take a live workweave
/// with it.
///
/// Empty when `dir` holds no marker-bearing child, which is the ordinary
/// stray directory the caller reports instead.
fn nested_workweave_findings(ws_root: &Path, dir: &Path) -> Vec<CheckViolation> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let child = entry.path();
        if !child.is_dir() {
            continue;
        }
        let Ok(Some(marker)) = crate::workspace::WorkweaveMarker::read(&child) else {
            continue;
        };
        let basename = child.file_name().map(|n| n.to_string_lossy().into_owned());
        let name = crate::workweave::workweave_name_for_path(ws_root, marker.project(), &child)
            .ok()
            .flatten()
            .or_else(|| {
                basename
                    .as_deref()
                    .and_then(|b| crate::workspace::workweave_name_in(marker.project(), b))
            });
        let Some(name) = name else {
            continue;
        };
        found.push(CheckViolation::WorkweaveTreeIntegrity {
            workweave_dir: child.clone(),
            sub_kind: WorkweaveTreeIntegrityKind::NestedWorkweaveDir {
                project: marker.project().clone(),
                workweave_name: name.clone(),
                expected_dir_name: WorkweaveId {
                    project: marker.project().clone(),
                    name: name.clone(),
                }
                .flat()
                .to_string(),
            },
        });
    }
    found
}

fn workweave_containers_for_scan(ws_root: &Path, reach: &Reach) -> BTreeSet<CanonicalPath> {
    let mut containers = BTreeSet::new();
    containers.insert(CanonicalPath::of(&crate::workweave_index::default_basedir(
        ws_root,
    )));
    for project in reach.projects(ws_root) {
        if let Ok(Some(idx)) = crate::workweave_index::read(ws_root, &project) {
            if let Some(basedir) = idx.basedir {
                containers.insert(basedir);
            }
        }
    }
    containers
}

/// Re-point a `dangling-parent` workweave marker's `parent:` field to
/// `primary` (which always exists).
///
/// The `workweave-tree-integrity` / `dangling-parent` violation message
/// already tells the operator to "re-point parent to a valid workspace";
/// `--fix` gives that instruction a verb. Primary is the safe universal
/// target: it is guaranteed present, and lineage remains sound because a
/// workweave's unique work ultimately lands in primary regardless of the
/// intermediate chain.
///
/// `marker_dir` is the workweave directory whose `.rwv-workweave` will be
/// rewritten. Returns `true` if the marker was rewritten, `false` if the
/// parent already resolves (a race where the dangling condition healed before
/// the fix ran). `Err` only on I/O or a genuinely unreadable/legacy marker.
///
/// The `parent:` path is rewritten to `primary`'s canonical path; the marker's
/// other fields (`primary`, `project`) are preserved. Branch names are NOT
/// touched — they are creation-time namespaces, not lineage.
pub fn fix_dangling_parent(marker_dir: &Path, primary: &Path) -> anyhow::Result<bool> {
    let marker = crate::workspace::WorkweaveMarker::read(marker_dir)
        .with_context(|| {
            format!(
                "failed to read {}/.rwv-workweave for --fix",
                marker_dir.display()
            )
        })?
        .ok_or_else(|| {
            refusal(
                RefusalKind::RepairTargetChanged,
                format!(
                    "{}/.rwv-workweave vanished before --fix could re-point it",
                    marker_dir.display()
                ),
            )
        })?;

    // Race guard: if the parent already exists, the dangling condition healed
    // (e.g. the parent was recreated) — leave the marker alone.
    if marker.parent().as_path().exists() {
        return Ok(false);
    }

    crate::workspace::reparent(primary, marker_dir, marker, primary).with_context(|| {
        format!(
            "failed to re-point {}/.rwv-workweave during --fix",
            marker_dir.display()
        )
    })?;
    Ok(true)
}

// ---------------------------------------------------------------------------
// Pre-schema member-entry keys
// ---------------------------------------------------------------------------

/// What [`fix_manifest`] did.
pub(crate) enum ManifestFix {
    /// The working file was rewritten; `committed` is whether HEAD's file was
    /// too, and `kept` the restore point of the checkout taken first, where one was.
    Rewritten {
        committed: bool,
        kept: Option<String>,
    },
    Withheld(String),
}

/// Rewrite the project's `rwv.toml` with `rewrite`, in the working file and
/// in HEAD's, and commit only HEAD's rewrite under `message`; with `keep`,
/// keep the checkout as a restore point before anything is written.
///
/// HEAD's rewrite is recorded for the next commit as content rather than from
/// the working file, and the commit takes `rwv.toml` alone, so it holds the
/// rewrite and nothing else the working file or the next-commit record
/// carries; the working file is then rewritten with its other edits in place.
/// Withheld, with nothing touched, while an operation is in progress in the
/// project repo.
pub(crate) fn fix_manifest(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    manifest_path: &Path,
    rewrite: &dyn Fn(&str) -> anyhow::Result<Option<String>>,
    nothing: &str,
    message: &str,
    keep: bool,
) -> anyhow::Result<ManifestFix> {
    let file = Path::new(Manifest::FILE_NAME);
    let project_dir = manifest_path
        .parent()
        .with_context(|| format!("{} has no directory", manifest_path.display()))?;
    let working = std::fs::read_to_string(manifest_path)
        .with_context(|| format!("failed to read {}", manifest_path.display()))?;
    let working_rewritten = rewrite(&working)?;
    let committed = views.head(vcs, project_dir).ok().and_then(|head| {
        views
            .store_handle(vcs, project_dir)
            .and_then(|store| store.history().text(head.id(), Manifest::FILE_NAME))
            .ok()
            .flatten()
    });
    let committed_rewritten = match committed {
        Some(text) => rewrite(&text)?,
        None => None,
    };
    if working_rewritten.is_none() && committed_rewritten.is_none() {
        return Ok(ManifestFix::Withheld(nothing.to_owned()));
    }
    if committed_rewritten.is_some() {
        if let Some(op) = views.mid_operation(vcs, project_dir) {
            return Ok(ManifestFix::Withheld(format!(
                "a {} is in progress in the project repo; finish or abort it first",
                op.operation()
            )));
        }
    }
    let kept = match keep {
        true => views
            .keep_edits(vcs, project_dir)?
            .map(|witness| witness.backup().name.to_string()),
        false => None,
    };
    let mut write_working = || match &working_rewritten {
        Some(text) => crate::durable_file::replace(manifest_path, text.as_bytes())
            .with_context(|| format!("failed to write {}", manifest_path.display())),
        None => Ok(()),
    };
    match &committed_rewritten {
        Some(committed_rewritten) => {
            crate::repin::commit_after_writing(
                vcs,
                views,
                project_dir,
                file,
                committed_rewritten.as_bytes(),
                message,
                &mut write_working,
            )?;
        }
        None => write_working()?,
    }
    Ok(ManifestFix::Rewritten {
        committed: committed_rewritten.is_some(),
        kept,
    })
}

/// Remove the keys the project's `rwv.toml` does not take, keeping the
/// checkout as a restore point first, as [`fix_manifest`] rewrites; the keys
/// removed are the second value.
fn fix_unknown_manifest_keys(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    manifest_path: &Path,
    keys: &[crate::manifest::UnknownKey],
) -> anyhow::Result<ManifestFix> {
    let named: Vec<String> = keys.iter().map(|key| key.key.clone()).collect();
    fix_manifest(
        vcs,
        views,
        manifest_path,
        &|text| Ok(crate::manifest::drop_unknown_keys(text).map(|(text, _)| text)),
        &format!("{} holds no key it does not take", Manifest::FILE_NAME),
        &format!(
            "chore: remove {} rwv.toml does not take (rwv doctor --fix --drop-unknown-keys)",
            named.join(", ")
        ),
        true,
    )
}

// ---------------------------------------------------------------------------
// Workweave-tree integrity scanning
// ---------------------------------------------------------------------------

/// Reconcile every project's workweave index against on-disk state.
///
/// Emits three registry-specific finding kinds:
///
/// * `stale-registry-entry` — a recorded name → path whose validation fails
///   (missing directory, missing / foreign / cross-project marker) or whose
///   marker disagrees with the entry. `rwv doctor --fix` restores the marker
///   where the worktree relation still holds, else prunes the entry.
/// * `unregistered-workweave` — a marker-bearing workweave present in a
///   container that is NOT recorded in that project's index. Adoptable via
///   `rwv doctor --fix`. Silent adoption in read paths is deliberately not
///   done — adoption is an operator-consented act.
/// * `unreadable-workweave-index` — the file exists and does not parse. This
///   is the read that decides the other three, so it is also the read that
///   reports its own failure: a project whose index does not parse is
///   excluded from pass 2 rather than having every workweave on disk
///   reported as `unregistered-workweave`, whose repair reads this same file.
///
/// The scan iterates every project's recorded container and every workspace
/// a linked checkout of a project clone sits in, so a workweave `create
/// --dir` placed outside every container keeps coverage. Bootstrapping
/// workspaces (no index
/// yet, live workweaves at the compiled-in default) surface every
/// marker-bearing directory as `unregistered-workweave` — the intended
/// self-heal path is `rwv doctor --fix` on first run after upgrade.
/// One finding per project whose accepted-generation record is present and
/// unreadable.
///
/// Per project rather than per generated file: the record that would name the
/// attested files is the one that cannot be read.
fn scan_unreadable_owned_state(ws_root: &Path) -> Vec<CheckViolation> {
    let presented = crate::workspace::observe_root(ws_root)
        .and_then(|observation| observation.presented_project().cloned());
    crate::workspace::discover_projects(ws_root)
        .into_iter()
        .filter_map(|project| {
            let project_dir = crate::workspace::project_dir(ws_root, &project);
            crate::owned_state::unreadable_ledger(&project_dir)
                .filter(|fault| fault.earlier.is_none())
                .map(|fault| {
                    let active = presented.as_ref() == Some(&project);
                    CheckViolation::UnreadableOwnedState {
                        state_path: crate::owned_state::ledger_path(&project_dir).reported(),
                        project,
                        error: fault.cause,
                        active,
                        newer: fault.newer,
                    }
                })
        })
        .collect()
}

fn scan_registry_reconciliation(
    views: &crate::views::Views,
    ws_root: &Path,
    reach: &Reach,
) -> Vec<CheckViolation> {
    let mut violations = Vec::new();

    // Pass 1 — every recorded entry that fails validation is stale. Also
    // collect the set of validated (project, canonical-path) pairs so
    // pass 2 can identify unregistered orphans without double-reporting
    // ones the operator already recorded.
    let mut recorded_valid_paths: std::collections::HashSet<(String, CanonicalPath)> =
        std::collections::HashSet::new();
    let primary = CanonicalPath::of(ws_root);
    let mut unreadable_index_projects: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    for project in reach.projects(ws_root) {
        let old = crate::workweave_index::old_path_file(ws_root, &project);
        if old.exists() {
            unreadable_index_projects.insert(project.as_str().to_string());
            violations.push(CheckViolation::UnreadableWorkweaveIndex {
                project: project.clone(),
                index_path: old.reported(),
                error: "it is at the path an earlier release kept the index, which this \
                        release does not read"
                    .to_owned(),
                sub_kind: UnreadableIndexKind::Rebuildable,
            });
            continue;
        }
        let index = match crate::workweave_index::read(ws_root, &project) {
            Ok(Some(idx)) => Some(idx),
            Ok(None) => None,
            Err(e) => {
                unreadable_index_projects.insert(project.as_str().to_string());
                if let Some(index_path) = crate::workweave_index::index_path(ws_root, &project) {
                    violations.push(CheckViolation::UnreadableWorkweaveIndex {
                        project: project.clone(),
                        index_path: index_path.reported(),
                        error: format!("{e:#}"),
                        sub_kind: if crate::known_schema::is_written_by_newer(&e) {
                            UnreadableIndexKind::Newer
                        } else {
                            UnreadableIndexKind::Rebuildable
                        },
                    });
                }
                None
            }
        };
        for (name, entry) in index.iter().flat_map(|idx| idx.workweaves.iter()) {
            let path = &entry.path;
            if let Reach::Seat { dir, .. } = reach {
                if !path.same_directory(dir) {
                    continue;
                }
            }
            let validation =
                crate::workweave::validate_registry_entry(&primary, &project, path.as_path());
            match validation {
                crate::workweave::RegistryEntryValidation::Valid => {
                    recorded_valid_paths.insert((project.as_str().to_string(), path.clone()));
                    if project_dir(path.as_path(), &project)
                        .symlink_metadata()
                        .is_err()
                        && matches!(crate::op_state::read_owner(path.as_path()), Ok(None))
                    {
                        violations.push(CheckViolation::WorkweaveTreeIntegrity {
                            workweave_dir: path.as_path().to_path_buf(),
                            sub_kind: WorkweaveTreeIntegrityKind::UnfinishedDelete {
                                project: project.clone(),
                                workweave_name: name.clone(),
                            },
                        });
                        continue;
                    }
                    if let Ok(Some(disagreement)) =
                        crate::workspace::disagreement_at(views, path.as_path())
                    {
                        violations.push(CheckViolation::WorkweaveTreeIntegrity {
                            workweave_dir: path.as_path().to_path_buf(),
                            sub_kind: WorkweaveTreeIntegrityKind::StaleRegistryEntry {
                                project: project.clone(),
                                workweave_name: name.clone(),
                                recorded_path: path.as_path().to_path_buf(),
                                reason: disagreement.what(),
                            },
                        });
                    }
                }
                crate::workweave::RegistryEntryValidation::MissingDirectory
                    if registers_under(views, &primary, &project, path.as_path()) => {}
                crate::workweave::RegistryEntryValidation::MarkerNewer { detail } => {
                    recorded_valid_paths.insert((project.as_str().to_string(), path.clone()));
                    violations.push(CheckViolation::WorkweaveTreeIntegrity {
                        workweave_dir: path.as_path().to_path_buf(),
                        sub_kind: WorkweaveTreeIntegrityKind::UnreadableMarker { detail },
                    });
                }
                other => {
                    let reason = match other {
                        crate::workweave::RegistryEntryValidation::MissingDirectory => {
                            "recorded directory does not exist".to_string()
                        }
                        crate::workweave::RegistryEntryValidation::MissingMarker => {
                            "recorded directory has no `.rwv-workweave` marker".to_string()
                        }
                        crate::workweave::RegistryEntryValidation::ForeignPrimary => {
                            "marker `primary` does not match this workspace".to_string()
                        }
                        crate::workweave::RegistryEntryValidation::ProjectMismatch { actual } => {
                            format!(
                                "marker records project `{}`, not `{}`",
                                actual.as_str(),
                                project.as_str()
                            )
                        }
                        crate::workweave::RegistryEntryValidation::MarkerUnreadable { detail } => {
                            format!("marker is unreadable ({detail})")
                        }
                        crate::workweave::RegistryEntryValidation::Valid
                        | crate::workweave::RegistryEntryValidation::MarkerNewer { .. } => {
                            unreachable!()
                        }
                    };
                    violations.push(CheckViolation::WorkweaveTreeIntegrity {
                        workweave_dir: path.as_path().to_path_buf(),
                        sub_kind: WorkweaveTreeIntegrityKind::StaleRegistryEntry {
                            project: project.clone(),
                            workweave_name: name.clone(),
                            recorded_path: path.as_path().to_path_buf(),
                            reason,
                        },
                    });
                }
            }
        }
    }

    // Pass 2 — every marker-bearing workweave on disk that is not in the
    // validated set is an orphan: one a linked checkout of a project clone
    // sits in, wherever its directory is, and one in a scanned container
    // whose checkout is not linked. A project whose index
    // did not parse has no validated set to be absent from, so "orphan" is
    // not a fact about it — `unreadable-workweave-index` above is.
    let mut seen_orphans = std::collections::HashSet::new();
    let mut seen_duplicates = std::collections::HashSet::new();
    let candidates: Vec<(WorkweaveId, PathBuf)> = match reach {
        Reach::Seat { project, dir } => crate::workspace::WorkweaveMarker::read(dir)
            .ok()
            .flatten()
            .filter(|marker| marker.project() == project)
            .map(|marker| {
                (
                    WorkweaveId {
                        project: project.clone(),
                        name: marker.name().clone(),
                    },
                    dir.clone(),
                )
            })
            .into_iter()
            .collect(),
        Reach::Weave | Reach::Project(_) => {
            let linked = reach.projects(ws_root).into_iter().flat_map(|project| {
                linked_workweaves(views, ws_root, &project)
                    .into_iter()
                    .map(move |(marker, dir)| {
                        (
                            WorkweaveId {
                                project: project.clone(),
                                name: marker.name().clone(),
                            },
                            dir,
                        )
                    })
            });
            let in_containers = workweave_containers_for_scan(ws_root, reach)
                .into_iter()
                .flat_map(|container| {
                    crate::workweave::doctor_scan_container(ws_root, container.as_path())
                });
            linked.chain(in_containers).collect()
        }
    };
    for (workweave, dir) in candidates {
        if unreadable_index_projects.contains(workweave.project.as_str()) {
            continue;
        }
        let canonical = CanonicalPath::of(&dir);
        let key = (workweave.project.as_str().to_string(), canonical.clone());
        if recorded_valid_paths.contains(&key) {
            continue;
        }
        if !seen_orphans.insert(canonical) {
            continue;
        }
        let claimants = workweave_claimants(views, ws_root, &workweave.project, &workweave.name);
        if claimants.len() > 1 {
            if seen_duplicates.insert(workweave.clone()) {
                let settle = settle_duplicate_name(
                    views,
                    ws_root,
                    &workweave.project,
                    &workweave.name,
                    &claimants,
                );
                let removable = removable_copies(
                    views,
                    ws_root,
                    &workweave.project,
                    &workweave.name,
                    &claimants,
                );
                violations.push(CheckViolation::WorkweaveTreeIntegrity {
                    workweave_dir: dir,
                    sub_kind: WorkweaveTreeIntegrityKind::DuplicateName {
                        project: workweave.project.clone(),
                        workweave_name: workweave.name.clone(),
                        claimants,
                        settle,
                        removable,
                    },
                });
            }
            continue;
        }
        violations.push(CheckViolation::WorkweaveTreeIntegrity {
            workweave_dir: dir,
            sub_kind: WorkweaveTreeIntegrityKind::UnregisteredWorkweave {
                project: workweave.project.clone(),
                workweave_name: workweave.name.clone(),
            },
        });
    }

    violations
}

/// Each workweave of `ws_root`'s `project` a linked checkout of the project
/// clone sits in, wherever its directory is, with its marker.
fn linked_workweaves(
    views: &crate::views::Views,
    ws_root: &Path,
    project: &crate::manifest::ProjectName,
) -> Vec<(crate::workspace::WorkweaveMarker, PathBuf)> {
    let primary = CanonicalPath::of(ws_root);
    linked_roots(views, ws_root, project)
        .into_iter()
        .filter_map(|root| {
            let marker = crate::workspace::WorkweaveMarker::read(&root).ok()??;
            (marker.names_primary(&primary) && marker.project() == project)
                .then_some((marker, root))
        })
        .collect()
}

/// The workspace roots, other than `ws_root`, that the project clone's linked
/// checkouts sit in.
fn linked_roots(
    views: &crate::views::Views,
    ws_root: &Path,
    project: &crate::manifest::ProjectName,
) -> Vec<PathBuf> {
    crate::workweave::linked_workspace_roots(views, ws_root, project)
}

/// Every directory of `ws_root`'s `project` whose marker claims `name`: among
/// the workspaces a linked checkout of the project clone sits in, the
/// children of each workweave container, and the directory the index records
/// under that name.
pub(crate) fn workweave_claimants(
    views: &crate::views::Views,
    ws_root: &Path,
    project: &crate::manifest::ProjectName,
    name: &WorkweaveName,
) -> Vec<PathBuf> {
    let primary = CanonicalPath::of(ws_root);
    let recorded = crate::workweave_index::read(ws_root, project)
        .ok()
        .flatten()
        .and_then(|index| {
            index
                .workweaves
                .get(name)
                .map(|entry| entry.path.as_path().to_path_buf())
        });
    let in_containers = workweave_containers_for_scan(ws_root, &Reach::Project(project.clone()))
        .into_iter()
        .filter_map(|container| std::fs::read_dir(container.as_path()).ok())
        .flat_map(|entries| entries.flatten().map(|entry| entry.path()));
    let mut seen = BTreeSet::new();
    let mut found = Vec::new();
    for dir in linked_roots(views, ws_root, project)
        .into_iter()
        .chain(in_containers)
        .chain(recorded)
    {
        if !dir.is_dir() || !seen.insert(CanonicalPath::of(&dir)) {
            continue;
        }
        let Ok(Some(marker)) = crate::workspace::WorkweaveMarker::read(&dir) else {
            continue;
        };
        if marker.names_primary(&primary) && marker.project() == project && marker.name() == name {
            found.push(dir);
        }
    }
    found.sort();
    found
}

/// What settles a name more than one directory's marker claims: for each
/// claimant but the one the index records (or, recording none, the first), the
/// verb that names it otherwise, or, for a copy whose checkouts the VCS
/// records in another directory, that it is one.
pub(crate) fn settle_duplicate_name(
    views: &crate::views::Views,
    ws_root: &Path,
    project: &crate::manifest::ProjectName,
    name: &WorkweaveName,
    claimants: &[PathBuf],
) -> Vec<String> {
    let kept = claimant_kept(ws_root, project, name, claimants);
    claimants
        .iter()
        .filter(|dir| {
            kept.as_deref()
                .is_none_or(|kept| CanonicalPath::of(kept) != CanonicalPath::of(dir))
        })
        .map(|dir| {
            let checkout = project_dir(dir, project);
            if let Some((original, state)) = copy_of_another(views, dir, &checkout) {
                return match state {
                    CopyState::Clean => format!(
                        "{} is a copy: its project checkout is the one at {}, and it holds no \
                         uncommitted or untracked work; `{}` removes it",
                        dir.display(),
                        original.display(),
                        crate::workspace::rwv_line(ws_root, "doctor --fix")
                    ),
                    CopyState::Holds(paths) => format!(
                        "{} is a copy: its project checkout is the one at {}, and it holds {} \
                         changed or untracked path(s) ({}) that the original does not; keep \
                         what you want from it, then remove the directory",
                        dir.display(),
                        original.display(),
                        paths.len(),
                        paths.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
                    ),
                    CopyState::Unread(why) => format!(
                        "{} is a copy: its project checkout is the one at {}, and what it holds \
                         could not be read ({why}), so it is not removed",
                        dir.display(),
                        original.display(),
                    ),
                };
            }
            let parent = crate::workspace::WorkweaveMarker::read(dir)
                .ok()
                .flatten()
                .map(|marker| marker.parent().as_path().to_path_buf())
                .unwrap_or_else(|| ws_root.to_path_buf());
            let other = other_name_for(project, name, dir);
            format!(
                "rwv -C {} workweave create {other} --project {project} --dir {}",
                crate::workspace::quoted(&parent),
                crate::workspace::quoted(dir)
            )
        })
        .collect()
}

/// The claimant the index records for `name`, else the first.
fn claimant_kept(
    ws_root: &Path,
    project: &crate::manifest::ProjectName,
    name: &WorkweaveName,
    claimants: &[PathBuf],
) -> Option<PathBuf> {
    let recorded = crate::workweave_index::read(ws_root, project)
        .ok()
        .flatten()
        .and_then(|index| index.workweaves.get(name).map(|entry| entry.path.clone()));
    recorded
        .filter(|recorded| claimants.iter().any(|dir| recorded.same_directory(dir)))
        .map(|recorded| recorded.as_path().to_path_buf())
        .or_else(|| claimants.first().cloned())
}

/// What a directory proven a copy of another workweave holds.
enum CopyState {
    Clean,
    Holds(Vec<String>),
    Unread(VcsError),
}

/// Where the copy at `dir`, whose project checkout is `checkout`, was copied
/// from, and what its own status says it holds. `None` where `dir` is no copy
/// of a directory that still stands.
fn copy_of_another(
    views: &crate::views::Views,
    dir: &Path,
    checkout: &Path,
) -> Option<(PathBuf, CopyState)> {
    let vcs = crate::vcs::project_vcs();
    let original = views
        .checkout(&*vcs, checkout)
        .ok()?
        .recorded_elsewhere
        .clone()?;
    if !original.exists() {
        return None;
    }
    let mut held: Vec<String> = Vec::new();
    let mut unread = None;
    let mut pending = vec![dir.to_path_buf()];
    while let Some(here) = pending.pop() {
        if views.handle(&*vcs, &here).is_ok() {
            match views
                .checkout(&*vcs, &here)
                .map(|view| view.reported_paths())
            {
                Ok(paths) => held.extend(paths),
                Err(e) => unread = unread.or(Some(e)),
            }
        }
        let Ok(entries) = std::fs::read_dir(&here) else {
            continue;
        };
        for entry in entries.flatten() {
            let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
            if is_dir && entry.file_name() != crate::git::GIT_DIR_ENTRY_NAME {
                pending.push(entry.path());
            }
        }
    }
    held.sort();
    held.dedup();
    let state = match unread {
        Some(e) => CopyState::Unread(e),
        None if held.is_empty() => CopyState::Clean,
        None => CopyState::Holds(held),
    };
    Some((original, state))
}

/// The claimants of `name`, other than the one the index keeps, that are
/// copies holding no uncommitted or untracked work.
fn removable_copies(
    views: &crate::views::Views,
    ws_root: &Path,
    project: &crate::manifest::ProjectName,
    name: &WorkweaveName,
    claimants: &[PathBuf],
) -> Vec<PathBuf> {
    let kept = claimant_kept(ws_root, project, name, claimants);
    claimants
        .iter()
        .filter(|dir| {
            kept.as_deref()
                .is_none_or(|kept| CanonicalPath::of(kept) != CanonicalPath::of(dir))
        })
        .filter(|dir| {
            matches!(
                copy_of_another(views, dir, &project_dir(dir, project)),
                Some((_, CopyState::Clean))
            )
        })
        .cloned()
        .collect()
}

/// A name for `dir` other than `name`: the one its directory's name spells,
/// else `<name>-2`.
fn other_name_for(
    project: &crate::manifest::ProjectName,
    name: &WorkweaveName,
    dir: &Path,
) -> WorkweaveName {
    let base = dir.file_name().and_then(|base| base.to_str());
    base.and_then(|base| {
        crate::workspace::workweave_name_in(project, base).or_else(|| WorkweaveName::new(base).ok())
    })
    .filter(|other| other != name)
    .or_else(|| WorkweaveName::new(format!("{}-2", name.as_str())).ok())
    .unwrap_or_else(|| name.clone())
}

/// What [`rebuild_workweave_index`] wrote: the workweaves it lists, and the
/// directories other than the default basedir they stand in.
pub struct RebuiltIndex {
    pub names: Vec<WorkweaveName>,
    pub elsewhere: BTreeSet<CanonicalPath>,
}

/// Rebuild `project`'s unreadable workweave index from the markers of the
/// workweaves the project clone's linked checkouts sit in, wherever their
/// directories are; `None` where the index read by the time its claim was
/// held.
pub fn rebuild_workweave_index(
    views: &crate::views::Views,
    ws_root: &Path,
    project: &crate::manifest::ProjectName,
) -> anyhow::Result<Option<RebuiltIndex>> {
    for root in linked_roots(views, ws_root, project) {
        if let Err(e) = crate::workspace::WorkweaveMarker::read(&root) {
            if crate::known_schema::is_written_by_newer(&e) {
                return Err(e);
            }
        }
    }
    let mut found: Vec<_> = linked_workweaves(views, ws_root, project)
        .into_iter()
        .map(|(marker, root)| {
            (
                marker.name().clone(),
                CanonicalPath::of(&root),
                marker.parent().clone(),
            )
        })
        .collect();
    found.sort();
    let claimed_twice: BTreeSet<WorkweaveName> = found
        .windows(2)
        .filter(|pair| pair[0].0 == pair[1].0)
        .map(|pair| pair[0].0.clone())
        .collect();
    found.retain(|(name, ..)| !claimed_twice.contains(name));
    let names = found.iter().map(|(name, ..)| name.clone()).collect();
    let default = CanonicalPath::of(&crate::workweave_index::default_basedir(ws_root));
    let elsewhere = found
        .iter()
        .filter_map(|(_, path, _)| path.as_path().parent().map(CanonicalPath::of))
        .filter(|dir| *dir != default)
        .collect();
    Ok(crate::workweave_index::rebuild(ws_root, project, &found)?
        .then_some(RebuiltIndex { names, elsewhere }))
}

/// The line that records `dir` as the directory `project`'s new workweaves
/// are created in.
pub fn set_basedir_command(
    ws_root: &Path,
    project: &crate::manifest::ProjectName,
    dir: &Path,
) -> String {
    format!(
        "rwv -C {} workweave set-default-create-basedir {} --project {project}",
        crate::workspace::quoted(ws_root),
        crate::workspace::quoted(dir)
    )
}

/// What the `--fix` of an unreadable index says it did, past the names.
pub(crate) fn rebuilt_basedir_text(
    ws_root: &Path,
    project: &crate::manifest::ProjectName,
    elsewhere: &BTreeSet<CanonicalPath>,
) -> String {
    let default = crate::workweave_index::default_basedir(ws_root);
    if elsewhere.is_empty() {
        return format!(
            "; no basedir was recorded, so new workweaves are created in {}",
            default.display()
        );
    }
    format!(
        "; no basedir was recorded, so new workweaves are created in {}, and the existing ones \
         stand elsewhere; this records a directory they stand in as the one new workweaves are \
         created in:\n  {}",
        default.display(),
        elsewhere
            .iter()
            .map(|dir| set_basedir_command(ws_root, project, dir.as_path()))
            .collect::<Vec<_>>()
            .join("\n  ")
    )
}

/// Adopt an on-disk workweave into its project's workweave index, with the
/// parent its marker records.
///
/// Called by `rwv doctor --fix` for each `UnregisteredWorkweave` finding.
/// Idempotent: a race with a concurrent `workweave create` recording the
/// same entry is harmless (the writer replaces the entry with an
/// identical value).
pub fn fix_unregistered_workweave(
    ws_root: &Path,
    project: &crate::manifest::ProjectName,
    workweave_name: &WorkweaveName,
    workweave_dir: &Path,
) -> anyhow::Result<()> {
    let marker = crate::workspace::WorkweaveMarker::read(workweave_dir)?.ok_or_else(|| {
        refusal(
            RefusalKind::RepairTargetChanged,
            format!(
                "{}/.rwv-workweave vanished before --fix could adopt the workweave",
                workweave_dir.display()
            ),
        )
    })?;
    crate::workweave_index::record_workweave(
        ws_root,
        project,
        workweave_name,
        CanonicalPath::of(workweave_dir),
        marker.parent().clone(),
    )
}

/// What `rwv doctor --fix` did with a stale registry entry.
pub enum StaleEntryFix {
    /// The directory is still a worktree of the project clone: its marker
    /// was written again from the entry.
    MarkerRestored,
    /// Nothing the entry names is left to restore: the entry was removed.
    Pruned,
}

/// Repair a stale entry of a project's workweave index: restore the marker
/// from the entry where the worktree relation still holds, else prune the
/// entry.
///
/// Called by `rwv doctor --fix` for each `StaleRegistryEntry` finding.
/// Idempotent.
pub fn fix_stale_registry_entry(
    ws_root: &Path,
    project: &crate::manifest::ProjectName,
    workweave_name: &WorkweaveName,
) -> anyhow::Result<StaleEntryFix> {
    let primary = CanonicalPath::of(ws_root);
    let entry = crate::workweave_index::read(ws_root, project)?
        .and_then(|index| index.workweaves.get(workweave_name).cloned());
    if let Some(entry) = &entry {
        if crate::workspace::restore_marker_of_entry(&primary, project, workweave_name, entry)? {
            return Ok(StaleEntryFix::MarkerRestored);
        }
    }
    crate::workweave_index::forget_workweave(ws_root, project, workweave_name)?;
    Ok(StaleEntryFix::Pruned)
}

/// Scan the workweave parent directories for `.rwv-workweave` marker tree
/// anomalies.
///
/// Checks performed:
///
/// 1. **`dangling-parent`** — marker's `parent:` path does not exist on disk.
///    Auto-fixable via `rwv doctor --fix` (re-points to primary); the other
///    three shape sub-kinds are report-only.
/// 2. **`parent-chain-anomaly`** — cycle (A→B→A…), parent==self, or the
///    parent marker's `project` differs from the child's `project`.
/// 3. **`unregistered-dir`** — a directory under a workweave container that
///    has no `.rwv-workweave` marker file.
/// 4. **`foreign-primary`** — marker's `primary:` does not canonicalize to
///    `ws_root`.
/// 5. **`stale-registry-entry`** — a workweave index entry whose recorded
///    path fails marker round-trip validation or whose marker disagrees with
///    it. Auto-fixable (`--fix` restores the marker where the worktree
///    relation holds, else prunes the entry).
/// 6. **`unregistered-workweave`** — a marker-bearing workweave present on
///    disk but absent from its project's index. Auto-fixable (`--fix`
///    adopts the entry). This is also the migration surface for
///    workspaces that predate the registry: run `rwv doctor --fix` to
///    self-heal the index from the on-disk workweaves.
///
/// Workweave containers are enumerated per project (every recorded
/// container, plus the compiled-in default), so per-workweave placement
/// overrides get coverage.
/// Scan for weave roots carrying BOTH `.rwv-active` and `.rwv-workweave`.
///
/// `.rwv-active` and `.rwv-workweave` occupy one tier of the resolution
/// chain, not two: a primary root carries the pointer, a workweave root
/// carries the marker, never both. rwv itself no longer writes a pointer into
/// a workweave root, so a tree holding both got there some other way — a hand
/// edit, an out-of-band directory copy, or a workweave created by a build
/// from before the exclusivity rule. This scan is what makes the rule
/// enforced rather than merely intended.
///
/// **Which roots are inspected.** `primary_root` itself, `active_path` (the
/// weave the invocation resolved into, which is the only way a tree outside
/// every recorded container gets looked at), and every directory in every
/// container recorded for this workspace. Deduplicated by canonical path, so
/// one `rwv doctor` at primary covers the whole workspace in a single pass.
///
/// **Which arm class this is.** Workspace-rooted: the scan starts from
/// `primary_root` unconditionally and repairs whichever tree holds the
/// conflict, so `--fix` run inside workweave A will clear a stray pointer in
/// sibling workweave B. That is the same scoping the registry, dangling-parent
/// and dangling-active-project arms already have, and for the same reason —
/// the evidence that classifies a tree (the registry) lives only at primary,
/// so there is no per-weave view of it to bind to.
fn scan_weave_root_identity(
    primary_root: &Path,
    active_path: &Path,
    reach: &Reach,
) -> Vec<CheckViolation> {
    let mut roots: Vec<PathBuf> = vec![active_path.to_path_buf()];
    if reach.includes_primary() {
        roots.push(primary_root.to_path_buf());
        for container in workweave_containers_for_scan(primary_root, reach) {
            if let Ok(entries) = std::fs::read_dir(container.as_path()) {
                for e in entries.flatten() {
                    if e.path().is_dir() {
                        roots.push(e.path());
                    }
                }
            }
        }
    }

    let primary = CanonicalPath::of(primary_root);
    let mut seen = BTreeSet::new();
    let mut violations = Vec::new();
    for root in roots {
        let canonical = CanonicalPath::of(&root);
        if !seen.insert(canonical.clone()) {
            continue;
        }
        if let Some(v) = classify_weave_root_identity(&primary, &canonical) {
            violations.push(v);
        }
    }
    violations.sort_by_key(|v| match v {
        CheckViolation::WeaveRootIdentityConflict { root, .. } => root.clone(),
        _ => PathBuf::new(),
    });
    violations
}

/// What the primary root's `.rwv-active` holds, read by the observation
/// resolution reads. `None` when there is no pointer, or when the root carries
/// a marker and [`scan_weave_root_identity`] owns the report.
fn primary_pointer(primary: &Path) -> Option<crate::workspace::PointerContent> {
    use crate::workspace::{observe_root, ActivePointer, RootObservation};
    match observe_root(primary)? {
        RootObservation::Primary {
            pointer: ActivePointer::Present(content),
            ..
        } => Some(content),
        _ => None,
    }
}

/// Classify one candidate root: `None` when it is not carrying both files.
///
/// `observe_root` is the same reader `resolve` consumes, so this and
/// resolution cannot diverge on what a root *is*, and the two arms a pointer
/// beside a marker produces are the two this reports on. Neither turns on what
/// either file parses to: an empty pointer or a legacy marker is still a
/// present file and still two copies of one fact.
fn classify_weave_root_identity(
    primary: &CanonicalPath,
    root_id: &CanonicalPath,
) -> Option<CheckViolation> {
    use crate::workspace::{observe_root, ActivePointer, RootObservation};

    let root = root_id.as_path();
    let (pointer_project, marker) = match observe_root(root)? {
        RootObservation::MarkerUnverifiable {
            marker_path,
            defect,
            pointer: ActivePointer::Present(pointer),
            ..
        } => {
            return Some(CheckViolation::WeaveRootIdentityConflict {
                root: root.to_path_buf(),
                pointer_project: pointer.named_project().cloned(),
                sub_kind: WeaveRootIdentityConflictKind::MarkerUnverifiable {
                    marker_path: marker_path.reported(),
                    defect,
                },
            })
        }
        RootObservation::Disputed {
            marker, pointer, ..
        } => (pointer.named_project().cloned(), marker),
        _ => return None,
    };

    let unwitnessed = |detail: String| CheckViolation::WeaveRootIdentityConflict {
        root: root.to_path_buf(),
        pointer_project: pointer_project.clone(),
        sub_kind: WeaveRootIdentityConflictKind::Unwitnessed { detail },
    };

    if !marker.names_primary(primary) {
        return Some(unwitnessed(format!(
            "The marker names primary `{}`, which is not this workspace, so this \
             workspace's registry has no say over it.",
            marker.primary().as_path().display()
        )));
    }

    // The registry entry is the external witness: it lives at
    // the primary's project clone, is written only by `rwv workweave create`,
    // and names this directory by absolute path.
    let recorded = crate::workweave_index::read(primary.as_path(), marker.project())
        .ok()
        .flatten()
        .and_then(|idx| {
            idx.workweaves
                .into_iter()
                .find(|(_, entry)| entry.path == *root_id)
        });

    match recorded {
        Some((workweave_name, _)) => Some(CheckViolation::WeaveRootIdentityConflict {
            root: root.to_path_buf(),
            pointer_project,
            sub_kind: WeaveRootIdentityConflictKind::RegisteredWorkweave {
                project: marker.project().clone(),
                workweave_name,
            },
        }),
        None => Some(unwitnessed(format!(
            "The marker names project `{}` of this workspace, but that project's registry \
             does not record this directory — most likely a workweave copied out-of-band \
             (`cp -r`), whose registry entry still names the original.",
            marker.project()
        ))),
    }
}

/// Recorded sibling identities that differ only by ASCII case fold, across
/// the two namespaces the record owns: project names and repo-path segments.
///
/// Project names are enumerated by **walking `projects/` per directory**
/// rather than through `discover_project_paths`, which reads only the
/// immediate children and so cannot see a multi-segment project at all — a
/// lint that inherited that would silently skip exactly the nested namespaces
/// this weave now spells. A listing also answers the question directly: a case
/// fold is about entries sharing one parent, which is what each directory
/// hands back at every depth. Repo paths come from each manifest's own
/// `repositories` keys, grouped by parent — that record needs no disk at all.
fn scan_confusable_siblings(ws_root: &Path, projects: &[Project]) -> Vec<CheckViolation> {
    fn walk(dir: &Path, label: &str, out: &mut Vec<CheckViolation>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut names = Vec::new();
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            names.push(entry.file_name().to_string_lossy().into_owned());
            subdirs.push(entry.path());
        }
        out.extend(
            crate::workspace::confusable_siblings(label, &names)
                .into_iter()
                .map(|pair| CheckViolation::ConfusableSiblings {
                    parent: pair.parent,
                    first: pair.first,
                    second: pair.second,
                }),
        );
        for sub in subdirs {
            let Some(leaf) = sub.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            walk(&sub, &format!("{label}/{leaf}"), out);
        }
    }

    let mut violations = Vec::new();
    // The label is read off the directory the layout owner names, so the
    // segment keeps its single spelling.
    let projects_root = crate::workspace::projects_dir(ws_root);
    let root_label = projects_root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    walk(&projects_root, &root_label, &mut violations);

    for project in projects {
        let mut by_parent: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        for repo_path in project.manifest.repositories.keys() {
            let spelled = repo_path.to_string();
            let (parent, leaf) = match spelled.rsplit_once('/') {
                Some((parent, leaf)) => (parent.to_owned(), leaf.to_owned()),
                None => (String::new(), spelled.clone()),
            };
            by_parent.entry(parent).or_default().push(leaf);
        }
        for (parent, names) in by_parent {
            let label = if parent.is_empty() {
                format!("project `{}`", project.name.as_str())
            } else {
                format!("project `{}` at {parent}", project.name.as_str())
            };
            violations.extend(
                crate::workspace::confusable_siblings(&label, &names)
                    .into_iter()
                    .map(|pair| CheckViolation::ConfusableSiblings {
                        parent: pair.parent,
                        first: pair.first,
                        second: pair.second,
                    }),
            );
        }
    }
    violations.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
    violations.dedup_by(|a, b| format!("{a:?}") == format!("{b:?}"));
    violations
}

pub fn scan_workweave_tree_integrity(
    views: &crate::views::Views,
    ws_root: &Path,
    reach: &Reach,
) -> Vec<CheckViolation> {
    let ws_canonical = CanonicalPath::of(ws_root);

    let mut violations = Vec::new();

    // Emit registry-vs-disk reconciliation findings first: stale entries
    // (registered but not a valid workweave on disk), unregistered
    // workweaves (present on disk but not in the registry). These are the
    // findings the registry-based design added; the marker-integrity
    // checks that follow are unchanged from the pre-registry era except
    // that they now iterate over every recorded container.
    violations.extend(scan_registry_reconciliation(views, ws_root, reach));

    // Enumerate every unique container to scan for marker-shape issues.
    let containers = match reach {
        Reach::Seat { .. } => BTreeSet::new(),
        Reach::Weave | Reach::Project(_) => workweave_containers_for_scan(ws_root, reach),
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if let Reach::Seat { dir, .. } = reach {
        seen.insert(CanonicalPath::of(dir));
        dirs.push(dir.clone());
    }
    for container in &containers {
        let entries = match std::fs::read_dir(container.as_path()) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for e in entries.flatten() {
            let path = e.path();
            if !path.is_dir() || e.file_name() == crate::trash::TRASH_DIR {
                continue;
            }
            if seen.insert(CanonicalPath::of(&path)) {
                dirs.push(path);
            }
        }
    }
    let linked_projects = match reach {
        Reach::Seat { .. } => Vec::new(),
        Reach::Weave | Reach::Project(_) => reach.projects(ws_root),
    };
    for project in linked_projects {
        for root in linked_roots(views, ws_root, &project) {
            if crate::workspace::unmigratable_marker_detail(&root).is_some()
                && seen.insert(CanonicalPath::of(&root))
            {
                dirs.push(root);
            }
        }
    }
    dirs.sort();

    // Phase 1: per-directory checks (unregistered-dir, foreign-primary,
    // dangling-parent).  Collect marker data for phase-2 chain analysis.
    struct MarkerEntry {
        dir: PathBuf,
        project: crate::manifest::ProjectName,
        parent: CanonicalPath,
    }
    let mut marker_entries: Vec<MarkerEntry> = Vec::new();

    for dir in &dirs {
        let marker_path = crate::workspace::WorkweaveMarker::path_in(dir);

        if !marker_path.exists() {
            let nested = nested_workweave_findings(ws_root, dir);
            if nested.is_empty() {
                violations.push(CheckViolation::WorkweaveTreeIntegrity {
                    workweave_dir: dir.clone(),
                    sub_kind: WorkweaveTreeIntegrityKind::UnregisteredDir,
                });
            } else {
                violations.extend(nested);
            }
            continue;
        }

        // A marker an arm of `rwv doctor --migrate` migrates is reported as
        // `unmigrated`; anything else broken about it is this check's.
        let marker = match crate::workspace::WorkweaveMarker::read(dir) {
            Ok(Some(m)) => m,
            Ok(None) => {
                // Marker file exists but `read()` returned None — shouldn't
                // happen (None means the file was absent), but be defensive.
                violations.push(CheckViolation::WorkweaveTreeIntegrity {
                    workweave_dir: dir.clone(),
                    sub_kind: WorkweaveTreeIntegrityKind::UnregisteredDir,
                });
                continue;
            }
            Err(_) => {
                let reported = violations.iter().any(|v| {
                    matches!(v, CheckViolation::WorkweaveTreeIntegrity {
                        workweave_dir,
                        sub_kind: WorkweaveTreeIntegrityKind::UnreadableMarker { .. },
                    } if CanonicalPath::of(workweave_dir) == CanonicalPath::of(dir))
                });
                if reported {
                    continue;
                }
                if let Some(detail) = crate::workspace::unmigratable_marker_detail(dir) {
                    violations.push(CheckViolation::WorkweaveTreeIntegrity {
                        workweave_dir: dir.clone(),
                        sub_kind: WorkweaveTreeIntegrityKind::UnreadableMarker { detail },
                    });
                }
                continue;
            }
        };

        // Foreign-primary check: marker's `primary` must resolve to ws_root.
        if !marker.names_primary(&ws_canonical) {
            let marker_primary = marker.primary().as_path().to_path_buf();
            let sub_kind = if crate::workspace::is_workspace_root(&marker_primary) {
                WorkweaveTreeIntegrityKind::ForeignPrimaryOtherWorkspace { marker_primary }
            } else {
                WorkweaveTreeIntegrityKind::ForeignPrimary { marker_primary }
            };
            violations.push(CheckViolation::WorkweaveTreeIntegrity {
                workweave_dir: dir.clone(),
                sub_kind,
            });
            // A foreign-primary marker's `parent` field refers to another
            // machine's paths; chain analysis against our on-disk tree would
            // produce noise. Skip further checks for this directory.
            continue;
        }

        // Dangling-parent check: the parent path must exist on disk.
        if !marker.parent().as_path().exists() {
            violations.push(CheckViolation::WorkweaveTreeIntegrity {
                workweave_dir: dir.clone(),
                sub_kind: WorkweaveTreeIntegrityKind::DanglingParent {
                    parent_path: marker.parent().as_path().to_path_buf(),
                },
            });
            // Even with a dangling parent we can still collect the entry
            // for the cycle/cross-project check using what we have.
        }

        // Misnamed-dir check: the basename must spell what the records say.
        // Identity is by record — project from the marker, name from the
        // registry entry naming this path — so a disagreement here never
        // shifts what the scans validate; it reports that the directory's
        // name now lies about the records it carries. Without a registry
        // entry there is no name to disagree with, and all that is left to
        // ask is whether the basename is one the marker's project could have
        // rendered at all.
        if let Some(basename) = dir.file_name().map(|n| n.to_string_lossy().into_owned()) {
            let recorded =
                crate::workweave::workweave_name_for_path(ws_root, marker.project(), dir)
                    .ok()
                    .flatten();
            match recorded {
                Some(name) => {
                    let expected_dir = WorkweaveId {
                        project: marker.project().clone(),
                        name: name.clone(),
                    }
                    .flat();
                    if basename != expected_dir.as_str() {
                        violations.push(CheckViolation::WorkweaveTreeIntegrity {
                            workweave_dir: dir.clone(),
                            sub_kind: WorkweaveTreeIntegrityKind::MisnamedDir {
                                expected_dir_name: Some(expected_dir.to_string()),
                                detail: format!(
                                    "the marker records project `{}` and the name the registry \
                                     records for this path is `{name}`, so the records expect \
                                     `{expected_dir}`",
                                    marker.project().as_str(),
                                ),
                            },
                        });
                    }
                }
                None if crate::workspace::workweave_name_in(marker.project(), &basename)
                    .is_none() =>
                {
                    violations.push(CheckViolation::WorkweaveTreeIntegrity {
                        workweave_dir: dir.clone(),
                        sub_kind: WorkweaveTreeIntegrityKind::MisnamedDir {
                            expected_dir_name: None,
                            detail: format!(
                                "the basename is not a directory name project `{p}` renders \
                                 for any workweave name, and no registry entry of project \
                                 `{p}` names this path, so the intended name is not derivable",
                                p = marker.project().as_str(),
                            ),
                        },
                    });
                }
                None => {}
            }
        }

        marker_entries.push(MarkerEntry {
            dir: dir.clone(),
            project: marker.project().clone(),
            parent: marker.parent().clone(),
        });
    }

    // Phase 2: parent-chain anomaly detection.
    //
    // Walk from each workweave's `parent` field upward.  We look for:
    //   (a) parent == self (the directory points to itself)
    //   (b) cycle (visited set contains a node we reach again)
    //   (c) cross-project: the parent directory has a marker whose `project`
    //       differs from the starting workweave's `project`.
    //
    // Only workweaves in this parent directory are checked; parents that
    // resolve to ws_root (the primary) are the normal healthy base case and
    // are not followed.
    //
    // Build a lookup: canonical_dir → (project, parent).
    let dir_lookup: std::collections::HashMap<
        CanonicalPath,
        (crate::manifest::ProjectName, CanonicalPath),
    > = marker_entries
        .iter()
        .filter_map(|e| {
            let canon = CanonicalPath::existing(&e.dir).ok()?;
            Some((canon, (e.project.clone(), e.parent.clone())))
        })
        .collect();

    for entry in &marker_entries {
        let dir_canon = match CanonicalPath::existing(&entry.dir) {
            Ok(c) => c,
            Err(_) => continue,
        };

        // (a) parent == self
        let parent_canon = entry.parent.clone();
        if parent_canon == dir_canon {
            violations.push(CheckViolation::WorkweaveTreeIntegrity {
                workweave_dir: entry.dir.clone(),
                sub_kind: WorkweaveTreeIntegrityKind::ParentChainAnomaly {
                    detail: "marker `parent` points to the workweave itself (self-loop)".into(),
                },
            });
            continue;
        }

        // Walk the parent chain looking for cycles and cross-project anomalies.
        let mut visited = std::collections::HashSet::new();
        visited.insert(dir_canon.clone());

        let mut current_parent = parent_canon.clone();
        loop {
            // Reached the primary weave root → healthy base case.
            if current_parent == ws_canonical {
                break;
            }

            if visited.contains(&current_parent) {
                // Cycle detected.
                violations.push(CheckViolation::WorkweaveTreeIntegrity {
                    workweave_dir: entry.dir.clone(),
                    sub_kind: WorkweaveTreeIntegrityKind::ParentChainAnomaly {
                        detail: format!(
                            "marker `parent` chain contains a cycle through `{}`",
                            current_parent.as_path().display()
                        ),
                    },
                });
                break;
            }
            visited.insert(current_parent.clone());

            // Check for cross-project parent.
            if let Some((parent_project, next_parent)) = dir_lookup.get(&current_parent) {
                if parent_project.as_str() != entry.project.as_str() {
                    violations.push(CheckViolation::WorkweaveTreeIntegrity {
                        workweave_dir: entry.dir.clone(),
                        sub_kind: WorkweaveTreeIntegrityKind::ParentChainAnomaly {
                            detail: format!(
                                "marker `parent` (`{}`) belongs to project `{}` but this \
                                 workweave is project `{}`",
                                current_parent.as_path().display(),
                                parent_project.as_str(),
                                entry.project.as_str()
                            ),
                        },
                    });
                    break;
                }
                // Keep climbing.
                current_parent = next_parent.clone();
            } else {
                // Parent is not in our lookup (not one of the dirs we
                // scanned). It may be a nested workweave's own child
                // workweave (out of scope of this flat scan), or a path
                // that no longer exists (already caught by dangling-parent
                // above). Stop here.
                break;
            }
        }
    }

    violations
}

// ---------------------------------------------------------------------------
// Provenance scanning
// ---------------------------------------------------------------------------

/// Run the cargo version-skew + patch-shadowing scans for a single project
/// and translate their outputs to [`CheckViolation`]s.
///
/// The scan is opt-in through the same enablement rules as the cargo-workspace
/// integration itself (silent no-op if disabled, or if no cargo work is
/// present in the workspace). The two scans are purely additive to doctor:
/// they never fail activation, never modify state, and always surface as
/// warnings so `rwv doctor` exit-status stays 0 by default.
///
/// Nested-workspace repos are still hard-errored at activation time, but the
/// scanner reads them anyway (see [`crate::integrations::cargo_workspace::CargoWorkspace::scan_members`]).
/// The grok-build test case (85 crates under a single nested workspace) is
/// exactly the shape this covers.
pub fn scan_cargo_ecosystem(
    ctx: &crate::integration::IntegrationContext,
) -> anyhow::Result<Vec<CheckViolation>> {
    use crate::integration::is_enabled;
    use crate::integrations::cargo_workspace::CargoWorkspace;
    use crate::manifest::CargoWorkspaceConfig;

    let integration = CargoWorkspace;
    if !is_enabled(&integration, ctx.config()) {
        return Ok(Vec::new());
    }

    let cfg: CargoWorkspaceConfig = ctx.config().settings()?;
    // Reuse the integration's enablement predicate for "does this workspace
    // have cargo work at all?" so the scan silently no-ops in workspaces
    // without any Rust members.
    let members = CargoWorkspace::scan_members(ctx, &cfg)?;
    if members.is_empty() {
        return Ok(Vec::new());
    }

    let mut violations = Vec::new();
    for (crate_name, occurrences) in
        CargoWorkspace::scan_version_skew(ctx.workspace_root(), &members)
    {
        violations.push(CheckViolation::CargoVersionSkew {
            crate_name,
            occurrences,
        });
    }
    for rec in
        CargoWorkspace::scan_patch_shadowing(ctx.output_dir(), ctx.workspace_root(), &members)
    {
        violations.push(CheckViolation::CargoPatchShadowing {
            weave_config: rec.weave_config,
            member_config: rec.member_config,
            registry: rec.registry,
            crate_name: rec.crate_name,
        });
    }
    Ok(violations)
}

/// The workweaves holding a linked checkout of the clone at `clone`.
pub(crate) fn workweaves_holding(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    clone: &Path,
    vcs_type: crate::manifest::VcsType,
) -> Vec<WorkweaveId> {
    let worktrees = views
        .store(crate::vcs::vcs_for(vcs_type).as_ref(), clone)
        .map(|view| view.checkout_dirs())
        .unwrap_or_default();
    crate::workweave::list_workweave_dirs(views, ctx.primary_path())
        .into_iter()
        .filter(|(_, dir)| {
            let dir = CanonicalPath::of(dir);
            worktrees
                .iter()
                .any(|worktree| dir.contains(&CanonicalPath::of(worktree)))
        })
        .map(|(workweave, _)| workweave)
        .collect()
}

/// Where the clone at `clone` converges a placement disagreement: from the
/// primary weave when doctor runs in a workweave, and otherwise here, after
/// every workweave holding a worktree of it.
fn placement_convergence(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    clone: &Path,
    vcs_type: crate::manifest::VcsType,
) -> PlacementConvergence {
    if !matches!(ctx.checkout, crate::workspace::Checkout::Primary { .. }) {
        return PlacementConvergence::FromPrimary;
    }
    PlacementConvergence::Here {
        retire_first: workweaves_holding(views, ctx, clone, vcs_type),
    }
}

/// The url the member's entry has on `D`, the branch a fresh clone of the
/// project checks out: the url it was added with. `None` where `D` cannot be
/// read or does not list the member.
fn url_on_default_branch(
    views: &crate::views::Views,
    workspace_dir: &Path,
    project: &crate::manifest::ProjectName,
    repo_path: &crate::manifest::RepoPath,
) -> Option<crate::manifest::RepoUrl> {
    let vcs = crate::vcs::project_vcs();
    let dir = crate::workspace::project_dir(workspace_dir, project);
    if !views.handle(&*vcs, &dir).is_ok() {
        return None;
    }
    let remote = views
        .store(&*vcs, &dir)
        .map(|view| view.project_url_remote())
        .ok()??;
    let default = views.store(&*vcs, &dir).ok()?.remote_default(&remote)?;
    let branch = crate::vcs::TrackingRef::try_from(&default).ok()?;
    let raw = crate::vcs::RawRefName::new(branch.local_counterpart().as_str());
    let tip = views
        .store(&*vcs, &dir)
        .map(|view| view.resolved_tip(&raw))
        .ok()?
        .or_else(|| {
            views
                .store(&*vcs, &dir)
                .map(|view| view.copies_of(&raw))
                .ok()?
                .into_iter()
                .find(|copy| copy.remote == remote)
                .map(|copy| copy.tip)
        })?;
    let text = views
        .store_handle(&*vcs, &dir)
        .ok()?
        .history()
        .text(tip.id(), crate::manifest::Manifest::FILE_NAME)
        .ok()??;
    let manifest = crate::manifest::Manifest::reads_at_commit(&text)?;
    manifest.get_entry(repo_path).map(|entry| entry.url.clone())
}

/// Scan all repos in `projects` for provenance violations.
///
/// Checks performed:
///
/// 1. **`remote-url-mismatch`** — none of the clone's remotes names the
///    remote the manifest's `url` does. Warning severity; report-only.
///    Reference-role repos may intentionally diverge (see note in violation
///    message). Only repos that exist on disk are checked.
///
/// 2. **`placement-disagreement`** — the manifest key disagrees with
///    `placement(entry.url)`. Warning severity; report-only. A pure manifest
///    comparison, so unlike the check above it does not require the
///    repo to exist on disk. `reference` and `fork` entries are exempt by
///    role (see [`ProvenanceKind::PlacementDisagreement`]) and never reach
///    the comparison; an entry whose URL derives no path at all (`placement`
///    returns `None`) has nothing to compare against and is skipped too.
///
/// 3. **`unresolvable-url`** — the manifest's `url` resolves to no remote.
///    Error severity; report-only. A pure manifest check.
///
/// 4. **`relative-remote`** — the clone records its remote as a relative
///    path, which names no one remote. Warning severity; report-only. It
///    takes the place of the `remote-url-mismatch` comparison for that clone.
pub fn scan_provenance(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    workspace_dir: &Path,
    projects: &[Project],
) -> Vec<CheckViolation> {
    use crate::manifest::Role;
    use crate::registry::{recorded_remotes, resolve_to_clone_info, RecordedRemote};
    use crate::vcs::vcs_for;

    let mut violations = Vec::new();

    for project in projects {
        // --- placement-disagreement ---
        for (repo_path, entry) in project.manifest.iter_entries() {
            if matches!(entry.role, Role::Reference | Role::Fork) {
                continue;
            }
            let on_default = url_on_default_branch(views, workspace_dir, &project.name, repo_path);
            let Some(expected) =
                crate::registry::placement(on_default.as_ref().unwrap_or(&entry.url))
            else {
                continue;
            };
            if &expected != repo_path {
                violations.push(CheckViolation::Provenance {
                    project: project.name.clone(),
                    repo: repo_path.clone(),
                    sub_kind: ProvenanceKind::PlacementDisagreement {
                        expected_path: expected.as_str().to_string(),
                        converge: placement_convergence(
                            views,
                            ctx,
                            &workspace_dir.join(repo_path.as_path()),
                            entry.vcs_type,
                        ),
                    },
                });
            }
        }

        // --- unresolvable-url ---
        for (repo_path, entry) in project.manifest.iter_entries() {
            if resolve_to_clone_info(&entry.url).is_err() {
                violations.push(CheckViolation::Provenance {
                    project: project.name.clone(),
                    repo: repo_path.clone(),
                    sub_kind: ProvenanceKind::UnresolvableUrl {
                        manifest_url: entry.url.to_string(),
                    },
                });
            }
        }

        // --- remote-url-mismatch, relative-remote ---
        for (repo_path, entry) in project.manifest.iter_entries() {
            let vcs = vcs_for(entry.vcs_type);
            let repo_abs = workspace_dir.join(repo_path.as_path());
            if !repo_abs.is_dir() || crate::workweave::is_dangling_link(&repo_abs) {
                continue;
            }

            let recorded = match recorded_remotes(vcs.as_ref(), views, &repo_abs) {
                Ok(r) if !r.is_empty() => r,
                _ => continue, // no remote recorded, or none readable — not this check's concern
            };
            let declared = resolve_to_clone_info(&entry.url).ok().map(|info| info.url);

            let relative: Vec<ProvenanceKind> = recorded
                .iter()
                .filter_map(|(remote, recorded)| match recorded {
                    RecordedRemote::RelativePath(path) => Some(ProvenanceKind::RelativeRemote {
                        path: path.clone(),
                        remote: remote.to_string(),
                        manifest_remote: declared.as_ref().map(|url| url.to_string()),
                    }),
                    RecordedRemote::Url(_) => None,
                })
                .collect();
            let sub_kinds = if !relative.is_empty() {
                relative
            } else {
                let Some(declared) = declared else {
                    // A url that resolves to no remote has nothing to compare.
                    continue;
                };
                let urls: Vec<&crate::registry::CloneUrl> = recorded
                    .iter()
                    .filter_map(|(_, recorded)| match recorded {
                        RecordedRemote::Url(url) => Some(url),
                        RecordedRemote::RelativePath(_) => None,
                    })
                    .collect();
                if urls.iter().any(|actual| declared.names_same_remote(actual)) {
                    continue;
                }
                vec![ProvenanceKind::RemoteUrlMismatch {
                    manifest_url: entry.url.to_string(),
                    actual_url: urls.first().map(|u| u.to_string()).unwrap_or_default(),
                    is_reference_role: entry.role == Role::Reference,
                }]
            };
            for sub_kind in sub_kinds {
                violations.push(CheckViolation::Provenance {
                    project: project.name.clone(),
                    repo: repo_path.clone(),
                    sub_kind,
                });
            }
        }
    }

    violations
}

// ---------------------------------------------------------------------------
// Phantom merge-driver scanning
// ---------------------------------------------------------------------------

/// `true` when `name` is a merge driver rwv can define.
///
/// Answered against rwv's own vocabulary — the names this code knows how to
/// define — and deliberately NOT against `merge.<name>.driver` in the repo's
/// config. The derived-content driver is defined only per invocation, by the
/// `-c` flags a stated derived-content policy contributes to a single git
/// command, which leaves nothing on disk to detect: a config probe would
/// answer "no such driver" for a name rwv defines every time it replays. The
/// static answer holds in every repo at every moment, which is what a check
/// the operator is meant to act on needs.
fn rwv_defines_merge_driver(name: &str) -> bool {
    name == crate::git::RWV_MERGE_DRIVER_NAME || name == crate::git::DERIVED_CONTENT_DRIVER_NAME
}

/// Scan managed repos for `.gitattributes` lines that assign an
/// `rwv-`-prefixed merge driver rwv does not define.
///
/// A `<path> merge=<driver>` line is inert unless some config git can see
/// defines `merge.<driver>.driver`; git falls back to an ordinary textual
/// 3-way merge and says nothing about it. Under the `rwv-` prefix that
/// fallback is permanent (see `RWV_MERGE_DRIVER_PREFIX`), so the line is a
/// declaration that reads as working and never will. Naming it is the point
/// of this scan.
///
/// **Only that direction.** A derived path carrying no attribute is NOT a
/// finding: which paths a repo declares derived is the repo's own business
/// (D1 — declaration is per-repo, opt-in). The single standing exception
/// predates this scan and stays exactly where it is: `rwv.lock`, which
/// `rwv init` writes and `rwv doctor --fix` repairs.
///
/// Reads the working-tree `.gitattributes`: the operator's next commit is the
/// one worth catching, and a file read costs no subprocess. Report-only —
/// repairing a phantom means guessing which driver the operator meant, or
/// that they meant nothing at all.
///
/// Each repo is scanned once even when several projects list it.
pub fn scan_phantom_merge_drivers(
    workspace_dir: &Path,
    projects: &[Project],
) -> Vec<CheckViolation> {
    let mut violations = Vec::new();
    let mut scanned: BTreeSet<RepoPath> = BTreeSet::new();

    for project in projects {
        // The project repo carries `.gitattributes` too — it is where the
        // lock's own declaration lives — and is not a manifest entry.
        let project_repo = RepoPath::new(project_rel_path(&project.name)).ok();
        for repo in project_repo
            .iter()
            .chain(project.manifest.iter_repo_paths())
        {
            if !scanned.insert(repo.clone()) {
                continue;
            }
            let attrs = workspace_dir.join(repo.as_path()).join(".gitattributes");
            // Absent (the common case) or unreadable: nothing is declared
            // here, which this check has no opinion about.
            let Ok(contents) = std::fs::read_to_string(&attrs) else {
                continue;
            };
            for (pattern, driver) in phantom_merge_drivers_in(&contents) {
                violations.push(CheckViolation::PhantomMergeDriver {
                    repo: repo.clone(),
                    pattern,
                    driver,
                });
            }
        }
    }

    violations
}

/// Extract `(pattern, driver)` for every `.gitattributes` line assigning an
/// `rwv-`-prefixed merge driver rwv does not define.
///
/// At most one finding per line: git resolves repeated assignments of one
/// attribute on a single line last-wins, so the last `merge=` token is what
/// the line means. Across lines it does not resolve pattern overlap — each
/// line is a declaration the operator wrote, and a phantom on any of them is
/// a mistake worth naming even if a later line would win for some path.
fn phantom_merge_drivers_in(contents: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for line in contents.lines() {
        let line = line.trim();
        // Blank, comment, or a macro definition (`[attr]name …`), which
        // declares an attribute rather than assigning one to a path.
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((pattern, attrs)) = split_attribute_line(line) else {
            continue;
        };
        let effective_driver = attrs
            .split_whitespace()
            .filter_map(|token| token.strip_prefix("merge="))
            .next_back();
        if let Some(driver) = effective_driver {
            if driver.starts_with(RWV_MERGE_DRIVER_PREFIX) && !rwv_defines_merge_driver(driver) {
                found.push((pattern.to_owned(), driver.to_owned()));
            }
        }
    }
    found
}

/// Split a `.gitattributes` line into its path pattern and the attribute
/// tokens that follow, honoring the double-quoted form gitattributes(5)
/// allows for patterns containing spaces (`"a path/*" merge=rwv-ours`).
///
/// Escapes inside a quoted pattern are not interpreted: the pattern is
/// reported back to the operator, not matched against paths, so the raw text
/// between the quotes is the useful thing to show.
fn split_attribute_line(line: &str) -> Option<(&str, &str)> {
    if let Some(rest) = line.strip_prefix('"') {
        let end = rest.find('"')?;
        Some((&rest[..end], rest[end + 1..].trim_start()))
    } else {
        let mut parts = line.splitn(2, char::is_whitespace);
        let pattern = parts.next()?;
        Some((pattern, parts.next().unwrap_or("").trim_start()))
    }
}

// ---------------------------------------------------------------------------
// Clone-topology scanning
// ---------------------------------------------------------------------------

/// Scan every `(workspace, repo)` pair under this weave's view and report
/// clone-topology violations of the I1/I2 invariants from
/// `docs/explanation/joints/clone-topology.md`.
///
/// For each manifest repo `R`, the scanner gathers:
///   - the canonical slot at `<ws_root>/R` (call its canonical-store CAN);
///   - every workweave checkout `<workweave>/R` (call its store WW_i).
///
/// It then classifies each pair by comparing canonical-store paths
/// resolved through [`crate::vcs::StoreOps::shared_dir`] (intent:
/// "which object DAG does this workspace belong to?"). The four sub-kinds
/// from the spec map to:
///
/// 1. **`weave-clone-is-worktree`** — CAN exists, but its canonical store is
///    not `<ws_root>/R/.git` (the slot is itself a linked worktree of some
///    other clone). Full inversion: the canonical has migrated out of the
///    manifest slot.
/// 2. **`standalone-in-workweave`** — WW_i is a full clone (its canonical
///    store sits under itself in `.workweaves/`). Other workweaves' checkouts
///    are typically linked into it — the inverted-primary shape.
/// 3. **`disconnected-weave-clone`** — CAN sits at `<ws_root>/R` correctly
///    (its store is under itself), but at least one workweave's WW_i resolves
///    to a different store: the weave clone publishes an object DAG nobody
///    syncs to, push/pull is silently asymmetric.
/// 4. **`wrong-parent-worktree`** — WW_i is a linked worktree whose canonical
///    store is not CAN's store (and is not WW_i's own store either — that
///    case is `standalone-in-workweave`). Cross-DAG merged-checks are silent.
///
/// The scanner is read-only. Only `standalone-in-workweave` has a `--fix`
/// arm, `repair_standalone_members`; the other three need an object-store
/// migration.
///
/// A workspace that the VCS doesn't recognize as a repo at all is skipped
/// (not a topology violation — it might just be a manifest entry that
/// hasn't been materialized yet).
///
/// Symlink/trailing-slash differences are absorbed by canonicalizing both
/// sides before equality.
fn scan_clone_topology(
    backends: &Backends,
    views: &crate::views::Views,
    ws_root: &Path,
    repo_paths: &BTreeSet<RepoPath>,
    reach: &Reach,
) -> Vec<CheckViolation> {
    let mut violations = Vec::new();
    if repo_paths.is_empty() {
        return violations;
    }

    let workweaves = match reach.reads_workweave_checkouts() {
        true => reach.workweaves(views, ws_root),
        false => Vec::new(),
    };

    for repo in repo_paths {
        let canonical_slot = ws_root.join(repo.as_path());
        let canonical_store_raw = views
            .store_handle(&*backends.at(&canonical_slot), &canonical_slot)
            .ok()
            .map(|store| store.shared_dir().to_path_buf());

        // Expected canonical store path: `<canonical_slot>/.git`. Compare via
        // canonicalize to absorb any trailing-slash / symlink differences.
        let expected_store = crate::git::store_path_in(&canonical_slot);
        let expected_store_canon = CanonicalPath::of(&expected_store);

        let canonical_store_canon = canonical_store_raw.as_deref().map(CanonicalPath::of);

        // Sub-kind: weave-clone-is-worktree.
        //
        // The canonical slot is a workspace but its canonical store doesn't
        // live underneath. `None` here means the slot is just absent or
        // un-materialized — not a topology violation; skip.
        if let Some(ref canonical_store_canon_pb) = canonical_store_canon {
            if canonical_store_canon_pb != &expected_store_canon {
                violations.push(CheckViolation::CloneTopology {
                    workspace_path: canonical_slot.clone(),
                    repo: repo.clone(),
                    sub_kind: CloneTopologyKind::WeaveCloneIsWorktree {
                        actual_store_path: canonical_store_raw
                            .clone()
                            .unwrap_or_else(|| canonical_store_canon_pb.as_path().to_path_buf()),
                    },
                });
                // Don't also classify it as disconnected — the canonical is
                // not even an independent store; the diagnosis is "the slot
                // is a worktree of something else".
            }
        }

        // Walk every workweave checkout of this repo and classify it.
        //
        // While walking, collect a representative store path for the
        // workweaves so we can compare against the canonical store and
        // surface `disconnected-weave-clone` when the canonical sits on its
        // own DAG that nobody syncs to.
        let mut representative_ww_store: Option<PathBuf> = None;
        for (_ww_name, ww_dir) in &workweaves {
            let ww_checkout = ww_dir.join(repo.as_path());

            // Reached through a link, the slot reads as the canonical store
            // itself and would classify as `StandaloneInWorkweave`; the link
            // holds no checkout and is reported as a missing one.
            if ww_checkout.is_symlink() {
                continue;
            }

            let ww_store_raw = match views
                .store_handle(&*backends.at(&ww_checkout), &ww_checkout)
                .ok()
                .map(|store| store.shared_dir().to_path_buf())
            {
                Some(p) => p,
                None => continue, // not a workspace there; skip silently
            };
            let ww_store_canon = CanonicalPath::of(&ww_store_raw);

            // Capture a representative for the disconnected-weave-clone
            // diagnosis below. Prefer a store that disagrees with the
            // canonical (it's the witness for the disconnection) over one
            // that agrees.
            let agrees_with_canonical = canonical_store_canon
                .as_ref()
                .map(|c| *c == ww_store_canon)
                .unwrap_or(false);
            if representative_ww_store.is_none() || !agrees_with_canonical {
                representative_ww_store = Some(ww_store_raw.clone());
            }

            // Sub-kind: standalone-in-workweave.
            //
            // The workweave checkout is itself a full clone (its canonical
            // store sits at `<workweave>/<repo>/.git`). This is the
            // inverted-primary shape: the canonical has migrated into one
            // workweave.
            if crate::workweave::is_own_store(&ww_store_raw, &ww_checkout) {
                violations.push(CheckViolation::CloneTopology {
                    workspace_path: ww_checkout.clone(),
                    repo: repo.clone(),
                    sub_kind: CloneTopologyKind::StandaloneInWorkweave {
                        store_path: ww_store_raw.clone(),
                    },
                });
                // Don't also flag as wrong-parent — the diagnosis is the
                // sharper one (this *is* a standalone store, not a worktree
                // linked to the wrong parent).
                continue;
            }

            // Sub-kind: wrong-parent-worktree.
            //
            // The workweave checkout is a linked worktree of some store,
            // but that store is not the weave canonical. Cross-DAG silent
            // failures incoming.
            //
            // We compare against the *expected* canonical-store path
            // (`<ws_root>/<repo>/.git`), not the canonical's actual
            // resolved store: when the canonical itself is broken
            // (weave-clone-is-worktree), the right thing to say about the
            // workweave is still "it should have been linked to the
            // canonical slot, but it's linked elsewhere". Two violations
            // surface, both pointing at the topology problem.
            if ww_store_canon != expected_store_canon {
                violations.push(CheckViolation::CloneTopology {
                    workspace_path: ww_checkout.clone(),
                    repo: repo.clone(),
                    sub_kind: CloneTopologyKind::WrongParentWorktree {
                        expected_store_path: expected_store.clone(),
                        actual_store_path: ww_store_raw.clone(),
                    },
                });
            }
        }

        // Sub-kind: disconnected-weave-clone.
        //
        // Reported only when the canonical is an apparently-healthy full
        // clone (its store sits at `<ws_root>/<repo>/.git`), but a
        // workweave checkout resolves to a different store. The canonical
        // is publishing an isolated DAG nobody syncs to. Skip when there
        // are no workweave checkouts at all (a lone canonical is a healthy
        // base case).
        if let Some(ref canonical_store_canon_pb) = canonical_store_canon {
            if canonical_store_canon_pb == &expected_store_canon {
                if let Some(rep) = representative_ww_store {
                    if CanonicalPath::of(&rep) != expected_store_canon {
                        violations.push(CheckViolation::CloneTopology {
                            workspace_path: canonical_slot.clone(),
                            repo: repo.clone(),
                            sub_kind: CloneTopologyKind::DisconnectedWeaveClone {
                                weave_store_path: canonical_store_raw.clone().unwrap_or_else(
                                    || expected_store_canon.as_path().to_path_buf(),
                                ),
                                other_store_path: rep,
                            },
                        });
                    }
                }
            }
        }
    }

    violations
}

/// Scan every workspace's member checkouts against where the workspace's
/// checked-out branch says they should be.
///
/// One pass over the primary and each workweave of each project: the engine
/// that `rwv update` aligns with judges each checkout, and a checkout it
/// would not leave alone is a finding. A workspace an operation holds is
/// skipped, as is a checkout stopped in the middle of an operation of its
/// own: git refuses to switch branches mid-rebase, and moving HEAD
/// mid-bisect abandons the bisect.
pub fn scan_alignment(
    views: &crate::views::Views,
    ws_root: &Path,
    projects: &[Project],
    reach: &Reach,
    accounting: &anyhow::Result<crate::alignment::Accounting>,
    unjudged: &mut Vec<String>,
) -> Vec<CheckViolation> {
    let mut out = Vec::new();
    let accounting = match accounting {
        Ok(accounting) => accounting,
        Err(e) => {
            unjudged.push(format!(
                "what the weave's live branches declare could not be read: {e:#}"
            ));
            return out;
        }
    };
    let workweaves = reach.workweaves(views, ws_root);
    for project in projects {
        let mut workspaces: Vec<PathBuf> = Vec::new();
        if reach.includes_primary() {
            workspaces.push(ws_root.to_path_buf());
        }
        if reach.reads_workweave_checkouts() {
            workspaces.extend(
                workweaves
                    .iter()
                    .filter(|(id, _)| id.project == project.name)
                    .map(|(_, dir)| dir.clone()),
            );
        }
        for workspace in workspaces {
            scan_workspace_alignment(
                views, ws_root, &workspace, project, accounting, &mut out, unjudged,
            );
        }
    }
    out
}

fn scan_workspace_alignment(
    views: &crate::views::Views,
    ws_root: &Path,
    workspace: &Path,
    project: &Project,
    accounting: &crate::alignment::Accounting,
    out: &mut Vec<CheckViolation>,
    unjudged: &mut Vec<String>,
) {
    use crate::alignment::{Aligner, Member};
    use crate::diagnosis::State;

    let held = !matches!(
        (
            crate::op_state::read_owner(workspace),
            crate::op_state::read_lease(workspace),
        ),
        (Ok(None), Ok(None))
    );
    if held {
        return;
    }
    let project_dir = project_dir(workspace, &project.name);
    let Ok(manifest) = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME)) else {
        return;
    };
    let lock = LockFile::from_state(&LockFile::path_in(&project_dir)).ok();
    let aligner = match Aligner::open(views, workspace, &project.name, accounting.clone()) {
        Ok(aligner) => aligner,
        Err(e) => {
            unjudged.push(format!(
                "{}: the alignment of its workspace could not be read: {e:#}",
                project_dir.display()
            ));
            return;
        }
    };
    if aligner.standing == crate::alignment::ProjectStanding::Detached {
        let vcs = crate::vcs::project_vcs();
        if crate::vcs::carry_holds(&*vcs, views, &project_dir) {
            return;
        }
        let listed = views
            .head(&*vcs, &project_dir)
            .ok()
            .and_then(|head| {
                views
                    .stray_commits(&*vcs, &project_dir, head.id(), None, None)
                    .ok()
            })
            .unwrap_or_default()
            .iter()
            .map(|c| {
                format!(
                    "{} {}",
                    crate::vcs::short_revision(c.id.as_str()),
                    c.subject
                )
            })
            .collect();
        out.push(CheckViolation::Alignment {
            repo_path: project_dir,
            project: project.name.clone(),
            sub_kind: AlignmentKind::ProjectDetached,
            branch: None,
            listed,
            next: None,
        });
        return;
    }
    for (repo_path, entry) in manifest.iter_entries() {
        let dir = workspace.join(repo_path.as_path());
        if !dir.is_dir() {
            continue;
        }
        let member_vcs = crate::vcs::vcs_for(entry.vcs_type);
        if views.mid_operation(&*member_vcs, &dir).is_some() {
            continue;
        }
        let standalone = workspace != ws_root
            && views
                .store_handle(&*member_vcs, &dir)
                .ok()
                .map(|store| store.shared_dir().to_path_buf())
                .is_some_and(|store| crate::workweave::is_own_store(&store, &dir));
        if standalone {
            continue;
        }
        let member = Member {
            path: repo_path,
            entry,
            dir: &dir,
            vcs: member_vcs.as_ref(),
        };
        let lines = match aligner.status_lines(views, &member, lock.as_ref(), repo_path) {
            Ok(lines) => lines,
            Err(e)
                if e.chain().any(|cause| {
                    cause
                        .downcast_ref::<VcsError>()
                        .is_some_and(VcsError::is_marked_bare)
                }) =>
            {
                continue
            }
            Err(e) => {
                unjudged.push(format!(
                    "{}: its alignment could not be read: {e:#}",
                    dir.display()
                ));
                continue;
            }
        };
        for line in lines {
            let sub_kind = match line.state() {
                State::AlignmentOnBranch => AlignmentKind::OnBranch,
                State::AlignmentOnBranchWithStrayCommits => AlignmentKind::OnBranchWithStrayCommits,
                State::AlignmentDetachedElsewhere => AlignmentKind::Detached,
                State::AlignmentDetachedUnpushed => AlignmentKind::DetachedWithUnpushedCommits,
                State::AlignmentUnaligned => AlignmentKind::Unaligned,
                _ => continue,
            };
            out.push(CheckViolation::Alignment {
                repo_path: dir.clone(),
                project: project.name.clone(),
                sub_kind,
                branch: line.subject().map(ToOwned::to_owned),
                listed: line.listed().to_vec(),
                next: line
                    .first_choice()
                    .map(|(phrase, run)| NextChoice::at(workspace, phrase, run)),
            });
        }
    }
}

/// Scan the member checkouts of every workweave [`workweaves_in_scope`]
/// names for uninitialized submodules.
///
/// A member whose manifest entry says `recurse-submodules = false` is left out, and
/// so is a submodule its repository's own configuration declines: their
/// empty directories are what the operator asked for. Each checkout yields
/// up to two findings, one per [`SubmoduleCommitKind`].
///
/// **Cost**: one `Path::exists` call per repo per workweave when `.gitmodules`
/// is absent (the common case). No network I/O.
fn scan_uninitialized_submodules_in_workweaves(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    project_scope: Option<&ProjectName>,
) -> Vec<CheckViolation> {
    let mut violations = Vec::new();

    for (workweave, workweave_dir, loaded) in workweaves_in_scope(views, ctx, project_scope) {
        for (repo_path, entry) in loaded.manifest.iter_entries() {
            if entry.recurse_submodules == crate::manifest::SubmoduleRecursion::Skip {
                continue;
            }
            let worktree = workweave_dir.join(repo_path.as_path());
            if !worktree.is_dir() {
                continue;
            }
            let empty_paths = crate::workweave::scan_uninitialized_submodules(&worktree);
            if empty_paths.is_empty() {
                continue;
            }
            let vcs = crate::vcs::vcs_for(entry.vcs_type);
            let (fetched, unfetched) =
                partition_uninitialized(vcs.as_ref(), views, &worktree, empty_paths);
            for (sub_kind, empty_paths) in [
                (SubmoduleCommitKind::Fetched, fetched),
                (SubmoduleCommitKind::Unfetched, unfetched),
            ] {
                if !empty_paths.is_empty() {
                    violations.push(CheckViolation::UninitializedSubmodule {
                        workweave: workweave.clone(),
                        repo: repo_path.clone(),
                        sub_kind,
                        empty_paths,
                    });
                }
            }
        }
    }

    violations
}

/// The empty submodule directories of `worktree` its configuration does not
/// decline, split by whether the canonical clone's copy holds the recorded
/// commit.
fn partition_uninitialized(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    worktree: &Path,
    empty_paths: Vec<String>,
) -> (Vec<String>, Vec<String>) {
    let handle = views.store_handle(vcs, worktree).ok();
    let nested = handle.as_ref().and_then(|handle| handle.nested());
    let recorded = nested
        .and_then(|nested| nested.recorded(worktree).ok())
        .unwrap_or_default();
    let store = handle
        .as_ref()
        .map(|store| store.shared_dir().to_path_buf());
    let mut fetched = Vec::new();
    let mut unfetched = Vec::new();
    for path in empty_paths {
        let submodule = recorded.iter().find(|s| s.path == path);
        if submodule.is_some_and(|s| s.checkout == crate::vcs::SubmoduleCheckout::Declined) {
            continue;
        }
        let held = match (nested, &store, submodule) {
            (Some(nested), Some(store), Some(submodule)) => nested.holds(store, submodule),
            _ => false,
        };
        if held {
            fetched.push(path);
        } else {
            unfetched.push(path);
        }
    }
    (fetched, unfetched)
}

/// `--fix` for `uninitialized-submodule` / `fetched` in the workweaves
/// [`workweaves_in_scope`] names: check out each empty submodule of a member
/// that does not opt out, from the canonical clone's copies. What cannot be
/// checked out stays, and the scan that follows reports it.
fn repair_uninitialized_submodules(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    project_scope: Option<&ProjectName>,
) {
    for (workweave, workweave_dir, loaded) in workweaves_in_scope(views, ctx, project_scope) {
        for (repo, entry) in loaded.manifest.iter_entries() {
            let member = workweave_dir.join(repo.as_path());
            if entry.recurse_submodules == crate::manifest::SubmoduleRecursion::Skip
                || !member.is_dir()
                || crate::workweave::scan_uninitialized_submodules(&member).is_empty()
            {
                continue;
            }
            let vcs = crate::vcs::vcs_for(entry.vcs_type);
            let populated = crate::share::populate_submodules(
                vcs.as_ref(),
                views,
                &member,
                entry.role,
                &crate::share::Filesystem,
            );
            for (path, placement) in &populated.populated {
                outln!(
                    "[fixed] core: checked out submodule {repo}/{path} in workweave {workweave} \
                     ({placement})"
                );
            }
            for (path, why) in &populated.left {
                eprintln!(
                    "rwv doctor: {repo}/{path} in workweave {workweave}: submodule left \
                     uninitialized: {why}"
                );
            }
        }
    }
}

/// The workweaves doctor answers for, each with its own project: the one it
/// runs in, or, from the primary, each registered workweave of a project in
/// scope. A workweave no registry entry names has no name to act under; the
/// tree-integrity scan reports it.
fn workweaves_in_scope(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    project_scope: Option<&ProjectName>,
) -> Vec<(WorkweaveId, PathBuf, Project)> {
    use crate::workspace::Checkout;

    let workweave_dirs: Vec<PathBuf> = match &ctx.checkout {
        Checkout::Workweave { .. } => vec![ctx.active_path().to_path_buf()],
        Checkout::Primary { .. } => match project_scope {
            Some(project) => crate::workweave::list_workweave_dirs_of(
                views,
                ctx.primary_path(),
                std::slice::from_ref(project),
            ),
            None => crate::workweave::list_workweave_dirs(views, ctx.primary_path()),
        }
        .into_iter()
        .map(|(_, dir)| dir)
        .collect(),
    };
    workweave_dirs
        .into_iter()
        .filter_map(|workweave_dir| {
            let marker = crate::workspace::WorkweaveMarker::read(&workweave_dir).ok()??;
            let project = marker.project().clone();
            if project_scope.is_some_and(|scope| &project != scope) {
                return None;
            }
            let name = crate::workweave::workweave_name_for_path(
                ctx.primary_path(),
                &project,
                &workweave_dir,
            )
            .ok()??;
            let loaded =
                Project::from_dir(&project_dir(&workweave_dir, &project), project.clone()).ok()?;
            Some((WorkweaveId { project, name }, workweave_dir, loaded))
        })
        .collect()
}

/// A member checkout doctor answers for, with the role its files hold
/// ([`crate::settle::role_held`]).
struct MemberSlot {
    workweave: Option<WorkweaveId>,
    checkout: PathBuf,
    repo: RepoPath,
    vcs_type: crate::manifest::VcsType,
    role: Role,
}

/// Every member checkout of the primary when doctor runs there, for the
/// projects in scope, and of each workweave [`workweaves_in_scope`] names. A
/// slot that is absent or a symlink is not a checkout. A clone several
/// projects of the primary list is counted once.
fn member_slots(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    projects: &[Project],
    project_scope: Option<&ProjectName>,
    reach: &Reach,
) -> Vec<MemberSlot> {
    use crate::workspace::Checkout;

    let mut slots: Vec<MemberSlot> = Vec::new();
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut push = |workweave: Option<WorkweaveId>, dir: &Path, project: &Project| {
        for (repo, entry) in project.manifest.iter_entries() {
            let checkout = dir.join(repo.as_path());
            if checkout.is_symlink()
                || !checkout.is_dir()
                || crate::workweave::is_dangling_link(&checkout)
                || !seen.insert(checkout.clone())
            {
                continue;
            }
            slots.push(MemberSlot {
                workweave: workweave.clone(),
                role: crate::settle::role_held(&checkout, entry.role),
                checkout,
                repo: repo.clone(),
                vcs_type: entry.vcs_type,
            });
        }
    };
    if matches!(ctx.checkout, Checkout::Primary { .. }) {
        for project in projects {
            push(None, ctx.primary_path(), project);
        }
    }
    if reach.reads_workweave_checkouts() {
        for (workweave, dir, project) in workweaves_in_scope(views, ctx, project_scope) {
            push(Some(workweave), &dir, &project);
        }
    }
    slots
}

/// An `ignored-manifest-key` finding for each key a project's `rwv.toml`
/// lists in `ignore-if-unknown` that this release read as absent.
fn scan_ignored_manifest_keys(projects: &[Project]) -> Vec<CheckViolation> {
    projects
        .iter()
        .flat_map(|project| {
            let ignored =
                project
                    .manifest
                    .ignored()
                    .iter()
                    .map(|key| CheckViolation::IgnoredManifestKey {
                        project: project.name.clone(),
                        key: key.clone(),
                    });
            let known = project.manifest.listed_known().iter().map(|(entry, key)| {
                CheckViolation::ListedKnownKey {
                    project: project.name.clone(),
                    entry: entry.clone(),
                    key: key.clone(),
                }
            });
            ignored.chain(known).collect::<Vec<_>>()
        })
        .collect()
}

/// A `pin` finding for each member of a project with a lock whose checkout
/// does not stand at the commit that lock pins for it, and for each member the
/// lock has no entry for.
///
/// Coverage reads the raw lock, because "does the lock name this repo" is a
/// question about the file and not about what resolved: an entry whose repo is
/// absent from disk, or whose revision will not resolve, is dropped from the
/// resolved lock and would read as no entry at all. Freshness reads the
/// resolved lock, so tag-form, branch-form and SHA-form pins compare as the
/// commits they name. A project with no lock file is a separate, unlocked
/// state and earns no finding.
fn scan_pins(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    world: &DoctorWorld,
    unjudged: &mut Vec<String>,
) -> Vec<CheckViolation> {
    let input = &world.input;
    let mut live = None;
    let mut found = Vec::new();
    if matches!(
        crate::op_state::read_owner(&world.workspace_dir),
        Ok(Some(_))
    ) {
        return found;
    }
    for project in &input.projects {
        let Some(raw) = &project.lock else {
            continue;
        };
        let pin = |repo: &RepoPath, sub_kind: PinKind| CheckViolation::Pin {
            project: project.name.clone(),
            repo: repo.clone(),
            sub_kind,
            locked: None,
            actual: None,
            listed: Vec::new(),
            landing_records: false,
        };
        let feature = matches!(
            crate::alignment::Aligner::open(
                views,
                &world.workspace_dir,
                &project.name,
                crate::alignment::Accounting::default(),
            )
            .map(|aligner| aligner.mode),
            Ok(crate::alignment::Mode::Feature { .. })
        );
        for repo in project.manifest.iter_repo_paths() {
            if !raw.contains_repo(repo) {
                found.push(pin(repo, PinKind::None));
            }
        }
        for (project_name, repo) in &world.lock_resolve_failures {
            if project_name == &project.name {
                found.push(pin(repo, PinKind::Unreachable));
            }
        }
        let Some(resolved) = input.resolved_locks.get(&project.name) else {
            continue;
        };
        for (repo, entry) in resolved.iter_entries() {
            let Some(head) = input.head_revisions.get(repo) else {
                continue;
            };
            if &entry.version == head {
                continue;
            }
            let dir = world.workspace_dir.join(repo.as_path());
            let vcs = crate::vcs::vcs_for(entry.vcs_type);
            if crate::vcs::carry_holds(&*vcs, views, &dir)
                || views.mid_operation(&*vcs, &dir).is_some()
            {
                continue;
            }
            let live = live.get_or_insert_with(|| {
                match crate::pins::live_pins(views, ctx.primary_path()) {
                    Ok(live) => live,
                    Err(e) => {
                        unjudged.push(format!("the weave's live pins could not be read: {e:#}"));
                        Default::default()
                    }
                }
            });
            let held = live.get(repo).map(Vec::as_slice).unwrap_or_default();
            let standing = match crate::pins::standing(
                vcs.as_ref(),
                views,
                &dir,
                head,
                &entry.version,
                held,
            ) {
                Ok(standing) => standing,
                Err(e) => {
                    unjudged.push(format!(
                        "{}: its pin could not be judged: {e:#}",
                        dir.display()
                    ));
                    continue;
                }
            };
            let (sub_kind, listed) = match standing {
                crate::pins::Standing::At => continue,
                crate::pins::Standing::Behind { .. } => (PinKind::Behind, Vec::new()),
                crate::pins::Standing::Diverged => (PinKind::Diverged, Vec::new()),
                crate::pins::Standing::Ahead(_) => (PinKind::Ahead, Vec::new()),
                crate::pins::Standing::Unpinned(beyond) => (
                    PinKind::Unpinned,
                    beyond
                        .unpinned
                        .iter()
                        .map(|c| format!("{} {}", c.id.short(), c.subject))
                        .collect(),
                ),
            };
            let landing_records = feature
                && views
                    .on(vcs.as_ref(), &dir)
                    .is_ok_and(|on| on.attached().is_some())
                && project.manifest.get_entry(repo).is_some_and(|e| {
                    matches!(
                        e.role,
                        crate::manifest::Role::Owned | crate::manifest::Role::Fork
                    )
                });
            found.push(CheckViolation::Pin {
                project: project.name.clone(),
                repo: repo.clone(),
                sub_kind,
                locked: Some(entry.version.clone()),
                actual: Some(head.clone()),
                listed,
                landing_records,
            });
        }
    }
    found
}

/// A `role-disagreement` finding for each canonical clone of the primary that
/// the projects in scope list and the projects listing it disagree on, when
/// doctor runs in the primary. Every project listing the clone is named, in
/// scope or not.
fn scan_role_disagreements(
    ctx: &crate::workspace::WorkspaceContext,
    projects: &[Project],
) -> Vec<CheckViolation> {
    if !matches!(ctx.checkout, crate::workspace::Checkout::Primary { .. }) {
        return Vec::new();
    }
    let listed: BTreeSet<&RepoPath> = projects
        .iter()
        .flat_map(|project| project.manifest.iter_repo_paths())
        .collect();
    listed
        .into_iter()
        .filter_map(|repo| {
            let listing = crate::settle::Listing::of(&ctx.primary_path().join(repo.as_path()));
            listing
                .disagreement()
                .map(|roles| CheckViolation::RoleDisagreement {
                    repo: repo.clone(),
                    roles: roles.to_vec(),
                })
        })
        .collect()
}

/// An `orphaned-clone` finding for each clone in a workweave that the
/// workweave's own project does not list.
fn scan_workweave_orphans(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
) -> Vec<CheckViolation> {
    let mut found = Vec::new();
    for (id, dir) in crate::workweave::list_workweave_dirs(views, ctx.primary_path()) {
        let Ok(project) =
            crate::manifest::Project::from_dir(&project_dir(&dir, &id.project), id.project.clone())
        else {
            continue;
        };
        let listed: BTreeSet<&RepoPath> = project.manifest.iter_repo_paths().collect();
        for repo in crate::workspace::scan_repos_on_disk(&dir) {
            if !listed.contains(&repo) {
                found.push(CheckViolation::OrphanedClone {
                    path: repo,
                    workweave: Some(id.clone()),
                });
            }
        }
    }
    found
}

/// A `history-disagreement` finding for each member the projects in scope
/// list that two projects' live weave branches record different `history`
/// for. Every live branch recording one is named, in scope or not.
fn scan_history_disagreements(
    projects: &[Project],
    accounting: &anyhow::Result<crate::alignment::Accounting>,
    unjudged: &mut Vec<String>,
) -> Vec<CheckViolation> {
    let listed: BTreeSet<&RepoPath> = projects
        .iter()
        .flat_map(|project| project.manifest.iter_repo_paths())
        .collect();
    let accounting = match accounting {
        Ok(accounting) => accounting,
        Err(e) => {
            unjudged.push(format!(
                "the history the weave's live branches record could not be read: {e:#}"
            ));
            return Vec::new();
        }
    };
    accounting
        .history_disagreements()
        .into_iter()
        .filter(|(repo, _)| listed.contains(repo))
        .map(|(repo, histories)| CheckViolation::HistoryDisagreement { repo, histories })
        .collect()
}

/// The member-permissions finding for `slot`, when any of its tracked regular
/// files does not hold the permissions its role asks for.
fn member_permissions_finding(slot: &MemberSlot) -> Option<CheckViolation> {
    let vcs = crate::vcs::vcs_for(slot.vcs_type);
    let files = crate::settle::unsettled(vcs.as_ref(), &slot.checkout, slot.role).ok()?;
    (files > 0).then(|| CheckViolation::MemberPermissions {
        workweave: slot.workweave.clone(),
        repo: slot.repo.clone(),
        kind: if slot.role == Role::Reference {
            PermissionsKind::WritableReference
        } else {
            PermissionsKind::ReadOnlyMember
        },
        files,
    })
}

/// `--fix` for `member-permissions`: settle every member slot, and drop the
/// findings of the ones that settled. Runs after the per-finding repairs,
/// which can rewrite a member's files.
fn repair_member_permissions(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    projects: &[Project],
    project_scope: Option<&ProjectName>,
    reach: &Reach,
    violations: Vec<CheckViolation>,
    fix_errors: &mut FixErrors,
) -> Vec<CheckViolation> {
    let mut settled: std::collections::HashSet<(Option<WorkweaveId>, RepoPath)> =
        std::collections::HashSet::new();
    for slot in member_slots(views, ctx, projects, project_scope, reach) {
        let location = match &slot.workweave {
            Some(ww) => format!("{ww}/{}", slot.repo),
            None => slot.repo.to_string(),
        };
        let vcs = crate::vcs::vcs_for(slot.vcs_type);
        match crate::settle::settle(vcs.as_ref(), &slot.checkout, slot.role) {
            Ok(changed) => {
                if changed > 0 {
                    outln!(
                        "[fixed] core: settled {changed} tracked file(s) of {location} for \
                         its role ({role})",
                        role = slot.role,
                    );
                }
                settled.insert((slot.workweave, slot.repo));
            }
            Err(e) => fix_errors.push(crate::integration::IssueMessage::failed(
                format!("member-permissions fix failed for {location}"),
                &e,
            )),
        }
    }
    violations
        .into_iter()
        .filter(|v| match v {
            CheckViolation::MemberPermissions {
                workweave, repo, ..
            } => !settled.contains(&(workweave.clone(), repo.clone())),
            _ => true,
        })
        .collect()
}

/// What stands at a [`MemberGap`]'s slot.
#[derive(Clone, Copy, PartialEq, Eq)]
enum GapSlot {
    Empty,
    DanglingLink,
}

/// A member of a workweave with no usable worktree there, while the
/// workweave's `rwv.lock` pins it: nothing at its slot, a symlink, or a
/// checkout whose link dangles.
struct MemberGap {
    workweave: WorkweaveId,
    workweave_dir: PathBuf,
    repo: RepoPath,
    vcs_type: crate::manifest::VcsType,
    role: Role,
    recurse_submodules: crate::manifest::SubmoduleRecursion,
    slot: GapSlot,
    /// The revision a worktree created afresh starts at.
    revision: Option<String>,
    /// Whether the canonical clone holds what the worktree needs — its
    /// registration of the slot, the workweave's branch, or `revision` —
    /// so `--fix` can make it without the network.
    local: bool,
}

impl MemberGap {
    fn finding(&self) -> CheckViolation {
        let kind = match (self.slot, self.local) {
            (GapSlot::Empty, true) => DriftKind::Missing,
            (GapSlot::Empty, false) => DriftKind::MissingUnfetched,
            (GapSlot::DanglingLink, true) => DriftKind::DanglingLink,
            (GapSlot::DanglingLink, false) => DriftKind::DanglingLinkUnfetched,
        };
        CheckViolation::WorkweaveDrift {
            workweave: Some(self.workweave.clone()),
            kind,
            repo: self.repo.clone(),
            dir: self.workweave_dir.join(self.repo.as_path()),
        }
    }
}

/// Every [`MemberGap`] in the workweaves doctor answers for: the one it runs
/// in, or, from the primary, each registered workweave of a project in scope.
/// A workweave no registry entry names has no name to mint its branch from;
/// the tree-integrity scan reports it.
///
/// A symlinked member the lock does not pin still counts, at the revision the
/// link showed — the canonical clone's HEAD: every verb refuses while the link
/// stands, `rwv lock` included, so it cannot wait for a pin.
fn scan_member_gaps(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    project_scope: Option<&ProjectName>,
) -> Vec<MemberGap> {
    scan_gaps(views, ctx, project_scope, false)
}

/// The member gaps of the workweaves in scope; `in_its_op` includes the
/// gaps of a workweave an operation stands in, which places its own.
fn scan_gaps(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    project_scope: Option<&ProjectName>,
    in_its_op: bool,
) -> Vec<MemberGap> {
    let mut gaps = Vec::new();
    for (workweave, workweave_dir, loaded) in workweaves_in_scope(views, ctx, project_scope) {
        let branch = crate::vcs::EphemeralRefName::mint(&workweave.flat()).to_raw();
        let placed_by_its_op =
            !in_its_op && matches!(crate::op_state::read_owner(&workweave_dir), Ok(Some(_)));
        for (repo, entry) in loaded.manifest.iter_entries() {
            let slot_path = workweave_dir.join(repo.as_path());
            let slot = if slot_path.is_symlink() {
                GapSlot::Empty
            } else if crate::workweave::is_dangling_link(&slot_path) {
                if !ctx.primary_path().join(repo.as_path()).exists() {
                    continue;
                }
                GapSlot::DanglingLink
            } else if slot_path.exists() || placed_by_its_op {
                continue;
            } else {
                GapSlot::Empty
            };
            let vcs = crate::vcs::vcs_for(entry.vcs_type);
            let canonical = ctx.primary_path().join(repo.as_path());
            let canonical_is_repo = views.handle(&*vcs, &canonical).is_ok();
            let pinned = loaded
                .lock
                .as_ref()
                .and_then(|lock| lock.get_entry(repo))
                .map(|e| e.version.as_str().to_owned());
            let revision = match pinned {
                Some(rev) => Some(rev),
                None => continue,
            };
            let local = canonical_is_repo
                && (revision.as_ref().is_some_and(|rev| {
                    views
                        .handle(&*vcs, &canonical)
                        .and_then(|s| s.resolve(&crate::vcs::Spelled::in_lock(rev.as_str())))
                        .is_ok_and(|c| c.is_some())
                }) || views
                    .store(&*vcs, &canonical)
                    .map(|view| view.resolved_tip(&branch))
                    .is_ok_and(|tip| tip.is_some())
                    || (slot == GapSlot::DanglingLink
                        && views
                            .store(&*vcs, &canonical)
                            .is_ok_and(|view| view.registration(&slot_path).is_some())));
            gaps.push(MemberGap {
                workweave: workweave.clone(),
                workweave_dir: workweave_dir.clone(),
                repo: repo.clone(),
                vcs_type: entry.vcs_type,
                role: entry.role,
                recurse_submodules: entry.recurse_submodules,
                slot,
                revision,
                local,
            });
        }
    }
    gaps
}

/// An [`DriftKind::Extra`] finding for each checkout a project's `rwv.lock`
/// names and its manifest no longer does: the canonical clone, when doctor
/// runs in the primary and no other project's manifest lists it, and the
/// worktree in each workweave [`workweaves_in_scope`] names. A path neither
/// file names is not this scan's: the orphan walk reports it under `--all`.
fn scan_leftover_checkouts(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    project_scope: Option<&ProjectName>,
    projects: &[Project],
) -> Vec<CheckViolation> {
    let mut found = Vec::new();
    let leftovers = |project: &Project, root: &Path| -> Vec<RepoPath> {
        let Some(lock) = project.lock.as_ref() else {
            return Vec::new();
        };
        lock.iter_entries()
            .filter(|(repo, _)| project.manifest.get_entry(repo).is_none())
            .filter(|(repo, entry)| {
                crate::vcs::vcs_for(entry.vcs_type)
                    .open(&root.join(repo.as_path()))
                    .is_ok()
            })
            .map(|(repo, _)| repo.clone())
            .collect()
    };
    let drift = |workweave: Option<WorkweaveId>, root: &Path, repo: RepoPath| {
        CheckViolation::WorkweaveDrift {
            workweave,
            kind: DriftKind::Extra,
            dir: root.join(repo.as_path()),
            repo,
        }
    };

    if matches!(ctx.checkout, crate::workspace::Checkout::Primary { .. }) {
        let primary_manifests: Vec<(ProjectName, Manifest)> =
            crate::workspace::discover_projects(ctx.primary_path())
                .into_iter()
                .filter_map(|name| {
                    let dir = project_dir(ctx.primary_path(), &name);
                    Manifest::from_path(&dir.join(Manifest::FILE_NAME))
                        .ok()
                        .map(|manifest| (name, manifest))
                })
                .collect();
        for project in projects {
            for repo in leftovers(project, ctx.primary_path()) {
                let listed_elsewhere = primary_manifests
                    .iter()
                    .any(|(name, m)| name != &project.name && m.get_entry(&repo).is_some());
                if !listed_elsewhere {
                    found.push(drift(None, ctx.primary_path(), repo));
                }
            }
        }
    }
    for (workweave, workweave_dir, project) in workweaves_in_scope(views, ctx, project_scope) {
        for repo in leftovers(&project, &workweave_dir) {
            found.push(drift(Some(workweave.clone()), &workweave_dir, repo));
        }
    }
    found
}

/// `--fix` for the [`MemberGap`]s the canonical clone can close on its own,
/// through [`crate::workweave::materialize_member`]. One it cannot is left
/// for `rwv update`, which doctor does not run — except a dangling checkout
/// under `abandon_lost_pins`, which is relinked onto the workweave's branch
/// created at the canonical clone's HEAD, its pinned commits given up.
/// Make again the member checkout at `dir`, a slot of a workweave whose
/// checkout is gone, on the workweave's branch where the canonical clone
/// holds it; whether there was one to make.
pub(crate) fn remake_member(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    dir: &Path,
    in_its_op: bool,
) -> anyhow::Result<bool> {
    let at = crate::path_spelling::CanonicalPath::of(dir);
    let Some(gap) = scan_gaps(views, ctx, None, in_its_op)
        .into_iter()
        .find(|gap| {
            crate::path_spelling::CanonicalPath::of(&gap.workweave_dir.join(gap.repo.as_path()))
                == at
        })
    else {
        return Ok(false);
    };
    let vcs = crate::vcs::vcs_for(gap.vcs_type);
    crate::workweave::materialize_member(
        vcs.as_ref(),
        views,
        ctx.primary_path(),
        &gap.workweave_dir,
        &gap.workweave.project,
        &gap.workweave.name,
        &gap.repo,
        gap.role,
        gap.recurse_submodules,
        gap.revision.as_deref().unwrap_or_default(),
        crate::workweave::BranchPolicy::Restore,
        None,
    )?;
    Ok(true)
}

fn repair_member_gaps(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    project_scope: Option<&ProjectName>,
    abandon_lost_pins: Option<crate::cli::consent::AbandonLostPinsConsent>,
    fix_errors: &mut FixErrors,
) {
    for gap in scan_member_gaps(views, ctx, project_scope) {
        let vcs = crate::vcs::vcs_for(gap.vcs_type);
        let slot = gap.workweave_dir.join(gap.repo.as_path());
        let abandoned = match (gap.local, gap.slot, &abandon_lost_pins) {
            (true, _, _) => None,
            (false, GapSlot::DanglingLink, Some(consent)) if consent.checkouts().names(&slot) => {
                match views.head(&*vcs, &ctx.primary_path().join(gap.repo.as_path())) {
                    Ok(head) => Some(head),
                    Err(e) => {
                        fix_errors.push(crate::integration::IssueMessage::failed(
                            format!(
                                "workweave-drift fix failed for {}/{}: the canonical clone's \
                                 commit does not read",
                                gap.workweave, gap.repo
                            ),
                            &e,
                        ));
                        continue;
                    }
                }
            }
            (false, _, _) => continue,
        };
        let revision = match &abandoned {
            Some(head) => head.id().as_str(),
            None => gap.revision.as_deref().unwrap_or_default(),
        };
        match crate::workweave::materialize_member(
            vcs.as_ref(), views,
            ctx.primary_path(),
            &gap.workweave_dir,
            &gap.workweave.project,
            &gap.workweave.name,
            &gap.repo,
            gap.role,
            gap.recurse_submodules,
            revision,
            crate::workweave::BranchPolicy::Restore,
            None,
        ) {
            Ok(born) if abandoned.is_some() => outln!(
                "[fixed] core: relinked the checkout of {repo} in workweave {ww}: {how}, the \
                 commit the canonical clone stands on; its pinned revision {pin} is in no clone and was given \
                 up, and the checkout's files stand as edits against that commit",
                repo = gap.repo,
                ww = gap.workweave,
                how = born.summary(),
                pin = gap
                    .revision
                    .as_deref()
                    .map_or("(none)", crate::vcs::short_revision),
            ),
            Ok(born) if gap.slot == GapSlot::DanglingLink => outln!(
                "[fixed] core: relinked the checkout of {repo} in workweave {ww}: {how}",
                repo = gap.repo,
                ww = gap.workweave,
                how = born.summary(),
            ),
            Ok(born) => outln!(
                "[fixed] core: created the checkout of {repo} in workweave {ww}: {how}{files}",
                repo = gap.repo,
                ww = gap.workweave,
                how = born.summary(),
                files = crate::share::files_note(born.files),
            ),
            Err(e) => fix_errors.push(crate::integration::IssueMessage::failed(format!(
                "workweave-drift fix failed for {}/{}",
                gap.workweave, gap.repo), &e)),
        }
    }
}

/// The first of `unreported` that `covered` does not hold, after saying of
/// each that it does that it already stands in `state`.
fn first_not_already<'a>(
    unreported: &[&'a Path],
    covered: impl Fn(&Path) -> bool,
    state: &str,
) -> Option<&'a Path> {
    for named in unreported {
        if !covered(named) {
            return Some(named);
        }
        outln!("{}: already {state}; nothing to do", named.display());
    }
    None
}

fn live_member_slots(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    project_scope: Option<&ProjectName>,
) -> Vec<PathBuf> {
    workweaves_in_scope(views, ctx, project_scope)
        .into_iter()
        .flat_map(|(_, dir, loaded)| {
            loaded
                .manifest
                .iter_entries()
                .map(|(repo, _)| dir.join(repo.as_path()))
                .collect::<Vec<_>>()
        })
        .filter(|slot| {
            slot.is_dir() && !slot.is_symlink() && !crate::workweave::is_dangling_link(slot)
        })
        .collect()
}

fn same_place(a: &Path, b: &Path) -> bool {
    CanonicalPath::of(a) == CanonicalPath::of(b)
}

fn refuse_unreported_lost_pins(
    consent: &crate::cli::consent::AbandonLostPinsConsent,
    admitted: bool,
    gaps: &[MemberGap],
    live_slots: &[PathBuf],
) -> anyhow::Result<()> {
    let reported = gaps
        .iter()
        .filter(|gap| !gap.local && gap.slot == GapSlot::DanglingLink)
        .map(|gap| gap.workweave_dir.join(gap.repo.as_path()))
        .filter(|_| admitted)
        .collect::<Vec<_>>();
    let unreported = consent
        .checkouts()
        .unreported(reported.iter().map(PathBuf::as_path));
    match first_not_already(
        &unreported,
        |named| live_slots.iter().any(|slot| same_place(slot, named)),
        "relinked",
    ) {
        Some(named) => crate::refuse!(
            RefusalKind::InapplicableFlag,
            "`--abandon-lost-pins {}` names no workweave checkout of this run's scope, and none \
             it reports as `dangling-link-unfetched`, whose pinned revision and branch are in \
             no clone",
            named.display()
        ),
        None => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
fn refuse_unreported_consents(
    held: &HeldDrift,
    claim_releases: &crate::cli::consent::ClaimReleases,
    findings: &DoctorFindings,
    kind_filter: Option<&KindFilter>,
    project: Option<&ProjectName>,
    unreadable_admitted: bool,
    claims_admitted: bool,
    holds_admitted: bool,
) -> anyhow::Result<()> {
    let scanned = findings.repo_locations.values().map(PathBuf::as_path);
    let mut named_unscanned = held
        .resolving
        .named()
        .filter(|(dir, _)| scanned.clone().all(|at| at != *dir));
    if let Some((dir, resolution)) = named_unscanned.next() {
        let flag = match resolution {
            crate::vcs::EditResolution::Merge => "--merge-edited-drift",
            crate::vcs::EditResolution::SetAside => "--set-aside-edited-drift",
        };
        crate::refuse!(
            RefusalKind::InapplicableFlag,
            "`{flag} {}` names no checkout of this run's scope; a workweave's checkouts are \
             in the scope of a run in that workweave and of `--all`",
            dir.display()
        );
    }
    if let Some(taking) = &held.taking {
        let reported = findings
            .unrecorded
            .iter()
            .filter(|checkout| {
                kind_filter.is_none_or(|filter| filter.admits_issue(&checkout.issue()))
            })
            .map(|checkout| checkout.at.as_path());
        let unreported = taking.checkouts().unreported(reported);
        let recorded = |named: &Path| {
            findings
                .repo_locations
                .values()
                .any(|at| same_place(at, named))
                && !findings
                    .unrecorded
                    .iter()
                    .any(|checkout| same_place(&checkout.at, named))
        };
        if let Some(named) = first_not_already(&unreported, recorded, "recorded") {
            crate::refuse!(
                RefusalKind::InapplicableFlag,
                "`--take-files-as-edits {}` names no checkout of this run's scope, and none \
                 it reports as holding no record of where it last stood",
                named.display()
            );
        }
    }
    if let Some(release) = &claim_releases.unreadable {
        let reported = findings.violations.iter().filter_map(|v| match v {
            CheckViolation::ClaimUnreadable { file, .. } if unreadable_admitted => {
                Some(file.as_path())
            }
            _ => None,
        });
        let reported: Vec<&Path> = reported.collect();
        if let Some(target) = release.target_unreported(reported.iter().copied(), project) {
            crate::refuse!(
                RefusalKind::InapplicableFlag,
                "`--release-unreadable-claims-on {target}` names a target none of the claims or \
                 takeover guards this run reports as unreadable is on"
            );
        }
        if let Some(named) = release.paths().unreported(reported.iter().copied()).first() {
            crate::refuse!(
                RefusalKind::InapplicableFlag,
                "`--release-unreadable-claims {}` names no claim or takeover guard this run \
                 reports as unreadable",
                named.display()
            );
        }
    }
    if let Some(release) = &claim_releases.unreachable {
        let reported = findings.violations.iter().filter_map(|v| match v {
            CheckViolation::ClaimHolderUnreachable { file, .. } if claims_admitted => {
                Some(file.as_path())
            }
            CheckViolation::CheckoutBusy {
                dir,
                sub_kind: CheckoutBusyKind::OtherHost,
                ..
            } if holds_admitted => Some(dir.as_path()),
            _ => None,
        });
        let unreported = release.paths().unreported(reported);
        let released = |named: &Path| {
            findings
                .repo_locations
                .values()
                .any(|at| same_place(at, named))
                && !findings.violations.iter().any(|v| {
                    matches!(v, CheckViolation::CheckoutBusy { dir, sub_kind: CheckoutBusyKind::OtherHost, .. }
                        if same_place(dir, named))
                })
        };
        if let Some(named) = first_not_already(&unreported, released, "released") {
            crate::refuse!(
                RefusalKind::InapplicableFlag,
                "`--release-unreachable-claims {}` names no claim file or checkout hold whose \
                 holder this run reports as on a host it cannot reach",
                named.display()
            );
        }
    }
    Ok(())
}

/// `--fix` for `standalone-in-workweave` in the workweaves
/// [`workweaves_in_scope`] names: replace each member that is a full clone
/// with a worktree of the canonical clone, or report why it was left.
fn repair_standalone_members(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    project_scope: Option<&ProjectName>,
    fix_errors: &mut FixErrors,
) {
    for (workweave, workweave_dir, loaded) in workweaves_in_scope(views, ctx, project_scope) {
        for (repo, entry) in loaded.manifest.iter_entries() {
            let slot = workweave_dir.join(repo.as_path());
            let vcs = crate::vcs::vcs_for(entry.vcs_type);
            let standalone = views
                .store_handle(&*vcs, &slot)
                .ok()
                .map(|store| store.shared_dir().to_path_buf())
                .is_some_and(|store| crate::workweave::is_own_store(&store, &slot));
            if !standalone {
                continue;
            }
            match crate::workweave::replace_standalone_member(
                vcs.as_ref(),
                views,
                ctx.primary_path(),
                &workweave_dir,
                &workweave.project,
                &workweave.name,
                repo,
                entry.role,
                entry.recurse_submodules,
            ) {
                Ok(born) => outln!(
                    "[fixed] core: replaced the full clone of {repo} in workweave {workweave} \
                     with a linked checkout of the canonical clone at {at}{files}",
                    at = born.at.id().short(),
                    files = crate::share::files_note(born.files),
                ),
                Err(e) => fix_errors.push(crate::integration::IssueMessage::failed(
                    format!("clone-topology fix left {workweave}/{repo} standing"),
                    &e,
                )),
            }
        }
    }
}

// State-hygiene scanning (stale worktree registrations, stale .rwv-op,
// orphaned savepoints).
// ---------------------------------------------------------------------------

/// One repo to scan for state-hygiene violations.
///
/// The scanner is driven by an explicit list rather than re-deriving the set
/// from the manifest: callers (`run_check`, `collect_doctor_violations`)
/// already build a deduped scan list for drift detection, and reusing the
/// same `(workweave, abs, repo_path)` shape here keeps the input contract
/// uniform across check kinds.
pub struct StateHygieneScanTarget {
    /// The workweave the repo lives in; `None` for repos in the primary
    /// weave.
    pub workweave: Option<WorkweaveId>,
    /// Absolute path to the repo on disk.
    pub abs: PathBuf,
    /// Manifest-relative repo path (used to build the violation's `path`).
    pub repo: RepoPath,
}

/// One workspace directory that may carry a `.rwv-op` op-state file.
pub struct StateHygieneOpStateTarget {
    /// Absolute path to the workspace dir (active path of a workspace —
    /// primary weave root or a workweave directory).
    pub workspace_dir: PathBuf,
}

/// Scan the supplied repos and workspace dirs for the three state-hygiene
/// check kinds — stale worktree registrations, stale `.rwv-op` files,
/// and orphaned starting states. All three are workspace-scope hygiene
/// findings; none of them depend on the manifest or per-project lock,
/// so they share a single scanner entry point.
///
/// **Classification policy:**
///
/// - **stale-checkout-registration**: produced by
///   the gone entries of [`crate::vcs::StoreView::checkouts`]. `--fix` (in `run_check`)
///   runs [`crate::vcs::RegistrationRepair::DropGone`]; this scanner
///   only reports.
/// - **op-stopped**: an in-tree `.rwv-op` file (any one). Reported
///   with its `started_at` field intact. **Never auto-fixed** — another
///   terminal may be mid-conflict-resolution and rwv has no daemon to
///   know.
/// - **orphaned-starting-state**: a `refs/rwv/pre-op/<op-id>` ref whose
///   `op_id` is not present in any live `.rwv-op` file inside
///   `op_state_targets`. Classified as
///   [`OrphanedStartingStateKind::Redundant`] when a branch reaches every tip
///   filed under the key, and [`OrphanedStartingStateKind::Live`] otherwise.
///
/// Returns the violations in the canonical order produced by iterating
/// `repos` and then `op_state_targets`; the caller is responsible for
/// any further sorting.
fn scan_state_hygiene(
    backends: &Backends,
    views: &crate::views::Views,
    repos: &[StateHygieneScanTarget],
    op_state_targets: &[StateHygieneOpStateTarget],
    primary: &Path,
    stale: &StaleRegistrationFacts,
) -> Vec<CheckViolation> {
    let mut violations = Vec::new();

    // Phase 1: report the op state of the workspaces in scope. Which
    // savepoints are live is decided after they are listed, below.
    for target in op_state_targets {
        match crate::op_state::read_owner_header(&target.workspace_dir) {
            Ok(None) => {}
            Ok(Some(state)) => {
                violations.push(CheckViolation::OpStopped {
                    workspace_dir: target.workspace_dir.clone(),
                    verb: state.verb,
                    started_at: state.started_at.clone(),
                    manifest_unsettled: crate::op_state::manifest_unsettled(&target.workspace_dir),
                });
            }
            Err(e)
                if crate::refusal::kind_of(&e) == Some(crate::refusal::RefusalKind::Unmigrated) => {
            }
            Err(e) => {
                violations.push(CheckViolation::UnreadableOpRecord {
                    workspace_dir: target.workspace_dir.clone(),
                    error: format!("{e:#}"),
                });
            }
        }
        // Dead-lease check: a workspace holding an `.rwv-op-lease` whose
        // recorded owner has no matching `.rwv-op` (or has one with a
        // different op id) is structurally broken. Classified by pointer
        // resolution alone — no wall-clock input. Safe to auto-fix by
        // removing the lease file (the paired owner record is either gone
        // or belongs to a different op, so removing the lease can't clobber
        // an in-flight op).
        if let Ok(Some(dead)) = crate::op_state::detect_dead_lease(&target.workspace_dir) {
            let sub_kind = match dead.reason {
                crate::op_state::DeadLeaseReason::OwnerRecordAbsent => {
                    DeadOpLeaseKind::OwnerRecordAbsent
                }
                crate::op_state::DeadLeaseReason::OwnerOpIdMismatch { owner_op_id } => {
                    DeadOpLeaseKind::OwnerOpIdMismatch {
                        owner_op_id: owner_op_id.to_string(),
                    }
                }
            };
            violations.push(CheckViolation::DeadOpLease {
                workspace_dir: dead.workspace_dir,
                op_id: dead.op_id.to_string(),
                recorded_owner: dead.recorded_owner,
                sub_kind,
                created_at: dead.created_at,
            });
        }
    }

    // Phase 2: per-repo checks. Refs live in the store every worktree of a
    // clone shares, so a ref, a registration or a claim is seen once per
    // checkout of it and reported once per store.
    let mut reported_refs: std::collections::HashSet<(PathBuf, String)> =
        std::collections::HashSet::new();
    let mut gone_registrations: Vec<CheckViolation> = Vec::new();
    let mut listed: Vec<(&StateHygieneScanTarget, SavepointKey)> = Vec::new();
    let mut recorded: Vec<(&StateHygieneScanTarget, crate::op_state::OpId, Vec<u32>)> = Vec::new();
    let mut unrecognized: Vec<(&StateHygieneScanTarget, String)> = Vec::new();
    for repo in repos {
        let vcs = &*backends.at(&repo.abs);
        // Skip repos that are not vcs-managed (the manifest may list a
        // path that hasn't been cloned yet).
        if !views.handle(vcs, &repo.abs).is_ok() {
            continue;
        }
        let store = views
            .store_handle(vcs, &repo.abs)
            .ok()
            .map(|store| store.shared_dir().to_path_buf())
            .unwrap_or_else(|| repo.abs.clone());

        if let Ok(stale_paths) = views
            .store(vcs, &repo.abs)
            .map(|view| view.gone_checkouts())
        {
            for worktree_path in stale_paths {
                if !reported_refs.insert((
                    store.clone(),
                    format!("registration {}", worktree_path.display()),
                )) {
                    continue;
                }
                let registered = CanonicalPath::of(&worktree_path);
                let stands_at = stale
                    .moved()
                    .iter()
                    .find(|checkout| CanonicalPath::of(&checkout.recorded) == registered)
                    .map(|checkout| checkout.stands.clone());
                let recorded_in = stale
                    .gone()
                    .iter()
                    .find(|workweave| CanonicalPath::of(&workweave.recorded).contains(&registered))
                    .map(|workweave| workweave.id.clone());
                let sub_kind = if worktree_path.symlink_metadata().is_ok() {
                    RegistrationDirectoryKind::DirectoryStands
                } else if stands_at.is_some() {
                    RegistrationDirectoryKind::DirectoryMoved
                } else if recorded_in.is_some() {
                    RegistrationDirectoryKind::WorkweaveDirectoryGone
                } else {
                    RegistrationDirectoryKind::DirectoryGone
                };
                let finding = CheckViolation::StaleCheckoutRegistration {
                    workweave: repo.workweave.clone(),
                    repo: repo.repo.clone(),
                    worktree_path,
                    recorded_in,
                    stands_at,
                    sub_kind,
                };
                if matches!(sub_kind, RegistrationDirectoryKind::DirectoryGone) {
                    gone_registrations.push(finding);
                } else {
                    violations.push(finding);
                }
            }
        }

        if reported_refs.insert((store.clone(), String::new())) {
            violations.extend(
                crate::landing_claim::unreachable_claims(vcs, views, &repo.abs)
                    .into_iter()
                    .map(|claim| CheckViolation::ClaimOwnerUnreachable {
                        claim_dir: claim.dir,
                        op_id: claim.op.to_string(),
                        recorded_owner: claim.owner,
                    }),
            );
            violations.extend(
                crate::landing_claim::unreadable_claims(vcs, views, &repo.abs)
                    .into_iter()
                    .map(|claim| CheckViolation::ClaimUnreadable {
                        file: claim.file,
                        seen: claim.seen,
                    }),
            );
            violations.extend(
                crate::landing_claim::unopenable_claims(vcs, views, &repo.abs)
                    .into_iter()
                    .map(|claim| CheckViolation::ClaimUnopenable {
                        file: claim.file,
                        error: claim.error,
                    }),
            );
        }

        violations.extend(unreachable_claim_findings(
            vcs,
            views,
            &repo.abs,
            &mut reported_refs,
        ));
        if let Ok(view) = views.checkout(vcs, &repo.abs) {
            if !view.unanchored.is_empty() {
                violations.push(CheckViolation::UnanchoredRestorePoint {
                    workweave: repo.workweave.clone(),
                    repo: repo.repo.clone(),
                    restore_points: view.unanchored.clone(),
                });
            }
        }

        let listing = match views
            .store(vcs, &repo.abs)
            .map(|view| view.savepoint_listing())
        {
            Ok(listing) => listing,
            Err(_) => continue, // can't enumerate → leave repo alone
        };
        for ref_name in listing.unrecognized {
            if reported_refs.insert((store.clone(), ref_name.clone())) {
                unrecognized.push((repo, ref_name));
            }
        }
        for key in listing.keys {
            if reported_refs.insert((store.clone(), format!("starting state {key}"))) {
                listed.push((repo, key));
            }
        }
        if let Ok(view) = views.store(vcs, &repo.abs) {
            let mut steps: std::collections::BTreeMap<String, (crate::op_state::OpId, Vec<u32>)> =
                std::collections::BTreeMap::new();
            for key in &view.kept.records {
                if let crate::vcs::RecordKey::Op { op, n } = key {
                    steps
                        .entry(op.to_string())
                        .or_insert_with(|| (op.clone(), Vec::new()))
                        .1
                        .push(*n);
                }
            }
            for (op, mut steps) in steps.into_values() {
                steps.sort_unstable();
                if reported_refs.insert((store.clone(), format!("record {op}"))) {
                    recorded.push((repo, op, steps));
                }
            }
            if let Some(key) = ended_outside_record(vcs, views, &repo.abs) {
                violations.push(CheckViolation::EndedOutsideRecord {
                    workweave: repo.workweave.clone(),
                    repo: repo.repo.clone(),
                    key,
                });
            }
        }
    }

    // Phase 3: which operations stand, read after every savepoint was
    // listed. A verb writes its record before it files a savepoint, so a key
    // listed above whose operation no record names below has ended.
    crate::test_pause::point("doctor-savepoints-listed");
    let mut holders = OpHolders::of(crate::vcs::project_vcs().as_ref(), views, primary);
    holders.dirs.extend(
        op_state_targets
            .iter()
            .map(|target| target.workspace_dir.clone()),
    );
    holders.dirs.sort();
    holders.dirs.dedup();
    let mut live: std::collections::HashSet<SavepointKey> = std::collections::HashSet::new();
    for dir in &holders.dirs {
        if !crate::op_state::OwnerRecord::path_in(dir).exists() {
            continue;
        }
        let whole = crate::op_state::read_owner_header(dir).is_ok();
        match crate::op_state::read_owner_header_of_any_schema(dir) {
            Some(state) if whole => live.extend(state.savepoint_keys()),
            Some(state) => {
                live.extend(state.savepoint_keys());
                holders.unknown.push(UnreadableHolder {
                    why: format!(
                        "the operation record at {} is one this release reads only in part, so \
                         which other starting states its operation filed cannot be told; while it stands, `rwv doctor --fix` judges no starting state that no readable operation record claims",
                        crate::op_state::OwnerRecord::path_in(dir)
                    ),
                    line: crate::op_state::discard_unreadable_record_at(dir),
                    root: Some(dir.clone()),
                    holds_state: false,
                    unreadable_index_of: None,
                });
            }
            None => holders.unknown.push(UnreadableHolder {
                why: format!(
                    "the operation record at {} names no operation this rwv reads, so whose \
                     starting states it held cannot be told; while it stands, `rwv doctor --fix` judges no starting state that no readable operation record claims",
                    crate::op_state::OwnerRecord::path_in(dir)
                ),
                line: crate::op_state::discard_unreadable_record_at(dir),
                root: Some(dir.clone()),
                holds_state: false,
                unreadable_index_of: None,
            }),
        }
    }

    let mut withheld = false;
    for (repo, key) in listed {
        if live.contains(&key) {
            continue;
        }
        if !holders.unknown.is_empty() {
            withheld = true;
            continue;
        }
        let sub_kind =
            match unreached_savepoint_tips(&*backends.at(&repo.abs), views, &repo.abs, &key) {
                Ok(unreached) if unreached.is_empty() => OrphanedStartingStateKind::Redundant,
                Ok(_) | Err(_) => OrphanedStartingStateKind::Live,
            };
        violations.push(CheckViolation::OrphanedStartingState {
            workweave: repo.workweave.clone(),
            repo: repo.repo.clone(),
            key,
            sub_kind,
        });
    }
    let live_ops: std::collections::HashSet<&crate::op_state::OpId> =
        live.iter().map(SavepointKey::op).collect();
    for (repo, op, steps) in recorded {
        if live_ops.contains(&op) {
            continue;
        }
        if !holders.unknown.is_empty() {
            withheld = true;
            continue;
        }
        violations.push(CheckViolation::OrphanedRecord {
            workweave: repo.workweave.clone(),
            repo: repo.repo.clone(),
            op,
            steps,
        });
    }
    for (repo, ref_name) in unrecognized {
        if !holders.unknown.is_empty() {
            withheld = true;
            continue;
        }
        violations.push(CheckViolation::UnrecognizedStartingStateRef {
            workweave: repo.workweave.clone(),
            repo: repo.repo.clone(),
            holder: repo.abs.clone(),
            ref_name,
        });
    }

    let held_roots: Vec<&PathBuf> = holders
        .dirs
        .iter()
        .filter(|dir| {
            crate::op_state::OwnerRecord::path_in(dir).exists()
                || crate::op_state::LeaseRecord::path_in(dir).exists()
        })
        .collect();
    let unreadable_roots: Vec<&Path> = holders
        .unknown
        .iter()
        .filter_map(|holder| holder.root.as_deref())
        .collect();
    let mut keeps_registrations: BTreeSet<PathBuf> = BTreeSet::new();
    for mut finding in gone_registrations {
        let CheckViolation::StaleCheckoutRegistration {
            worktree_path,
            sub_kind,
            ..
        } = &mut finding
        else {
            unreachable!()
        };
        let registered = CanonicalPath::of(worktree_path);
        let under_unreadable = unreadable_roots
            .iter()
            .find(|root| CanonicalPath::of(root).contains(&registered));
        if let Some(root) = under_unreadable {
            keeps_registrations.insert(root.to_path_buf());
            continue;
        }
        if held_roots
            .iter()
            .any(|root| CanonicalPath::of(root).contains(&registered))
        {
            *sub_kind = RegistrationDirectoryKind::HeldByOperation;
        }
        violations.push(finding);
    }
    for holder in holders.unknown {
        let keeps = holder
            .root
            .as_ref()
            .is_some_and(|root| keeps_registrations.contains(root));
        if withheld || holder.holds_state || keeps {
            violations.push(CheckViolation::UnreadableHolder {
                why: holder.why,
                line: holder.line,
                withholds: withheld,
                unreadable_index_of: holder.unreadable_index_of,
            });
        }
    }
    violations
}

/// Release what the workspace at `gone`, which is not there and which no
/// index records, holds in the weave at `primary`: every registration of a
/// checkout under it, held or not, the lease each workspace holds for an
/// operation it owns, and the landing claims it owns. Run before the scan, so
/// the scan no longer counts it as a workspace that may hold an operation.
pub fn forget_gone_workspace(
    views: &crate::views::Views,
    primary: &Path,
    gone: &Path,
) -> anyhow::Result<()> {
    if gone.symlink_metadata().is_ok() {
        crate::refuse!(
            RefusalKind::InapplicableFlag,
            "`--forget-gone-workspace {}` names a path that is there; it releases only what a \
             workspace that is gone holds",
            gone.display()
        );
    }
    let within = CanonicalPath::of(gone);
    let recorded: Vec<String> = crate::workspace::discover_projects(primary)
        .into_iter()
        .filter_map(|project| {
            let index = crate::workweave_index::read(primary, &project).ok()??;
            Some((project, index))
        })
        .flat_map(|(project, index)| {
            index
                .workweaves
                .into_iter()
                .filter(|(_, entry)| within.contains(&entry.path))
                .map(move |(name, entry)| {
                    format!(
                        "workweave `{name}` at {}:\n  rwv -C {} workweave delete {name} --project \
                         {project}",
                        entry.path.as_path().display(),
                        crate::workspace::quoted(primary)
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect();
    if !recorded.is_empty() {
        crate::refuse!(
            RefusalKind::InapplicableFlag,
            "`--forget-gone-workspace {}` names a directory at or under which an index records \
             workweaves; deleting each releases what it holds, and the flag is for a workspace \
             no index records: {}",
            gone.display(),
            recorded.join("; ")
        );
    }
    let vcs = crate::vcs::project_vcs();
    let mut released = 0usize;
    let mut stores: Vec<PathBuf> = Vec::new();
    for project in crate::workspace::discover_projects(primary) {
        let dir = project_dir(primary, &project);
        if let Ok(manifest) = Manifest::from_path(&dir.join(Manifest::FILE_NAME)) {
            stores.extend(
                manifest
                    .iter_repo_paths()
                    .map(|path| primary.join(path.as_path())),
            );
        }
        stores.push(dir);
    }
    stores.sort();
    stores.dedup();
    for store in stores
        .iter()
        .filter(|store| views.handle(&*vcs, store).is_ok())
    {
        for checkout in views
            .store(&*vcs, store)
            .map(|view| view.checkout_dirs())
            .unwrap_or_default()
        {
            if !CanonicalPath::of(gone).contains(&CanonicalPath::of(&checkout)) {
                continue;
            }
            views.repair_registrations(
                &*vcs,
                store,
                crate::vcs::RegistrationRepair::ReleaseHold {
                    checkout: &checkout,
                },
            )?;
            let pruned = views.repair_registrations(
                &*vcs,
                store,
                crate::vcs::RegistrationRepair::DropGone {
                    checkout: &checkout,
                },
            )?;
            if pruned == crate::vcs::Repaired::Done {
                released += 1;
                outln!(
                    "[fixed] core: forgot the checkout {} that {} registered",
                    checkout.display(),
                    store.display()
                );
            }
        }
    }
    for line in release_holds_of_gone(views, primary, gone)? {
        released += 1;
        outln!("[fixed] core: released what the gone workspace held: {line}");
    }
    if released == 0 {
        eprintln!(
            "rwv doctor: nothing is registered, leased or claimed at or under {}, so \
             `--forget-gone-workspace` released nothing",
            gone.display()
        );
    }
    Ok(())
}

/// Release the lease each workspace of the weave at `primary` holds for an
/// operation the workspace at `gone`, which is not there, owns, and the
/// landing claims it owns; what was released, a line each.
pub fn release_holds_of_gone(
    views: &crate::views::Views,
    primary: &Path,
    gone: &Path,
) -> anyhow::Result<Vec<String>> {
    let vcs = crate::vcs::project_vcs();
    let mut released = Vec::new();
    let holders = OpHolders::of(vcs.as_ref(), views, primary);
    for dir in &holders.dirs {
        if let Ok(Some(lease)) = crate::op_state::read_lease(dir) {
            if lease.owner.same_directory(gone) {
                crate::op_state::clear_lease_owned_by(dir, gone);
                released.push(format!(
                    "released the lease on {} of op {}, owned by {}",
                    dir.display(),
                    lease.id,
                    gone.display()
                ));
            }
        }
    }
    for project in crate::workspace::discover_projects(primary) {
        for claim in crate::landing_claim::claims_of_absent_owners(
            vcs.as_ref(),
            views,
            &project_dir(primary, &project),
        ) {
            if CanonicalPath::of(&claim.owner).same_directory(gone)
                && crate::landing_claim::release_unreachable(&claim, primary)?
            {
                released.push(format!(
                    "released the landing claim at {} of op {}, owned by {}",
                    claim.dir.display(),
                    claim.op,
                    gone.display()
                ));
            }
        }
    }
    Ok(released)
}

/// A workspace that may hold an operation and cannot be read, why, and the
/// line that ends the doubt.
pub struct UnreadableHolder {
    pub why: String,
    pub line: String,
    /// The directory it names, where it names one.
    pub root: Option<PathBuf>,
    /// Whether it is the owner a lease or a landing claim names, which
    /// stands while it cannot be read, starting states or not.
    pub holds_state: bool,
    /// The project whose workweave index cannot be read, where that is why.
    pub unreadable_index_of: Option<ProjectName>,
}

/// Every workspace of a weave that may hold an operation record, from the
/// primary, the indexes and the project clones' registered checkouts, never
/// from what sits in a container: the directories that stand, and why any
/// other cannot be read.
pub struct OpHolders {
    pub dirs: Vec<PathBuf>,
    pub unknown: Vec<UnreadableHolder>,
}

impl OpHolders {
    /// The primary at `primary`, every workweave a project's index records,
    /// wherever its directory is, and every workspace a checkout of a
    /// project's clone is registered in, recorded or not; then the owner of
    /// every lease those hold and of every landing claim in the project
    /// clones.
    pub fn of(vcs: &dyn crate::vcs::Vcs, views: &crate::views::Views, primary: &Path) -> Self {
        let mut dirs = vec![primary.to_path_buf()];
        let mut unknown = Vec::new();
        let mut absent: BTreeSet<PathBuf> = BTreeSet::new();
        let forget = |gone: &Path| crate::op_state::forget_gone_workspace_line(primary, gone);
        for project in crate::workspace::discover_projects(primary) {
            match crate::workweave_index::read(primary, &project) {
                Err(e) => unknown.push(UnreadableHolder {
                    why: format!(
                        "the workweave index of project `{project}` cannot be read ({}), so which \
                         workweaves it records is not known; until it is rebuilt, `rwv doctor \
                         --fix` judges no starting state that no readable operation record claims",
                        crate::refusal::kind_of(&e)
                            .map_or_else(|| format!("{e:#}"), |kind| kind.token().to_string())
                    ),
                    line: crate::workweave_index::rebuild_command(primary),
                    root: None,
                    holds_state: false,
                    unreadable_index_of: Some(project.clone()),
                }),
                Ok(None) => {}
                Ok(Some(index)) => {
                    for (name, entry) in index.workweaves {
                        let dir = entry.path.as_path();
                        if dir.is_dir() {
                            dirs.push(dir.to_path_buf());
                        } else if absent.insert(dir.to_path_buf()) {
                            unknown.push(UnreadableHolder {
                                why: format!(
                                    "the directory {} the index of project `{project}` records \
                                     for workweave `{name}` is not there; while it is not there, `rwv doctor --fix` keeps the registrations of checkouts in it, the leases and landing claims it owns, and every starting state no readable operation record claims; bring it back, or, if it is gone for good, delete the \
                                     workweave",
                                    dir.display()
                                ),
                                line: format!(
                                    "rwv -C {} workweave delete {name} --project {project}",
                                    crate::workspace::quoted(primary)
                                ),
                                root: Some(dir.to_path_buf()),
                                holds_state: false,
                                unreadable_index_of: None,
                            });
                        }
                    }
                }
            }
        }
        for project in crate::workspace::discover_projects(primary) {
            for root in linked_roots(views, primary, &project) {
                if root.is_dir() {
                    dirs.push(root);
                } else if absent.insert(root.clone()) {
                    unknown.push(UnreadableHolder {
                        why: format!(
                            "the directory {} a checkout of project `{project}`'s clone is \
                             registered in is not there and no index records it; while it is not there, `rwv doctor --fix` keeps the registrations of checkouts in it, the leases and landing claims it owns, and every starting state no readable operation record claims; bring it back, or, if it is gone for good, \
                             release what it holds",
                            root.display()
                        ),
                        line: forget(&root),
                        root: Some(root),
                        holds_state: false,
                        unreadable_index_of: None,
                    });
                }
            }
        }
        dirs.sort();
        dirs.dedup();
        let mut owners: Vec<(PathBuf, String)> = Vec::new();
        for dir in &dirs {
            if let Ok(Some(lease)) = crate::op_state::read_lease(dir) {
                owners.push((
                    lease.owner.as_path().to_path_buf(),
                    format!("the lease on {}", dir.display()),
                ));
            }
        }
        for project in crate::workspace::discover_projects(primary) {
            for claim in crate::landing_claim::claims_of_absent_owners(
                vcs,
                views,
                &crate::workspace::project_dir(primary, &project),
            ) {
                owners.push((
                    claim.owner,
                    format!("the landing claim at {}", claim.dir.display()),
                ));
            }
        }
        for (owner, what) in owners {
            if owner.is_dir() {
                continue;
            }
            match unknown
                .iter_mut()
                .find(|holder| holder.root.as_deref() == Some(owner.as_path()))
            {
                Some(holder) => holder.holds_state = true,
                None => {
                    absent.insert(owner.clone());
                    unknown.push(UnreadableHolder {
                        why: format!(
                            "{what} names the owner workspace {}, which is not there, so whether \
                             its operation stands cannot be told; while it is not there, `rwv doctor --fix` keeps the registrations of checkouts in it, the leases and landing claims it owns, and every starting state no readable operation record claims; bring it back, or, if it is gone for good, release what it \
                             holds",
                            owner.display()
                        ),
                        line: forget(&owner),
                        root: Some(owner),
                        holds_state: true,
                        unreadable_index_of: None,
                    });
                }
            }
        }
        Self { dirs, unknown }
    }
}

/// A linked checkout whose store records it where it no longer stands.
pub struct MovedCheckout {
    pub recorded: PathBuf,
    pub stands: PathBuf,
}

/// Whether the project repo of `project` in the primary holds a worktree
/// registration inside `dir`: what `workweave-directory-gone` reports, and
/// what keeps the index entry naming `dir`.
fn registers_under(
    views: &crate::views::Views,
    primary: &CanonicalPath,
    project: &ProjectName,
    dir: &Path,
) -> bool {
    let dir = CanonicalPath::of(dir);
    views
        .store(
            crate::vcs::project_vcs().as_ref(),
            &project_dir(primary.as_path(), project),
        )
        .map(|view| view.gone_checkouts())
        .is_ok_and(|registered| {
            registered
                .iter()
                .any(|path| dir.contains(&CanonicalPath::of(path)))
        })
}

/// What classifies a registration of a checkout that is gone: where a moved
/// workweave now stands and which workweaves are gone. Each is read on first
/// use, so a weave with no such registration reads neither.
struct StaleRegistrationFacts<'a> {
    views: &'a crate::views::Views,
    ctx: &'a crate::workspace::WorkspaceContext,
    moved: std::cell::OnceCell<Vec<MovedCheckout>>,
    gone: std::cell::OnceCell<Vec<GoneWorkweave>>,
}

impl<'a> StaleRegistrationFacts<'a> {
    fn new(views: &'a crate::views::Views, ctx: &'a crate::workspace::WorkspaceContext) -> Self {
        Self {
            views,
            ctx,
            moved: std::cell::OnceCell::new(),
            gone: std::cell::OnceCell::new(),
        }
    }

    fn moved(&self) -> &[MovedCheckout] {
        self.moved
            .get_or_init(|| moved_checkouts(self.views, self.ctx))
    }

    fn gone(&self) -> &[GoneWorkweave] {
        self.gone.get_or_init(|| gone_workweaves(self.ctx))
    }
}

/// A workweave of this weave whose recorded directory is gone.
pub struct GoneWorkweave {
    pub id: WorkweaveId,
    pub recorded: PathBuf,
}

/// The workweaves of the primary `ctx` resolves to whose recorded directory
/// is gone.
fn gone_workweaves(ctx: &crate::workspace::WorkspaceContext) -> Vec<GoneWorkweave> {
    let primary = ctx.primary_path();
    crate::workspace::discover_projects(primary)
        .into_iter()
        .filter_map(|project| {
            let index = crate::workweave_index::read(primary, &project).ok()??;
            Some((project, index))
        })
        .flat_map(|(project, index)| {
            index
                .workweaves
                .into_iter()
                .filter(|(_, entry)| entry.path.as_path().symlink_metadata().is_err())
                .map(move |(name, entry)| GoneWorkweave {
                    id: WorkweaveId {
                        project: project.clone(),
                        name,
                    },
                    recorded: entry.path.as_path().to_path_buf(),
                })
        })
        .collect()
}

/// The checkouts of each workweave of this primary found in a workweave
/// container or at the invoking workspace, wherever their store records them,
/// that it records elsewhere: what a workweave directory moved by hand
/// leaves.
fn moved_checkouts(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
) -> Vec<MovedCheckout> {
    let primary = CanonicalPath::of(ctx.primary_path());
    let roots = workweave_containers_for_scan(ctx.primary_path(), &Reach::Weave)
        .into_iter()
        .filter_map(|container| std::fs::read_dir(container.as_path()).ok())
        .flat_map(|entries| entries.flatten().map(|entry| entry.path()))
        .chain(std::iter::once(ctx.active_path().to_path_buf()));
    let mut moved = Vec::new();
    let mut seen = BTreeSet::new();
    for root in roots {
        if !seen.insert(CanonicalPath::of(&root)) {
            continue;
        }
        let Ok(Some(marker)) = crate::workspace::WorkweaveMarker::read(&root) else {
            continue;
        };
        if !marker.names_primary(&primary) {
            continue;
        }
        let project_checkout = project_dir(&root, marker.project());
        let members = Manifest::from_path(&project_checkout.join(Manifest::FILE_NAME))
            .map(|manifest| {
                manifest
                    .iter_entries()
                    .map(|(path, entry)| {
                        (
                            root.join(path.as_path()),
                            crate::vcs::vcs_for(entry.vcs_type),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for (checkout, vcs) in
            std::iter::once((project_checkout, crate::vcs::project_vcs())).chain(members)
        {
            if let Some(recorded) = views
                .checkout(&*vcs, &checkout)
                .ok()
                .and_then(|seen| seen.recorded_elsewhere.clone())
            {
                moved.push(MovedCheckout {
                    recorded,
                    stands: checkout,
                });
            }
        }
    }
    moved
}

/// Each tip filed under `key` in `repo`'s store, the checkout's and every
/// branch's, that no branch reaches, with what a restore point of it backs up.
fn unreached_savepoint_tips(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
    key: &SavepointKey,
) -> Result<Vec<(crate::vcs::BackupSource, ResolvedRevisionId)>, crate::vcs::VcsError> {
    let mut tips: Vec<(crate::vcs::BackupSource, ResolvedRevisionId)> = views
        .store(vcs, repo)
        .ok()
        .and_then(|view| view.saved_tip(key))
        .map(|tip| (crate::vcs::BackupSource::DetachedHead, tip))
        .into_iter()
        .collect();
    for saved in views
        .store(vcs, repo)
        .map(|view| view.ref_savepoints(key))?
    {
        tips.push((
            crate::vcs::BackupSource::Branch(saved.branch),
            ResolvedRevisionId::from(saved.at),
        ));
    }
    let mut unreached = Vec::new();
    for (source, tip) in tips {
        if !views
            .reached_by_no_branch(vcs, repo, tip.id(), crate::vcs::RemoteTracking::Counted)?
            .is_empty()
        {
            unreached.push((source, tip));
        }
    }
    Ok(unreached)
}

/// Apply the `--fix` for a single state-hygiene violation.
///
/// The accepted `--fix` paths are deliberately narrow:
///
/// - [`CheckViolation::StaleCheckoutRegistration`] with
///   [`RegistrationDirectoryKind::DirectoryGone`] →
///   [`crate::vcs::RegistrationRepair::DropGone`] of its path in
///   the registering repo. Information-preserving by construction: the only
///   state dropped is a pointer to a directory that does not exist, and a
///   locked registration, or one whose directory has come back, is kept.
/// - [`CheckViolation::OrphanedStartingState`], either kind → each tip filed
///   under the key that no branch reaches when the fix runs is kept as a
///   restore point, then every starting state under the key is dropped. This is the
///   only route from a starting state to a restore point; nothing reads a starting state as
///   one.
/// - [`CheckViolation::DeadOpLease`] → [`crate::op_state::fix_dead_lease`]
///   removes the dangling `.rwv-op-lease`. Safe by construction: the
///   classification proved the lease is paired with no live owner record
///   (either the owner file is gone or the owner is now on a different
///   op), so no in-flight op can be disrupted. Structural — no wall-clock
///   input.
///
/// All other variants (`OpStopped`) return `Ok(false)`: not
/// auto-fixable, the caller should report only.
/// Returns `Ok(true)` when a fix was actually applied; `Ok(false)` when
/// the violation isn't in the `--fix` set; `Err` only when the
/// underlying VCS operation itself errored.
pub fn fix_state_hygiene(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    violation: &CheckViolation,
    repo_abs: &Path,
) -> anyhow::Result<bool> {
    match violation {
        CheckViolation::StaleCheckoutRegistration {
            stands_at: Some(stands_at),
            sub_kind: RegistrationDirectoryKind::DirectoryMoved,
            ..
        } => {
            views
                .repair_registrations(
                    vcs,
                    repo_abs,
                    crate::vcs::RegistrationRepair::RecordMoved {
                        checkout: stands_at,
                    },
                )
                .with_context(|| {
                    format!("could not record {} where it stands", stands_at.display())
                })?;
            Ok(true)
        }
        CheckViolation::StaleCheckoutRegistration {
            worktree_path,
            sub_kind: RegistrationDirectoryKind::DirectoryGone,
            ..
        } => {
            let outcome = views
                .repair_registrations(
                    vcs,
                    repo_abs,
                    crate::vcs::RegistrationRepair::DropGone {
                        checkout: worktree_path,
                    },
                )
                .with_context(|| {
                    format!(
                        "pruning the records of gone checkouts failed in {}",
                        repo_abs.display()
                    )
                })?;
            Ok(outcome == crate::vcs::Repaired::Done)
        }
        CheckViolation::OrphanedRecord { op, steps, .. } => {
            for n in steps {
                let key = crate::vcs::RecordKey::Op {
                    op: op.clone(),
                    n: *n,
                };
                views
                    .release(
                        vcs,
                        repo_abs,
                        &key,
                        crate::vcs::RecordRelease::KeepUnreached,
                    )
                    .with_context(|| {
                        format!(
                            "could not keep what the record {op}/{n} holds and release it in {}",
                            repo_abs.display()
                        )
                    })?;
            }
            Ok(true)
        }
        CheckViolation::OrphanedStartingState { key, .. } => {
            views
                .store_write(vcs, repo_abs, |store, _| {
                    Ok((
                        (),
                        store.drop_savepoints(key, crate::vcs::SavepointDrop::KeepUnreached)?,
                    ))
                })
                .with_context(|| {
                    format!(
                        "could not keep the starting state {key} as a restore point and drop it in {}",
                        repo_abs.display()
                    )
                })?;
            Ok(true)
        }
        CheckViolation::EndedOutsideRecord { key, .. } => {
            views
                .release(vcs, repo_abs, key, crate::vcs::RecordRelease::KeepUnreached)
                .with_context(|| {
                    format!(
                        "could not release the record of the stop {} left",
                        repo_abs.display()
                    )
                })?;
            Ok(true)
        }
        CheckViolation::UnanchoredRestorePoint { .. } => Ok(!views
            .anchor_backups(vcs, repo_abs)
            .with_context(|| {
                format!(
                    "could not name the carry's restore points again in {}",
                    repo_abs.display()
                )
            })?
            .is_empty()),
        CheckViolation::UnrecognizedStartingStateRef { ref_name, .. } => {
            let Some(unclaimed) = views
                .store(vcs, repo_abs)?
                .kept
                .unclaimed
                .iter()
                .find(|u| &u.spelled == ref_name && u.tip.is_some())
                .cloned()
            else {
                return Ok(false);
            };
            views
                .store_write(vcs, repo_abs, |store, _| {
                    Ok(((), store.drop_unclaimed(&unclaimed)?))
                })
                .with_context(|| {
                    format!(
                        "could not keep {ref_name} as a restore point and drop it in {}",
                        repo_abs.display()
                    )
                })?;
            Ok(true)
        }
        CheckViolation::DeadOpLease { workspace_dir, .. } => {
            crate::op_state::fix_dead_lease(workspace_dir);
            Ok(true)
        }
        // Stale op-state and every other variant are not in the `--fix` set.
        _ => Ok(false),
    }
}

/// `$schema` URL embedded in `rwv doctor --json` output. Points at the
/// committed schema artifact in the main branch, regenerated by
/// `cargo run --example generate-explain`; CI fails on drift.
pub const DOCTOR_SCHEMA_URL: &str = crate::schema_url::schema_url!("doctor");

/// Output envelope for `rwv doctor --json`. By default only the active project
/// is checked and orphan detection is skipped; pass `--all` to scan every
/// project and enable weave-wide orphan detection. Findings arrive on two
/// disjoint arrays — `violations` for what rwv's own scans found, `issues` for
/// what an integration reported — and both empty means the checked scope is
/// clean. The `plugins` array is the PATH inventory of `rwv-*` executables
/// (reporting only — plugin presence never fails the doctor check or affects
/// the exit code).
#[derive(Debug, Serialize, JsonSchema)]
pub struct DoctorJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    pub violations: Vec<ViolationOutput>,
    /// Findings raised by an integration rather than by one of rwv's own
    /// scans: a missing ecosystem tool, drift or user-held content in a
    /// managed file, a surfacing symlink that does not resolve, a member
    /// incompatibility. Disjoint from `violations` — nothing on this array
    /// carries `kind: "core-finding"`.
    pub issues: Vec<IssueOutput>,
    /// Standing advisories this checkout raises, in the vocabulary
    /// `rwv sync --json` already emits: a condition with a named remedy and the
    /// paths that raised it. Empty, not absent, so a consumer branches on
    /// length.
    pub advisories: Vec<crate::workspace::AdvisoryOutput>,
    /// `rwv-*` executables discovered on `PATH`. Each record carries the verb
    /// name, absolute path, and a `shadowed` flag for duplicates: when the
    /// same name appears in multiple `PATH` directories, the first copy wins
    /// at exec time; later copies are marked `shadowed: true` with
    /// `shadowed_by` pointing at the winning binary. Records are sorted by
    /// `(name, path)` for deterministic output. An empty array means no
    /// `rwv-*` executables were found. Never a failed check — the inventory
    /// is the audit surface for the PATH trust boundary.
    pub plugins: Vec<crate::plugins::PluginRecord>,
    /// Resolved workspace coordinates (weave root, optional workweave
    /// identity, project). Absent when no project is resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
}

/// Inputs for running workspace-wide checks.
pub struct CheckInput {
    /// All repos referenced by any project's `rwv.toml`.
    pub known_repos: BTreeSet<RepoPath>,
    /// All git repos found on disk under registry directories.
    pub repos_on_disk: Vec<RepoPath>,
    /// Manifest entries whose checkout stands but whose worktree link
    /// dangles: on disk, though git cannot open them. workweave-drift and
    /// missing-canonical-clone report them, not dangling-reference.
    pub dangling_links: BTreeSet<RepoPath>,
    /// Git repos found on disk under a top-level directory
    /// no manifest's registry segments cover — see
    /// [`crate::workspace::scan_unknown_segment_repos`]. Always
    /// evaluated, unlike `repos_on_disk`'s orphan comparison: which segments
    /// are unknown is already a fact about every project's manifest under
    /// the weave root, not about which projects this invocation loaded.
    pub unknown_segment_repos: Vec<RepoPath>,
    /// Loaded projects.
    pub projects: Vec<Project>,
    /// Resolved HEAD revisions for repos on disk, keyed by RepoPath.
    pub head_revisions: BTreeMap<RepoPath, ResolvedRevisionId>,
    /// Resolved lock files keyed by project name. Built by the caller via
    /// [`crate::manifest::LockFile::resolve_versions`] before invoking
    /// [`find_violations`]; only projects whose lock could be resolved
    /// appear here. The split out of `Project.lock` (which stays raw)
    /// keeps the parse/resolve boundary explicit at the type level.
    pub resolved_locks: std::collections::HashMap<ProjectName, crate::manifest::ResolvedLockFile>,
    /// For a manifest entry absent from disk, keyed by its project and path:
    /// the path its URL places it at, when a clone of the same remote stands
    /// there and no entry of the project names that path. Such a clone is
    /// accounted for by its entry, not orphaned.
    pub clones_at_placement: std::collections::HashMap<(ProjectName, RepoPath), RepoPath>,
    /// When `false`, the orphan-clone check is skipped. Orphan detection is
    /// inherently weave-wide (a repo is only "orphaned" if it belongs to *no*
    /// project), so running it in single-project mode would produce false
    /// positives for repos that belong to other projects. Set to `true` only
    /// when all projects have been loaded into `projects` (i.e. `--all` mode).
    pub check_orphans: bool,
}

/// The path `entry`'s URL places it at, when a clone of the same remote stands
/// there in `workspace_dir` and no entry of `manifest` names the path — where
/// `repo`'s checkout went if it was moved to its placement before the entry was
/// re-keyed.
fn clone_at_placement(
    views: &crate::views::Views,
    workspace_dir: &Path,
    manifest: &Manifest,
    repo: &RepoPath,
    entry: &crate::manifest::RepoEntry,
) -> Option<RepoPath> {
    use crate::registry::{recorded_remotes, resolve_to_clone_info, RecordedRemote};
    let placed = crate::registry::placement(&entry.url)?;
    if &placed == repo || manifest.get_entry(&placed).is_some() {
        return None;
    }
    let vcs = crate::vcs::vcs_for(entry.vcs_type);
    let clone = workspace_dir.join(placed.as_path());
    if !views.handle(&*vcs, &clone).is_ok() {
        return None;
    }
    let declared = resolve_to_clone_info(&entry.url).ok()?.url;
    let recorded = recorded_remotes(vcs.as_ref(), views, &clone).ok()?;
    recorded
        .iter()
        .any(|(_, remote)| matches!(remote, RecordedRemote::Url(actual) if declared.names_same_remote(actual)))
        .then_some(placed)
}

/// The member paths the manifests of `project`'s recorded workweaves list: a
/// member added in a workweave has its canonical clone in the primary before
/// the primary's manifest lists it, so that clone is the workweave's, not an
/// orphan.
fn members_its_workweaves_list(primary: &Path, project: &ProjectName) -> Vec<RepoPath> {
    let Ok(Some(index)) = crate::workweave_index::read(primary, project) else {
        return Vec::new();
    };
    index
        .workweaves
        .values()
        .filter_map(|ww| {
            Manifest::from_path(&project_dir(ww.path.as_path(), project).join(Manifest::FILE_NAME))
                .ok()
        })
        .flat_map(|manifest| manifest.iter_repo_paths().cloned().collect::<Vec<_>>())
        .collect()
}

/// Collect all convention violations from the check inputs.
///
/// This is a pure function: it takes data in, returns violations out.
/// Filesystem access (reading HEADs, scanning directories) happens
/// before this function is called.
pub fn find_violations(input: &CheckInput) -> Vec<CheckViolation> {
    let mut violations = Vec::new();

    // Orphaned clones: on disk but not in any project.
    // Only run when check_orphans is true (i.e. all projects are loaded).
    // In single-project mode, a repo absent from the active project may still
    // belong to another project — flagging it as orphaned would be a false positive.
    if input.check_orphans {
        let accounted: BTreeSet<&RepoPath> = input.clones_at_placement.values().collect();
        for repo_path in &input.repos_on_disk {
            if !input.known_repos.contains(repo_path) && !accounted.contains(repo_path) {
                violations.push(CheckViolation::OrphanedClone {
                    path: repo_path.clone(),
                    workweave: None,
                });
            }
        }
    }

    // Unknown-segment clones: every entry is already excluded from
    // `repos_on_disk`'s own walk by construction (its top-level directory
    // is not one any loaded or unloaded project names), so unlike
    // `OrphanedClone` above this needs no `known_repos` comparison and no
    // `check_orphans` gate.
    for repo_path in &input.unknown_segment_repos {
        violations.push(CheckViolation::UnknownSegmentClone {
            path: repo_path.clone(),
        });
    }

    // Per-project checks
    for project in &input.projects {
        for (repo_path, entry) in project.manifest.iter_entries() {
            // Dangling reference: in manifest but not on disk.
            // Reference repos are allowed to be missing (e.g. after a clone that selected none).
            // A url no clone can use is reported as unresolvable-url alone: fetch
            // cannot repair it until the url is respelled.
            if !input.repos_on_disk.contains(repo_path)
                && !input.dangling_links.contains(repo_path)
                && entry.role != Role::Reference
                && crate::registry::resolve_to_clone_info(&entry.url).is_ok()
            {
                violations.push(CheckViolation::DanglingReference {
                    project: project.name.clone(),
                    repo: repo_path.clone(),
                    clone_at_placement: input
                        .clones_at_placement
                        .get(&(project.name.clone(), repo_path.clone()))
                        .cloned(),
                });
            }
        }
    }

    violations
}

/// A finding class the text report collapses to one per-class count line.
///
/// The classes classified RECLAMATION (reclaims dead state; auto under
/// `--fix`) and the frozen-legacy classes (a backlog with no current
/// generator) render as ONE text line each — count, class, remedy — with
/// per-item detail in `--json` only. Doctor's gate function is the point:
/// the text report must read as distinct facts, and a hundred lines of the
/// same frozen backlog is one fact. The `--json` surface is untouched — the
/// per-class count baselines are captured from `violations[]` with jq, and
/// that instrument depends on the full records.
///
/// **The counts are the re-trigger.** A class's count regrowing past its
/// recorded post-sweep baseline is the structural signal that reopens the
/// question of a dedicated reclamation verb — a count against a recorded
/// floor, no wall-clock.
///
/// Membership is deliberate and closed:
///
/// * RECLAMATION — `stale-registry-entry`, `stale-checkout-registration`,
///   `dead-op-lease`, redundant orphaned starting states, live orphaned starting states
///   (kept as restore points).
///
/// Everything else stays itemized: a finding outside these classes is a
/// distinct fact the operator has not seen before, and collapsing it would
/// bury it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CollapsedClass {
    StaleRegistryEntry,
    StaleCheckoutRegistration,
    DeadOpLease,
    RedundantSavepoint,
    LiveSavepoint,
}

impl CollapsedClass {
    /// The class `v` collapses into, or `None` for a finding that stays
    /// itemized.
    fn of(v: &CheckViolation) -> Option<Self> {
        match v {
            CheckViolation::WorkweaveTreeIntegrity {
                sub_kind: WorkweaveTreeIntegrityKind::StaleRegistryEntry { .. },
                ..
            } => Some(Self::StaleRegistryEntry),
            CheckViolation::StaleCheckoutRegistration {
                sub_kind: RegistrationDirectoryKind::DirectoryGone,
                ..
            } => Some(Self::StaleCheckoutRegistration),
            CheckViolation::DeadOpLease { .. } => Some(Self::DeadOpLease),
            CheckViolation::OrphanedStartingState { sub_kind, .. } => match sub_kind {
                OrphanedStartingStateKind::Redundant => Some(Self::RedundantSavepoint),
                OrphanedStartingStateKind::Live => Some(Self::LiveSavepoint),
            },
            _ => None,
        }
    }

    /// Whether `rwv doctor --fix` repairs every member of the class.
    fn auto_fixed(self) -> bool {
        match self {
            Self::StaleRegistryEntry
            | Self::StaleCheckoutRegistration
            | Self::DeadOpLease
            | Self::RedundantSavepoint
            | Self::LiveSavepoint => true,
        }
    }

    /// The one text line the class renders: count, class, remedy, and where
    /// the per-item records are.
    fn issue(self, n: usize, severity: crate::integration::Severity, rwv: &Remedy) -> Issue {
        let s = if n == 1 { "" } else { "s" };
        let fix = rwv.doctor("--fix");
        let body = match self {
            Self::StaleRegistryEntry => format!(
                "{n} stale-registry-entry finding{s} — registered workweave \
                 path{s} that no longer round-trip{verb}; `{fix}` \
                 carries a workweave whose weave root moved and prunes the rest",
                verb = if n == 1 { "s" } else { "" },
            ),
            Self::StaleCheckoutRegistration => format!(
                "{n} stale-checkout-registration finding{s} — worktree \
                 registration{s} pointing at missing directories; \
                 `{fix}` prunes them"
            ),
            Self::DeadOpLease => format!(
                "{n} dead-op-lease finding{s} — lease file{s} whose recorded \
                 owner holds no matching op; `{fix}` clears them"
            ),
            Self::RedundantSavepoint => format!(
                "{n} redundant orphaned-starting-state finding{s} — starting state tip{s} \
                 already anchored by a live branch; `{fix}` drops them"
            ),
            Self::LiveSavepoint => format!(
                "{n} live orphaned-starting-state finding{s} — starting state{s} holding \
                 commits no live ref anchors; `{fix}` keeps them as \
                 restore points, which `{}` shows",
                rwv.line("restore-point list")
            ),
        };
        let message = format!("{body}; per-item detail: `{}`", rwv.doctor("--json"));
        Issue {
            kind: IssueKind::CoreFinding,
            source: IssueSource::Core,
            severity,
            message: message.into(),
            safe_to_fix: self.auto_fixed(),
        }
    }
}

/// Convert check violations into the same `Issue` type that integrations use,
/// so all check results have a uniform shape.
///
/// Reclamation and frozen-legacy classes collapse to one count line each
/// (`CollapsedClass`); everything else renders itemized. The collapse is a
/// TEXT-report shape only — `--json` is built straight from
/// `CheckViolation` and carries every record.
fn violations_to_issues(
    violations: Vec<CheckViolation>,
    places: &Places,
    token_of: impl Fn(&CheckViolation) -> String,
) -> Vec<ReportLine> {
    use crate::integration::Severity;
    let mut counts: std::collections::BTreeMap<
        (CollapsedClass, PathBuf),
        (usize, Severity, String),
    > = std::collections::BTreeMap::new();
    let mut itemized = Vec::new();
    for v in violations {
        match CollapsedClass::of(&v) {
            Some(class) => {
                let (n, severity, _) = counts
                    .entry((class, v.workspace(places)))
                    .or_insert_with(|| (0, Severity::Warning, token_of(&v)));
                *n += 1;
                if v.severity() == Severity::Error {
                    *severity = Severity::Error;
                }
            }
            None => itemized.push(v),
        }
    }
    let mut lines = itemized_violations_to_issues(itemized, places, token_of);
    lines.extend(
        counts
            .into_iter()
            .map(|((class, workspace), (n, severity, token))| ReportLine {
                token,
                issue: class.issue(n, severity, &places.remedy(&workspace)),
            }),
    );
    lines
}

/// The per-item rendering behind [`violations_to_issues`] — every violation
/// here produces its own line (or is dropped by the one deliberate
/// json-only carve-out below).
fn itemized_violations_to_issues(
    violations: Vec<CheckViolation>,
    places: &Places,
    token_of: impl Fn(&CheckViolation) -> String,
) -> Vec<ReportLine> {
    violations
        .into_iter()
        .filter_map(|v| {
            let token = token_of(&v);
            v.into_text_issue(places)
                .map(|issue| ReportLine { token, issue })
        })
        .collect()
}

/// The workspaces a doctor report's remedies run in: the one doctor ran in,
/// the primary, and each workweave its findings name.
pub struct Places<'a> {
    pub here: &'a Path,
    pub primary: &'a Path,
    pub workweaves: &'a std::collections::HashMap<WorkweaveId, PathBuf>,
    /// Whether doctor ran with `--all`, which a `doctor` line run where it
    /// ran must repeat to reach the same findings.
    pub all: bool,
}

impl Places<'_> {
    fn remedy<'a>(&self, workspace: &'a Path) -> Remedy<'a> {
        Remedy {
            at: workspace,
            all: self.all && CanonicalPath::of(workspace) == CanonicalPath::of(self.here),
        }
    }

    fn of_workweave(&self, workweave: Option<&WorkweaveId>) -> PathBuf {
        workweave
            .and_then(|workweave| self.workweaves.get(workweave))
            .map_or_else(|| self.here.to_path_buf(), PathBuf::clone)
    }

    /// The deepest of these workspaces holding `path`, else the one doctor
    /// ran in.
    fn holding(&self, path: &Path) -> PathBuf {
        let path = CanonicalPath::of(path);
        [self.here, self.primary]
            .into_iter()
            .chain(self.workweaves.values().map(PathBuf::as_path))
            .filter(|workspace| CanonicalPath::of(workspace).contains(&path))
            .max_by_key(|workspace| workspace.components().count())
            .unwrap_or(self.here)
            .to_path_buf()
    }
}

/// Spells each `rwv` line of a remedy for the workspace it acts on, and a
/// `doctor` line for the scope that reaches the finding there.
struct Remedy<'a> {
    at: &'a Path,
    all: bool,
}

impl Remedy<'_> {
    fn line(&self, args: &str) -> String {
        crate::workspace::rwv_line(self.at, args)
    }

    fn doctor(&self, flags: &str) -> String {
        let scope = if self.all { " --all" } else { "" };
        let flags = if flags.is_empty() {
            String::new()
        } else {
            format!(" {flags}")
        };
        self.line(&format!("doctor{scope}{flags}"))
    }

    /// `rwv <args>` for a workspace rwv cannot name, which the text around
    /// the line tells the operator to run it in.
    fn in_unnamed_workspace(args: &str) -> String {
        format!("rwv {args}")
    }
}

impl CheckViolation {
    /// The workspace this finding's remedies act on: the one its state is in,
    /// or, for state every workspace of the weave reaches alike, the one
    /// doctor ran in.
    pub fn workspace(&self, places: &Places) -> PathBuf {
        match self {
            Self::OrphanedClone { workweave, .. }
            | Self::MemberPermissions { workweave, .. }
            | Self::RecordDrift { workweave, .. }
            | Self::WorkingTreeDrift { workweave, .. }
            | Self::CheckoutUnrecordedClean { workweave, .. }
            | Self::CheckoutBusy { workweave, .. }
            | Self::CheckoutInterrupted { workweave, .. }
            | Self::OrphanedStartingState { workweave, .. }
            | Self::OrphanedRecord { workweave, .. }
            | Self::EndedOutsideRecord { workweave, .. }
            | Self::UnanchoredRestorePoint { workweave, .. }
            | Self::UnrecognizedStartingStateRef { workweave, .. } => {
                places.of_workweave(workweave.as_ref())
            }
            Self::StaleCheckoutRegistration {
                sub_kind: RegistrationDirectoryKind::WorkweaveDirectoryGone,
                ..
            } => places.here.to_path_buf(),
            Self::StaleCheckoutRegistration { workweave, .. } => {
                places.of_workweave(workweave.as_ref())
            }
            Self::UninitializedSubmodule { workweave, .. } => places.of_workweave(Some(workweave)),
            Self::MissingCanonicalClone { .. } | Self::MarkedBare { .. } => {
                places.primary.to_path_buf()
            }
            Self::Alignment { repo_path: at, .. }
            | Self::OpStopped {
                workspace_dir: at, ..
            }
            | Self::UnreadableOpRecord {
                workspace_dir: at, ..
            }
            | Self::DeadOpLease {
                workspace_dir: at, ..
            }
            | Self::InterruptedCheckoutWrite { checkout: at, .. }
            | Self::AbandonedTrash { trash: at, .. }
            | Self::ProjectlessDir { dir: at, .. }
            | Self::UnnameableProject { dir: at, .. }
            | Self::ProjectsDirUnreadable { path: at, .. }
            | Self::UnreadableActiveProject { path: at, .. }
            | Self::DanglingActiveProject {
                missing_dir: at, ..
            }
            | Self::UnreadableOwnedState { state_path: at, .. }
            | Self::UnreadableWorkweaveIndex { index_path: at, .. }
            | Self::UnparseableProject {
                manifest_path: at, ..
            } => places.holding(at),
            Self::WorkweaveDrift { .. }
            | Self::CloneTopology { .. }
            | Self::WeaveRootIdentityConflict { .. }
            | Self::WorkweaveTreeIntegrity { .. }
            | Self::ClaimOwnerUnreachable { .. }
            | Self::ClaimUnreadable { .. }
            | Self::ClaimHolderUnreachable { .. }
            | Self::ClaimUnopenable { .. }
            | Self::UnreadableHolder { .. }
            | Self::ConfusableSiblings { .. }
            | Self::CargoVersionSkew { .. }
            | Self::CargoPatchShadowing { .. }
            | Self::UnknownSegmentClone { .. }
            | Self::DanglingReference { .. }
            | Self::RoleDisagreement { .. }
            | Self::HistoryDisagreement { .. }
            | Self::Pin { .. }
            | Self::MissingLockMergeDriver { .. }
            | Self::LockMergeDriverUnreadable { .. }
            | Self::HeadUnreadable { .. }
            | Self::IgnoredManifestKey { .. }
            | Self::ListedKnownKey { .. }
            | Self::Unmigrated { .. }
            | Self::Provenance { .. }
            | Self::PhantomMergeDriver { .. } => places.here.to_path_buf(),
        }
    }

    /// This finding as its own line of the text report, or `None` for the one
    /// kind only `--json` carries.
    pub fn into_text_issue(self, places: &Places) -> Option<Issue> {
        let v = self;
        let workspace_dir = places.here;
        let about = v.workspace(places);
        let rwv = places.remedy(&about);
        let fix = rwv.doctor("--fix");
        let primary = places.remedy(places.primary);
        // A foreign-primary marker that resolves to a different, valid
        // workspace is expected under a shared workweave container and
        // not this workspace's problem; every sibling weave's doctor
        // would otherwise repeat the same finding about every other
        // sibling. `--json` still carries it: `ViolationOutput` is built
        // straight from `CheckViolation`, not through this function.
        if matches!(
            &v,
            CheckViolation::WorkweaveTreeIntegrity {
                sub_kind: WorkweaveTreeIntegrityKind::ForeignPrimaryOtherWorkspace { .. },
                ..
            }
        ) {
            return None;
        }
        // safe_to_fix defaults to true; live-class
        // findings override to false so `doctor --fix` leaves them alone.
        let mut safe_to_fix = true;
        let severity = v.severity();
        let message = match v {
            CheckViolation::ConfusableSiblings {
                parent,
                first,
                second,
            } => crate::workspace::confusable_warning(&crate::workspace::ConfusableSiblings {
                parent: parent.clone(),
                first: first.clone(),
                second: second.clone(),
            }),
            CheckViolation::OrphanedClone { path, workweave } => format!(
                "orphaned clone: {path} — not listed in {}; to \
                     register it, move it to the path its remote's URL places it at under \
                     the primary weave root, unless it already sits there, and run \
                     `{adopt}` with that path; or remove it with `{remove}`, which refuses \
                     while it holds what no remote has or a remote does not answer; \
                     `{discard}` removes it with what no remote is confirmed to hold",
                match workweave {
                    None => "any project's rwv.toml".to_owned(),
                    Some(id) =>
                        format!("the rwv.toml of project {}, in workweave {id}", id.project),
                },
                adopt = rwv.line("member add --adopt"),
                remove = rwv.line(&format!("member remove {path} --delete")),
                discard = rwv.line(&format!(
                    "member remove {path} --delete --discard-unpublished"
                )),
            ),
            CheckViolation::UnknownSegmentClone { path } => format!(
                "unknown-segment clone: {path} — sits under a top-level directory no \
                     built-in registry and no project's rwv.toml names, so no scan compares \
                     it against anything; to register it, move it to the path its remote's \
                     URL places it at under the primary weave root, unless it already sits \
                     there, and run `{adopt}` with that path; or remove it with `{remove}`, \
                     which refuses while it holds what no remote has",
                adopt = rwv.line("member add --adopt"),
                remove = rwv.line(&format!("member remove {path} --delete")),
            ),
            // `doctor --fix` intentionally does NOT auto-clone: network
            // side effects stay behind an explicit verb.
            CheckViolation::DanglingReference {
                project,
                repo,
                clone_at_placement: None,
            } => format!(
                "dangling reference in {project}: {repo} — \
                     listed in rwv.toml but not cloned on disk; \
                     run `{update}` from the workspace to re-materialize it, or \
                     `{remove}` drops the entry if the repo is gone",
                update = rwv.line("update"),
                remove = rwv.line(&format!("member remove {repo}")),
            ),
            CheckViolation::DanglingReference {
                project,
                repo,
                clone_at_placement: Some(placed),
            } => format!(
                "dangling reference in {project}: {repo} — listed in rwv.toml but not \
                     cloned on disk, while a clone of its URL stands at `{placed}`, where \
                     that URL places it; from the primary weave, run `{place}`, which \
                     re-keys the entry and carries its pin (`{update}` would clone it a \
                     second time at `{repo}`)",
                place = primary.line(&format!("member place {repo}")),
                update = rwv.line("update"),
            ),
            CheckViolation::MemberPermissions {
                workweave,
                repo,
                kind,
                files,
            } => {
                let location = match workweave {
                    Some(ww) => format!("{ww}/{repo}"),
                    None => format!("{repo}"),
                };
                let detail = match kind {
                    PermissionsKind::WritableReference => format!(
                        "{files} tracked file(s) of reference member {location} are \
                             writable; `{fix}` removes their write bits"
                    ),
                    PermissionsKind::ReadOnlyMember => format!(
                        "{files} tracked file(s) of {location} are read-only, though it \
                             is not a reference member; `{fix}` restores the \
                             owner's write bit, first giving a file shared with another \
                             workspace a private copy"
                    ),
                };
                format!("member permissions: {detail}")
            }
            CheckViolation::HistoryDisagreement { repo, histories } => format!(
                "history disagreement: {repo} — the projects listing this member record \
                     different `history` for it ({}); each project's landings follow its own \
                     setting, so the member's branches take both shapes; give every project \
                     the same setting with `{set_history}` in a workspace on each branch",
                histories
                    .iter()
                    .map(|recorded| format!(
                        "{} {}: {}",
                        recorded.project, recorded.branch, recorded.history
                    ))
                    .collect::<Vec<_>>()
                    .join(", "),
                set_history = rwv.line(&format!(
                    "branch set-history --project <name> <h> --repo {repo}"
                )),
            ),
            CheckViolation::RoleDisagreement { repo, roles } => format!(
                "role disagreement: {repo} — the projects listing this clone declare \
                     different roles ({}); a clone several projects share is read-only \
                     only when every one of them declares `reference`, so its files stay \
                     writable; give every project the same role with \
                     `{set_role}`",
                roles
                    .iter()
                    .map(|(project, role)| format!("{project}: {role}"))
                    .collect::<Vec<_>>()
                    .join(", "),
                set_role = rwv.line(&format!("member set-role --project <name> {repo} <role>")),
            ),
            CheckViolation::Pin {
                project,
                repo,
                sub_kind,
                locked,
                actual,
                listed,
                landing_records,
            } => {
                let current = actual
                    .as_ref()
                    .map_or_else(|| "<rev>".to_owned(), |at| at.id().to_string());
                let compared = match (locked, actual) {
                    (Some(locked), Some(actual)) => format!(
                        "locked={} actual={}",
                        locked.short_display(),
                        actual.short_display()
                    ),
                    _ => String::new(),
                };
                let pin_current = rwv.line(&format!("member pin {repo} {current}"));
                let lock = rwv.line("lock --commit");
                match sub_kind {
                    PinKind::None => format!(
                        "{project}: {repo} has no rwv.lock entry; pin it with `{}`",
                        rwv.line(&format!("member pin {repo} <rev> --commit"))
                    ),
                    PinKind::Unreachable => format!(
                        "{project}: lock references unknown revision for {repo}; `{}` \
                         brings in the history that may hold it, or pin another commit with \
                         `{}`",
                        rwv.line("fetch"),
                        rwv.line(&format!("member pin {repo} <rev>"))
                    ),
                    PinKind::Behind => format!(
                        "{project}: {repo} {compared}; the checkout is behind its pin: `{}` \
                         moves it to the pin, or `{pin_current}` pins the checkout's commit by \
                         name",
                        rwv.line("update")
                    ),
                    PinKind::Ahead => format!(
                        "{project}: {repo} {compared}; the checkout is ahead of its pin: \
                         `{lock}` records its commit"
                    ),
                    PinKind::Unpinned if landing_records => format!(
                        "{project}: {repo} {compared}; the checkout holds commits nothing \
                         else holds beyond its pin ({}): `{}` records them as it lands, \
                         or `{lock}` records them now",
                        listed.join("; "),
                        rwv.line("land")
                    ),
                    PinKind::Unpinned => format!(
                        "{project}: {repo} {compared}; the checkout holds commits nothing \
                         else holds beyond its pin ({}): `{lock}` records them",
                        listed.join("; ")
                    ),
                    PinKind::Diverged => format!(
                        "{project}: {repo} {compared}; the checkout has diverged from its \
                         pin: `{pin_current}` pins its commit by name, or `{}` takes the \
                         remote's branch and pins it, keeping the checkout's own commits in a \
                         restore point",
                        rwv.line(&format!(
                            "update --remote --reset-to-upstream {repo} --commit"
                        ))
                    ),
                }
            }
            CheckViolation::WorkweaveDrift {
                workweave,
                kind,
                repo,
                dir,
            } => {
                let fetch_then_fix = format!(
                    " — git cannot open it, and the canonical clone holds neither the \
                         workweave's branch nor the revision rwv.lock pins. If that revision \
                         is on the remote, run `{}` at the primary weave, \
                         then `{}`, which relinks it onto that revision. If it is \
                         in no clone — its commits went with a deleted clone — \
                         `{abandon}` relinks it onto the \
                         workweave's branch created at the commit the canonical clone stands on, keeping \
                         every file, so those commits' changes stand as edits",
                    primary.line(&format!(
                        "update --project {}",
                        workweave
                            .as_ref()
                            .map_or_else(|| "<project>".to_owned(), |ww| ww.project.to_string())
                    )),
                    primary.doctor("--fix"),
                    abandon = rwv.doctor(&crate::consent_lines::abandon_lost_pins(&dir))
                );
                let seat_dir = places.of_workweave(workweave.as_ref());
                let seat = places.remedy(&seat_dir);
                let (kind_str, hint) = match kind {
                    DriftKind::Missing => (
                        "missing checkout",
                        format!(
                            " — the canonical clone holds the workweave's branch or the \
                             revision rwv.lock pins; `{fix}` creates the checkout on that \
                             branch at its own tip, or at that revision where the branch is \
                             gone"
                        ),
                    ),
                    DriftKind::DanglingLink => (
                        "checkout link to a missing VCS directory at",
                        format!(
                            " — git cannot open the checkout, though its files stand; \
                             `{fix}` relinks it through the registration the canonical clone \
                             kept, else onto the workweave's branch at its own tip, else onto \
                             that branch created at the revision rwv.lock pins, leaving every \
                             file in place"
                        ),
                    ),
                    DriftKind::DanglingLinkUnfetched => (
                        "checkout link to a missing VCS directory at",
                        fetch_then_fix,
                    ),
                    DriftKind::MissingUnfetched => (
                        "missing checkout",
                        format!(
                            " — the canonical clone does not hold the revision rwv.lock \
                             pins, or is not on disk; `{}` run in that workweave fetches the \
                             revision into it, cloning it first if need be, and creates the \
                             checkout",
                            seat.line("update")
                        ),
                    ),
                    DriftKind::Extra => (
                        "leftover checkout of",
                        format!(
                            " — rwv.lock still names it and rwv.toml no longer does; `{}` \
                             deletes the checkout, and `{}` keeps it as a member",
                            seat.line("member remove <path> --delete"),
                            seat.line("member add <url>")
                        ),
                    ),
                };
                format!(
                    "workweave drift in {}: {kind_str} {repo}{hint}",
                    workweave
                        .as_ref()
                        .map_or_else(|| "the primary".to_owned(), WorkweaveId::to_string)
                )
            }
            CheckViolation::RecordDrift {
                workweave,
                repo,
                kind,
                moved,
            } => {
                let location = match workweave {
                    Some(ww) => format!("{ww}/{repo}"),
                    None => format!("{repo}"),
                };
                let detail = match kind {
                    RecordDriftKind::SafeToFix => {
                        format!(
                            "{}recorded state stale (run `{fix}` to reset)",
                            moved_prefix(&moved)
                        )
                    }
                    RecordDriftKind::LiveRecorded => format!(
                        "live changes are marked for commit (once `{fix}` has refreshed what \
                         beside them is stale, commit them if they are yours, or set them \
                         aside; not auto-fixed)"
                    ),
                };
                format!("{location}: {detail}")
            }
            CheckViolation::MissingLockMergeDriver { project, sub_kind } => format!(
                "{project}: lock merge driver {}: {} (run `{fix}` to set it up)",
                sub_kind.state().row().name,
                sub_kind.state().row().means
            ),
            CheckViolation::LockMergeDriverUnreadable { project, error } => {
                format!(
                    "{project}: failed to read the lock merge driver setup (git's `check-attr` of \
                     `rwv.lock` at the project repo's HEAD, or the repo's `config`): {error}; once \
                     it reads, `{}` gives the real answer",
                    rwv.doctor("")
                )
            }
            CheckViolation::HeadUnreadable { repo, error } => {
                format!("{repo}: the checkout's commit does not read ({error})")
            }
            CheckViolation::MarkedBare { repo, .. } => format!(
                "{repo}: the clone holds a working copy and its repository is recorded as having \
                 none, so no command that needs one runs there; `{fix}` records that it has one"
            ),
            CheckViolation::ProjectsDirUnreadable { path, error } => format!(
                "{}: projects directory unreadable ({error}); every project under it \
                     is invisible to this scan",
                path.display()
            ),
            CheckViolation::AbandonedTrash { trash, trees } => format!(
                "{} holds what a removal moved out of {} and was cut short before deleting; \
                 `{fix}` deletes it",
                trash.display(),
                trees
                    .iter()
                    .map(|tree| tree.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            CheckViolation::ProjectlessDir {
                dir,
                entry_count,
                first_entries,
            } => {
                let held = if entry_count == 0 {
                    format!("it is empty, and `{fix}` removes it")
                } else {
                    let project = dir
                        .ancestors()
                        .find(|a| {
                            a.file_name()
                                .is_some_and(|n| n == crate::workspace::PROJECTS_DIR)
                        })
                        .and_then(|projects| {
                            Some(crate::workspace::slash_separated(
                                dir.strip_prefix(projects).ok()?.components(),
                            ))
                        })
                        .unwrap_or_else(|| "<project>".to_owned());
                    format!(
                        "it holds {entry_count} entr{} ({}): if it is a repository, `{}` makes \
                         it the project and `{}` declares each member it lists; otherwise move \
                         what you want out and remove the directory, then `{}` makes the \
                         project",
                        if entry_count == 1 { "y" } else { "ies" },
                        first_entries.join(", "),
                        rwv.line(&format!(
                            "init {project} --history <linear|merge|ff-only> --adopt-project-repo"
                        )),
                        rwv.line("member add --adopt <path> --role <role>"),
                        rwv.line(&format!("init {project} --history <linear|merge|ff-only>")),
                    )
                };
                format!(
                    "{}: directory under projects/ holds no {} at any depth, so it is \
                     not a project and rwv lists nothing for it; {held}",
                    dir.display(),
                    Manifest::FILE_NAME,
                )
            }
            CheckViolation::UnnameableProject {
                dir,
                derived,
                error,
            } => format!(
                "{}: holds a {} but `{derived}` is not a usable project name \
                     ({error}), so no verb can address it; rename the directory to a \
                     name rwv accepts",
                dir.display(),
                Manifest::FILE_NAME,
            ),
            CheckViolation::IgnoredManifestKey { project, key } => {
                format!("{project}: {}", key.ignored_line())
            }
            CheckViolation::ListedKnownKey {
                project,
                entry,
                key,
            } => format!(
                "{project}: {}",
                crate::manifest::listed_known_line(&entry, &key)
            ),
            CheckViolation::UnreadableHolder {
                why,
                line,
                withholds,
                ..
            } => format!(
                "{why}.{} This ends it:\n  {line}",
                if withholds {
                    " Starting states no readable operation record claims stand, kept for it."
                } else {
                    ""
                }
            ),
            CheckViolation::Unmigrated { site } => site.description(),
            CheckViolation::UnreadableOwnedState {
                project,
                state_path,
                error,
                newer: true,
                ..
            } => format!(
                "{}: rwv's record of the generations it accepted for project `{project}` \
                 {error}: {}; every verb that decides from it refuses, and `{}` does not \
                 rebuild it, which would discard what the newer rwv recorded",
                state_path.display(),
                crate::manifest::written_by_a_newer_rwv(),
                rwv.line("materialize")
            ),
            CheckViolation::UnreadableOwnedState {
                project,
                state_path,
                error,
                active,
                newer: false,
            } => {
                if active {
                    format!(
                        "{}: rwv's record of the generations it accepted does not \
                         parse ({error}); until it is rebuilt, every verb that decides \
                         from it refuses, and the managed-file drift and \
                         derived-state staleness checks report nothing for project \
                         `{project}`. Run `{}` to rebuild it: it \
                         re-derives the generated files this project has and \
                         records them afresh, and leaves an empty record where it \
                         has none",
                        state_path.display(),
                        rwv.line("materialize")
                    )
                } else {
                    format!(
                        "{}: rwv's record of the generations it accepted does not \
                         parse ({error}); until it is rebuilt, every verb that decides \
                         from it refuses, and the managed-file drift and \
                         derived-state staleness checks report nothing for project \
                         `{project}`. `{project}` is not the active project \
                         here, and `{}` takes no project argument — \
                         it acts only on the active one. Run `{}`; the repair runs there",
                        state_path.display(),
                        rwv.line("materialize"),
                        rwv.line(&format!("activate {project}"))
                    )
                }
            }
            CheckViolation::UnreadableWorkweaveIndex {
                project,
                index_path,
                error,
                sub_kind: UnreadableIndexKind::Newer,
            } => format!(
                "{}: workweave index of project `{project}` not read: {error}. `{fix}` does \
                 not rebuild it, which would discard what the newer rwv recorded",
                index_path.display()
            ),
            CheckViolation::UnreadableWorkweaveIndex {
                project,
                index_path,
                error,
                sub_kind: UnreadableIndexKind::Rebuildable,
            } => format!(
                "{}: workweave index does not parse ({error}); the recorded \
                     workweaves for project `{project}` are unevaluated. `{fix}` \
                     rebuilds it from the markers of the workweaves the project \
                     clone's checkouts sit in, wherever they are, with the container an \
                     earlier release's file at the old path records as the basedir",
                index_path.display()
            ),
            // Relayed, not narrated: the loader states which file failed
            // and what to do about it, and this arm cannot know either.
            CheckViolation::UnparseableProject {
                project, message, ..
            } => format!("{project}: {message}"),
            CheckViolation::WorkingTreeDrift {
                workweave,
                repo,
                kind,
                moved,
            } => {
                let location = match workweave {
                    Some(ww) => format!("{ww}/{repo}"),
                    None => format!("{repo}"),
                };
                let detail = match kind {
                    WorkingTreeDriftKind::SafeToFix => {
                        format!(
                            "{}working tree stale (run `{fix}` to restore)",
                            moved_prefix(&moved)
                        )
                    }
                    WorkingTreeDriftKind::LiveEdits => format!(
                        "working tree has live edits (once `{fix}` has refreshed what beside \
                         them is stale, commit them if they are yours, or set them aside; not \
                         auto-fixed)"
                    ),
                };
                format!("{location}: {detail}")
            }
            CheckViolation::DanglingActiveProject {
                project,
                missing_dir,
            } => format!(
                "active project `{}` is set in `.rwv-active` but `{}` does not exist; \
                     `{fix}` clears the pointer, or `{}` selects another project",
                project,
                missing_dir.display(),
                rwv.line("activate <existing-project>")
            ),
            CheckViolation::UnreadableActiveProject { path, detail } => format!(
                "{} names no project rwv can select ({detail}); run `{}` to select one, or \
                 `{fix}` to remove the file",
                path.display(),
                rwv.line("activate <project>")
            ),
            CheckViolation::WeaveRootIdentityConflict {
                root,
                pointer_project,
                sub_kind,
            } => {
                let pointer = match &pointer_project {
                    Some(p) => format!("names `{p}`"),
                    None => "is empty".to_string(),
                };
                let msg = match &sub_kind {
                    WeaveRootIdentityConflictKind::RegisteredWorkweave {
                        project,
                        workweave_name,
                    } => format!(
                        "{}: carries both `.rwv-active` (which {pointer}) and \
                             `.rwv-workweave`; the two are mutually exclusive. This directory \
                             is recorded as workweave `{workweave_name}` of project \
                             `{project}`, so the marker is authoritative and the pointer is \
                             an unread duplicate; run `{fix}` to delete \
                             `.rwv-active` here (the marker is left alone)",
                        root.display()
                    ),
                    WeaveRootIdentityConflictKind::MarkerUnverifiable {
                        marker_path,
                        defect,
                    } => format!(
                        "{}: carries both `.rwv-active` (which {pointer}) and \
                             `.rwv-workweave`; the two are mutually exclusive. {} \
                             `--fix` does not touch the pointer until the marker is repaired",
                        root.display(),
                        defect.refusal(&marker_path.display())
                    ),
                    WeaveRootIdentityConflictKind::Unwitnessed { detail } => format!(
                        "{}: carries both `.rwv-active` (which {pointer}) and \
                             `.rwv-workweave`; the two are mutually exclusive. {detail} \
                             Nothing outside this directory says which file is the stray, so \
                             `--fix` does not touch either — delete the one you know to be \
                             wrong by hand",
                        root.display()
                    ),
                };
                msg
            }
            CheckViolation::WorkweaveTreeIntegrity {
                workweave_dir,
                sub_kind,
            } => {
                let msg = match &sub_kind {
                    WorkweaveTreeIntegrityKind::DanglingParent { parent_path } => format!(
                        "{}: marker `parent` points to `{}` which does not exist; \
                             run `{fix}` to re-point parent to primary",
                        workweave_dir.display(),
                        parent_path.display()
                    ),
                    WorkweaveTreeIntegrityKind::ParentChainAnomaly { detail } => format!(
                        "{}: workweave parent-chain anomaly: {}",
                        workweave_dir.display(),
                        detail
                    ),
                    WorkweaveTreeIntegrityKind::UnregisteredDir => format!(
                        "{}: directory under workweaves parent has no `.rwv-workweave` marker",
                        workweave_dir.display()
                    ),
                    WorkweaveTreeIntegrityKind::ForeignPrimary { marker_primary } => format!(
                        "{}: marker `primary` (`{}`) does not match this workspace; \
                             this workweave may have been copied from another machine, or \
                             this weave root moved and `{fix}` carries it",
                        workweave_dir.display(),
                        marker_primary.display()
                    ),
                    WorkweaveTreeIntegrityKind::ForeignPrimaryOtherWorkspace { marker_primary } => {
                        format!(
                            "{}: belongs to workspace `{}`; not this workspace's to manage",
                            workweave_dir.display(),
                            marker_primary.display()
                        )
                    }
                    WorkweaveTreeIntegrityKind::StaleRegistryEntry {
                        project,
                        workweave_name,
                        recorded_path,
                        reason,
                    } => format!(
                        "workweave-index: stale entry `{}` in project `{}` \
                             (recorded at `{}`): {reason}; run `{fix}` \
                             to prune",
                        workweave_name,
                        project,
                        recorded_path.display()
                    ),
                    WorkweaveTreeIntegrityKind::UnregisteredWorkweave {
                        project,
                        workweave_name,
                    } => format!(
                        "{}: workweave `{}` for project `{}` is present on \
                             disk but not recorded in the workweave index; \
                             run `{fix}` to adopt it",
                        workweave_dir.display(),
                        workweave_name,
                        project
                    ),
                    WorkweaveTreeIntegrityKind::UnreadableMarker { detail } => detail.clone(),
                    WorkweaveTreeIntegrityKind::NestedWorkweaveDir {
                        project,
                        workweave_name,
                        expected_dir_name,
                    } => format!(
                        "{}: workweave `{workweave_name}` for project `{project}` sits \
                             below its container instead of in it, from the era when a \
                             multi-segment project name rendered its `/` into the directory \
                             name; rwv now spells this workweave `{expected_dir_name}`. \
                             Retire this workweave and create it again — rwv does not rename \
                             a live workweave into place, and moving it by hand strands the \
                             linked checkouts inside it",
                        workweave_dir.display(),
                    ),
                    WorkweaveTreeIntegrityKind::MisnamedDir {
                        expected_dir_name,
                        detail,
                    } => match expected_dir_name {
                        Some(expected) => format!(
                            "{}: workweave directory name disagrees with its records — \
                                 {detail}. Rename the directory to `{expected}` to restore \
                                 the recorded identity",
                            workweave_dir.display(),
                        ),
                        None => format!(
                            "{}: workweave directory name disagrees with its records — \
                                 {detail}. Rename it to the `<project>--<name>` you intend, \
                                 or remove the directory, which deletes every checkout in it \
                                 with any commit or edit only those checkouts hold",
                            workweave_dir.display(),
                        ),
                    },
                    WorkweaveTreeIntegrityKind::UnfinishedDelete {
                        project,
                        workweave_name,
                    } => format!(
                        "{}: workweave `{workweave_name}` of project `{project}` has lost its \
                         project checkout, as a delete cut short after removing its checkouts \
                         leaves it; `{}` finishes it, and `{fix}` runs that",
                        workweave_dir.display(),
                        rwv.line(&format!(
                            "workweave delete {workweave_name} --project {project}"
                        )),
                    ),
                    WorkweaveTreeIntegrityKind::DuplicateName {
                        project,
                        workweave_name,
                        claimants,
                        settle,
                        ..
                    } => format!(
                        "{}: the markers of {} directories claim workweave `{workweave_name}` \
                         of project `{project}`: {}. Nothing is adopted or deleted by that \
                         name until one claim stands; this names the others:\n  {}",
                        workweave_dir.display(),
                        claimants.len(),
                        claimants
                            .iter()
                            .map(|dir| dir.display().to_string())
                            .collect::<Vec<_>>()
                            .join(", "),
                        settle.join("\n  "),
                    ),
                };
                msg
            }
            CheckViolation::Provenance {
                project,
                repo,
                sub_kind,
            } => match sub_kind {
                ProvenanceKind::RemoteUrlMismatch {
                    manifest_url,
                    actual_url,
                    is_reference_role,
                } => {
                    let suffix = if is_reference_role {
                        " (note: reference-role repos may intentionally use a different \
                             remote — verify before re-pointing)"
                    } else {
                        ""
                    };
                    format!(
                        "{project}: {repo}: remote URL mismatch — manifest has \
                             `{manifest_url}`, clone has `{actual_url}`; pushes may target \
                             the wrong remote (report-only; update the manifest or \
                             re-point the remote to converge){suffix}",
                    )
                }
                ProvenanceKind::RelativeRemote {
                    path,
                    remote,
                    manifest_remote,
                } => format!(
                    "{project}: {repo}: the clone records its `{remote}` remote as the \
                         relative path `{path}`, which git reads from each checkout's own \
                         directory, so the member's workweave checkouts reach other remotes \
                         than this one (report-only; record an absolute URL: `git -C {checkout} \
                         remote set-url {remote} {url}`)",
                    checkout = crate::workspace::quoted(&workspace_dir.join(repo.as_path())),
                    url = manifest_remote.as_deref().unwrap_or("<url>"),
                ),
                ProvenanceKind::UnresolvableUrl { manifest_url } => format!(
                    "{project}: {repo}: url `{manifest_url}` is neither a URL nor registry \
                         shorthand, so it names no remote and no clone of the member can be \
                         made (report-only; record it as a URL: `{set_url}` for a local remote)",
                    set_url = rwv.line(&format!(
                        "member set-url {repo} {}",
                        crate::path_spelling::file_url_suggestion(&manifest_url)
                    )),
                ),
                ProvenanceKind::PlacementDisagreement {
                    expected_path,
                    converge: PlacementConvergence::FromPrimary,
                } => format!(
                    "{project}: {repo}: recorded at `{repo}`, but its URL places at \
                         `{expected_path}` under the canonical layout (report-only; converge \
                         it in the primary weave with `{place}` \
                         — moving the checkout here breaks it, since it is a linked checkout of \
                         the canonical clone; a `reference` or `fork` role exempts this \
                         comparison)",
                    place = primary.line(&format!("member place {repo}")),
                ),
                ProvenanceKind::PlacementDisagreement {
                    expected_path,
                    converge: PlacementConvergence::Here { retire_first },
                } => format!(
                    "{project}: {repo}: recorded at `{repo}`, but its URL places at \
                         `{expected_path}` under the canonical layout (report-only; to \
                         converge, {retire}run `{place}`, which \
                         moves the checkout unless it is already there, re-keys the entry and \
                         carries its pin — a `reference` or `fork` role exempts this \
                         comparison)",
                    retire = if retire_first.is_empty() {
                        String::new()
                    } else {
                        format!(
                            "first land and retire each workweave holding a linked checkout of it, \
                             which the move would strand, committing or setting aside its edits \
                             first ({}); then ",
                            retire_first
                                .iter()
                                .map(|w| match places.workweaves.get(w) {
                                    Some(dir) => {
                                        format!("`{w}`: `{}`", places.remedy(dir).line("land --retire"))
                                    }
                                    None => format!("`{w}`"),
                                })
                                .collect::<Vec<_>>()
                                .join(", "),
                        )
                    },
                    place = rwv.line(&format!("member place {repo}")),
                ),
            },
            CheckViolation::CloneTopology {
                workspace_path,
                repo,
                sub_kind,
            } => {
                // All clone-topology violations are tier-0 (object-store
                // identity wrong). Repair is an object-store migration —
                // out of scope of --fix per the alpha guideline. Severity
                // is Error because every higher-tier check silently
                // operates on incoherent input under these violations.
                let msg = match &sub_kind {
                    CloneTopologyKind::StandaloneInWorkweave { store_path } => format!(
                        "clone-topology: standalone clone of `{repo}` lives in a workweave \
                             ({}); the canonical store should be at `<weave>/{repo}` not under \
                             `.workweaves/` (`{fix}` replaces it with a linked checkout of \
                             the canonical clone unless it holds commits, files or linked checkouts \
                             the canonical clone lacks)",
                        store_path.display(),
                    ),
                    CloneTopologyKind::DisconnectedWeaveClone {
                        weave_store_path,
                        other_store_path,
                    } => format!(
                        "clone-topology: weave-path clone of `{repo}` at {} is disconnected \
                             — workweave checkouts of this repo use a different canonical store \
                             ({}); the weave clone publishes an unread object DAG. Where that \
                             store is a workweave's own clone, `{fix}` replaces it with \
                             a linked checkout of the weave clone, which clears this; otherwise \
                             repair requires object-store re-parenting",
                        weave_store_path.display(),
                        other_store_path.display(),
                    ),
                    CloneTopologyKind::WrongParentWorktree {
                        expected_store_path,
                        actual_store_path,
                    } => format!(
                        "clone-topology: workweave checkout of `{repo}` at {} is linked into \
                             {} instead of the weave canonical {}; cross-DAG merged-checks \
                             silently answer `no` \
                             (report-only; repair requires object-store re-parenting)",
                        workspace_path.display(),
                        actual_store_path.display(),
                        expected_store_path.display(),
                    ),
                    CloneTopologyKind::WeaveCloneIsWorktree { actual_store_path } => format!(
                        "clone-topology: weave-path slot for `{repo}` at {} is itself a \
                             linked checkout of {}; the canonical store has migrated out of \
                             the manifest slot (report-only; repair requires object-store \
                             re-parenting — re-clone into the canonical slot)",
                        workspace_path.display(),
                        actual_store_path.display(),
                    ),
                };
                msg
            }
            CheckViolation::Alignment {
                repo_path,
                sub_kind,
                branch,
                listed,
                next,
                ..
            } => {
                let next = next.map(|next| format!("; {next}")).unwrap_or_default();
                let on = branch
                    .as_deref()
                    .map(|b| format!(" `{b}`"))
                    .unwrap_or_default();
                let listing = if listed.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", listed.join("; "))
                };
                let update = rwv.line("update");
                match sub_kind {
                    AlignmentKind::OnBranch => format!(
                        "{}: checkout is on branch{on}, not where its workspace expects it; \
                         `{update}` moves it",
                        repo_path.display()
                    ),
                    AlignmentKind::OnBranchWithStrayCommits => format!(
                        "{}: checkout is on branch{on}, which is not where its workspace \
                         expects it and holds commits no other ref reaches{listing}; \
                         `{update}` leaves it{next}",
                        repo_path.display()
                    ),
                    AlignmentKind::Detached => format!(
                        "{}: checkout is detached where its workspace expects it elsewhere; \
                         `{update}` returns it",
                        repo_path.display()
                    ),
                    AlignmentKind::DetachedWithUnpushedCommits => format!(
                        "{}: checkout is detached and holds commits no branch reaches\
                         {listing}; `{update}` leaves it{next}",
                        repo_path.display()
                    ),
                    AlignmentKind::Unaligned => format!(
                        "{}: the lock has no entry for this member and its expected branch \
                         exists nowhere{next}",
                        repo_path.display()
                    ),
                    AlignmentKind::ProjectDetached => format!(
                        "{}: the project repo is on no branch{listing}",
                        repo_path.display()
                    ),
                }
            }
            CheckViolation::StaleCheckoutRegistration {
                workweave,
                repo,
                worktree_path,
                recorded_in,
                stands_at,
                sub_kind,
            } => {
                let location = match workweave {
                    Some(ww) => format!("{ww}/{repo}"),
                    None => format!("{repo}"),
                };
                match sub_kind {
                    RegistrationDirectoryKind::DirectoryGone => format!(
                        "{location}: stale-checkout-registration: missing path \
                         {} (run `{fix}` to prune)",
                        worktree_path.display()
                    ),
                    RegistrationDirectoryKind::DirectoryStands => format!(
                        "{location}: stale-checkout-registration: {} stands without \
                         the `.git` file that links it to the repo, so `{fix}` keeps its \
                         registration. Move the directory away to keep its files, then run \
                         `{fix}` to prune it",
                        worktree_path.display()
                    ),
                    RegistrationDirectoryKind::WorkweaveDirectoryGone => {
                        let (name, project) = recorded_in
                            .as_ref()
                            .map(|id| (id.name.to_string(), id.project.to_string()))
                            .unwrap_or_default();
                        format!(
                            "{location}: stale-checkout-registration: the checkout registered \
                             at {} is in the directory workweave `{name}` is recorded at, \
                             which is gone, so `{fix}` keeps the registration and what it holds \
                             of the checkout. If the workweave moved, run `{}` inside it, which \
                             records it where it stands; if it is gone, `{}` removes what is \
                             left of it",
                            worktree_path.display(),
                            Remedy::in_unnamed_workspace("doctor --fix"),
                            rwv.line(&format!("workweave delete {name} --project {project}"))
                        )
                    }
                    RegistrationDirectoryKind::HeldByOperation => format!(
                        "{location}: stale-checkout-registration: nothing stands at {}, in a \
                         workspace an operation's record or lease holds, so `{fix}` \
                         keeps the registration while the operation stands; end the operation \
                         with its abort or `--continue`, and the next `{fix}` judges \
                         the registration",
                        worktree_path.display()
                    ),
                    RegistrationDirectoryKind::DirectoryMoved => format!(
                        "{location}: stale-checkout-registration: the checkout registered \
                         at {} stands at {}, its directory moved by hand (run `{fix}` to \
                         record it where it stands)",
                        worktree_path.display(),
                        stands_at
                            .as_deref()
                            .map(Path::display)
                            .map(|p| p.to_string())
                            .unwrap_or_default()
                    ),
                }
            }
            CheckViolation::OpStopped {
                workspace_dir,
                verb,
                started_at,
                manifest_unsettled,
            } => {
                let resume = crate::op_state::resume_command_at(verb, &workspace_dir);
                let unsettled = if manifest_unsettled {
                    format!(
                        " rwv.toml is unresolved: the check stopped a text merge of it, and the \
                         stop stands until `{resume} --keep text-merge` or `{resume} --keep \
                         working` settles it."
                    )
                } else {
                    String::new()
                };
                format!(
                    "{}: op-stopped — an rwv operation, {verb}, is stopped here since {started_at}.\
                     {unsettled} Resume with `{resume}`; or {abort}. `--fix` leaves it: \
                     whoever stopped it may be resolving it now.",
                    workspace_dir.display(),
                    abort = crate::op_state::abort_rolls_back_at(&workspace_dir),
                )
            }
            CheckViolation::UnreadableOpRecord {
                workspace_dir,
                error,
            } => format!(
                "{}/.rwv-op: unreadable-op-record — {error}. Its starting states are kept while \
                     it stands.",
                workspace_dir.display(),
            ),
            CheckViolation::DeadOpLease {
                workspace_dir,
                op_id,
                recorded_owner,
                sub_kind,
                created_at,
            } => {
                let cause = match &sub_kind {
                    DeadOpLeaseKind::OwnerRecordAbsent => format!(
                        "recorded owner workspace {} has no `.rwv-op` file",
                        recorded_owner.display()
                    ),
                    DeadOpLeaseKind::OwnerOpIdMismatch { owner_op_id } => format!(
                        "recorded owner workspace {} holds a different op \
                             (owner op_id={owner_op_id}, lease op_id={op_id})",
                        recorded_owner.display()
                    ),
                };
                // Surface lease age as observability-only context, matching
                // the OpStopped pattern (RFC3339 raw + humanized elapsed).
                // Never used as a decision input — classification is structural.
                let age_str = match created_at.as_deref() {
                    Some(ts) => format!(
                        " (created_at={ts}, age={})",
                        crate::op_state::elapsed_since(ts)
                    ),
                    None => String::new(),
                };
                format!(
                    "{}/.rwv-op-lease: dead-op-lease op_id={op_id}{age_str} — {cause}; \
                         safe to auto-fix with `{fix}` (removes the lease file).",
                    workspace_dir.display()
                )
            }
            CheckViolation::ClaimOwnerUnreachable {
                claim_dir,
                op_id,
                recorded_owner,
            } => format!(
                "{}: claim-owner-unreachable op_id={op_id} — the claim's owner workspace {} is \
                     not here to read, so whether its operation stands cannot be told; if it \
                     is gone, `{fix}` releases the claim.",
                claim_dir.display(),
                recorded_owner.display()
            ),
            CheckViolation::ClaimUnreadable { file, seen } => format!(
                "{}: claim-unreadable — it holds what this rwv does not read ({}): an rwv of \
                 another release took it, or it is corrupt. No landing takes it over. End that \
                 landing with the release that started it; if none stands, `{}` releases it, \
                 and a live landing of another release would lose its claim.",
                file.display(),
                unreadable_claim_text(&seen),
                rwv.doctor(&crate::consent_lines::release_unreadable_claims_flags(
                    &file
                ))
            ),
            CheckViolation::ClaimHolderUnreachable { file, held_by } => {
                format!(
                "{}: claim-holder-unreachable — the filesystem has no file locks and the claim \
                 records {held_by}, a process this host cannot check. No run takes it over. \
                 Rerun from that host, where a holder that has ended releases it; if the host is \
                 gone, `{}` releases it, and a live \
                 holder would lose its claim.",
                file.display(),
                rwv.doctor(&crate::consent_lines::release_unreachable_claims_flags(&file))
            )
            }
            CheckViolation::CheckoutUnrecordedClean { dir, .. } => format!(
                "{}: checkout-unrecorded-clean — its record of its moves was cleared, and it \
                 holds no tracked edit, so its files are its tip's. `{fix}` records it \
                 so, as does the next verb that leases this workspace; until then a move of its \
                 branch made elsewhere cannot be told from one made here.",
                dir.display()
            ),
            CheckViolation::CheckoutBusy {
                dir,
                sub_kind,
                operation,
                process,
                host,
                ..
            } => format!(
                "{}: checkout-busy {} — {}",
                dir.display(),
                crate::wire_token::wire_token(&sub_kind),
                busy_text(&dir, sub_kind, operation, process, host.as_deref())
            ),
            CheckViolation::CheckoutInterrupted {
                repo,
                dir,
                sub_kind,
                operation,
                op,
                failed,
                restoring,
                ..
            } => format!(
                "{}: checkout-interrupted {} — {}",
                dir.display(),
                crate::wire_token::wire_token(&sub_kind),
                interrupted_text(
                    operation,
                    op.as_ref(),
                    failed.as_deref(),
                    restoring
                        .as_ref()
                        .map(|name| restore_command(&dir, &repo.to_string(), name))
                        .as_deref(),
                    &dir,
                )
            ),
            CheckViolation::ClaimUnopenable { file, error } => format!(
                "{}: claim-unopenable — it cannot be read ({error}), so whose it is cannot be \
                 told and rwv releases nothing it cannot read; a landing into its target waits \
                 on it and refuses. If it is a file this user may not read, a landing run as \
                 another user holds it: end that landing as that user, or make the file \
                 readable to this one. If what stands there is not a file, rwv did not put it \
                 there: remove it.",
                file.display()
            ),
            CheckViolation::InterruptedCheckoutWrite {
                checkout,
                sub_kind,
                failed,
                op,
                ..
            } => {
                let failed = failed
                    .as_ref()
                    .map(|said| format!(" (the VCS said: {})", said.trim()))
                    .unwrap_or_default();
                let ending = match &op {
                    None => format!(
                        "run `{fix}` to {}",
                        crate::diagnosis::ChoiceId::FinishCheckoutWrite.row().phrase
                    ),
                    Some(OpOfWrite {
                        id,
                        verb,
                        held_in: Some(workspace),
                    }) => {
                        let workspace = &crate::path_spelling::printed_path(workspace.as_str());
                        format!(
                            "a step of operation {id}, held in {}: its `{}` or `{}` finishes \
                             it, and `{fix}` leaves it",
                            workspace.display(),
                            crate::op_state::resume_command_at(*verb, workspace),
                            crate::op_state::abort_command_at(workspace)
                        )
                    }
                    Some(OpOfWrite {
                        id, held_in: None, ..
                    }) => format!(
                        "a step of operation {id}, whose record no workspace of this weave \
                         holds; `{fix}` leaves it"
                    ),
                };
                format!(
                    "{}: interrupted-checkout-write {}: {}{failed} ({ending})",
                    checkout.display(),
                    sub_kind.state().row().name,
                    sub_kind.state().row().means,
                )
            }
            CheckViolation::OrphanedStartingState {
                workweave,
                repo,
                key,
                sub_kind,
            } => {
                let location = match workweave {
                    Some(ww) => format!("{ww}/{repo}"),
                    None => format!("{repo}"),
                };
                let detail = match sub_kind {
                    OrphanedStartingStateKind::Redundant => format!(
                        "orphaned-starting-state (redundant — every tip it holds reached by a \
                         branch; run `{fix}` to drop)"
                    ),
                    OrphanedStartingStateKind::Live => format!(
                        "orphaned-starting-state (last pointer to unreachable commits; run \
                         `{fix}` to keep them as a restore point)"
                    ),
                };
                format!("{location}: {detail} op_id={key}")
            }
            CheckViolation::OrphanedRecord {
                workweave,
                repo,
                op,
                steps,
            } => {
                let location = match workweave {
                    Some(ww) => format!("{ww}/{repo}"),
                    None => format!("{repo}"),
                };
                format!(
                    "{location}: orphaned-record — {} step record(s) of operation {op}, which no \
                         operation record names; `{fix}` keeps what they hold that no branch \
                         reaches as a restore point (`{}`) and releases them",
                    steps.len(),
                    rwv.line("restore-point list")
                )
            }
            CheckViolation::UnanchoredRestorePoint {
                workweave,
                repo,
                restore_points,
            } => {
                let location = match workweave {
                    Some(ww) => format!("{ww}/{repo}"),
                    None => format!("{repo}"),
                };
                let names: Vec<&str> = restore_points.iter().map(|b| b.as_str()).collect();
                format!(
                    "{location}: unanchored-restore-point {} — a carry's stop or interrupted write \
                         names it and the store no longer holds its name, though what it kept is \
                         still there, where nothing keeps it from being pruned. `{fix}` names \
                         it again, as finishing the carry or walking away from it does.",
                    names.join(", ")
                )
            }
            CheckViolation::EndedOutsideRecord {
                workweave, repo, ..
            } => {
                let location = match workweave {
                    Some(ww) => format!("{ww}/{repo}"),
                    None => format!("{repo}"),
                };
                format!(
                    "{location}: ended-outside-record — a stopped operation's record, its checkout \
                         moved on with git; run `{fix}` in that checkout's workspace to \
                         release it (the restore points the operation kept stay in `{}`)",
                    rwv.line("restore-point list")
                )
            }
            CheckViolation::UnrecognizedStartingStateRef {
                workweave,
                repo,
                ref_name,
                ..
            } => {
                let location = match workweave {
                    Some(ww) => format!("{ww}/{repo}"),
                    None => format!("{repo}"),
                };
                format!(
                    "{location}: unrecognized-starting-state-ref {ref_name} — it sits in the \
                         starting state namespace but no op id names it, so this rwv did not file \
                         it: a hand-made ref, a damaged name, or one a newer rwv filed. `{fix}` \
                         leaves it; `{}` keeps what it points at as a restore point (`{}`, `{}`) \
                         where no branch reaches it, and removes the ref.",
                    rwv.doctor("--fix --drop-unrecognized-refs"),
                    rwv.line("restore-point list"),
                    rwv.line("restore-point drop"),
                )
            }
            CheckViolation::CargoVersionSkew {
                crate_name,
                occurrences,
            } => {
                // Report-not-mandate: skew is informational.
                // Warning severity so doctor's exit stays 0 by default;
                // safe_to_fix is true only in the trivial sense that
                // there's nothing for --fix to do (rwv cannot mandate
                // versions in sovereign repos) — leaving it true keeps
                // the finding out of the not-safe-to-fix "user held"
                // bucket meant for pen-holding conflicts.
                let mut msg = format!(
                    "cargo version skew: `{crate_name}` required at differing versions across \
                         members (report-only — rwv cannot mandate versions in sovereign repos)"
                );
                for occ in &occurrences {
                    msg.push_str(&format!("\n  - {}: {}", occ.member, occ.requirement));
                }
                msg
            }
            CheckViolation::CargoPatchShadowing {
                weave_config,
                member_config,
                registry,
                crate_name,
            } => {
                // Report-only precheck: cargo's closest-config-wins per-key
                // shadowing means the member config silently defeats the
                // weave-level entry. Cargo does not warn; its version-
                // mismatch diagnostic actively misleads (blames
                // crates.io). This finding is what agents/scripts key on
                // before generating derived patches.
                format!(
                    "cargo patch shadowing: `[patch.{registry}].{crate_name}` in {} \
                         silently defeats the weave-level entry in {} \
                         (cargo merges .cargo/config.toml closest-wins per key, with no \
                         warning when a patch is inert)",
                    member_config.display(),
                    weave_config.display(),
                )
            }
            CheckViolation::MissingCanonicalClone {
                workweave,
                repo,
                canonical_path,
            } => {
                safe_to_fix = false;
                format!(
                    "{workweave}/{repo}: canonical clone for `{repo}` is absent \
                         (expected at {}), so the VCS cannot open this checkout; run \
                         `{}` at the primary weave to clone it again, then `{}` there, which \
                         relinks this checkout keeping its files — where its pinned commits went \
                         with the deleted clone, the finding that follows prints the \
                         `--fix --abandon-lost-pins` line for the checkout",
                    canonical_path.display(),
                    primary.line(&format!("update --project {}", workweave.project)),
                    primary.doctor("--fix"),
                )
            }
            CheckViolation::UninitializedSubmodule {
                workweave,
                repo,
                sub_kind,
                empty_paths,
            } => {
                let remedy = match sub_kind {
                    SubmoduleCommitKind::Fetched => {
                        format!("`{fix}` checks them out from the canonical clone's copies")
                    }
                    SubmoduleCommitKind::Unfetched => format!(
                        "their recorded commits are not in the canonical clone's copies; \
                         `{}` run in that workweave fetches them there and checks them out",
                        rwv.line(&format!("update --repo {repo}"))
                    ),
                };
                format!(
                    "{workweave}/{repo}: submodules not initialized — \
                         {n} submodule path(s) are empty on disk: {paths}; {remedy}",
                    n = empty_paths.len(),
                    paths = empty_paths.join(", "),
                )
            }
            CheckViolation::PhantomMergeDriver {
                repo,
                pattern,
                driver,
            } => {
                // No fix: a driver name is a guess at what the operator meant,
                // and deleting the line is a guess that they meant nothing.
                safe_to_fix = false;
                format!(
                    "{repo}: .gitattributes assigns merge driver `{driver}` to \
                         `{pattern}`, but rwv defines no driver by that name — the \
                         `rwv-` prefix is rwv's, so nothing else defines it either \
                         and the line silently does nothing (git falls back to a \
                         textual merge). Use `merge={defined}` for a derived path \
                         whose target-side copy should win, or drop the line",
                    defined = crate::git::DERIVED_CONTENT_DRIVER_NAME,
                )
            }
        };
        Some(Issue {
            kind: IssueKind::CoreFinding,
            source: IssueSource::Core,
            severity,
            message: message.into(),
            safe_to_fix,
        })
    }
}

// ---------------------------------------------------------------------------
// Drift: a checkout whose branch moved under it, read path by path
// ---------------------------------------------------------------------------

/// What may be done with one path of a checkout that differs from its HEAD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathDrift {
    /// The branch moved under the checkout changed this path, and its index
    /// entry and file both still hold the moved-from tip's content: both take
    /// HEAD's, and nothing is lost that a commit does not hold.
    Stale,
    /// As [`PathDrift::Stale`], but the file already holds HEAD's content:
    /// only the index entry takes HEAD's.
    StaleRecord,
    /// The move changed this path and so did something else. Left as it
    /// stands.
    MovedAndEdited,
    /// A change to a path the move did not touch, or any change in a checkout
    /// no move under it is evidenced for: an uncommitted edit.
    Edited,
}

/// One checkout's differences from its HEAD, each path classified.
#[derive(Debug, Clone, Default)]
pub struct DriftReading {
    /// Where the checkout's branch moved from, when it moved under it.
    pub left: Option<CommitId>,
    /// Where the branch moved to, when it moved under the checkout.
    pub head: Option<CommitId>,
    /// The commits the branch moved forward by, when it moved under the
    /// checkout.
    pub commits: Option<usize>,
    pub paths: Vec<(PathStanding, PathDrift)>,
}

/// How a checkout's branch moved without its files: forward from `from`,
/// which its files still hold, to `to`, by `ahead` commits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct MovedUnder {
    /// The commit the branch moved from, which the files still hold.
    pub from: CommitId,
    /// The commit the branch moved to.
    pub to: CommitId,
    /// How many commits `to` is ahead of `from`.
    pub ahead: usize,
}

/// `moved` as the head of a finding that says what it left: empty for none.
fn moved_prefix(moved: &Option<MovedUnder>) -> String {
    moved
        .as_ref()
        .map(|moved| format!("{moved}: "))
        .unwrap_or_default()
}

impl std::fmt::Display for MovedUnder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "its branch moved without its files from {}, where they stand, to {}, {} ahead",
            self.from.short(),
            self.to.short(),
            self.ahead
        )
    }
}

impl DriftReading {
    fn named(&self, drift: PathDrift) -> Vec<String> {
        self.paths
            .iter()
            .filter(|(_, d)| *d == drift)
            .map(|(p, _)| p.path.clone())
            .collect()
    }

    /// The paths whose index entry and file a refresh replaces.
    pub fn stale_files(&self) -> Vec<String> {
        self.named(PathDrift::Stale)
    }

    /// The paths whose index entry alone a refresh replaces.
    pub fn stale_records(&self) -> Vec<String> {
        self.named(PathDrift::StaleRecord)
    }

    /// The paths both the move and an edit here changed, of those the VCS
    /// compares with their recorded entries.
    pub fn moved_and_edited(&self) -> Vec<String> {
        self.paths
            .iter()
            .filter(|(_, d)| *d == PathDrift::MovedAndEdited)
            .map(|(p, _)| p.path.clone())
            .collect()
    }

    /// Of the paths both moved and edited, those where something stands in
    /// the way of what the moved tip puts there: a directory or an untracked
    /// file at its name, or a link or file in place of one of its leading
    /// directories.
    pub fn in_the_way(&self, repo: &Path) -> Vec<String> {
        self.paths
            .iter()
            .filter(|(p, d)| {
                *d == PathDrift::MovedAndEdited
                    && (!p.compared || behind_non_directory(repo, &p.path))
            })
            .map(|(p, _)| p.path.clone())
            .collect()
    }

    /// Where the checkout's branch moved, when it moved under it.
    pub fn moved_under(&self) -> Option<MovedUnder> {
        Some(MovedUnder {
            from: self.left.clone()?,
            to: self.head.clone()?,
            ahead: self.commits?,
        })
    }

    /// Where the checkout's branch moved, as a refusal's subject says it.
    pub fn moved(&self) -> String {
        self.moved_under()
            .map(|moved| moved.to_string())
            .unwrap_or_default()
    }

    pub fn is_refreshable(&self) -> bool {
        self.paths
            .iter()
            .any(|(_, d)| matches!(d, PathDrift::Stale | PathDrift::StaleRecord))
    }

    /// The paths a refresh leaves differing from HEAD.
    pub fn kept(&self) -> impl Iterator<Item = &PathStanding> {
        self.paths
            .iter()
            .filter(|(_, d)| matches!(d, PathDrift::MovedAndEdited | PathDrift::Edited))
            .map(|(p, _)| p)
    }

    /// Whether a refresh replaces `path` in index or working tree.
    pub fn refreshes(&self, path: &str) -> bool {
        self.paths
            .iter()
            .any(|(p, d)| p.path == path && matches!(d, PathDrift::Stale | PathDrift::StaleRecord))
    }
}

/// Where `view`'s branch moved from, when it moved under the checkout:
/// forward, or to a commit that does not contain where the files stood. A
/// checkout on no branch is not behind.
pub(crate) fn left_behind(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
    view: &crate::vcs::CheckoutView,
) -> Result<LeftBehind, VcsError> {
    let (
        crate::vcs::On::Branch {
            tip: Some(head), ..
        },
        crate::vcs::Standing::Behind { files_at },
    ) = (&view.on, &view.standing)
    else {
        return Ok(LeftBehind::No);
    };
    Ok(
        match views
            .store_handle(vcs, repo)?
            .history()
            .is_ancestor(files_at, head)?
        {
            true => LeftBehind::At(files_at.clone()),
            false => LeftBehind::Rewritten(files_at.clone()),
        },
    )
}

/// Read `repo`'s checkout: where its branch moved from, when it moved under
/// it, and each differing path classified against that.
///
/// A path is drift only where both are shown: the branch moved under the
/// checkout, and the path still holds what the moved-from tip held. Without
/// that every difference is an edit, as it is in a checkout stopped in an
/// operation. A checkout that differs from HEAD and holds no record of where
/// it stood, or whose branch was moved to a commit that does not contain
/// where it stood, cannot be read, since its differences may be the move's
/// reverse. In a checkout whose index already holds HEAD's entry for a path
/// the move changed, a checkout left behind holds the old tip at every such
/// path it has not edited, so one that took part of the move has had it
/// taken by something its history does not show: there a path whose index
/// entry is the old tip's and whose file is HEAD's is all a refresh stopped
/// between its two writes leaves, a path still holding the old tip in both
/// cannot be told from a return to it, so the checkout cannot be read, and
/// every other difference is an edit.
pub fn read_drift(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
) -> Result<DriftReading, crate::cause::Cause> {
    // Refreshing an index entry ends a merge, cherry-pick or revert in
    // progress, so a checkout stopped in one has no drift to refresh.
    let view = views.checkout(vcs, repo)?;
    let behind = match view.stopped {
        Some(_) => LeftBehind::No,
        None => left_behind(vcs, views, repo, &view)?,
    };
    let left = match &behind {
        LeftBehind::At(left) => Some(left.clone()),
        LeftBehind::No | LeftBehind::Rewritten(_) => None,
    };
    let standings = view.path_standings(left.is_some())?;
    let differs = standings
        .iter()
        .any(|standing| (standing.index, standing.file) != (Holds::Head, Holds::Head));
    if differs {
        if let LeftBehind::Rewritten(stood_at) = behind {
            return Err(crate::cause::Cause::Rewritten {
                repo: repo.to_path_buf(),
                stood_at,
                head: views.head(vcs, repo)?.id().clone(),
            });
        }
    }
    let attached = matches!(view.on, crate::vcs::On::Branch { tip: Some(_), .. });
    if left.is_none() && view.stopped.is_none() && differs && attached {
        let why = match view.standing {
            crate::vcs::Standing::Unknown(why) => Some(why),
            crate::vcs::Standing::Current { recorded: false } => {
                Some(crate::vcs::Unknown::RecordLost)
            }
            _ => None,
        };
        if let Some(why) = why {
            return Err(crate::cause::Cause::Unrecorded {
                repo: repo.to_path_buf(),
                turn_on: (why == crate::vcs::Unknown::RecordingOff).then(|| {
                    format!(
                        "VCS action ({}: `{}`)",
                        vcs.identity().name,
                        crate::vcs::spelled(vcs, crate::vcs::Action::TurnOnRecording)
                            .replace("<checkout>", &crate::workspace::quoted(repo))
                    )
                }),
            });
        }
    }
    let partial_take = standings
        .iter()
        .any(|standing| standing.moved && standing.index == Holds::Head);
    if left.is_some() && partial_take {
        let returned: Vec<String> = standings
            .iter()
            .filter(|standing| {
                standing.moved
                    && (standing.index, standing.file) == (Holds::LeftTip, Holds::LeftTip)
            })
            .map(|standing| standing.path.clone())
            .collect();
        if !returned.is_empty() {
            return Err(crate::cause::Cause::TakenInPart {
                repo: repo.to_path_buf(),
                paths: returned,
            });
        }
    }
    let head = match left {
        Some(_) => Some(views.head(vcs, repo)?.id().clone()),
        None => None,
    };
    let commits = match (&left, &head) {
        (Some(left), Some(head)) => Some(
            views
                .store_handle(vcs, repo)?
                .history()
                .ahead_behind(left, head)?
                .0,
        ),
        _ => None,
    };
    let paths = standings
        .into_iter()
        .filter(|standing| (standing.index, standing.file) != (Holds::Head, Holds::Head))
        .map(|standing| {
            let drift = match (
                left.is_some() && standing.moved,
                standing.index,
                standing.file,
            ) {
                (false, _, _) => PathDrift::Edited,
                (true, Holds::LeftTip, Holds::Head) => PathDrift::StaleRecord,
                (true, _, _) if partial_take => PathDrift::Edited,
                (true, Holds::LeftTip, Holds::LeftTip) => PathDrift::Stale,
                (true, _, _) => PathDrift::MovedAndEdited,
            };
            (standing, drift)
        })
        .collect();
    Ok(DriftReading {
        left,
        head,
        commits,
        paths,
    })
}

/// What [`refresh_drift`] replaced in one checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refreshed {
    pub moved_from: CommitId,
    pub moved_to: CommitId,
    pub wrote: Vec<String>,
}

impl Refreshed {
    /// The report line, after the checkout's label.
    pub fn describe(&self) -> String {
        let mut said = format!(
            "refreshed drift: its branch moved from {} to {} without its files",
            self.moved_from.short(),
            self.moved_to.short()
        );
        if !self.wrote.is_empty() {
            said.push_str(&format!(
                "; these paths held {}'s content and now hold {}'s: {}",
                self.moved_from.short(),
                self.moved_to.short(),
                self.wrote.join(", ")
            ));
        }
        said
    }

    /// Whether `path`'s index entry or file was replaced.
    pub fn replaced(&self, path: &str) -> bool {
        self.wrote.iter().any(|p| p == path)
    }
}

/// Why [`refresh_drift`] left stale paths as they stand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeftWhy {
    /// A path no longer held what it was read holding, or something on disk
    /// stood in the way of the write.
    Changed,
    /// The branch moved again after the checkout was read.
    MovedAgain,
    /// The index holds unresolved conflicts.
    Unresolved,
    /// The VCS could not write; its own account.
    Failed(String),
    /// A refresh a kill cut short there can no longer be finished: the
    /// checkout or its branch moved since.
    Unfinishable,
    /// A set-aside a kill cut short stands there.
    SetAsideInterrupted,
}

impl LeftWhy {
    fn describe(&self, checkout: &Path) -> String {
        match self {
            Self::Changed => "a path changed after it was read, or something on disk is \
                              in the way of the write"
                .to_owned(),
            Self::MovedAgain => "the branch moved again after the checkout was read".to_owned(),
            Self::Unresolved => "the checkout holds unresolved conflicts".to_owned(),
            Self::SetAsideInterrupted => format!(
                "a set-aside a kill cut short stands there; `{}` finishes it, keeping the \
                 edits in its restore point",
                crate::consent_lines::set_aside_edited_drift(checkout)
            ),
            Self::Unfinishable => "a refresh a kill cut short there can no longer be finished, \
                                   since the checkout or its branch moved after it; \
                                   `rwv doctor --fix --abandon-interrupted` ends it, keeping \
                                   everything the checkout holds as a restore point"
                .to_owned(),
            Self::Failed(said) => format!(
                "the write failed: {}",
                said.lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("")
            ),
        }
    }
}

/// The stale paths a refresh did not write, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftInPlace {
    pub paths: Vec<String>,
    pub why: LeftWhy,
}

impl LeftInPlace {
    /// What the paths still hold, and why: the subject of the line naming them.
    pub fn describe(&self, checkout: &Path) -> String {
        self.why.describe(checkout)
    }
}

/// What [`refresh_drift`] did in one checkout: what it replaced, the stale
/// paths it left as they stand, and a record of the refresh that could not be
/// written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DriftRefresh {
    pub refreshed: Option<Refreshed>,
    pub left_in_place: Option<LeftInPlace>,
    pub unrecorded: Option<String>,
    /// Files both moved and edited, for which nothing in the checkout was
    /// written.
    pub held: Vec<String>,
}

impl DriftRefresh {
    /// The line naming what was left in place in the checkout at `dir`, after
    /// its label, with the route that clears it: `again`, the command that
    /// reads the checkout afresh, once nothing else is changing it.
    pub fn describe_left_in_place(
        &self,
        vcs: &dyn crate::vcs::Vcs,
        dir: &Path,
        again: &str,
    ) -> Option<String> {
        let left = self.left_in_place.as_ref()?;
        let route = match left.why {
            LeftWhy::Unresolved => format!(
                "resolve the conflicted paths `{}` lists, then run `{again}`",
                crate::vcs::spelled(vcs, crate::vcs::Action::ShowEdits)
                    .replace("<checkout>", &crate::workspace::quoted(dir))
            ),
            _ => format!("run `{again}`, which reads them afresh"),
        };
        Some(format!(
            "drift left in place ({}): these paths still hold the old tip's content, and \
             committing them would record the move's reverse; {route}: {}",
            left.describe(dir),
            left.paths.join(", ")
        ))
    }

    /// The line naming the files both moved and edited that held the whole
    /// checkout back, after its label, with the choices that clear it.
    pub fn describe_held(&self, checkout: &Path) -> Option<String> {
        if self.held.is_empty() {
            return None;
        }
        Some(format!(
            "drift held: these files were changed both by the branch's move and by an edit \
             here, so nothing in this checkout is refreshed; merge each edit onto the moved \
             tip with `{}`, or set the edits aside in a restore point with `{}`: {}",
            crate::consent_lines::merge_edited_drift(checkout),
            crate::consent_lines::set_aside_edited_drift(checkout),
            self.held.join(", ")
        ))
    }

    /// The line saying the refresh went unrecorded, after the checkout's label.
    pub fn describe_unrecorded(&self) -> Option<String> {
        self.unrecorded.as_ref().map(|said| {
            format!("the refresh was written but could not be recorded in the checkout: {said}")
        })
    }
}

/// Replace what `reading` found stale, writing only what a second reading,
/// taken immediately before, agrees on, each write made only where every path
/// in it still holds the moved-from tip's content; and, once nothing stale is
/// left, record that the checkout stands at its HEAD. The files are written
/// first and every index entry after them in one write, so a run stopped or
/// declined between the two leaves each path's index entry at the moved-from
/// tip, absent where that tip lacks the path, beside what HEAD puts on disk
/// there, which reads as drift again.
pub fn refresh_drift(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
    reading: &DriftReading,
) -> Result<DriftRefresh, VcsError> {
    if let Some(finished) = finish_an_interrupted_bring_up(vcs, views, repo, reading)? {
        return Ok(finished);
    }
    let (Some(moved_from), Some(moved_to)) = (&reading.left, &reading.head) else {
        return Ok(DriftRefresh::default());
    };
    let held = reading.moved_and_edited();
    if !held.is_empty() {
        return Ok(DriftRefresh {
            held,
            ..DriftRefresh::default()
        });
    }
    if !reading.is_refreshable() {
        return Ok(DriftRefresh::default());
    }
    let stale: Vec<String> = reading
        .stale_files()
        .into_iter()
        .chain(reading.stale_records())
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect();
    let left_in_place = |why: LeftWhy| DriftRefresh {
        left_in_place: Some(LeftInPlace {
            paths: stale.clone(),
            why,
        }),
        ..DriftRefresh::default()
    };
    crate::test_pause::point("drift-read");
    let brought = views.bring_to(
        vcs,
        repo,
        crate::vcs::BringTo::BranchTip {
            edits: crate::vcs::EditsPolicy::Refuse,
        },
        None,
    );
    match brought {
        Ok(brought) => Ok(DriftRefresh {
            refreshed: Some(Refreshed {
                moved_from: moved_from.clone(),
                moved_to: moved_to.clone(),
                wrote: brought.wrote,
            }),
            ..DriftRefresh::default()
        }),
        Err(VcsError::Refused { refusal, .. }) => Ok(match refusal.why {
            crate::vcs::Why::EditsHeld(held)
                if held
                    .iter()
                    .all(|h| h.why == crate::vcs::HeldWhy::Unresolved) =>
            {
                left_in_place(LeftWhy::Unresolved)
            }
            crate::vcs::Why::EditsHeld(held)
                if held
                    .iter()
                    .any(|h| h.why == crate::vcs::HeldWhy::TakenInPart) =>
            {
                left_in_place(LeftWhy::Changed)
            }
            crate::vcs::Why::EditsHeld(held) => DriftRefresh {
                held: held.into_iter().map(|h| h.path).collect(),
                ..DriftRefresh::default()
            },
            crate::vcs::Why::Interrupted => {
                let interrupted = views
                    .checkout(vcs, repo)
                    .ok()
                    .and_then(|v| v.interrupted.clone());
                match interrupted {
                    Some(i) if i.operation == crate::vcs::Operation::SetAside => {
                        left_in_place(LeftWhy::SetAsideInterrupted)
                    }
                    i => left_in_place(LeftWhy::Failed(
                        i.and_then(|i| i.failed)
                            .map(|f| f.vcs_said)
                            .unwrap_or_default(),
                    )),
                }
            }
            _ => match views.head(vcs, repo)?.id() == moved_to {
                true => left_in_place(LeftWhy::Changed),
                false => left_in_place(LeftWhy::MovedAgain),
            },
        }),
        Err(e) if e.in_the_way().is_some() => Ok(left_in_place(LeftWhy::Changed)),
        Err(VcsError::Failed {
            detail, ran: true, ..
        }) => Ok(left_in_place(LeftWhy::Failed(detail))),
        Err(e) => Err(e),
    }
}

/// End the keyless write of rwv's own interrupted in `repo`, leaving the
/// checkout as it stands and keeping what it held: the restore points' names, or
/// `None` where nothing is interrupted there.
fn abandon_interrupted(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
    _consent: crate::cli::consent::AbandonInterruptedConsent,
) -> Result<Option<Vec<String>>, VcsError> {
    let now = views.checkout(vcs, repo)?;
    if now.interrupted.as_ref().is_none_or(|i| i.key.is_some()) {
        return Ok(None);
    }
    match views.recover(vcs, repo, crate::vcs::RecoverHow::Abandon)? {
        crate::vcs::Recovered::Abandoned { kept, .. } => Ok(Some(
            kept.iter()
                .map(|w| format!("restore point {}", w.backup().name))
                .collect(),
        )),
        crate::vcs::Recovered::NothingWritten { .. } => Ok(None),
        _ => Ok(Some(Vec::new())),
    }
}

/// A keyless bring-up a kill or a failed step cut short in `repo` is
/// finished by the next refresh there, as its own: every path still at the
/// moved-from tip is written, and one holding anything else is left and
/// kept in a reported restore point.
fn finish_an_interrupted_bring_up(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
    reading: &DriftReading,
) -> Result<Option<DriftRefresh>, VcsError> {
    let now = views.checkout(vcs, repo)?;
    let Some(interrupted) = &now.interrupted else {
        return Ok(None);
    };
    if interrupted.key.is_some() || interrupted.operation != crate::vcs::Operation::BringUp {
        return Ok(None);
    }
    let recovered = match views.recover(vcs, repo, crate::vcs::RecoverHow::Resolve) {
        Ok(recovered) => recovered,
        Err(VcsError::Refused { .. }) => {
            return Ok(Some(DriftRefresh {
                left_in_place: Some(LeftInPlace {
                    paths: reading.stale_files(),
                    why: LeftWhy::Unfinishable,
                }),
                ..DriftRefresh::default()
            }))
        }
        Err(e) => return Err(e),
    };
    let crate::vcs::Recovered::Finished { view, kept, .. } = recovered else {
        return Ok(Some(DriftRefresh::default()));
    };
    for backup in &kept {
        eprintln!(
            "rwv: {}: a refresh cut short there is finished; what it found changed is kept as \
             restore point {} (`rwv restore-point list`)",
            repo.display(),
            backup.backup().name
        );
    }
    let moved_to = view.on.commit().cloned();
    let moved_from = reading.left.clone();
    Ok(Some(DriftRefresh {
        refreshed: moved_from
            .zip(moved_to)
            .map(|(moved_from, moved_to)| Refreshed {
                moved_from,
                moved_to,
                wrote: reading
                    .stale_files()
                    .into_iter()
                    .chain(reading.stale_records())
                    .collect::<BTreeSet<String>>()
                    .into_iter()
                    .collect(),
            }),
        ..DriftRefresh::default()
    }))
}

/// Whether something other than a directory stands in place of one of
/// `path`'s leading directories under `repo`.
fn behind_non_directory(repo: &Path, path: &str) -> bool {
    let mut at = repo.to_path_buf();
    let components: Vec<&str> = path.split('/').collect();
    for component in &components[..components.len().saturating_sub(1)] {
        at.push(component);
        match std::fs::symlink_metadata(&at) {
            Err(_) => return false,
            Ok(meta) if !meta.is_dir() => return true,
            Ok(_) => {}
        }
    }
    false
}

/// What [`merge_edited_drift`] or [`carry_set_back`] did in one checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditedDriftMerge {
    /// No move of the checkout's branch under it is shown, so there is no
    /// tip it was at to merge from.
    NoMove,
    /// The checkout holds no file both moved and edited.
    NothingHeld,
    /// The edits were carried onto the branch, each carry with its restore point,
    /// or the chain stopped where `held` says.
    Carry {
        carries: Vec<crate::vcs::Carried>,
        held: Option<crate::vcs::Hold>,
        record: Option<crate::vcs::RecordKey>,
    },
    Carried {
        backup: Option<String>,
        moved_from: CommitId,
        moved_to: CommitId,
        clean: Vec<String>,
        took_incoming: Vec<String>,
        conflicted: Vec<String>,
        /// The set-aside restore point's name.
        set_aside: Option<String>,
        held: Vec<String>,
    },
}

/// The words naming `restore_point`, or that none was needed.
pub fn backup_named(backup: Option<&str>) -> String {
    match backup {
        Some(backup) => format!("restore point {backup} (`rwv restore-point list`)"),
        None => "no restore point, the checkout holding no edit to keep".to_owned(),
    }
}

impl EditedDriftMerge {
    /// The report line of a carried merge or set-aside, after the checkout's
    /// label.
    pub fn describe_carried(
        &self,
        vcs: &dyn crate::vcs::Vcs,
        dir: &Path,
        repo: &str,
    ) -> Option<String> {
        let Self::Carried {
            backup,
            moved_from,
            moved_to,
            clean,
            took_incoming,
            conflicted,
            set_aside,
            ..
        } = self
        else {
            return self.describe_carry(repo);
        };
        let mut said = String::new();
        if let Some(backup) = backup {
            said.push_str(&format!(
                "its working copy and the VCS's record of it are kept as restore point {backup} (`rwv restore-point list`); "
            ));
        }
        said.push_str(&format!(
            "its branch moved from {} to {} without its files, and the checkout now stands \
             at {}",
            moved_from.short(),
            moved_to.short(),
            moved_to.short()
        ));
        if !clean.is_empty() {
            said.push_str(&format!(
                "; these edits were merged onto {}'s content and stand as edits: {}",
                moved_to.short(),
                clean.join(", ")
            ));
        }
        let mut shown = Vec::new();
        if let Some(name) = set_aside {
            said.push_str(&format!(
                "; these files' edits were set aside as restore point {name}, so each holds {}'s \
                 content: {}",
                moved_to.short(),
                took_incoming.join(", ")
            ));
            shown.push((
                "\nthe set-aside edits merge back onto the checkout with:",
                format!("rwv restore-point restore {repo} {name} --merge"),
            ));
        }
        if set_aside.is_none() && !took_incoming.is_empty() {
            said.push_str(&format!(
                "; these files now hold {}'s content, a declared derived file's or one whose \
                 edit the move already made, and the version edited here is kept only in {}: {}",
                moved_to.short(),
                backup_named(backup.as_deref()),
                took_incoming.join(", ")
            ));
        }
        if !conflicted.is_empty() {
            said.push_str(&format!(
                "; these did not merge and are left conflicted, holding both versions: \
                 resolve each, then `{}`: {}",
                crate::vcs::spelled(vcs, crate::vcs::Action::MarkResolved(&["<paths>"]))
                    .replace("<checkout>", &crate::workspace::quoted(dir))
                    .replace("<paths>", &conflicted.join(" ")),
                conflicted.join(", ")
            ));
        }
        let mut headed = None;
        for (heading, line) in shown {
            if headed != Some(heading) {
                said.push_str(heading);
                headed = Some(heading);
            }
            said.push_str(&format!("\n    {line}"));
        }
        Some(said)
    }
}

impl EditedDriftMerge {
    /// The report of a carry: each carry with its restore point, its conflicts by
    /// kind, the versions kept only in a restore point, and the hold it stopped on.
    fn describe_carry(&self, repo: &str) -> Option<String> {
        let Self::Carry { carries, held, .. } = self else {
            return None;
        };
        let mut said = Vec::new();
        for carry in carries {
            let k = carry.backup.as_str();
            said.push(format!(
                "the edits were carried onto {} at {}; the files and next-commit versions as \
                 they stood are kept as restore point {k} (`rwv restore-point show {repo} {k}`; everything \
                 back with `rwv restore-point restore {repo} {k} --whole`)",
                carry.branch,
                carry.stands_on.short()
            ));
            for conflict in &carry.conflicts {
                let p = &conflict.path;
                let line = match &conflict.kind {
                    crate::vcs::ConflictKind::Nested => format!("choose the commit for {p}"),
                    crate::vcs::ConflictKind::DeletedByYou => format!(
                        "you deleted {p}; the incoming side changed it (to keep the deletion, \
                         remove it)"
                    ),
                    crate::vcs::ConflictKind::DeletedByIncoming => format!(
                        "the incoming side deleted {p}; you changed it; your version is the \
                         file, and it is also in restore point {k}"
                    ),
                    crate::vcs::ConflictKind::NextCommitOnly => format!(
                        "{p}: the next-commit version is in the conflict; taking the file drops \
                         it (it is also in restore point {k})"
                    ),
                    crate::vcs::ConflictKind::ChangedAfterStop => format!(
                        "{p} changed after the carry stopped, or was left part-written by the \
                         stop; left as a conflict between the carried version and the file as \
                         it stands, both kept{}",
                        carry
                            .finish_backup
                            .as_ref()
                            .map(|k2| format!(" (and in restore point {})", k2.as_str()))
                            .unwrap_or_default()
                    ),
                    crate::vcs::ConflictKind::Binary => {
                        format!("{p}: both sides changed it, and its content does not merge line by line")
                    }
                    crate::vcs::ConflictKind::DeletedBoth => {
                        format!("{p}: both sides removed it, one of them by renaming it")
                    }
                    crate::vcs::ConflictKind::AddedByYou => format!(
                        "{p}: this side added it where the incoming side renamed or removed what \
                         stood there"
                    ),
                    crate::vcs::ConflictKind::AddedByIncoming => format!(
                        "{p}: the incoming side added it where this side renamed or removed what \
                         stood there"
                    ),
                    crate::vcs::ConflictKind::Renamed => format!(
                        "{p}: one side renamed it and the other changed, renamed or removed it"
                    ),
                    crate::vcs::ConflictKind::KindChanged => {
                        format!("{p}: the two sides hold different kinds of thing there")
                    }
                    crate::vcs::ConflictKind::Content | crate::vcs::ConflictKind::AddedBoth => {
                        format!("{p} did not merge")
                    }
                };
                said.push(format!("{line}; resolve it, then mark it resolved"));
            }
            if let Some(words) =
                crate::vcs::said_beside(&carry.vcs_said).filter(|_| !carry.conflicts.is_empty())
            {
                said.push(format!(
                    "what the merge said: {}",
                    words.replace('\n', "\n    ")
                ));
            }
            for kept in &carry.kept_in_backup {
                let (version, flag) = match kept.version {
                    crate::vcs::Version::Working => ("working", ""),
                    crate::vcs::Version::NextCommit => ("next-commit", " --next-commit"),
                };
                let p = &kept.path;
                let conflicted = carry.conflicts.iter().any(|c| &c.path == p);
                said.push(format!(
                    "the {version} version of {p} is kept only in restore point {k}{}; it is shown \
                     by:\n    rwv restore-point show {repo} {k}{flag} -- {p}\nand brought back onto \
                     what stands{} by:\n    rwv restore-point restore {repo} {k} --merge{flag} -- {p}",
                    match kept.derived {
                        true =>
                            ", the branch regenerating this derived file; restoring brings \
                                 back the edited version as an edit",
                        false => "",
                    },
                    match conflicted {
                        true => ", once resolved,",
                        false => "",
                    },
                ));
            }
        }
        if let Some(hold) = held {
            let branch = carries
                .last()
                .map(|c| c.branch.to_string())
                .unwrap_or_default();
            said.push(match hold {
                crate::vcs::Hold::ConflictsBeforeMovingOn { to } => format!(
                    "{branch} moved again, to {}; resolve the conflicts, then run the same \
                     command to carry on",
                    to.short()
                ),
                crate::vcs::Hold::BranchGone => format!(
                    "{branch} no longer exists; create it at {}, then run the same command",
                    carries
                        .last()
                        .map(|c| c.stands_on.short())
                        .unwrap_or_default()
                ),
                crate::vcs::Hold::BranchElsewhere(other) => format!(
                    "{branch} is checked out in {}; take it out of there, then run the same \
                     command",
                    other.display()
                ),
                crate::vcs::Hold::SetBack => format!(
                    "the checkout stands set back, off {branch}; run the same command to carry \
                     its edits"
                ),
            });
        }
        Some(said.join("\n"))
    }
}

/// The edits standing over a moved branch, carried onto its tip under
/// `--merge-edited-drift`.
fn carry_drift(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
) -> Result<EditedDriftMerge, VcsError> {
    abandon_an_unfinishable_refresh(vcs, views, repo)?;
    let brought = views.bring_to(
        vcs,
        repo,
        crate::vcs::BringTo::BranchTip {
            edits: crate::vcs::EditsPolicy::Carry,
        },
        None,
    )?;
    Ok(carry_outcome(brought.edits, &brought.effect))
}

/// A keyless refresh cut short in `repo` whose branch has since moved
/// again can no longer finish; a carry or set-aside, which takes the whole
/// state along, abandons it first, printing the restore point that keeps what it
/// left. One that can still finish is finished.
fn abandon_an_unfinishable_refresh(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
) -> Result<(), VcsError> {
    let now = views.checkout(vcs, repo)?;
    let refresh = now
        .interrupted
        .as_ref()
        .is_some_and(|i| i.key.is_none() && i.operation == crate::vcs::Operation::BringUp);
    if !refresh {
        return Ok(());
    }
    let kept = match views.recover(vcs, repo, crate::vcs::RecoverHow::Resolve) {
        Ok(crate::vcs::Recovered::Finished { kept, .. }) => {
            for backup in &kept {
                eprintln!(
                    "rwv: {}: a refresh cut short there is finished; what it found changed is \
                     kept as restore point {} (`rwv restore-point list`)",
                    repo.display(),
                    backup.backup().name
                );
            }
            return Ok(());
        }
        Ok(_) => return Ok(()),
        Err(VcsError::Refused { refusal, .. }) if refusal.why == crate::vcs::Why::Moved => {
            match views.recover(vcs, repo, crate::vcs::RecoverHow::Abandon)? {
                crate::vcs::Recovered::Abandoned { kept, .. } => kept,
                _ => Vec::new(),
            }
        }
        Err(e) => return Err(e),
    };
    eprintln!(
        "rwv: {}: a refresh cut short there can no longer finish, its branch having moved \
         again, so it is abandoned; the whole state it left is kept as {}",
        repo.display(),
        match kept.is_empty() {
            true => "it stands".to_owned(),
            false => kept
                .iter()
                .map(|w| format!("restore point {}", w.backup().name))
                .collect::<Vec<_>>()
                .join(", "),
        }
    );
    Ok(())
}

fn carry_outcome(edits: crate::vcs::EditsOutcome, effect: &crate::vcs::Effect) -> EditedDriftMerge {
    let record = effect.record_kept().cloned();
    match edits {
        crate::vcs::EditsOutcome::Carried { carries, held } => EditedDriftMerge::Carry {
            carries,
            held,
            record,
        },
        crate::vcs::EditsOutcome::None | crate::vcs::EditsOutcome::SetAside { .. } => {
            EditedDriftMerge::NothingHeld
        }
    }
}

/// Carry each edit in a checkout whose branch moved under it onto the tip
/// it moved to: with `Merge`, the working copy and index are kept as a
/// restore point first, and the VCS merges the edits; with `SetAside`, the VCS sets
/// the edits to the files `reading` found both moved and edited aside. Both
/// first point the checkout at the tip its files hold, so the VCS sees the
/// edits alone; where it then refuses, the checkout stays there, set back.
pub fn merge_edited_drift(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
    reading: &DriftReading,
    resolution: crate::vcs::EditResolution,
) -> Result<EditedDriftMerge, VcsError> {
    let Some(moved_from) = &reading.left else {
        return Ok(EditedDriftMerge::NoMove);
    };
    let held = reading.moved_and_edited();
    if held.is_empty() {
        return Ok(EditedDriftMerge::NothingHeld);
    }
    match resolution {
        crate::vcs::EditResolution::Merge => carry_drift(vcs, views, repo),
        crate::vcs::EditResolution::SetAside => {
            set_aside_drift(vcs, views, repo, moved_from, &held)
        }
    }
}

/// Set the edits on `held` aside in a restore point and bring the checkout to its
/// branch's tip.
fn set_aside_drift(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
    moved_from: &CommitId,
    held: &[String],
) -> Result<EditedDriftMerge, VcsError> {
    abandon_an_unfinishable_refresh(vcs, views, repo)?;
    let brought = views.bring_to(
        vcs,
        repo,
        crate::vcs::BringTo::BranchTip {
            edits: crate::vcs::EditsPolicy::SetAside,
        },
        None,
    )?;
    let set_aside = match &brought.edits {
        crate::vcs::EditsOutcome::SetAside { backup } => Some(backup.as_str().to_owned()),
        _ => None,
    };
    Ok(EditedDriftMerge::Carried {
        backup: None,
        moved_from: moved_from.clone(),
        moved_to: brought
            .view
            .on
            .commit()
            .cloned()
            .unwrap_or_else(|| moved_from.clone()),
        clean: Vec::new(),
        took_incoming: held.to_vec(),
        conflicted: Vec::new(),
        set_aside,
        held: held.to_vec(),
    })
}

/// A keyless set-aside a kill cut short in `repo`, finished by the flag that
/// starts one: `None` where none stands there.
fn finish_an_interrupted_set_aside(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
) -> Option<Result<EditedDriftMerge, VcsError>> {
    let now = views.checkout(vcs, repo).ok()?;
    let interrupted = now.interrupted.as_ref()?;
    if interrupted.key.is_some() || interrupted.operation != crate::vcs::Operation::SetAside {
        return None;
    }
    let from = match &now.standing {
        crate::vcs::Standing::Behind { files_at } => files_at.clone(),
        _ => now.on.commit().cloned()?,
    };
    Some(
        views
            .recover(vcs, repo, crate::vcs::RecoverHow::Resolve)
            .and_then(|recovered| {
                let crate::vcs::Recovered::Finished { view, outcome, .. } = recovered else {
                    return Err(VcsError::Refused {
                        repo: repo.to_path_buf(),
                        refusal: Box::new(crate::vcs::Refusal {
                            why: crate::vcs::Why::Moved,
                            now: None,
                            effect: None,
                        }),
                    });
                };
                let set_aside = match outcome {
                    Some(crate::vcs::EditsOutcome::SetAside { backup }) => {
                        Some(backup.as_str().to_owned())
                    }
                    _ => None,
                };
                Ok(EditedDriftMerge::Carried {
                    backup: None,
                    moved_from: from.clone(),
                    moved_to: view.on.commit().cloned().unwrap_or(from),
                    clean: Vec::new(),
                    took_incoming: Vec::new(),
                    conflicted: Vec::new(),
                    set_aside,
                    held: Vec::new(),
                })
            }),
    )
}

/// [`merge_edited_drift`] resumed in a checkout left set back: every edit
/// standing there is carried, or set aside, onto wherever the branch is now.
pub fn carry_set_back(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
    back: &crate::vcs::SetBack,
    resolution: crate::vcs::EditResolution,
) -> Result<EditedDriftMerge, VcsError> {
    match resolution {
        crate::vcs::EditResolution::Merge => carry_drift(vcs, views, repo),
        crate::vcs::EditResolution::SetAside => {
            let edits = views.checkout(vcs, repo)?.tracked_paths();
            set_aside_drift(vcs, views, repo, &back.at, &edits)
        }
    }
}

/// The `record-drift` and `working-tree-drift` findings one checkout's reading
/// yields: safe-to-fix for what a refresh replaces, live for what it keeps.
pub fn drift_findings(reading: &DriftReading) -> (Vec<RecordDriftKind>, Vec<WorkingTreeDriftKind>) {
    let mut index = Vec::new();
    let mut working_tree = Vec::new();
    if reading.is_refreshable() {
        index.push(RecordDriftKind::SafeToFix);
    }
    if !reading.stale_files().is_empty() {
        working_tree.push(WorkingTreeDriftKind::SafeToFix);
    }
    if reading.kept().any(|p| p.index != Holds::Head) {
        index.push(RecordDriftKind::LiveRecorded);
    }
    if reading.kept().any(|p| p.file != Holds::Head) {
        working_tree.push(WorkingTreeDriftKind::LiveEdits);
    }
    (index, working_tree)
}

// ---------------------------------------------------------------------------
// Canonical-clone presence detection
// ---------------------------------------------------------------------------

/// Detect whether a git worktree at `repo` has its canonical clone missing.
///
/// In a `git worktree add` checkout, the `.git` entry inside the directory is
/// a *text file* (not a directory) whose content is a single line of the form:
/// `gitdir: /abs/path/to/canonical/.git/worktrees/<name>`
///
/// The canonical clone directory is the parent of the `.git` directory
/// referenced in that `gitdir:` line. When a primary clone is removed out-of-
/// band the `.git` worktrees sub-entry and the entire canonical `.git` tree go
/// with it — git commands in the linked worktree then fail.
///
/// Returns `Some(canonical_dir)` when the worktree is a linked worktree (`.git`
/// is a file, not a directory) **and** the canonical directory is absent.
/// Returns `None` when:
/// - `.git` is a directory (this is the canonical clone itself — not a worktree)
/// - the `gitdir:` target's clone exists on disk (normal case)
/// - the `gitdir:` line cannot be parsed (defensive: caller should not skip
///   drift classification for unknowns)
///
/// The reported path names the repo directory rather than its store, so it
/// matches DanglingReference's repair target.
pub fn worktree_canonical_clone_missing(repo: &Path) -> Option<PathBuf> {
    let canonical = crate::git::linked_clone_dir(repo)?;
    if canonical.exists() {
        None
    } else {
        Some(canonical.to_path_buf())
    }
}

/// Execute `rwv doctor --locked` for the current workspace context.
///
/// Compares each repo's HEAD SHA against its `rwv.lock` entry. Outputs per-repo
/// status to stdout. Returns `Ok(true)` if any repo's tip differs from its lock
/// entry (exit 1), `Ok(false)` if all match (exit 0).
///
/// Total over the **raw** lock, which is what separates it from the pipeline's
/// [`CheckViolation::Pin`] rather than making it a second spelling of it:
/// an entry whose repo is absent from disk gets a verdict here and is
/// unreachable there, because [`crate::manifest::LockFile::resolve_versions`]
/// drops it and [`find_violations`] has no disk to re-read. Where both surfaces
/// do see an entry they must name the same two revisions in the same spelling —
/// pinned in `tests/doctor/lock_totality_agreement_test.rs`, which is also the only
/// coverage of the divergence.
///
/// `ctx` is the already-resolved invocation context (with `--project` baked
/// in when passed). Handlers must not re-resolve.
pub fn run_check_locked(ctx: &crate::workspace::WorkspaceContext) -> anyhow::Result<Verdict> {
    let views = &crate::views::Views::new();
    use crate::manifest::Project;
    use crate::vcs::vcs_for;
    use crate::workspace::Checkout;

    let workspace_dir = ctx.active_path().to_path_buf();

    let project_names: Vec<ProjectName> = match &ctx.checkout {
        Checkout::Primary { project: Some(p) } => vec![p.clone()],
        Checkout::Workweave { project, .. } => vec![project.clone()],
        Checkout::Primary { project: None } => crate::workspace::discover_projects(&workspace_dir),
    };

    let mut any_drift = false;

    for pname in &project_names {
        let project_dir = project_dir(&workspace_dir, pname);
        let project = match Project::from_dir(&project_dir, pname.clone()) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("{}", crate::manifest::unreadable_project_warning(pname, &e));
                continue;
            }
        };

        let raw_lock = match project.lock {
            Some(l) => l,
            None => continue,
        };

        // Resolve lock entries against on-disk repos. Repos whose revision
        // can't be resolved (unknown tag/branch) come back in `failures`
        // along with the raw string, so we can report them with a distinct
        // "unknown revision" message. The raw lock is iterated below so
        // that "missing on disk" entries (which are silently dropped by
        // `resolve_versions`) still get a diagnostic.
        let raw_entries = raw_lock.repo_map().clone();
        let (resolved, failures) = raw_lock.resolve_versions(views, &workspace_dir);
        let unresolved: std::collections::BTreeMap<RepoPath, CommitId> = failures
            .into_iter()
            .map(|(path, raw, _)| (path, raw))
            .collect();

        for (repo_path, raw_entry) in &raw_entries {
            let vcs = vcs_for(raw_entry.vcs_type);
            let repo_abs = workspace_dir.join(repo_path.as_path());

            let actual = match views.head(&*vcs, &repo_abs) {
                Ok(rev) => rev,
                Err(_) => {
                    outln!(
                        "{repo_path}: missing on disk (lock pins {}); run `rwv update` to \
                         materialize it",
                        raw_entry.version.short()
                    );
                    any_drift = true;
                    continue;
                }
            };

            if let Some(raw_rev) = unresolved.get(repo_path) {
                outln!(
                    "{repo_path}: lock pins unknown revision {}",
                    raw_rev.short()
                );
                any_drift = true;
                continue;
            }

            let Some(resolved_entry) = resolved.get_entry(repo_path) else {
                // Resolve dropped this entry without surfacing it as a
                // failure — shouldn't happen for an on-disk repo with a
                // valid rev, but stay defensive.
                continue;
            };

            if actual == resolved_entry.version {
                outln!("{repo_path}: ok");
            } else {
                outln!(
                    "{repo_path}: tip {} ≠ lock {}",
                    actual.short_display(),
                    resolved_entry.version.short_display()
                );
                any_drift = true;
            }
        }
    }

    Ok(if any_drift {
        Verdict::Fail
    } else {
        Verdict::Pass
    })
}

/// List the root this run stands in where its marker and its project checkout
/// now agree and the index does not: a repair above can be what makes the
/// checkout a worktree of the project clone again, which the reconcile ahead
/// of the run could not yet see.
fn relist_this_root(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    fix_errors: &mut FixErrors,
) {
    match crate::workspace::disagreement_at(views, ctx.active_path()) {
        Ok(None) => {}
        Ok(Some(disagreement)) => match disagreement.apply() {
            Ok(line) => outln!("[fixed] core: recorded the workweave this run stands in: {line}"),
            Err(e) => fix_errors.push(crate::integration::IssueMessage::failed(
                disagreement.what(),
                &e,
            )),
        },
        Err(e) => fix_errors.push(crate::integration::IssueMessage::failed(
            format!(
                "could not read the records of {}",
                ctx.active_path().display()
            ),
            &e,
        )),
    }
}

/// Remove the keys each `rwv.toml` of this workspace does not take, where
/// `--drop-unknown-keys` consents, before the world is loaded, so the repairs
/// that read a project see it in the same run. A removal withheld or failed
/// here is left for the `unparseable-project` finding's arm, which reports
/// why.
fn drop_unknown_keys_before_load(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    project_scope: Option<&ProjectName>,
    dropping_unknown_keys: Option<crate::cli::consent::DropUnknownKeysConsent>,
) {
    let Some(consent) = dropping_unknown_keys else {
        return;
    };
    let vcs = crate::vcs::project_vcs();
    for project in crate::workspace::discover_projects(ctx.active_path()) {
        if project_scope.is_some_and(|scope| scope != &project) {
            continue;
        }
        let manifest_path = project_dir(ctx.active_path(), &project).join(Manifest::FILE_NAME);
        let _ = remove_unknown_keys(vcs.as_ref(), views, &project, &manifest_path, consent);
    }
}

/// Remove the keys `manifest_path` does not take, announcing it and the
/// restore point kept; `Ok(false)` where there were none to remove, `Err` with why
/// a removal was withheld or failed.
fn remove_unknown_keys(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    manifest_path: &Path,
    _consent: crate::cli::consent::DropUnknownKeysConsent,
) -> Result<bool, String> {
    let Ok(text) = std::fs::read_to_string(manifest_path) else {
        return Ok(false);
    };
    if Manifest::from_toml_str(&text).is_ok() {
        return Ok(false);
    }
    let Some((_, keys)) = crate::manifest::drop_unknown_keys(&text) else {
        return Ok(false);
    };
    match fix_unknown_manifest_keys(vcs, views, manifest_path, &keys) {
        Ok(ManifestFix::Rewritten { committed, kept }) => {
            let named: Vec<String> = keys.iter().map(|key| key.spelled()).collect();
            let kept = kept
                .map(|name| format!(", the checkout kept as restore point {name}"))
                .unwrap_or_default();
            let commit = match committed {
                true => ", committing only that",
                false => "",
            };
            outln!(
                "[fixed] core: {project}: removed {} rwv.toml does not take{commit}{kept}",
                named.join(", ")
            );
            for setter in keys.iter().filter_map(|key| key.setter()) {
                outln!("  write what was meant: {setter}");
            }
            Ok(true)
        }
        Ok(ManifestFix::Withheld(reason)) => Err(reason),
        Err(e) => Err(format!("{e:#}")),
    }
}

/// `--fix` arms that repair the workspace rather than a collected finding.
///
/// They run before [`collect_doctor_violations`], which is what lets a
/// repaired workspace report as healthy instead of surfacing both `[fixed]`
/// and the warning it just resolved.
///
/// Every arm reads state the workspace holds in exactly one place — the
/// workweave index lives only in primary — so they take `primary_path()` and
/// ignore which weave invoked doctor. Arms repairing per-weave state must take
/// `active_path()` instead.
///
/// This pass runs before collection and names no [`CheckViolation`], so the
/// runtime disposition gate in [`apply_finding_repairs`] never sees it. What
/// holds it to the register instead is the `[fixed]` announcement each arm
/// prints: tests/doctor/doctor_fix_authority_test.rs binds every announcement to a
/// finding the register marks Auto or Consented, so an arm added here for a
/// report-only finding is a red test rather than dead code.
fn apply_workspace_repairs(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    world: &DoctorWorld,
    kind_filter: Option<&KindFilter>,
    fix_errors: &mut FixErrors,
) {
    let project_vcs = crate::vcs::project_vcs();
    let vcs = project_vcs.as_ref();
    let repairs = |kind| repairs(kind_filter, kind);

    match primary_pointer(ctx.primary_path()) {
        Some(PointerContent::Selects(active_name))
            if !project_dir(ctx.primary_path(), &active_name).is_dir()
                && repairs(ViolationKind::DanglingActiveProject) =>
        {
            match crate::workspace::clear_active_project(ctx.primary_path()) {
                Ok(()) => outln!(
                    "[fixed] core: cleared `.rwv-active` (was pointing at missing project `{}`)",
                    active_name
                ),
                Err(e) => fix_errors.push(crate::integration::IssueMessage::failed(
                    format!("dangling-active-project fix failed for `{}`", active_name),
                    &e,
                )),
            }
        }
        Some(PointerContent::Unreadable { path, .. })
            if repairs(ViolationKind::UnreadableActiveProject) =>
        {
            match crate::workspace::clear_active_project(ctx.primary_path()) {
                Ok(()) => outln!(
                    "[fixed] core: removed {} (it named no project rwv can select)",
                    path
                ),
                Err(e) => fix_errors.push(crate::integration::IssueMessage::failed(
                    format!("unreadable-active-project fix failed for {}", path),
                    &e,
                )),
            }
        }
        Some(PointerContent::Selects(_) | PointerContent::Unreadable { .. }) | None => {}
    }

    // Only the registered-workweave arm is repairable — see
    // `WeaveRootIdentityConflictKind` for why the split is not symmetric.
    let identity_conflicts = if repairs(ViolationKind::WeaveRootIdentityConflict) {
        scan_weave_root_identity(ctx.primary_path(), ctx.active_path(), &world.reach)
    } else {
        Vec::new()
    };
    for v in identity_conflicts {
        if let CheckViolation::WeaveRootIdentityConflict {
            root,
            sub_kind:
                WeaveRootIdentityConflictKind::RegisteredWorkweave {
                    project,
                    workweave_name,
                },
            ..
        } = &v
        {
            match crate::workspace::clear_active_project(root) {
                Ok(()) => outln!(
                    "[fixed] core: deleted `.rwv-active` at {} \
                     (redundant with the `.rwv-workweave` marker of registered workweave \
                     `{workweave_name}` in project `{project}`; the marker is unchanged)",
                    root.display()
                ),
                Err(e) => fix_errors.push(crate::integration::IssueMessage::failed(
                    format!(
                        "weave-root-identity-conflict fix failed for {}",
                        root.display()
                    ),
                    &e,
                )),
            }
        }
    }

    let driver_projects = if repairs(ViolationKind::MissingLockMergeDriver) {
        world.input.projects.as_slice()
    } else {
        &[]
    };
    for project in driver_projects {
        let project_repo = project_dir(&world.workspace_dir, &project.name);
        if !project_repo.is_dir()
            || !crate::lock_driver::driver_state(vcs, views, &project_repo)
                .is_ok_and(|s| s.is_some())
        {
            continue;
        }
        match crate::lock_driver::set_up(
            vcs,
            views,
            &project_repo,
            crate::lock_driver::SetUp {
                standing: crate::vcs::LockDriverPart::Absent,
                declaring: true,
            },
        ) {
            Ok(migrated) => {
                if migrated.outranked.is_empty() {
                    if migrated.committed {
                        outln!(
                            "[fixed] core: set up the lock merge driver's attribute line in {}, \
                             committing only that",
                            project.name
                        );
                    } else if migrated.declared {
                        outln!(
                            "[fixed] core: wrote the lock merge driver's attribute line in {}",
                            project.name
                        );
                    }
                    if migrated.defined {
                        outln!(
                            "[fixed] core: defined the lock merge driver in {}'s config",
                            project.name
                        );
                    }
                }
                if let Some(why) = migrated.withheld {
                    fix_errors.push(format!(
                        "{}: the lock merge driver's attribute line was not migrated: {why}",
                        project.name
                    ));
                }
                for why in migrated.outranked {
                    fix_errors.push(format!("{}: {why}", project.name));
                }
            }
            Err(e) => fix_errors.push(crate::integration::IssueMessage::failed(
                format!("{}: failed to set up the lock merge driver", project.name),
                &e,
            )),
        }
    }
}

/// `--fix` arms that act on a collected finding rather than on the workspace.
///
/// A repaired finding is dropped from the returned vector so the operator is
/// never shown both `[fixed]` and the warning it resolved. A repair that
/// errored is dropped too — the error itself is the report.
///
/// Nothing here can act on a finding [`CheckViolation::fix_disposition`] calls
/// report-only, so the register can narrow what this repairs but never widen
/// it.
/// What an unreadable claim holds, as a report prints it: trimmed, invalid
/// UTF-8 replaced, and cut short where it runs long.
fn unreadable_claim_text(seen: &[u8]) -> String {
    const SHOWN: usize = 120;
    let text = String::from_utf8_lossy(seen);
    let text = text.trim();
    match text.char_indices().nth(SHOWN) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None if text.is_empty() => "nothing".to_owned(),
        None => text.to_owned(),
    }
}

/// Files both moved and edited, as `--fix` meets them: whether it may merge
/// them, the checkouts it wrote nothing to, and whether any held such a file.
struct HeldDrift {
    resolving: crate::cli::consent::EditedDriftConsents,
    taking: Option<crate::cli::consent::TakeFilesAsEditsConsent>,
    refused: crate::diagnosis::Report,
    abandoning: Option<crate::cli::consent::AbandonInterruptedConsent>,
    dropping_unknown_keys: Option<crate::cli::consent::DropUnknownKeysConsent>,
    dropping_unrecognized_refs: Option<crate::cli::consent::DropUnrecognizedRefsConsent>,
    engaged: std::collections::HashSet<crate::path_spelling::CanonicalPath>,
    unread: bool,
    /// Whether this run refreshed a checkout's drift, which is where a held
    /// checkout whose in-the-way paths were moved aside ends up.
    refreshed: bool,
    homes: Homes,
}

impl HeldDrift {
    fn resolution_at(&self, dir: &Path) -> Option<crate::vcs::EditResolution> {
        self.resolving.resolution_at(dir)
    }
}

/// Where the command runs, and the workspace each scanned checkout is in.
#[derive(Default)]
struct Homes {
    here: std::path::PathBuf,
    primary: std::path::PathBuf,
    workweaves: std::collections::HashMap<WorkweaveId, std::path::PathBuf>,
}

impl Homes {
    /// The workspace a checkout keyed by `workweave` is in, where that is
    /// not the one the command runs in.
    fn elsewhere(&self, workweave: &Option<WorkweaveId>) -> Option<&std::path::Path> {
        let home = match workweave {
            Some(ww) => self.workweaves.get(ww)?,
            None => &self.primary,
        };
        let same = crate::path_spelling::CanonicalPath::of(home)
            == crate::path_spelling::CanonicalPath::of(&self.here);
        (!same).then_some(home.as_path())
    }
}

/// The checkouts `--fix` writes nothing to for their edits' sake, judged
/// into `held.refused`: a checkout left set back, and files both moved and
/// edited, which are carried on where `held.resolving` consents and the
/// checkout is in the workspace the command runs in, and judged otherwise;
/// `merged` holds the checkouts carried on.
struct HeldPass {
    held: std::collections::HashSet<std::path::PathBuf>,
    merged: std::collections::HashSet<std::path::PathBuf>,
}

fn settle_held_drift(
    backends: &Backends,
    views: &crate::views::Views,
    violations: &[CheckViolation],
    repo_locations: &std::collections::HashMap<(Option<WorkweaveId>, RepoPath), std::path::PathBuf>,
    held: &mut HeldDrift,
    fix_errors: &mut FixErrors,
) -> HeldPass {
    let location_of = |workweave: &Option<WorkweaveId>, repo: &RepoPath| match workweave {
        Some(ww) => format!("{ww}/{repo}"),
        None => format!("{repo}"),
    };
    let mut held_checkouts = std::collections::HashSet::new();
    let mut merged_checkouts = std::collections::HashSet::new();
    let mut drifted: Vec<(String, Option<WorkweaveId>, std::path::PathBuf)> = Vec::new();
    for v in violations {
        if let CheckViolation::RecordDrift {
            workweave, repo, ..
        }
        | CheckViolation::WorkingTreeDrift {
            workweave, repo, ..
        } = v
        {
            if let Some(repo_abs) = repo_locations.get(&(workweave.clone(), repo.clone())) {
                if !drifted.iter().any(|(_, _, at)| at == repo_abs) {
                    drifted.push((
                        location_of(workweave, repo),
                        workweave.clone(),
                        repo_abs.clone(),
                    ));
                }
            }
        }
    }
    let mut engaged: std::collections::HashSet<crate::path_spelling::CanonicalPath> =
        std::collections::HashSet::new();
    let mut unread = false;
    let mut locations: Vec<(String, Option<WorkweaveId>, std::path::PathBuf)> = repo_locations
        .iter()
        .map(|((workweave, repo), at)| {
            (location_of(workweave, repo), workweave.clone(), at.clone())
        })
        .collect();
    locations.sort();
    let mut carried = |location: &str,
                       repo_abs: &std::path::Path,
                       outcome: Result<EditedDriftMerge, crate::cause::Cause>,
                       fix_errors: &mut FixErrors|
     -> bool {
        let vcs = &*backends.at(repo_abs);
        let repo_name = repo_locations
            .iter()
            .find(|(_, at)| at.as_path() == repo_abs)
            .map(|((_, repo), _)| repo.to_string())
            .unwrap_or_else(|| location.to_owned());
        match outcome {
            Ok(EditedDriftMerge::NoMove | EditedDriftMerge::NothingHeld) => true,
            Ok(EditedDriftMerge::Carry {
                carries,
                held: Some(hold),
                record,
            }) => {
                let outcome = EditedDriftMerge::Carry {
                    carries,
                    held: Some(hold),
                    record,
                };
                if let Some(said) = outcome.describe_carry(&repo_name) {
                    outln!("rwv doctor: {location}: {said}");
                }
                false
            }
            Ok(EditedDriftMerge::Carry {
                carries,
                held: None,
                record,
            }) => {
                let outcome = EditedDriftMerge::Carry {
                    carries,
                    held: None,
                    record: record.clone(),
                };
                if let Some(said) = outcome.describe_carry(&repo_name) {
                    outln!("[fixed] core: drift in {location}: {said}");
                }
                if let Some(key) = record {
                    if let Err(e) =
                        views.release(vcs, repo_abs, &key, crate::vcs::RecordRelease::All)
                    {
                        fix_errors.push(format!("{location}: the carry's report was printed and its record stays: {e:#}"));
                    }
                }
                merged_checkouts.insert(repo_abs.to_path_buf());
                true
            }
            Ok(outcome) => {
                if let Some(said) = outcome.describe_carried(vcs, repo_abs, &repo_name) {
                    outln!("[fixed] core: drift in {location}: {said}");
                }
                merged_checkouts.insert(repo_abs.to_path_buf());
                true
            }
            Err(e) => {
                fix_errors.push(crate::integration::IssueMessage::failed(
                    format!("{location}: merging edited drift failed"),
                    &e,
                ));
                false
            }
        }
    };
    for (location, workweave, repo_abs) in &locations {
        let vcs = &*backends.at(repo_abs);
        if views.handle(vcs, repo_abs).is_err() {
            continue;
        }
        if let Some((key, edits)) = unprinted_carry(vcs, views, repo_abs) {
            let outcome = carry_outcome(edits, &crate::vcs::Effect::none());
            let repo_name = repo_locations
                .iter()
                .find(|(_, at)| at.as_path() == repo_abs.as_path())
                .map(|((_, repo), _)| repo.to_string())
                .unwrap_or_else(|| location.clone());
            if let Some(said) = outcome.describe_carry(&repo_name) {
                outln!("[fixed] core: drift in {location}: {said}");
            }
            if let Err(e) = views.release(vcs, repo_abs, &key, crate::vcs::RecordRelease::All) {
                fix_errors.push(format!(
                    "{location}: the carry's report was printed and its record stays: {e:#}"
                ));
            }
            if held.resolution_at(repo_abs) == Some(crate::vcs::EditResolution::Merge) {
                engaged.insert(crate::path_spelling::CanonicalPath::of(repo_abs));
            }
        }
        if crate::vcs::carry_held(vcs, views, repo_abs)
            && held.resolution_at(repo_abs) == Some(crate::vcs::EditResolution::Merge)
            && held.homes.elsewhere(workweave).is_none()
        {
            engaged.insert(crate::path_spelling::CanonicalPath::of(repo_abs));
            let outcome = match views.resume(vcs, repo_abs) {
                Ok(crate::vcs::Resumed::Carry(brought)) => {
                    Ok(carry_outcome(brought.edits, &brought.effect))
                }
                Ok(crate::vcs::Resumed::Integration(_)) => Err(VcsError::unreadable(
                    repo_abs.clone(),
                    "a carry's stop resumed as an integration",
                )),
                Err(e) => Err(e),
            };
            if !carried(
                location,
                repo_abs,
                outcome.map_err(crate::cause::Cause::from),
                fix_errors,
            ) {
                held_checkouts.insert(repo_abs.clone());
            }
            continue;
        }
        if crate::vcs::carry_interrupted(vcs, views, repo_abs) {
            held_checkouts.insert(repo_abs.clone());
            if held.resolution_at(repo_abs) != Some(crate::vcs::EditResolution::Merge)
                || held.homes.elsewhere(workweave).is_some()
            {
                held.refused.add(
                    crate::diagnosis::interrupted_carry(vcs, views, location, repo_abs)
                        .checkout(repo_abs)
                        .judge(vcs),
                );
                continue;
            }
            engaged.insert(crate::path_spelling::CanonicalPath::of(repo_abs));
            let outcome = match views.recover(vcs, repo_abs, crate::vcs::RecoverHow::Resolve) {
                Ok(crate::vcs::Recovered::Finished {
                    outcome: Some(edits),
                    effect,
                    ..
                }) => Ok(carry_outcome(edits, &effect)),
                Ok(crate::vcs::Recovered::NothingWritten { .. }) => {
                    match read_drift(vcs, views, repo_abs) {
                        Ok(reading) => self::merge_edited_drift(
                            vcs,
                            views,
                            repo_abs,
                            &reading,
                            crate::vcs::EditResolution::Merge,
                        )
                        .map_err(crate::cause::Cause::from),
                        Err(e) => Err(e),
                    }
                }
                Ok(crate::vcs::Recovered::LeftStopped { .. }) => {
                    match crate::vcs::set_back_in(vcs, views, repo_abs) {
                        Ok(Some(back)) => carry_set_back(
                            vcs,
                            views,
                            repo_abs,
                            &back,
                            crate::vcs::EditResolution::Merge,
                        )
                        .map_err(crate::cause::Cause::from),
                        Ok(None) => Ok(EditedDriftMerge::NothingHeld),
                        Err(e) => Err(crate::cause::Cause::from(e)),
                    }
                }
                Ok(_) => Ok(EditedDriftMerge::NothingHeld),
                Err(e) => Err(crate::cause::Cause::from(e)),
            };
            if carried(location, repo_abs, outcome, fix_errors) {
                held_checkouts.remove(repo_abs);
            }
            continue;
        }
        let back = match crate::vcs::set_back_in(vcs, views, repo_abs) {
            Ok(Some(back)) => back,
            Ok(None) => continue,
            Err(e) => {
                fix_errors.push(crate::integration::IssueMessage::failed(
                    format!("{location}: its checkout's commit could not be read"),
                    &e,
                ));
                held_checkouts.insert(repo_abs.clone());
                continue;
            }
        };
        held_checkouts.insert(repo_abs.clone());
        let elsewhere = held
            .homes
            .elsewhere(workweave)
            .map(std::path::Path::to_path_buf);
        let judged = || {
            let judging =
                crate::diagnosis::set_back(vcs, views, location, repo_abs, &back, None, None)
                    .checkout(repo_abs);
            match &elsewhere {
                Some(home) => judging.elsewhere(home),
                None => judging,
            }
        };
        if held.resolution_at(repo_abs).is_some() {
            engaged.insert(crate::path_spelling::CanonicalPath::of(repo_abs));
        }
        let edits = views
            .checkout(vcs, repo_abs)
            .map(|view| view.tracked_paths())
            .unwrap_or_default();
        let carries = !crate::diagnosis::carried_over(vcs, views, repo_abs, &back, &edits)
            .is_ok_and(|uncompared| uncompared.is_empty());
        let Some(resolution) = held
            .resolution_at(repo_abs)
            .filter(|_| elsewhere.is_none() && !carries)
        else {
            held.refused.add(judged().judge(vcs));
            continue;
        };
        let outcome = carry_set_back(vcs, views, repo_abs, &back, resolution);
        if cut_short(&outcome) {
            held.refused.add(
                crate::diagnosis::interrupted_carry(vcs, views, location, repo_abs)
                    .checkout(repo_abs)
                    .judge(vcs),
            );
            continue;
        }
        let judged_instead = match &outcome {
            Err(VcsError::Refused { refusal, .. }) => matches!(
                refusal.why,
                crate::vcs::Why::HeldBy(_)
                    | crate::vcs::Why::Moved
                    | crate::vcs::Why::Busy(_)
                    | crate::vcs::Why::EditsHeld(_)
            ),
            Err(e) if e.in_the_way().is_some() => true,
            _ => false,
        };
        if judged_instead {
            held.refused.add(judged().judge(vcs));
            continue;
        }
        if carried(
            location,
            repo_abs,
            outcome.map_err(crate::cause::Cause::from),
            fix_errors,
        ) {
            held_checkouts.remove(repo_abs);
        }
    }
    for (location, _, repo_abs) in &locations {
        if held.resolution_at(repo_abs) != Some(crate::vcs::EditResolution::SetAside) {
            continue;
        }
        if let Some(outcome) =
            finish_an_interrupted_set_aside(&*backends.at(repo_abs), views, repo_abs)
        {
            engaged.insert(crate::path_spelling::CanonicalPath::of(repo_abs));
            if !carried(
                location,
                repo_abs,
                outcome.map_err(crate::cause::Cause::from),
                fix_errors,
            ) {
                held_checkouts.insert(repo_abs.clone());
            }
        }
    }
    for (location, workweave, repo_abs) in &drifted {
        let vcs = &*backends.at(repo_abs);
        if held_checkouts.contains(repo_abs) {
            continue;
        }
        let reading = match read_drift(vcs, views, repo_abs) {
            Ok(reading) if !reading.moved_and_edited().is_empty() => reading,
            Ok(_) => continue,
            Err(e) => {
                unread = true;
                fix_errors.push(crate::integration::IssueMessage::failed(
                    format!("{location}: drift could not be read"),
                    &e,
                ));
                continue;
            }
        };
        held_checkouts.insert(repo_abs.clone());
        let elsewhere = held
            .homes
            .elsewhere(workweave)
            .map(std::path::Path::to_path_buf);
        let place = |judging: crate::diagnosis::Judging| match &elsewhere {
            Some(home) => judging.elsewhere(home),
            None => judging,
        };
        if views
            .checkout(vcs, repo_abs)
            .map(|view| view.unresolved_paths())
            .is_ok_and(|u| !u.is_empty())
        {
            held.refused.add(crate::diagnosis::judge_unresolved(
                vcs,
                views,
                location,
                repo_abs,
                elsewhere.as_deref(),
            ));
            continue;
        }
        let judging =
            crate::diagnosis::held(vcs, views, location, repo_abs, &reading).checkout(repo_abs);
        let carries = !reading.in_the_way(repo_abs).is_empty()
            || !views
                .uncompared(vcs, repo_abs, &reading.moved_and_edited())
                .is_ok_and(|uncompared| uncompared.is_empty());
        if held.resolution_at(repo_abs).is_some() {
            engaged.insert(crate::path_spelling::CanonicalPath::of(repo_abs));
        }
        let Some(resolution) = held
            .resolution_at(repo_abs)
            .filter(|_| elsewhere.is_none() && !carries)
        else {
            held.refused.add(place(judging).judge(vcs));
            continue;
        };
        let outcome = self::merge_edited_drift(vcs, views, repo_abs, &reading, resolution);
        if cut_short(&outcome) {
            held.refused.add(
                crate::diagnosis::interrupted_carry(vcs, views, location, repo_abs)
                    .checkout(repo_abs)
                    .judge(vcs),
            );
            continue;
        }
        if carried(
            location,
            repo_abs,
            outcome.map_err(crate::cause::Cause::from),
            fix_errors,
        ) {
            held_checkouts.remove(repo_abs);
        }
    }
    held.engaged = engaged;
    held.unread = unread;
    HeldPass {
        held: held_checkouts,
        merged: merged_checkouts,
    }
}

/// Record that the files of each unrecorded checkout in this workspace stand
/// on its branch's tip, so every difference reads as an edit, and name the
/// checkouts recorded.
fn record_unrecorded(
    backends: &Backends,
    views: &crate::views::Views,
    unrecorded: &[UnrecordedCheckout],
    taking: &crate::cli::consent::TakeFilesAsEditsConsent,
    homes: &Homes,
    kind_filter: Option<&KindFilter>,
    fix_errors: &mut FixErrors,
) -> std::collections::HashSet<std::path::PathBuf> {
    let mut recorded = std::collections::HashSet::new();
    for checkout in unrecorded {
        let location = match &checkout.workweave {
            Some(ww) => format!("{ww}/{}", checkout.repo),
            None => checkout.repo.to_string(),
        };
        if homes.elsewhere(&checkout.workweave).is_some() || !taking.checkouts().names(&checkout.at)
        {
            continue;
        }
        if kind_filter.is_some_and(|filter| !filter.admits_issue(&checkout.issue())) {
            continue;
        }
        let vcs = &*backends.at(&checkout.at);
        match views.bring_to(
            vcs,
            &checkout.at,
            crate::vcs::BringTo::TakeFilesAsEdits,
            None,
        ) {
            Ok(_) => {
                outln!(
                    "[fixed] core: {location}: recorded that its files stand on its branch's \
                     tip; every difference from it reads as an edit"
                );
                recorded.insert(checkout.at.clone());
            }
            Err(e) => fix_errors.push(crate::integration::IssueMessage::failed(
                format!("{location}: recording its files as edits failed"),
                &e,
            )),
        }
    }
    recorded
}

/// The record of a stop the checkout at `dir` holds and no longer stands at:
/// the checkout's view reads no stop while its record names one.
fn ended_outside_record(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    dir: &Path,
) -> Option<crate::vcs::RecordKey> {
    let here = crate::path_spelling::CanonicalPath::of(dir);
    let key = views
        .store(vcs, dir)
        .ok()?
        .kept
        .records
        .iter()
        .find(|key| {
            matches!(key, crate::vcs::RecordKey::Checkout { dir, .. } if here.same_directory(dir))
        })?
        .clone();
    let view = views.checkout(vcs, dir).ok()?;
    if view.interrupted.is_some() || view.stopped.is_some() {
        return None;
    }
    views.record(vcs, dir, &key).ok()??.stop.map(|_| key)
}
/// A carry's outcome its checkout's record holds and no verb has printed:
/// the call ended, and the process died before its report.
fn unprinted_carry(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    dir: &Path,
) -> Option<(crate::vcs::RecordKey, crate::vcs::EditsOutcome)> {
    let here = crate::path_spelling::CanonicalPath::of(dir);
    let key = views
        .store(vcs, dir)
        .ok()?
        .kept
        .records
        .iter()
        .find(|key| {
            matches!(key, crate::vcs::RecordKey::Checkout { dir, .. } if here.same_directory(dir))
        })?
        .clone();
    if views.checkout(vcs, dir).ok()?.interrupted.is_some() {
        return None;
    }
    match views.record(vcs, dir, &key).ok()?? {
        crate::vcs::OpRecord {
            stop: None,
            done:
                Some(crate::vcs::Outcome::Brought {
                    edits: edits @ crate::vcs::EditsOutcome::Carried { .. },
                    ..
                }),
            ..
        } => Some((key, edits)),
        _ => None,
    }
}

/// Whether a carry stopped part-way, its marker left for a finish or a
/// walk-away.
fn cut_short(outcome: &Result<EditedDriftMerge, VcsError>) -> bool {
    matches!(
        outcome,
        Err(VcsError::Refused { refusal, .. }) if refusal.why == crate::vcs::Why::Interrupted
    )
}

/// `violations` without the drift findings of a checkout the pass held,
/// which its refusal names instead, and with a merged checkout's drift
/// findings read again.
fn drift_findings_standing(
    backends: &Backends,
    views: &crate::views::Views,
    violations: Vec<CheckViolation>,
    repo_locations: &std::collections::HashMap<(Option<WorkweaveId>, RepoPath), std::path::PathBuf>,
    pass: &HeldPass,
) -> Vec<CheckViolation> {
    let after_merge: std::collections::HashMap<
        std::path::PathBuf,
        (Vec<RecordDriftKind>, Vec<WorkingTreeDriftKind>),
    > = pass
        .merged
        .iter()
        .map(|at| {
            let vcs = &*backends.at(at);
            let conflicted = views
                .checkout(vcs, at)
                .map(|view| view.unresolved_paths())
                .is_ok_and(|u| !u.is_empty());
            (
                at.clone(),
                read_drift(vcs, views, at)
                    .ok()
                    .filter(|_| !conflicted)
                    .map(|reading| drift_findings(&reading))
                    .unwrap_or_default(),
            )
        })
        .collect();
    let standing = |workweave: &Option<WorkweaveId>, repo: &RepoPath| {
        let at = repo_locations.get(&(workweave.clone(), repo.clone()));
        (
            at.is_some_and(|at| pass.held.contains(at)),
            at.and_then(|at| after_merge.get(at)),
        )
    };
    violations
        .into_iter()
        .filter(|v| match v {
            CheckViolation::RecordDrift {
                workweave,
                repo,
                kind,
                ..
            } => match standing(workweave, repo) {
                (true, _) => false,
                (_, Some((index, _))) => index.contains(kind),
                _ => true,
            },
            CheckViolation::WorkingTreeDrift {
                workweave,
                repo,
                kind,
                ..
            } => match standing(workweave, repo) {
                (true, _) => false,
                (_, Some((_, files))) => files.contains(kind),
                _ => true,
            },
            _ => true,
        })
        .collect()
}

/// The short claims of the store `repo` draws from and of the project
/// directory `repo` may be, whose holders this host cannot check.
fn unreachable_claim_findings(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
    reported: &mut std::collections::HashSet<(PathBuf, String)>,
) -> Vec<CheckViolation> {
    use crate::state_file::StateFile;
    let mut files = vec![StateFile::OwnedDigestsClaim.in_dir(repo).reported()];
    if let Some(store) = views
        .store_handle(vcs, repo)
        .ok()
        .map(|store| store.shared_dir().to_path_buf())
    {
        if reported.insert((store.clone(), "short-claims".to_owned())) {
            files.push(StateFile::FetchClaim.in_dir(&store).reported());
            files.push(StateFile::IndexClaim.in_dir(&store).reported());
        }
    }
    files
        .into_iter()
        .filter_map(|file| {
            crate::liveness::unreachable_holder(&file)
                .map(|held_by| CheckViolation::ClaimHolderUnreachable { file, held_by })
        })
        .collect()
}

/// Each create or remove of a checkout linked to the store `repo` draws
/// from that stopped part way with no live holder, once per store.
fn interrupted_checkout_writes(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    primary: &Path,
    repo: &Path,
    reported: &mut std::collections::HashSet<(PathBuf, String)>,
) -> Vec<CheckViolation> {
    let Ok(store) = views.store_handle(vcs, repo) else {
        return Vec::new();
    };
    if !reported.insert((store.shared_dir().to_path_buf(), "linked-writes".to_owned())) {
        return Vec::new();
    }
    let Ok(view) = views.store(vcs, repo) else {
        return Vec::new();
    };
    view.linked_writes
        .clone()
        .into_iter()
        .filter(|write| write.busy.is_none())
        .filter_map(|write| {
            let stopped = write.interrupted?;
            Some(CheckViolation::InterruptedCheckoutWrite {
                store: repo.to_path_buf(),
                checkout: write.dir,
                sub_kind: InterruptedCheckoutWriteKind::of(
                    stopped.operation,
                    matches!(stopped.key, Some(crate::vcs::RecordKey::Op { .. })),
                )?,
                failed: stopped.failed.map(|failed| failed.vcs_said),
                op: match stopped.key {
                    Some(crate::vcs::RecordKey::Op { op, .. }) => {
                        Some(op_of_write(views, primary, op))
                    }
                    _ => None,
                },
            })
        })
        .collect()
}

/// The operation `id`, and the workspace of the weave at `primary` whose
/// record it is.
fn op_of_write(
    views: &crate::views::Views,
    primary: &Path,
    id: crate::op_state::OpId,
) -> OpOfWrite {
    let mut workspaces = vec![primary.to_path_buf()];
    workspaces.extend(
        crate::workweave::list_workweave_dirs(views, primary)
            .into_iter()
            .map(|(_, dir)| dir),
    );
    let held = workspaces.into_iter().find_map(|workspace| {
        let header = crate::op_state::read_owner_header(&workspace).ok()??;
        (header.id == id).then_some((header.verb, workspace))
    });
    OpOfWrite {
        id: id.to_string(),
        verb: held
            .as_ref()
            .map_or(crate::op_state::OpVerb::Sync, |(verb, _)| *verb),
        held_in: held.map(|(_, workspace)| WirePath::of(&workspace)),
    }
}

/// The operation a step of which an interrupted linked write is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct OpOfWrite {
    pub id: String,
    pub verb: crate::op_state::OpVerb,
    /// The workspace that holds its record; absent where none does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_in: Option<WirePath>,
}

/// The state of each create or remove of a checkout linked to the stores
/// `repos` draw from that stopped part way, as `rwv status` judges it.
pub(crate) fn interrupted_checkout_judgings(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    primary: &Path,
    repos: &[PathBuf],
) -> Vec<crate::diagnosis::Judged> {
    let mut reported = std::collections::HashSet::new();
    repos
        .iter()
        .flat_map(|repo| interrupted_checkout_writes(vcs, views, primary, repo, &mut reported))
        .filter_map(|finding| match finding {
            CheckViolation::InterruptedCheckoutWrite {
                checkout,
                sub_kind,
                op: None,
                ..
            } => Some(
                sub_kind
                    .state()
                    .of(checkout.display())
                    .checkout(&checkout)
                    .judge(vcs),
            ),
            _ => None,
        })
        .collect()
}

/// The primary weave's clone of every member each project there lists, and
/// each project repo: the stores every workspace's checkouts link to.
fn primary_stores(primary: &Path, reach: &Reach) -> Vec<PathBuf> {
    let mut stores = Vec::new();
    for name in reach.projects(primary) {
        let dir = project_dir(primary, &name);
        if let Ok(project) = crate::manifest::Project::from_dir_skip_lock(&dir, name) {
            stores.extend(
                project
                    .manifest
                    .iter_repo_paths()
                    .map(|path| primary.join(path.as_path())),
            );
        }
        stores.push(dir);
    }
    stores
}

/// A `marked-bare` finding for each clone in the primary weave of a member or
/// project repo that `reach` takes in whose repository is recorded as having
/// no working copy while it holds one.
fn marked_bare_clones(
    views: &crate::views::Views,
    primary: &Path,
    reach: &Reach,
) -> Vec<CheckViolation> {
    let mut found = Vec::new();
    for name in reach.projects(primary) {
        let dir = project_dir(primary, &name);
        let Ok(project) = crate::manifest::Project::from_dir_skip_lock(&dir, name) else {
            continue;
        };
        let members = project.manifest.iter_entries().map(|(repo, entry)| {
            (
                RepoKey::Member(repo.clone()),
                primary.join(repo.as_path()),
                crate::vcs::vcs_for(entry.vcs_type),
            )
        });
        let project_repo = (RepoKey::Project, dir, crate::vcs::project_vcs());
        for (repo, clone, vcs) in members.chain([project_repo]) {
            if views
                .handle(vcs.as_ref(), &clone)
                .is_err_and(|e| e.is_marked_bare())
            {
                found.push(CheckViolation::MarkedBare { repo, clone });
            }
        }
    }
    found
}

/// `--fix` for `marked-bare`: record that each such clone has a working copy.
fn repair_marked_bare_clones(
    views: &crate::views::Views,
    primary: &Path,
    reach: &Reach,
    fix_errors: &mut FixErrors,
) {
    for finding in marked_bare_clones(views, primary, reach) {
        let CheckViolation::MarkedBare { repo, clone } = finding else {
            continue;
        };
        let vcs = crate::vcs::project_vcs();
        match vcs.mend_marked_bare(&clone) {
            Ok(()) => outln!("[fixed] core: {repo}: recorded that the clone has a working copy"),
            Err(e) => fix_errors.push(crate::integration::IssueMessage::failed(
                format!("marked-bare fix failed for {repo}"),
                &e,
            )),
        }
    }
}

/// Finish every create or remove of a checkout linked to a store of the
/// weave that stopped part way, before any repair makes a checkout: each is
/// an `interrupted-checkout-write` finding, finished as that finding says.
fn repair_interrupted_checkout_writes(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    reach: &Reach,
    fix_errors: &mut FixErrors,
) {
    let vcs = crate::vcs::project_vcs();
    let mut seen = std::collections::HashSet::new();
    let mut stores = vec![ctx.active_path().to_path_buf()];
    stores.extend(primary_stores(ctx.primary_path(), reach));
    for store in stores {
        for finding in
            interrupted_checkout_writes(vcs.as_ref(), views, ctx.primary_path(), &store, &mut seen)
        {
            if let CheckViolation::InterruptedCheckoutWrite {
                store,
                checkout,
                sub_kind,
                op: None,
                ..
            } = finding
            {
                finish_checkout_write(vcs.as_ref(), views, &store, &checkout, sub_kind, fix_errors);
            }
        }
    }
}

/// Finish the create or remove of the checkout at `checkout` that stopped
/// part way; whether it is gone from the findings.
fn finish_checkout_write(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    store: &Path,
    checkout: &Path,
    sub_kind: InterruptedCheckoutWriteKind,
    fix_errors: &mut FixErrors,
) -> bool {
    let token = crate::wire_token::wire_token(&sub_kind);
    match views.recover_linked(vcs, store, checkout, crate::vcs::RecoverHow::Resolve) {
        Ok(crate::vcs::LinkedRecovered::Finished { kept, .. }) => {
            outln!(
                "[fixed] core: interrupted-checkout-write {token} at {}: finished it",
                checkout.display()
            );
            if let Some(kept) = kept {
                outln!(
                    "  what was written there since is kept as restore point {} (`rwv restore-point list`)",
                    kept.name
                );
            }
            true
        }
        Ok(crate::vcs::LinkedRecovered::NothingWritten) => {
            outln!(
                "[fixed] core: interrupted-checkout-write {token} at {}: it had written \
                 nothing; cleared",
                checkout.display()
            );
            true
        }
        Ok(
            crate::vcs::LinkedRecovered::NothingInterrupted
            | crate::vcs::LinkedRecovered::Abandoned,
        ) => true,
        Err(e) => {
            fix_errors.push(crate::integration::IssueMessage::failed(
                format!(
                    "could not finish the interrupted {token} of the checkout {}",
                    checkout.display()
                ),
                &e,
            ));
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_finding_repairs(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    world: &DoctorWorld,
    violations: Vec<CheckViolation>,
    repo_locations: &std::collections::HashMap<(Option<WorkweaveId>, RepoPath), std::path::PathBuf>,
    claim_releases: crate::cli::consent::ClaimReleases,
    held: &mut HeldDrift,
    fix_errors: &mut FixErrors,
) -> Vec<CheckViolation> {
    let backends = &world.backends;

    let location_of = |workweave: &Option<WorkweaveId>, repo: &RepoPath| match workweave {
        Some(ww) => format!("{ww}/{repo}"),
        None => format!("{repo}"),
    };

    let (registrations, violations): (Vec<_>, Vec<_>) = violations.into_iter().partition(|v| {
        matches!(
            v,
            CheckViolation::StaleCheckoutRegistration {
                sub_kind: RegistrationDirectoryKind::DirectoryGone
                    | RegistrationDirectoryKind::DirectoryMoved,
                ..
            }
        )
    });

    let unreadable_indexes: Vec<ProjectName> = violations
        .iter()
        .filter_map(|v| match v {
            CheckViolation::UnreadableWorkweaveIndex { project, .. } => Some(project.clone()),
            _ => None,
        })
        .collect();
    let mut kept = Vec::with_capacity(violations.len() + registrations.len());
    for v in registrations {
        let CheckViolation::StaleCheckoutRegistration {
            workweave,
            repo,
            stands_at,
            ..
        } = &v
        else {
            unreachable!()
        };
        let repaired = match repo_locations.get(&(workweave.clone(), repo.clone())) {
            Some(repo_abs) => match fix_state_hygiene(&*backends.at(repo_abs), views, &v, repo_abs)
            {
                Ok(true) => {
                    match stands_at {
                        Some(stands_at) => outln!(
                            "[fixed] core: stale-checkout-registration for {}: recorded the \
                             checkout where it stands, at {}",
                            location_of(workweave, repo),
                            stands_at.display()
                        ),
                        None => outln!(
                            "[fixed] core: stale-checkout-registration for {}: pruned",
                            location_of(workweave, repo)
                        ),
                    }
                    true
                }
                Ok(false) => false,
                Err(e) => {
                    fix_errors.push(crate::integration::IssueMessage::failed(
                        "state-hygiene --fix failed",
                        &e,
                    ));
                    true
                }
            },
            None => false,
        };
        if !repaired {
            kept.push(v);
        }
    }

    crate::test_pause::point("doctor-repairs-begun");
    let pass = settle_held_drift(
        backends,
        views,
        &violations,
        repo_locations,
        held,
        fix_errors,
    );
    let held_checkouts = pass.held.clone();
    let mut refreshed_checkouts: std::collections::HashSet<std::path::PathBuf> =
        pass.merged.clone();
    let violations = drift_findings_standing(backends, views, violations, repo_locations, &pass);
    for v in violations {
        if matches!(v.fix_disposition(), FixDisposition::ReportOnly) {
            kept.push(v);
            continue;
        }
        let repaired = match &v {
            // Repaired from the vector rather than before it, because the
            // weave-root-identity classification asks which workweaves the
            // registry vouches for. Adopting an unregistered tree first would
            // re-answer that question mid-run, and a tree the operator copied
            // out-of-band would be reported as one rwv had always known.
            CheckViolation::WorkweaveTreeIntegrity {
                workweave_dir,
                sub_kind: WorkweaveTreeIntegrityKind::DanglingParent { .. },
            } => match fix_dangling_parent(workweave_dir, ctx.primary_path()) {
                Ok(true) => {
                    outln!(
                        "[fixed] core: re-pointed dangling parent of {} to primary",
                        workweave_dir.display()
                    );
                    true
                }
                Ok(false) => true,
                Err(e) => {
                    fix_errors.push(crate::integration::IssueMessage::failed(
                        "dangling-parent --fix failed",
                        &e,
                    ));
                    false
                }
            },

            CheckViolation::WorkweaveTreeIntegrity {
                sub_kind:
                    WorkweaveTreeIntegrityKind::StaleRegistryEntry {
                        project,
                        workweave_name,
                        recorded_path,
                        ..
                    },
                ..
            } => {
                let outcome = fix_stale_registry_entry(ctx.primary_path(), project, workweave_name);
                match outcome {
                    Ok(StaleEntryFix::MarkerRestored) => {
                        outln!(
                            "[fixed] core: restored the marker of workweave `{}` at {} in \
                             project `{}` from the index and the checkout relation",
                            workweave_name,
                            recorded_path.display(),
                            project
                        );
                        true
                    }
                    Ok(StaleEntryFix::Pruned) => {
                        outln!(
                            "[fixed] core: pruned stale registry entry `{}` \
                             → {} in project `{}`",
                            workweave_name,
                            recorded_path.display(),
                            project
                        );
                        true
                    }
                    Err(e) => {
                        fix_errors.push(crate::integration::IssueMessage::failed(
                            format!(
                                "workweave-index --fix failed: prune of stale entry `{}` in `{}` \
                             failed",
                                workweave_name, project
                            ),
                            &e,
                        ));
                        false
                    }
                }
            }

            CheckViolation::UnreadableWorkweaveIndex { project, .. } => {
                match rebuild_workweave_index(views, ctx.primary_path(), project) {
                    Ok(Some(RebuiltIndex { names, elsewhere })) => {
                        outln!(
                            "[fixed] core: unreadable-workweave-index of project `{project}`: \
                             rebuilt it listing {} workweave(s) the project clone's \
                             checkouts hold{}{}{}",
                            names.len(),
                            if names.is_empty() { "" } else { ": " },
                            names
                                .iter()
                                .map(ToString::to_string)
                                .collect::<Vec<_>>()
                                .join(", "),
                            rebuilt_basedir_text(ctx.primary_path(), project, &elsewhere),
                        );
                        true
                    }
                    Ok(None) => true,
                    Err(e) => {
                        fix_errors.push(crate::integration::IssueMessage::failed(
                            format!(
                                "workweave-index --fix failed: rebuild of project `{project}`'s \
                             index failed"
                            ),
                            &e,
                        ));
                        false
                    }
                }
            }

            CheckViolation::WorkweaveTreeIntegrity {
                sub_kind:
                    WorkweaveTreeIntegrityKind::DuplicateName {
                        project,
                        workweave_name,
                        removable,
                        ..
                    },
                ..
            } if !removable.is_empty() => {
                let mut removed = false;
                for dir in removable {
                    let still_clean = matches!(
                        copy_of_another(views, dir, &project_dir(dir, project)),
                        Some((_, CopyState::Clean))
                    );
                    if !still_clean {
                        continue;
                    }
                    match std::fs::remove_dir_all(dir) {
                        Ok(()) => {
                            outln!(
                                "[fixed] core: removed {}, a copy of workweave `{workweave_name}` \
                                 that held no uncommitted or untracked work",
                                dir.display()
                            );
                            removed = true;
                        }
                        Err(e) => fix_errors.push(crate::integration::IssueMessage::failed(
                            format!(
                                "workweave-tree-integrity --fix failed: {} was not removed",
                                dir.display()
                            ),
                            &e,
                        )),
                    }
                }
                removed
            }

            CheckViolation::WorkweaveTreeIntegrity {
                sub_kind:
                    WorkweaveTreeIntegrityKind::UnfinishedDelete {
                        project,
                        workweave_name,
                    },
                ..
            } => match crate::workweave::delete_workweave(
                ctx.primary_path(),
                project,
                workweave_name,
                None,
                None,
                None,
                None,
                None,
                &crate::deletion::RemoteDeletes::default(),
            ) {
                Ok(_) => {
                    outln!(
                        "[fixed] core: finished deleting workweave `{workweave_name}` of project \
                         `{project}`"
                    );
                    true
                }
                Err(e) => {
                    fix_errors.push(crate::integration::IssueMessage::failed(
                        format!(
                            "workweave-tree-integrity --fix could not finish deleting workweave \
                             `{workweave_name}`"
                        ),
                        &e,
                    ));
                    false
                }
            },

            CheckViolation::WorkweaveTreeIntegrity {
                workweave_dir,
                sub_kind:
                    WorkweaveTreeIntegrityKind::UnregisteredWorkweave {
                        project,
                        workweave_name,
                    },
            } => {
                let outcome = fix_unregistered_workweave(
                    ctx.primary_path(),
                    project,
                    workweave_name,
                    workweave_dir,
                );
                match outcome {
                    Ok(()) => {
                        outln!(
                            "[fixed] core: adopted workweave `{}` at {} into \
                             project `{}`'s registry",
                            workweave_name,
                            workweave_dir.display(),
                            project
                        );
                        true
                    }
                    Err(e) => {
                        fix_errors.push(crate::integration::IssueMessage::failed(
                            format!(
                                "workweave-index --fix failed: adopt of workweave `{}` at {} \
                             failed",
                                workweave_name,
                                workweave_dir.display()
                            ),
                            &e,
                        ));
                        false
                    }
                }
            }

            CheckViolation::RecordDrift {
                workweave,
                repo,
                kind: RecordDriftKind::SafeToFix,
                ..
            }
            | CheckViolation::WorkingTreeDrift {
                workweave,
                repo,
                kind: WorkingTreeDriftKind::SafeToFix,
                ..
            } => match repo_locations.get(&(workweave.clone(), repo.clone())) {
                Some(repo_abs) if held_checkouts.contains(repo_abs) => false,
                Some(repo_abs) if !refreshed_checkouts.insert(repo_abs.clone()) => true,
                Some(repo_abs) => {
                    let location = location_of(workweave, repo);
                    if let Some(consent) = held.abandoning {
                        match abandon_interrupted(&*backends.at(repo_abs), views, repo_abs, consent)
                        {
                            Ok(Some(kept)) => outln!(
                                "[fixed] core: interrupted write in {location}: abandoned; the \
                                 checkout stands as it was left{}",
                                match kept.is_empty() {
                                    true => String::new(),
                                    false =>
                                        format!(", and what it held is kept as {}", kept.join(", ")),
                                }
                            ),
                            Ok(None) => {}
                            Err(e) => fix_errors.push(crate::integration::IssueMessage::failed(
                                format!("abandoning the interrupted write in {location} failed"),
                                &e,
                            )),
                        }
                    }
                    let refreshed =
                        read_drift(&*backends.at(repo_abs), views, repo_abs).and_then(|reading| {
                            refresh_drift(&*backends.at(repo_abs), views, repo_abs, &reading)
                                .map_err(crate::cause::Cause::from)
                        });
                    match refreshed {
                        Ok(outcome) => {
                            match &outcome.refreshed {
                                Some(refreshed) => {
                                    held.refreshed = true;
                                    outln!(
                                        "[fixed] core: drift in {location}: {}",
                                        refreshed.describe()
                                    )
                                }
                                None if outcome.left_in_place.is_none() => outln!(
                                    "[fixed] core: drift in {location}: nothing left to refresh"
                                ),
                                None => {}
                            }
                            if let Some(left) = outcome.describe_left_in_place(
                                &*backends.at(repo_abs),
                                repo_abs,
                                "rwv doctor --fix",
                            ) {
                                fix_errors.push(format!("{location}: {left}"));
                            }
                            if let Some(unrecorded) = outcome.describe_unrecorded() {
                                fix_errors.push(format!("{location}: {unrecorded}"));
                            }
                        }
                        Err(e) => fix_errors.push(crate::integration::IssueMessage::failed(
                            format!("{location}: drift refresh failed"),
                            &e,
                        )),
                    }
                    true
                }
                None => false,
            },

            // The auto-fixable state-hygiene set; `fix_state_hygiene` carries
            // the policy for why the rest are left alone. Stale worktree
            // registrations are pruned in the pre-pass above, not here.
            CheckViolation::OrphanedStartingState {
                workweave,
                repo,
                key,
                sub_kind,
            } => match repo_locations.get(&(workweave.clone(), repo.clone())) {
                Some(repo_abs) => {
                    match fix_state_hygiene(&*backends.at(repo_abs), views, &v, repo_abs) {
                        Ok(true) => {
                            let done = match sub_kind {
                                OrphanedStartingStateKind::Redundant => "dropped",
                                OrphanedStartingStateKind::Live => {
                                    "kept as a restore point (`rwv restore-point list`) and dropped"
                                }
                            };
                            outln!(
                                "[fixed] core: orphaned-starting-state for {}: {done} op_id={key}",
                                location_of(workweave, repo)
                            );
                            true
                        }
                        Ok(false) => false,
                        Err(e) => {
                            fix_errors.push(crate::integration::IssueMessage::failed(
                                "state-hygiene --fix failed",
                                &e,
                            ));
                            true
                        }
                    }
                }
                None => false,
            },

            CheckViolation::OrphanedRecord {
                workweave,
                repo,
                op,
                ..
            } => match repo_locations.get(&(workweave.clone(), repo.clone())) {
                Some(repo_abs) => {
                    match fix_state_hygiene(&*backends.at(repo_abs), views, &v, repo_abs) {
                        Ok(true) => {
                            outln!(
                                "[fixed] core: orphaned-record for {}: what its records held \
                                 that no branch reaches kept as a restore point (`rwv restore-point list`), \
                                 and the records released op_id={op}",
                                location_of(workweave, repo)
                            );
                            true
                        }
                        Ok(false) => false,
                        Err(e) => {
                            fix_errors.push(crate::integration::IssueMessage::failed(
                                "state-hygiene --fix failed",
                                &e,
                            ));
                            true
                        }
                    }
                }
                None => false,
            },

            CheckViolation::EndedOutsideRecord {
                workweave, repo, ..
            } => match repo_locations.get(&(workweave.clone(), repo.clone())) {
                Some(repo_abs) => {
                    match fix_state_hygiene(&*backends.at(repo_abs), views, &v, repo_abs) {
                        Ok(true) => {
                            outln!(
                                "[fixed] core: ended-outside-record for {}: the record of \
                                     the stop its checkout moved on from released (the restore \
                                     points the operation kept stay in `rwv restore-point list`)",
                                location_of(workweave, repo)
                            );
                            true
                        }
                        Ok(false) => false,
                        Err(e) => {
                            fix_errors.push(crate::integration::IssueMessage::failed(
                                "state-hygiene --fix failed",
                                &e,
                            ));
                            true
                        }
                    }
                }
                None => false,
            },

            CheckViolation::AbandonedTrash { trash, .. } => match crate::trash::empty(trash) {
                Ok(deleted) => {
                    outln!(
                        "[fixed] core: abandoned-trash: deleted {deleted} tree(s) in {}",
                        trash.display()
                    );
                    true
                }
                Err(e) => {
                    fix_errors.push(crate::integration::IssueMessage::failed(
                        format!(
                            "abandoned-trash --fix failed: {} was not emptied",
                            trash.display()
                        ),
                        &e,
                    ));
                    false
                }
            },

            CheckViolation::ProjectlessDir {
                dir,
                entry_count: 0,
                ..
            } => match std::fs::remove_dir(dir) {
                Ok(()) => {
                    outln!(
                        "[fixed] core: projectless-dir: removed the empty directory {}",
                        dir.display()
                    );
                    true
                }
                Err(e) => {
                    fix_errors.push(crate::integration::IssueMessage::failed(
                        format!(
                            "projectless-dir --fix failed: {} was not removed",
                            dir.display()
                        ),
                        &e,
                    ));
                    true
                }
            },

            CheckViolation::UnanchoredRestorePoint {
                workweave,
                repo,
                restore_points,
            } => match repo_locations.get(&(workweave.clone(), repo.clone())) {
                Some(repo_abs) => {
                    match fix_state_hygiene(&*backends.at(repo_abs), views, &v, repo_abs) {
                        Ok(true) => {
                            let names: Vec<&str> =
                                restore_points.iter().map(|b| b.as_str()).collect();
                            outln!(
                                "[fixed] core: unanchored-restore-point for {}: named {} again",
                                location_of(workweave, repo),
                                names.join(", ")
                            );
                            true
                        }
                        Ok(false) => false,
                        Err(e) => {
                            fix_errors.push(crate::integration::IssueMessage::failed(
                                "state-hygiene --fix failed",
                                &e,
                            ));
                            true
                        }
                    }
                }
                None => false,
            },

            CheckViolation::UnrecognizedStartingStateRef {
                workweave,
                repo,
                ref_name,
                ..
            } => match held
                .dropping_unrecognized_refs
                .and(repo_locations.get(&(workweave.clone(), repo.clone())))
            {
                Some(repo_abs) => {
                    match fix_state_hygiene(&*backends.at(repo_abs), views, &v, repo_abs) {
                        Ok(true) => {
                            outln!(
                            "[fixed] core: unrecognized-starting-state-ref for {}: kept as a restore point \
                             (`rwv restore-point list`) and removed {ref_name}",
                            location_of(workweave, repo)
                        );
                            true
                        }
                        Ok(false) => false,
                        Err(e) => {
                            fix_errors.push(crate::integration::IssueMessage::failed(
                                "state-hygiene --fix failed",
                                &e,
                            ));
                            true
                        }
                    }
                }
                None => false,
            },

            CheckViolation::ClaimOwnerUnreachable {
                claim_dir,
                op_id,
                recorded_owner,
            } => {
                let claim = op_id
                    .parse()
                    .map(|op| crate::landing_claim::UnreachableClaim {
                        dir: claim_dir.clone(),
                        op,
                        owner: recorded_owner.clone(),
                    });
                match claim.map_err(anyhow::Error::from).and_then(|claim| {
                    crate::landing_claim::release_unreachable(&claim, ctx.active_path())
                }) {
                    Ok(true) => {
                        outln!(
                            "[fixed] core: claim-owner-unreachable at {}: released the claim of \
                             op {op_id}",
                            claim_dir.display()
                        );
                        true
                    }
                    Ok(false) => false,
                    Err(e) => {
                        fix_errors.push(crate::integration::IssueMessage::failed(
                            "claim release failed",
                            &e,
                        ));
                        true
                    }
                }
            }

            CheckViolation::ClaimUnreadable { file, seen } => match claim_releases
                .unreadable
                .as_ref()
                .filter(|consent| consent.admits(file, ctx.active_project()))
            {
                None => false,
                Some(_) => match crate::landing_claim::release_unreadable(
                    &crate::landing_claim::UnreadableClaim {
                        file: file.clone(),
                        seen: seen.clone(),
                    },
                ) {
                    Ok(true) => {
                        outln!(
                            "[fixed] core: claim-unreadable at {}: released it ({}); {}",
                            file.display(),
                            unreadable_claim_text(seen),
                            if crate::landing_claim::is_takeover_guard_file(file) {
                                "a takeover by an rwv of another release that held it no longer \
                                 guards its removal of the claim beside it"
                            } else {
                                "a landing of another rwv release that held it has lost its claim"
                            }
                        );
                        true
                    }
                    Ok(false) => false,
                    Err(e) => {
                        fix_errors.push(crate::integration::IssueMessage::failed(
                            "unreadable claim release failed",
                            &e,
                        ));
                        false
                    }
                },
            },

            CheckViolation::CheckoutUnrecordedClean { dir, .. } => {
                let vcs = &*backends.at(dir);
                match views.bring_to(vcs, dir, crate::vcs::BringTo::TakeFilesAsEdits, None) {
                    Ok(_) => {
                        outln!(
                            "[fixed] core: checkout-unrecorded-clean at {}: recorded as standing \
                             at its tip",
                            dir.display()
                        );
                        true
                    }
                    Err(e) => {
                        fix_errors.push(crate::integration::IssueMessage::failed(
                            "recording an unrecorded checkout failed",
                            &e,
                        ));
                        false
                    }
                }
            }
            CheckViolation::CheckoutBusy {
                dir,
                sub_kind: CheckoutBusyKind::OtherHost,
                process: Some(pid),
                host: Some(host),
                ..
            } => match claim_releases
                .unreachable
                .as_ref()
                .filter(|consent| consent.names(dir))
            {
                None => false,
                Some(_) => {
                    let holder = crate::vcs::Holder {
                        pid: *pid,
                        host: host.clone(),
                        reachable: false,
                    };
                    let vcs = &*backends.at(dir);
                    match views.release_unreachable(vcs, dir, &holder) {
                        Ok(true) => {
                            outln!(
                                "[fixed] core: checkout-busy other-host at {}: released it (process \
                                 {pid} on {host}); the write it held reads interrupted once this run \
                                 ends",
                                dir.display()
                            );
                            true
                        }
                        Ok(false) => false,
                        Err(e) => {
                            fix_errors.push(format!(
                                "releasing the unreachable holder of {} failed: {e:#}",
                                dir.display()
                            ));
                            false
                        }
                    }
                }
            },
            CheckViolation::CheckoutInterrupted {
                dir,
                sub_kind: CheckoutInterruptedKind::Keyless,
                ..
            } => match held.abandoning {
                None => views
                    .checkout(&*backends.at(dir), dir)
                    .is_ok_and(|now| now.interrupted.is_none() && now.busy.is_none()),
                Some(consent) => match abandon_interrupted(&*backends.at(dir), views, dir, consent)
                {
                    Ok(Some(kept)) => {
                        outln!(
                            "[fixed] core: checkout-interrupted keyless at {}: abandoned; the \
                             checkout stands as it was left{}",
                            dir.display(),
                            match kept.is_empty() {
                                true => String::new(),
                                false =>
                                    format!(", and what it held is kept as {}", kept.join(", ")),
                            }
                        );
                        true
                    }
                    Ok(None) => true,
                    Err(e) => {
                        fix_errors.push(format!(
                            "abandoning the interrupted write in {} failed: {e:#}",
                            dir.display()
                        ));
                        false
                    }
                },
            },
            CheckViolation::ClaimHolderUnreachable { file, held_by } => {
                if !claim_releases
                    .unreachable
                    .as_ref()
                    .is_some_and(|consent| consent.names(file))
                {
                    false
                } else {
                    match crate::liveness::release_unreachable(file, held_by) {
                        Ok(true) => {
                            outln!(
                                "[fixed] core: claim-holder-unreachable at {}: released it ({held_by})",
                                file.display()
                            );
                            true
                        }
                        Ok(false) => false,
                        Err(e) => {
                            fix_errors.push(crate::integration::IssueMessage::failed(
                                "unreachable claim release failed",
                                &e,
                            ));
                            false
                        }
                    }
                }
            }

            // Operates on the lease's own workspace dir, so no repo lookup.
            CheckViolation::DeadOpLease {
                workspace_dir,
                op_id,
                ..
            } => match fix_state_hygiene(&*backends.at(workspace_dir), views, &v, workspace_dir) {
                Ok(true) => {
                    outln!(
                        "[fixed] core: dead-op-lease for {}: removed lease (op_id={op_id})",
                        workspace_dir.display()
                    );
                    true
                }
                Ok(false) => false,
                Err(e) => {
                    fix_errors.push(crate::integration::IssueMessage::failed(
                        "state-hygiene --fix failed",
                        &e,
                    ));
                    true
                }
            },

            CheckViolation::UnparseableProject {
                project,
                manifest_path,
                sub_kind: UnparseableProjectKind::UnknownKey,
                ..
            } => match held.dropping_unknown_keys {
                None => false,
                Some(consent) => match remove_unknown_keys(
                    world.project_vcs.as_ref(),
                    views,
                    project,
                    manifest_path,
                    consent,
                ) {
                    Ok(true) => true,
                    Ok(false) => false,
                    Err(reason) => {
                        fix_errors.push(format!("{project}: rwv.toml not rewritten: {reason}"));
                        false
                    }
                },
            },

            _ => false,
        };
        if !repaired {
            kept.push(v);
        }
    }
    let unrepaired_indexes: Vec<&ProjectName> = kept
        .iter()
        .filter_map(|v| match v {
            CheckViolation::UnreadableWorkweaveIndex { project, .. } => Some(project),
            _ => None,
        })
        .collect();
    let rebuilt_indexes: Vec<&ProjectName> = unreadable_indexes
        .iter()
        .filter(|project| !unrepaired_indexes.contains(project))
        .collect();
    kept.retain(|v| match v {
        CheckViolation::UnreadableHolder {
            unreadable_index_of: Some(project),
            ..
        } => !rebuilt_indexes.contains(&project),
        _ => true,
    });
    kept
}

/// Whether the integration pass repairs what it finds or only reports it.
///
/// `--fix` interleaves with this collection rather than following it: a
/// fixable `verify()` or surfacing finding is repaired in place and dropped
/// from the report, so the operator is never shown both `[fixed]` and the
/// warning it resolved. Under [`Repair::Report`] every finding is returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repair {
    Report,
    Apply,
}

impl Repair {
    /// The repair `--fix` asks for.
    pub fn from_fix_flag(fix: bool) -> Self {
        if fix {
            Self::Apply
        } else {
            Self::Report
        }
    }
}

/// Every generated file in the loaded projects whose attested inputs no longer
/// describe the checkout, as the one read both doctor surfaces render.
///
/// The condition `rwv sync` announces once, standing. A note prints at a moment
/// the operator may not be reading and is then gone; this is derivable from
/// present state whenever they ask, and from this checkout alone — no source
/// workspace, no history.
fn stale_generation_findings(
    workspace_dir: &Path,
    projects: &[crate::manifest::Project],
) -> Vec<crate::owned_state::StaleGeneration> {
    let mut findings = Vec::new();
    for project in projects {
        let project_dir = crate::workspace::project_dir(workspace_dir, &project.name);
        findings.extend(
            crate::owned_state::stale_generations(&project_dir, &project.name, workspace_dir)
                .unwrap_or_default(),
        );
    }
    findings
}

/// The operator's rendering of a stale generation.
fn stale_generation_issue(
    workspace_dir: &Path,
    finding: &crate::owned_state::StaleGeneration,
) -> Issue {
    use crate::integration::Severity;

    let cause = if finding.provenance_unknown() {
        "it was accepted without a record of what produced it, so nothing here can \
         say it still follows from the current inputs"
            .to_string()
    } else {
        format!(
            "the inputs it was generated from have moved since: {}",
            finding.moved_inputs.join(", ")
        )
    };
    Issue {
        source: IssueSource::Core,
        severity: Severity::Warning,
        message: format!(
            "{} may no longer match this checkout — {cause}. Run `{}` to re-derive it",
            finding.generated,
            crate::workspace::rwv_line(workspace_dir, "materialize")
        )
        .into(),
        kind: IssueKind::DerivedStateStale,
        safe_to_fix: false,
    }
}

/// The same finding as the typed advisory `rwv sync --json` already emits, so
/// an agent branches on one vocabulary rather than two.
fn stale_generation_advisory(
    finding: &crate::owned_state::StaleGeneration,
) -> crate::workspace::AdvisoryOutput {
    crate::workspace::AdvisoryOutput {
        kind: crate::workspace::AdvisoryKindOutput::DerivedStateStale,
        remedy: "rwv materialize".to_owned(),
        inputs: finding.moved_inputs.clone(),
    }
}

/// One finding per disabled integration whose content is still on disk.
///
/// **Report only, and there is deliberately no `--fix` arm.** Reaching the state
/// a disabled integration implies means deleting what it authored, and the edit
/// that disables an integration is a one-character change in `rwv.toml` — a
/// typo that put artifact deletion one `--fix` away would be a repair verb with
/// a blast radius nobody asked for. The named remedy is `rwv materialize`,
/// which is the operator saying it in as many words.
fn disabled_integration_issues(
    workspace_dir: &Path,
    project: &crate::manifest::ProjectName,
    integrations: &[&dyn crate::integration::Integration],
    manifest: &crate::manifest::Manifest,
    ctx_base: &IntegrationContextBase,
) -> Vec<Issue> {
    use crate::integration::{OwnedPath, Severity};

    crate::integration_runner::disabled_integration_artifacts(integrations, manifest, ctx_base)
        .into_iter()
        .map(|found| {
            let described = found
                .paths
                .iter()
                .map(|path| {
                    let shape = match path {
                        OwnedPath::WholeFile(_) => "generated file",
                        OwnedPath::MarkedRegion(_) => "managed region",
                    };
                    format!(
                        "{} ({shape})",
                        ctx_base
                            .output_dir()
                            .join(crate::path_spelling::native_relative(path.name()))
                            .display()
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            let names: Vec<String> = found.paths.iter().map(|p| p.name().to_string()).collect();
            let surfaced = crate::activate::surfaced_names(workspace_dir, &names);
            let also = if surfaced.is_empty() {
                String::new()
            } else {
                format!(", surfaced at the weave root as {}", surfaced.join(", "))
            };
            Issue {
                source: IssueSource::integration(&found.integration),
                severity: Severity::Warning,
                message: format!(
                    "{} is disabled for project `{project}`, so nothing here is its \
                     to keep, but content it authored is still on disk: {described}{also}. \
                     Run `{}` to remove it. `rwv doctor --fix` will not — \
                     removal is not a repair, and a deletion must be asked for by \
                     name",
                    found.integration,
                    crate::workspace::rwv_line(workspace_dir, "materialize")
                )
                .into(),
                kind: IssueKind::DisabledIntegrationArtifact,
                safe_to_fix: false,
            }
        })
        .collect()
}

/// Every finding an integration raised, for one pass over the loaded projects.
///
/// The counterpart of [`collect_doctor_violations`] on the other channel, and
/// for the same reason: both renderers take their `Issue`s from here, so a
/// hook reachable from one is reachable from the other by construction.
///
/// Under [`Repair::Report`] nothing here mints an [`IssueKind::CoreFinding`] —
/// every core finding is a `CheckViolation` — which is what lets `--json`
/// carry the two channels as disjoint arrays.
/// Under `kind_filter`, a repair runs only for a project holding an issue of a
/// kind the filter names.
fn collect_doctor_issues(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    world: &DoctorWorld,
    repair: Repair,
    kind_filter: Option<&KindFilter>,
) -> Vec<Issue> {
    let elsewhere = other_workspaces(views, ctx, world);
    let mut targets = vec![IssueTarget {
        dir: world.workspace_dir.clone(),
        session: &world.session,
        projects: &world.input.projects,
        label: None,
        repair,
    }];
    targets.extend(elsewhere.iter().map(|other| IssueTarget {
        dir: other.dir.clone(),
        session: &other.session,
        projects: &other.projects,
        label: Some(other.label.clone()),
        repair: Repair::Report,
    }));
    use crate::integration::Severity;
    use crate::integration_runner::run_checks;

    let builtin = crate::integrations::builtin_integrations();
    let integrations: Vec<&dyn crate::integration::Integration> =
        builtin.iter().map(|b| b.as_ref()).collect();
    let mut issues: Vec<Issue> = Vec::new();
    for target in &targets {
        let workspace_dir = &target.dir;
        let session = target.session;
        let fix = target.repair == Repair::Apply;
        let first = issues.len();
        for project in target.projects {
            let detection_cache = crate::integration_runner::build_detection_cache(
                &integrations,
                workspace_dir,
                project.manifest.iter_entries(),
            );
            let ctx_base = IntegrationContextBase::new(
                session,
                &project.name,
                &detection_cache,
                project.manifest.workweave.as_ref(),
            );
            let check_issues = run_checks(&integrations, &project.manifest, &ctx_base);
            let malformed_per_check: std::collections::BTreeSet<IssueSource> = check_issues
                .iter()
                .filter(|issue| issue.kind == IssueKind::MalformedSettings)
                .map(|issue| issue.source.clone())
                .collect();
            issues.extend(check_issues);
            issues.extend(disabled_integration_issues(
                workspace_dir,
                &project.name,
                &integrations,
                &project.manifest,
                &ctx_base,
            ));

            // The integrations' `verify()` pass reports drift between on-disk
            // managed content and what `activate()` would produce. USER-HELD
            // findings (`safe_to_fix = false`) surface even under `--fix`: the
            // user holds the pen on that file region and auto-repair would
            // silently destroy their content.
            let verify_issues = crate::integration_runner::run_verifications(
                &integrations,
                &project.manifest,
                &ctx_base,
            );
            let (fixable_issues, user_held_issues): (Vec<_>, Vec<_>) =
                verify_issues.into_iter().partition(Issue::fix_permitted);
            // Withholding is per project, because the repair is: activation runs
            // every managed file's hooks, and a hook re-attests what it produces —
            // so a user-held finding anywhere in the project is content this
            // repair settles without being told which way to settle it. The
            // per-finding `safe_to_fix` keeps `--fix` off the finding itself and
            // says nothing about a repair entered for a different one; the drift
            // refusal that would catch it lives in activation's materialize mode,
            // and this is its intent mode.
            let user_held_content = !user_held_issues.is_empty();
            // The block `check()` already reported is one finding, not two.
            issues.extend(user_held_issues.into_iter().filter(|issue| {
                !(issue.kind == IssueKind::MalformedSettings
                    && malformed_per_check.contains(&issue.source))
            }));
            let fix_content = fix
                && fixable_issues
                    .iter()
                    .any(|issue| kind_filter.is_none_or(|filter| filter.admits_issue(issue)));
            if fix_content && !user_held_content {
                // The repair primitive must be pointed at the same weave the
                // detector scanned. `activate_intent` targets primary
                // unconditionally, so from a workweave it would rewrite the
                // PRIMARY project's managed files — `activate_intent_at` takes the
                // weave dir, and `workspace_dir` is `ctx.active_path()`.
                let project_dir = crate::workspace::project_dir(workspace_dir, &project.name);
                let owned: Vec<String> =
                    crate::activate::owned_paths(workspace_dir, &project.name, &project.manifest)
                        .into_iter()
                        .collect();
                let bytes_of = |path: &String| {
                    std::fs::read(project_dir.join(crate::path_spelling::native_relative(path)))
                        .ok()
                };
                let before: Vec<Option<Vec<u8>>> = owned.iter().map(bytes_of).collect();
                let project_vcs = crate::vcs::project_vcs();
                let dirty_before =
                    crate::activate::changed_tracked(project_vcs.as_ref(), views, &project_dir)
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                match crate::activate::activate_intent_at(&project.name, workspace_dir).and_then(
                    |_| {
                        let written: Vec<String> = owned
                            .iter()
                            .zip(&before)
                            .filter(|(path, was)| bytes_of(path) != **was)
                            .map(|(path, _)| path.clone())
                            .collect();
                        let repaired: Vec<String> = fixable_issues
                            .iter()
                            .map(|issue| format!("{}: {}", issue.kind.tag(), issue.source))
                            .collect::<std::collections::BTreeSet<_>>()
                            .into_iter()
                            .collect();
                        crate::activate::commit_rwv_writes(
                            project_vcs.as_ref(),
                            views,
                            &project_dir,
                            &written,
                            &dirty_before,
                            &format!(
                                "doctor --fix: regenerate integration content\n\nRepaired {}",
                                repaired.join(", ")
                            ),
                        )
                    },
                ) {
                    Ok(writes) => {
                        outln!(
                        "[fixed] core: regenerated integration content for project `{}` (drift detected){}",
                        project.name,
                        match writes.committed.is_empty() {
                            true => String::new(),
                            false => format!(", and committed {}", writes.committed.join(", ")),
                        }
                    );
                        if !writes.left.is_empty() {
                            outln!(
                                "[warning] core: project `{}`: {} also held edits of your own, so \
                             the regeneration there is left uncommitted; commit it with yours",
                                project.name,
                                writes.left.join(", ")
                            );
                        }
                    }
                    Err(e) => issues.push(Issue {
                        kind: IssueKind::CoreFinding,
                        source: IssueSource::Core,
                        severity: Severity::Error,
                        message: crate::integration::IssueMessage::failed(
                            format!(
                                "doctor --fix: failed to regenerate integration content for `{}`",
                                project.name
                            ),
                            &e,
                        ),
                        safe_to_fix: true,
                    }),
                }
            } else {
                if fix_content {
                    issues.push(Issue {
                        kind: IssueKind::CoreFinding,
                        source: IssueSource::Core,
                        severity: Severity::Warning,
                        message: format!(
                            "doctor --fix: withheld the regeneration of `{}`'s integration \
                         content. Regenerating re-runs the hooks for every managed file \
                         the project has, and they re-attest what they produce — which \
                         settles the drift reported above without the consent that says \
                         which way. Choose it: `rwv materialize --adopt-drifted` records \
                         the current content as accepted, `rwv materialize \
                         --regenerate-drifted` discards it and regenerates from the \
                         current inputs. Then re-run `rwv doctor --fix`",
                            project.name
                        )
                        .into(),
                        safe_to_fix: false,
                    });
                }
                issues.extend(fixable_issues);
            }

            // An `Ownership::DefaultOnly` value the operator holds may be
            // incompatible with what the members require, which `verify()` does
            // not see. No automated repair exists, so these bypass the `--fix`
            // partition above.
            issues.extend(crate::integration_runner::run_member_incompatibilities(
                &integrations,
                &project.manifest,
                &ctx_base,
            ));

            // Axis-1: nothing in `verify()` asserts that the surfacing *symlinks*
            // exist and resolve. Scoped to `workspace_dir` (= `ctx.active_path()`),
            // so it checks primary's surfacing at primary and the workweave's
            // inside a workweave.
            let surfacing_issues = crate::activate::verify_surfacing(
                world.project_vcs.as_ref(),
                workspace_dir,
                &project.name,
                &project.manifest,
            );
            let (surf_fixable, surf_user_held): (Vec<_>, Vec<_>) =
                surfacing_issues.into_iter().partition(Issue::fix_permitted);
            // A real file or dir occupying a surfacing path is user-held and never
            // auto-clobbered.
            issues.extend(surf_user_held);
            if fix
                && surf_fixable
                    .iter()
                    .any(|issue| kind_filter.is_none_or(|filter| filter.admits_issue(issue)))
            {
                // Authors no content — it only (re)creates the owner-scoped
                // symlinks, which is what workweave-create runs at creation.
                // `--project` scopes doctor to a project without switching to it,
                // so the weave root's shared names stay with the project it
                // presents.
                match crate::activate::surface_symlinks(
                world.project_vcs.as_ref(),
                workspace_dir,
                &project.name,
                &project.manifest,
                crate::activate::SurfacingMode::Repair,
            ) {
                Ok(()) => outln!(
                    "[fixed] core: re-surfaced symlinks for project `{}` (missing/mis-resolved surfacing)",
                    project.name
                ),
                Err(e) => issues.push(Issue {
                    kind: IssueKind::CoreFinding,
                    source: IssueSource::Core,
                    severity: Severity::Error,
                    message: crate::integration::IssueMessage::failed(format!(
                        "doctor --fix: failed to re-surface symlinks for `{}`",
                        project.name), &e),
                    safe_to_fix: true,
                }),
            }
            } else {
                issues.extend(surf_fixable);
            }
        }
        issues.extend(
            stale_generation_findings(workspace_dir, target.projects)
                .iter()
                .map(|finding| stale_generation_issue(workspace_dir, finding)),
        );
        if let Some(label) = &target.label {
            for issue in &mut issues[first..] {
                issue.message = issue.message.clone().at(label);
            }
        }
    }
    issues
}

/// A workspace other than the one doctor runs in whose integration findings
/// a whole-weave run reports, with the project it holds.
struct OtherWorkspace {
    dir: PathBuf,
    label: String,
    session: crate::workspace::WorkspaceSession,
    projects: Vec<crate::manifest::Project>,
}

/// One workspace [`collect_doctor_issues`] reads: repaired only where `repair`
/// says, and its findings led by `label` when it is not the workspace the run
/// reports on.
struct IssueTarget<'a> {
    dir: PathBuf,
    session: &'a crate::workspace::WorkspaceSession,
    projects: &'a [crate::manifest::Project],
    label: Option<String>,
    repair: Repair,
}

fn other_workspaces(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    world: &DoctorWorld,
) -> Vec<OtherWorkspace> {
    if world.reach != Reach::Weave {
        return Vec::new();
    }
    let here = CanonicalPath::of(&world.workspace_dir);
    let primary = ctx.primary_path();
    let mut found = Vec::new();
    if CanonicalPath::of(primary) != here {
        let projects = crate::workspace::discover_projects(primary)
            .into_iter()
            .filter_map(|name| {
                crate::manifest::Project::from_dir(&project_dir(primary, &name), name).ok()
            })
            .collect();
        found.push(OtherWorkspace {
            dir: primary.to_path_buf(),
            label: "primary".to_owned(),
            session: crate::workspace::WorkspaceSession::new(primary),
            projects,
        });
    }
    for (id, dir) in world.reach.workweaves(views, primary) {
        if CanonicalPath::of(&dir) == here {
            continue;
        }
        let Ok(project) =
            crate::manifest::Project::from_dir(&project_dir(&dir, &id.project), id.project.clone())
        else {
            continue;
        };
        found.push(OtherWorkspace {
            session: crate::workspace::WorkspaceSession::new(&dir),
            label: id.to_string(),
            dir,
            projects: vec![project],
        });
    }
    found
}

/// Execute `rwv doctor` for the current workspace context.
///
/// Scans registry directories for repos on disk, loads all project manifests,
/// runs convention checks and integration check hooks, then displays issues.
/// The `--kind` report filter: a validated set of finding kinds the doctor
/// report is narrowed to, text and `--json` both.
///
/// Kind names are the wire spellings — the `kind` tag each violation and
/// each integration issue serializes under in `rwv doctor --json`, the same
/// names the per-class count lines and the published schema carry. The two
/// registers share no name.
///
/// **An unknown name refuses, naming the valid set.** A filter that
/// silently matched nothing would render an empty report, and an empty
/// doctor report reads as "clean" — the one thing a typo must never
/// produce. The valid set is derived from the wire types' own JSON schemas
/// ([`ViolationOutput`] and [`IssueKindOutput`] via schemars) rather than
/// maintained beside them, so the refusal message cannot drift from what
/// `--json` actually emits.
///
/// **The filtered view is the drill-down.** Kinds whose classes normally
/// collapse to a per-class count line render itemized under the filter —
/// `--kind` exists so triage does not require `--json | jq`, so it shows
/// the records the count line summarized. An issue is in the view when its
/// own kind is named, and the exit code reflects the filtered view: a
/// finding outside the named kinds does not fail a `--kind` run.
pub struct KindFilter {
    kinds: std::collections::BTreeSet<String>,
}

impl KindFilter {
    /// Every `kind` name `rwv doctor --json` can emit, sorted — read off
    /// the wire types' schemas, which are generated from the serialized
    /// types and therefore are the register.
    pub fn valid_kinds() -> Vec<String> {
        let mut kinds = Self::violation_kinds();
        kinds.extend(Self::issue_kinds());
        kinds.sort();
        kinds
    }

    /// The `kind` names an integration issue serializes under: the unit
    /// variants of [`IssueKindOutput`] as strings, a data-carrying variant as
    /// its single key.
    pub fn issue_kinds() -> Vec<String> {
        let schema = schemars::schema_for!(IssueKindOutput);
        let variants = schema
            .schema
            .subschemas
            .as_ref()
            .and_then(|s| s.one_of.clone())
            .unwrap_or_default();
        let mut kinds: Vec<String> = variants
            .iter()
            .flat_map(|v| {
                let schemars::schema::Schema::Object(obj) = v else {
                    return Vec::new();
                };
                let named = obj
                    .enum_values
                    .iter()
                    .flatten()
                    .filter_map(|value| value.as_str().map(String::from));
                let keyed = obj.object.iter().flat_map(|o| o.properties.keys().cloned());
                named.chain(keyed).collect()
            })
            .collect();
        kinds.sort();
        kinds
    }

    fn violation_kinds() -> Vec<String> {
        let schema = schemars::schema_for!(ViolationOutput);
        let mut kinds: Vec<String> = schema
            .schema
            .subschemas
            .as_ref()
            .and_then(|s| s.one_of.as_ref())
            .map(|variants| {
                variants
                    .iter()
                    .filter_map(|v| {
                        let schemars::schema::Schema::Object(obj) = v else {
                            return None;
                        };
                        obj.object.as_ref()?.properties.get("kind").and_then(|k| {
                            let schemars::schema::Schema::Object(k) = k else {
                                return None;
                            };
                            k.enum_values.as_ref()?.first()?.as_str().map(String::from)
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        kinds.sort();
        kinds
    }

    /// Build a filter from `--kind` values, refusing any name the wire
    /// vocabulary does not contain.
    pub fn new(names: &[String]) -> anyhow::Result<Self> {
        let valid: std::collections::BTreeSet<String> = Self::valid_kinds().into_iter().collect();
        let mut kinds = std::collections::BTreeSet::new();
        for name in names {
            if !valid.contains(name) {
                crate::refuse!(
                    RefusalKind::UnknownFindingKind,
                    "`--kind={name}` names no doctor finding kind. Valid kinds:\n  {}",
                    valid.iter().cloned().collect::<Vec<_>>().join("\n  ")
                );
            }
            kinds.insert(name.clone());
        }
        Ok(Self { kinds })
    }

    /// Whether `v` belongs to one of the named kinds.
    fn admits(&self, v: &CheckViolation) -> bool {
        self.kinds.contains(v.kind().to_string().as_str())
    }

    /// Whether `issue` belongs to one of the named kinds.
    fn admits_issue(&self, issue: &Issue) -> bool {
        self.kinds.contains(issue.kind.tag().as_str())
    }
}

/// Whether `--fix` under `filter` repairs findings of `kind`: every kind when
/// no `--kind` narrows the run, only the named ones otherwise.
fn repairs(filter: Option<&KindFilter>, kind: ViolationKind) -> bool {
    filter.is_none_or(|filter| filter.kinds.contains(kind.to_string().as_str()))
}

/// Each violation kind that carries a `sub_kind`, with every tag that field
/// can hold, read off the wire type's schema as [`KindFilter`] reads the kinds.
pub fn finding_sub_kinds() -> std::collections::BTreeMap<String, std::collections::BTreeSet<String>>
{
    let root = serde_json::to_value(schemars::schema_for!(ViolationOutput))
        .expect("a derived schema serializes");
    let tags = |def: &serde_json::Value| -> std::collections::BTreeSet<String> {
        let variants = match def["oneOf"].as_array() {
            Some(variants) => variants.iter().collect(),
            None => vec![def],
        };
        variants
            .into_iter()
            .flat_map(|variant| match variant["enum"].as_array() {
                Some(values) => values.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>(),
                None => variant["required"]
                    .as_array()
                    .filter(|keys| keys.len() == 1)
                    .map(|keys| keys.iter().filter_map(|k| k.as_str()).collect())
                    .unwrap_or_default(),
            })
            .map(str::to_owned)
            .collect()
    };
    root["oneOf"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|variant| {
            let kind = variant["properties"]["kind"]["enum"][0].as_str()?;
            let sub_kind = &variant["properties"]["sub_kind"];
            let reference = sub_kind["$ref"]
                .as_str()
                .or(sub_kind["allOf"][0]["$ref"].as_str())?;
            let definition = &root["definitions"][reference.rsplit('/').next()?];
            Some((kind.to_owned(), tags(definition)))
        })
        .collect()
}

/// What a `rwv doctor` run decided: whether the process exits non-zero.
///
/// The three runners return it and dispatch reads the exit from it, so no
/// caller holds a bool whose `true` it must remember means "exit 1".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Exit 0.
    Pass,
    /// Exit 1.
    Fail,
}

/// How much of the weave a doctor run looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The active project: pins, dangling references and integration
    /// hooks are scoped to it, and orphan detection is skipped (a repo absent
    /// from the active project may belong to another). A workspace with no
    /// active project has nothing to narrow to and is scanned weave-wide.
    ActiveProject,
    /// `--all`: every project, orphan detection across them included.
    Weave,
}

impl Scope {
    /// The scope `--all` asks for.
    pub fn from_all_flag(all: bool) -> Self {
        if all {
            Self::Weave
        } else {
            Self::ActiveProject
        }
    }
}

/// The one place `rwv doctor` decides whether to exit non-zero, text and
/// `--json` alike.
///
/// `severities` are those of the findings the run reports. Without `--kind`,
/// only an error-severity finding fails the run; a warning-severity one
/// passes. `--kind` has already narrowed the findings to what the filter
/// admits, so any survivor fails the run regardless of severity: that is what
/// lets a CI gate escalate a warning-severity kind such as `tool-missing` by
/// naming it.
fn doctor_verdict(
    kind_filter: Option<&KindFilter>,
    severities: impl IntoIterator<Item = crate::integration::Severity>,
) -> Verdict {
    let mut severities = severities.into_iter();
    let failed = match kind_filter {
        Some(_) => severities.next().is_some(),
        None => severities.any(|severity| severity == crate::integration::Severity::Error),
    };
    if failed {
        Verdict::Fail
    } else {
        Verdict::Pass
    }
}

/// Under [`Repair::Apply`], the repairable subset is remediated in place before
/// the report is rendered, so a repaired workspace reports healthy.
///
/// Both of its inputs are collected elsewhere and shared with
/// [`run_check_json`]: `collect_doctor_violations` for the core findings and
/// `collect_doctor_issues` for the integrations'. The only thing this
/// function raises itself is a `--fix` arm's own failure, which `--json` has no
/// `--fix` to produce.
///
/// [`Scope`] says how much of the weave is checked.
///
/// Returns [`Verdict::Fail`] when `kind_filter` is absent and some finding is
/// error-severity, or when it is present and it admits any finding regardless
/// of severity; [`Verdict::Pass`] otherwise. [`run_check_json`] follows the
/// same contract.
///
/// `ctx` is the already-resolved invocation context (with `--project` baked
/// in when passed). Handlers must not re-resolve.
///
#[allow(clippy::too_many_arguments)]
pub fn run_check(
    ctx: &crate::workspace::WorkspaceContext,
    repair: Repair,
    scope: Scope,
    abandon_lost_pins: Option<crate::cli::consent::AbandonLostPinsConsent>,
    claim_releases: crate::cli::consent::ClaimReleases,
    drift: crate::cli::consent::DriftConsents,
    dropping_unknown_keys: Option<crate::cli::consent::DropUnknownKeysConsent>,
    dropping_unrecognized_refs: Option<crate::cli::consent::DropUnrecognizedRefsConsent>,
    kind_filter: Option<&KindFilter>,
) -> anyhow::Result<Verdict> {
    use crate::integration::Severity;

    let mut fix_errors = FixErrors::default();
    let mut held = HeldDrift {
        resolving: match repair {
            Repair::Apply => drift.edited,
            _ => Default::default(),
        },
        taking: drift
            .take_files_as_edits
            .filter(|_| repair == Repair::Apply),
        refused: crate::diagnosis::Report::default(),
        abandoning: drift
            .abandon_interrupted
            .filter(|_| repair == Repair::Apply),
        dropping_unknown_keys: dropping_unknown_keys.filter(|_| repair == Repair::Apply),
        dropping_unrecognized_refs: dropping_unrecognized_refs.filter(|_| repair == Repair::Apply),
        engaged: std::collections::HashSet::new(),
        unread: false,
        refreshed: false,
        homes: Homes::default(),
    };
    let fix = repair == Repair::Apply;

    let repairs = |kind| fix && repairs(kind_filter, kind);
    let project_scope = match scope {
        Scope::Weave => None,
        Scope::ActiveProject => ctx.active_project(),
    };
    if let (true, Some(consent)) = (fix, &abandon_lost_pins) {
        refuse_unreported_lost_pins(
            consent,
            repairs(ViolationKind::WorkweaveDrift),
            &scan_member_gaps(&crate::views::Views::new(), ctx, project_scope),
            &live_member_slots(&crate::views::Views::new(), ctx, project_scope),
        )?;
    }
    {
        let views = &crate::views::Views::new();
        if repairs(ViolationKind::WorkweaveTreeIntegrity) {
            match crate::weave_moved::carry(ctx.primary_path()) {
                Ok(carry) => {
                    for c in carry.workweaves {
                        outln!(
                        "[fixed] core: the weave root moved from {}: carried workweave `{}` of \
                         project `{}` at {} ({} checkout(s) reattached, {} operation record(s) \
                         rewritten)",
                        c.old_root.display(),
                        c.name,
                        c.project,
                        c.now.display(),
                        c.checkouts,
                        c.records
                    );
                    }
                    for u in &carry.urls {
                        outln!(
                            "[fixed] core: the weave root moved: re-pointed {} of project `{}` \
                             from {} to {}",
                            u.repo,
                            u.project,
                            u.was,
                            u.now
                        );
                    }
                    for u in &carry.left {
                        outln!(
                            "[warning: provenance] core: {} of project `{}` is at {}, outside \
                             the weave root that moved, so it stays; `rwv member set-url {} \
                             <url>` re-points it",
                            u.repo,
                            u.project,
                            u.url,
                            u.repo
                        );
                    }
                }
                Err(e) => fix_errors.push(crate::integration::IssueMessage::failed(
                    "weave-moved --fix failed",
                    &e,
                )),
            }
        }
        if repairs(ViolationKind::InterruptedCheckoutWrite) {
            repair_interrupted_checkout_writes(
                views,
                ctx,
                &reach_of(scope, ctx.active_project(), ctx),
                &mut fix_errors,
            );
        }
        if repairs(ViolationKind::MarkedBare) {
            repair_marked_bare_clones(
                views,
                ctx.primary_path(),
                &reach_of(scope, ctx.active_project(), ctx),
                &mut fix_errors,
            );
        }
        if repairs(ViolationKind::UnparseableProject) {
            drop_unknown_keys_before_load(views, ctx, project_scope, dropping_unknown_keys);
        }
        if repairs(ViolationKind::WorkweaveDrift) {
            repair_member_gaps(
                views,
                ctx,
                project_scope,
                abandon_lost_pins,
                &mut fix_errors,
            );
        }
        if repairs(ViolationKind::CloneTopology) {
            repair_standalone_members(views, ctx, project_scope, &mut fix_errors);
        }
        if repairs(ViolationKind::UninitializedSubmodule) {
            repair_uninitialized_submodules(views, ctx, project_scope);
        }
    }

    let views = &crate::views::Views::new();
    let world = load_doctor_world(views, ctx, scope)?;

    if fix {
        apply_workspace_repairs(views, ctx, &world, kind_filter, &mut fix_errors);
    }

    let mut findings = collect_doctor_violations(views, ctx, &world, ScanProgress::Heartbeat);
    held.homes = Homes {
        here: ctx.active_path().to_path_buf(),
        primary: world.workspace_dir.clone(),
        workweaves: findings.workweave_dirs.clone(),
    };

    if !fix {
        let violations = std::mem::take(&mut findings.violations);
        let pass = settle_held_drift(
            &world.backends,
            views,
            &violations,
            &findings.repo_locations,
            &mut held,
            &mut fix_errors,
        );
        findings.violations = drift_findings_standing(
            &world.backends,
            views,
            violations,
            &findings.repo_locations,
            &pass,
        );
    }
    if fix {
        refuse_unreported_consents(
            &held,
            &claim_releases,
            &findings,
            kind_filter,
            ctx.active_project(),
            repairs(ViolationKind::ClaimUnreadable),
            repairs(ViolationKind::ClaimHolderUnreachable),
            repairs(ViolationKind::CheckoutBusy),
        )?;
    }
    let recorded = match (fix, &held.taking) {
        (true, Some(taking)) => record_unrecorded(
            &world.backends,
            views,
            &findings.unrecorded,
            taking,
            &held.homes,
            kind_filter,
            &mut fix_errors,
        ),
        _ => std::collections::HashSet::new(),
    };
    let findings = findings.reporting_unrecorded(&recorded, &held.homes);
    let mut findings = findings;
    if fix {
        let (in_scope, out_of_scope): (Vec<_>, Vec<_>) = std::mem::take(&mut findings.violations)
            .into_iter()
            .partition(|v| repairs(v.kind()));
        let mut violations = apply_finding_repairs(
            views,
            ctx,
            &world,
            in_scope,
            &findings.repo_locations,
            claim_releases,
            &mut held,
            &mut fix_errors,
        );
        if repairs(ViolationKind::MemberPermissions) {
            violations = repair_member_permissions(
                views,
                ctx,
                &world.input.projects,
                world.project_scope(),
                &world.reach,
                violations,
                &mut fix_errors,
            );
        }
        if repairs(ViolationKind::WorkweaveTreeIntegrity) {
            relist_this_root(views, ctx, &mut fix_errors);
        }
        violations.extend(out_of_scope);
        findings.violations = violations;
    }

    let findings = findings
        .with_issues(collect_doctor_issues(
            views,
            ctx,
            &world,
            repair,
            kind_filter,
        ))
        .admitting(kind_filter);
    let lines = text_report(
        findings,
        fix_errors,
        &world.workspace_dir,
        ctx.primary_path(),
        scope == Scope::Weave,
    );

    for ReportLine { token, issue } in &lines {
        let severity = match issue.severity {
            Severity::Warning => "warning",
            Severity::Error => "error",
        };
        outln!("[{severity}: {token}] {}: {}", issue.source, issue.message);
    }
    if lines.is_empty() {
        eprintln!("doctor: no findings");
    }
    let mut refused_on: Vec<String> = Vec::new();
    for kind in lines.iter().filter_map(|line| line.issue.message.refusal()) {
        let token = kind.token();
        if !refused_on.contains(&token) {
            refused_on.push(token);
        }
    }
    if !refused_on.is_empty() {
        eprintln!();
        for token in refused_on {
            eprintln!("rwv explain {token}");
        }
    }
    let verdict = doctor_verdict(kind_filter, lines.iter().map(|line| line.issue.severity));

    held.refused.into_result()?;
    if fix && !held.unread && !held.refreshed {
        for (dir, _) in held.resolving.named() {
            if !held.engaged.contains(&CanonicalPath::of(dir)) {
                outln!("{}: already resolved; nothing to do", dir.display());
            }
        }
    }
    Ok(verdict)
}

/// The payload for `rwv doctor --json`: every finding the run holds, one
/// record each, with the resolved workspace context beside them.
pub fn build_doctor_json(
    findings: DoctorFindings,
    workspace_dir: &Path,
    resolution: Option<Resolution>,
    plugins: Vec<crate::plugins::PluginRecord>,
    advisories: Vec<crate::workspace::AdvisoryOutput>,
) -> DoctorJsonOutput {
    let workweave_dirs = &findings.workweave_dirs;
    DoctorJsonOutput {
        schema_url: DOCTOR_SCHEMA_URL.to_owned(),
        violations: findings
            .violations
            .into_iter()
            .map(|v| ViolationOutput::from_violation(v, workspace_dir, workweave_dirs))
            .collect(),
        issues: findings
            .issues
            .into_iter()
            .map(IssueOutput::from_issue)
            .collect(),
        advisories,
        plugins,
        resolution,
    }
}

/// Everything `rwv doctor` reads off disk before any scan runs: the workspace
/// session, the loaded manifests, and each on-disk repo's HEAD.
///
/// `head_read_failures`, `lock_resolve_failures` and `projects_dir_read_error`
/// are raised as findings by [`collect_doctor_violations`] rather than here,
/// so both renderers see them on the same terms as every other scan.
/// The backend doctor reads each checkout of the weave with: the type its
/// manifest entry declares, else the one its directory opens as.
struct Backends {
    roots: Vec<PathBuf>,
    by_path: BTreeMap<String, crate::manifest::VcsType>,
    opened: std::sync::Mutex<std::collections::HashMap<PathBuf, Option<crate::manifest::VcsType>>>,
}

impl Backends {
    fn at(&self, dir: &Path) -> Box<dyn crate::vcs::Vcs> {
        let rel = self
            .roots
            .iter()
            .filter_map(|root| dir.strip_prefix(root).ok())
            .min_by_key(|rel| rel.components().count());
        if rel.is_some_and(|rel| {
            rel.components().next()
                == Some(std::path::Component::Normal(std::ffi::OsStr::new(
                    crate::workspace::PROJECTS_DIR,
                )))
        }) {
            return crate::vcs::project_vcs();
        }
        let declared = rel.and_then(|rel| {
            self.by_path
                .get(&crate::path_spelling::weave_relative(rel))
                .copied()
        });
        let vcs_type = declared.or_else(|| {
            *self
                .opened
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(dir.to_path_buf())
                .or_insert_with(|| crate::manifest::VcsType::opening(dir).ok().flatten())
        });
        vcs_type.map_or_else(crate::vcs::project_vcs, crate::vcs::vcs_for)
    }
}

struct DoctorWorld {
    workspace_dir: PathBuf,
    session: crate::workspace::WorkspaceSession,
    backends: Backends,
    project_vcs: Box<dyn crate::vcs::Vcs>,
    active_project: Option<crate::manifest::ProjectName>,
    scope: Scope,
    reach: Reach,
    input: CheckInput,
    unparseable_projects: Vec<UnparseableProject>,
    head_read_failures: Vec<(RepoPath, String)>,
    lock_resolve_failures: Vec<(crate::manifest::ProjectName, RepoPath)>,
    /// `Some((path, error))` when `projects/` exists but could not be listed.
    /// `scan_projects` swallows exactly this error and returns an empty
    /// list, which is indistinguishable downstream from a workspace that
    /// genuinely has no projects — this is the probe that tells the two apart
    /// before that swallowing happens.
    projects_dir_read_error: Option<(PathBuf, String)>,
    /// The walk of `projects/` the loaded projects came from. Its other two
    /// lists are the directories sitting there that rwv does not read as a
    /// project, and each is raised as a finding rather than passed over.
    project_scan: crate::workspace::ProjectScan,
}

impl DoctorWorld {
    /// `Some(name)` restricts a scan to one project's registry or findings;
    /// `None` visits every project. A workspace with no active project takes
    /// the weave-wide path even without `--all`, because there is nothing to
    /// narrow to.
    fn project_scope(&self) -> Option<&ProjectName> {
        match self.scope {
            Scope::Weave => None,
            Scope::ActiveProject => self.active_project.as_ref(),
        }
    }
}

fn reach_of(
    scope: Scope,
    active_project: Option<&ProjectName>,
    ctx: &crate::workspace::WorkspaceContext,
) -> Reach {
    match (scope, active_project, &ctx.checkout) {
        (Scope::ActiveProject, Some(project), crate::workspace::Checkout::Workweave { .. }) => {
            Reach::Seat {
                project: project.clone(),
                dir: ctx.active_path().to_path_buf(),
            }
        }
        (Scope::ActiveProject, Some(project), crate::workspace::Checkout::Primary { .. }) => {
            Reach::Project(project.clone())
        }
        _ => Reach::Weave,
    }
}

struct UnparseableProject {
    project: crate::manifest::ProjectName,
    manifest_path: PathBuf,
    message: String,
    sub_kind: UnparseableProjectKind,
    earlier: bool,
}

impl UnparseableProject {
    fn new(
        project: &crate::manifest::ProjectName,
        manifest_path: PathBuf,
        failure: &anyhow::Error,
    ) -> Self {
        Self {
            project: project.clone(),
            manifest_path,
            message: format!("{failure:#}"),
            sub_kind: UnparseableProjectKind::of(failure),
            earlier: crate::refusal::kind_of(failure)
                == Some(crate::refusal::RefusalKind::Unmigrated),
        }
    }
}

fn load_doctor_world(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    scope: Scope,
) -> anyhow::Result<DoctorWorld> {
    use crate::manifest::Project;
    use crate::workspace::WorkspaceSession;

    let workspace_dir = ctx.active_path().to_path_buf();
    let session = WorkspaceSession::new(&workspace_dir);
    let repos_on_disk = crate::workspace::scan_repos_on_disk(&workspace_dir);
    let active_project: Option<crate::manifest::ProjectName> = ctx.active_project().cloned();

    let projects_dir_path = projects_dir(&workspace_dir);
    let projects_dir_read_error = match std::fs::read_dir(&projects_dir_path) {
        Ok(_) => None,
        // A workspace with no `projects/` at all yet (before the first `rwv
        // add`) is a different, unremarkable state — only a directory that
        // exists and refuses to be listed is the finding.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => Some((projects_dir_path, format!("{e:#}"))),
    };

    let mut projects = Vec::new();
    let mut known_repos = BTreeSet::new();
    let mut lock_resolve_failures: Vec<(crate::manifest::ProjectName, RepoPath)> = Vec::new();
    let mut unparseable_projects: Vec<UnparseableProject> = Vec::new();
    let mut resolved_locks: std::collections::HashMap<
        crate::manifest::ProjectName,
        crate::manifest::ResolvedLockFile,
    > = std::collections::HashMap::new();

    let project_scan = crate::workspace::scan_projects(&workspace_dir);

    for name in &project_scan.projects {
        let dir = project_dir(&workspace_dir, name);
        let manifest_path = dir.join(Manifest::FILE_NAME);

        if scope == Scope::ActiveProject {
            if let Some(ref active) = active_project {
                if name != active {
                    if let Err(e) = Manifest::from_path(&manifest_path) {
                        unparseable_projects.push(UnparseableProject::new(name, manifest_path, &e));
                    }
                    continue;
                }
            }
        }

        match Project::from_dir(&dir, name.clone()) {
            Ok(project) => {
                // Resolving against the on-disk repos is what makes the
                // canonical-SHA equality in `find_violations` work
                // uniformly for tag-form, branch-form and SHA-form locks.
                // An entry that will not resolve is kept as a failure
                // rather than dropped: dropping it leaves the repo with no
                // `head_revisions` entry, which reads as healthy.
                if let Some(raw_lock) = project.lock.clone() {
                    let (resolved, failures) = raw_lock.resolve_versions(views, &workspace_dir);
                    for (unresolved, _raw_rev, _) in failures {
                        if !crate::workweave::is_dangling_link(
                            &workspace_dir.join(unresolved.as_path()),
                        ) {
                            lock_resolve_failures.push((project.name.clone(), unresolved));
                        }
                    }
                    resolved_locks.insert(project.name.clone(), resolved);
                }

                for repo_path in project.manifest.iter_repo_paths() {
                    known_repos.insert(repo_path.clone());
                }
                known_repos.extend(members_its_workweaves_list(&workspace_dir, name));
                projects.push(project);
            }
            Err(e) => {
                // The whole chain, not either end of it. Loading a project
                // reads two files with two different remedies, and the
                // layer naming which one failed is minted by the loader
                // that failed — so an outermost-only or innermost-only
                // render drops either the remedy or the file it applies to.
                unparseable_projects.push(UnparseableProject::new(name, manifest_path, &e));
            }
        }
    }

    let mut head_revisions = BTreeMap::new();
    let mut head_read_failures: Vec<(RepoPath, String)> = Vec::new();
    let mut detected: BTreeMap<RepoPath, crate::manifest::VcsType> = BTreeMap::new();
    let reach = reach_of(scope, active_project.as_ref(), ctx);
    for repo_path in repos_on_disk
        .iter()
        .filter(|repo| reach == Reach::Weave || known_repos.contains(*repo))
    {
        let abs = workspace_dir.join(repo_path.as_path());
        let vcs = match crate::manifest::VcsType::opening(&abs) {
            Ok(Some(vcs_type)) => {
                detected.insert(repo_path.clone(), vcs_type);
                crate::vcs::vcs_for(vcs_type)
            }
            Ok(None) => continue,
            Err(e) => {
                head_read_failures.push((repo_path.clone(), format!("{e:#}")));
                continue;
            }
        };
        match views.named_head(&*vcs, &abs) {
            Ok(rev) => {
                head_revisions.insert(repo_path.clone(), rev);
            }
            Err(e) if e.is_marked_bare() => {}
            Err(e) => head_read_failures.push((repo_path.clone(), format!("{e:#}"))),
        }
    }

    // Orphan detection is weave-wide by construction: a repo is orphaned only
    // if it belongs to *no* project, which a partial load cannot establish,
    // and a project whose manifest did not load may claim any clone.
    let check_orphans =
        (scope == Scope::Weave || active_project.is_none()) && unparseable_projects.is_empty();

    let unknown_segment_repos = crate::workspace::scan_unknown_segment_repos(&workspace_dir);

    let clones_at_placement = projects
        .iter()
        .flat_map(|project| {
            project
                .manifest
                .iter_entries()
                .filter(|(repo, _)| !repos_on_disk.contains(repo))
                .filter_map(|(repo, entry)| {
                    clone_at_placement(views, &workspace_dir, &project.manifest, repo, entry)
                        .map(|placed| ((project.name.clone(), repo.clone()), placed))
                })
                .collect::<Vec<_>>()
        })
        .collect();

    let dangling_links = projects
        .iter()
        .flat_map(|project| project.manifest.iter_repo_paths())
        .filter(|repo| crate::workweave::is_dangling_link(&workspace_dir.join(repo.as_path())))
        .cloned()
        .collect();

    let input = CheckInput {
        known_repos,
        repos_on_disk,
        dangling_links,
        clones_at_placement,
        unknown_segment_repos,
        projects,
        head_revisions,
        resolved_locks,
        check_orphans,
    };

    let declared: BTreeMap<&RepoPath, crate::manifest::VcsType> = input
        .projects
        .iter()
        .flat_map(|project| project.manifest.iter_entries())
        .map(|(path, entry)| (path, entry.vcs_type))
        .collect();
    let mut roots: Vec<PathBuf> = vec![workspace_dir.clone()];
    if let crate::workspace::Checkout::Primary { .. } = &ctx.checkout {
        roots.extend(
            reach
                .workweaves(views, ctx.primary_path())
                .into_iter()
                .map(|(_, dir)| dir),
        );
    }
    let mut by_path: BTreeMap<String, crate::manifest::VcsType> = detected
        .iter()
        .map(|(path, vcs_type)| (path.as_str().to_owned(), *vcs_type))
        .collect();
    by_path.extend(
        declared
            .iter()
            .map(|(path, vcs_type)| (path.as_str().to_owned(), *vcs_type)),
    );
    let backends = Backends {
        roots,
        by_path,
        opened: Default::default(),
    };
    Ok(DoctorWorld {
        workspace_dir,
        session,
        backends,
        project_vcs: crate::vcs::project_vcs(),
        active_project,
        scope,
        reach,
        input,
        unparseable_projects,
        head_read_failures,
        lock_resolve_failures,
        projects_dir_read_error,
        project_scan,
    })
}

/// Whether the drift scan announces its progress on stderr.
///
/// A workspace-scale run (80+ workweaves × ~13 repos) is silent for many
/// seconds otherwise, and the operator cannot tell it apart from a hang. The
/// wire format stays silent: stdout carries the document and a caller piping
/// it has no report to read the heartbeat against.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ScanProgress {
    Silent,
    Heartbeat,
}

/// What one `rwv doctor` run found, in the scope it ran under and through the
/// kind filter it was given: the only input either renderer takes.
///
/// Its fields are private, so nothing outside this module can build one or
/// change what it holds; a renderer cannot be handed findings some other
/// collection produced.
///
/// `repo_locations` resolves a `(workweave, repo)` pair from a violation back
/// to the worktree it was observed in, which is what the text renderer's
/// `--fix` arms need to act on a finding they did not scan for themselves.
pub struct DoctorFindings {
    violations: Vec<CheckViolation>,
    issues: Vec<Issue>,
    /// The checkouts whose drift was unread for want of a record of where
    /// they stood: reported as issues once `--fix` has had its chance to
    /// record the files as standing on the tip.
    unrecorded: Vec<UnrecordedCheckout>,
    filtered: bool,
    workweave_dirs: std::collections::HashMap<WorkweaveId, std::path::PathBuf>,
    repo_locations: std::collections::HashMap<(Option<WorkweaveId>, RepoPath), std::path::PathBuf>,
}

/// A checkout that differs from its branch's tip and whose VCS holds no
/// record of where it stood, with the finding that says so.
struct UnrecordedCheckout {
    workweave: Option<WorkweaveId>,
    repo: RepoPath,
    at: std::path::PathBuf,
    said: String,
}

impl UnrecordedCheckout {
    fn issue(&self) -> Issue {
        Issue {
            kind: IssueKind::CoreFinding,
            source: IssueSource::Core,
            severity: crate::integration::Severity::Error,
            message: self.said.clone().into(),
            safe_to_fix: false,
        }
    }
}

impl DoctorFindings {
    /// The findings for the unrecorded checkouts `--fix` did not record.
    fn reporting_unrecorded(
        mut self,
        recorded: &std::collections::HashSet<std::path::PathBuf>,
        homes: &Homes,
    ) -> Self {
        let left = std::mem::take(&mut self.unrecorded);
        self.issues.extend(
            left.into_iter()
                .filter(|checkout| !recorded.contains(&checkout.at))
                .map(|mut checkout| {
                    if let Some(home) = homes.elsewhere(&checkout.workweave) {
                        checkout.said.push_str(&format!(
                            "; the checkout is in another workspace, where `{}` records its files \
                             as edits",
                            crate::diagnosis::in_workspace(
                                &crate::consent_lines::take_files_as_edits(&checkout.at),
                                home
                            )
                        ));
                    }
                    checkout.issue()
                }),
        );
        self
    }

    fn with_issues(mut self, issues: Vec<Issue>) -> Self {
        self.issues.extend(issues);
        self
    }

    /// Narrowed to what `kind_filter` admits, on both channels. Each record
    /// that survives is unchanged.
    fn admitting(mut self, kind_filter: Option<&KindFilter>) -> Self {
        if let Some(filter) = kind_filter {
            self.violations.retain(|v| filter.admits(v));
            self.issues.retain(|issue| filter.admits_issue(issue));
            self.filtered = true;
        }
        self
    }
}

/// What `rwv doctor --fix` could not repair, each with the condition it was
/// refused on where a refusal stopped it.
#[derive(Default)]
struct FixErrors(Vec<crate::integration::IssueMessage>);

impl FixErrors {
    fn push(&mut self, message: impl Into<crate::integration::IssueMessage>) {
        self.0.push(message.into());
    }
}

/// The text report's lines for `findings`: its violations, collapsed by class
/// unless a kind filter narrowed them, then `fix_errors`, then its issues.
///
/// The filtered view is the drill-down: the admitted kinds render itemized,
/// bypassing the per-class count collapse, because `--kind` is what replaces
/// `--json | jq` for triage and must show the records, not the count line
/// that pointed there.
fn text_report(
    findings: DoctorFindings,
    fix_errors: FixErrors,
    workspace_dir: &Path,
    primary: &Path,
    all: bool,
) -> Vec<ReportLine> {
    use crate::integration::Severity;
    let workweave_dirs = &findings.workweave_dirs;
    let token_of = |v: &CheckViolation| {
        ViolationOutput::from_violation(v.clone(), workspace_dir, workweave_dirs).token()
    };
    let places = Places {
        here: workspace_dir,
        primary,
        workweaves: workweave_dirs,
        all,
    };
    let mut lines = if findings.filtered {
        itemized_violations_to_issues(findings.violations, &places, token_of)
    } else {
        violations_to_issues(findings.violations, &places, token_of)
    };
    let issues = fix_errors
        .0
        .into_iter()
        .map(|message| Issue {
            kind: IssueKind::CoreFinding,
            source: IssueSource::Core,
            severity: Severity::Error,
            message,
            safe_to_fix: true,
        })
        .chain(findings.issues);
    lines.extend(issues.map(|issue| ReportLine {
        token: issue.kind.tag(),
        issue,
    }));
    lines
}

/// One line of the text report: a finding, and the name `rwv explain` takes
/// for it — the `kind` and `sub_kind` `--json` carries, in one token.
struct ReportLine {
    token: String,
    issue: Issue,
}

/// The one place `rwv doctor` decides which scans run.
///
/// Both renderers consume what this returns — the text report in
/// [`run_check`] and the wire format in [`run_check_json`] — so a scan
/// reachable from one of them is reachable from the other by construction.
/// Deciding twice is what let a whole finding kind reach the text report and
/// never the JSON one.
///
/// Repairs are not collection: `--fix` runs its bulk arms before this and its
/// per-finding arms over the vector this returns, so a scan here always
/// observes the state the operator is left in. The merge-driver-config probe
/// relies on that ordering rather than on a `fix` flag of its own — under
/// `--fix` the plant has already run, so the probe sees the config present.
///
/// Findings an integration raised are outside this vector; they are `Issue`s,
/// and [`collect_doctor_issues`] is the pass both renderers take them from.
/// Whether `dir` is stopped in a VCS operation of a workspace that records
/// an operation of its own: its HEAD and edits are that operation's until it
/// ends.
fn stopped_in_recorded_operation(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    dir: &Path,
) -> bool {
    views.mid_operation(vcs, dir).is_some()
        && crate::workspace::WorkspaceContext::resolve_unbound(dir)
            .ok()
            .is_some_and(|ctx| {
                matches!(crate::op_state::read_owner(ctx.active_path()), Ok(Some(_)))
            })
}

fn collect_doctor_violations(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    world: &DoctorWorld,
    progress: ScanProgress,
) -> DoctorFindings {
    use crate::workspace::Checkout;

    let workspace_dir = &world.workspace_dir;
    let input = &world.input;
    let backends = &world.backends;
    let project_vcs = crate::vcs::project_vcs();
    let project_scope = world.project_scope();
    let reach = &world.reach;

    let mut violations = find_violations(input);

    let member_gaps = scan_member_gaps(views, ctx, project_scope);
    violations.extend(member_gaps.iter().map(MemberGap::finding));
    violations.extend(
        member_slots(views, ctx, &input.projects, project_scope, reach)
            .iter()
            .filter_map(member_permissions_finding),
    );
    violations.extend(scan_role_disagreements(ctx, &input.projects));
    let leftovers = scan_leftover_checkouts(views, ctx, project_scope, &input.projects);
    violations.retain(|v| match v {
        CheckViolation::OrphanedClone { path, .. } => !leftovers.iter().any(|l| {
            matches!(l, CheckViolation::WorkweaveDrift { workweave: None, repo, .. } if repo == path)
        }),
        _ => true,
    });
    violations.extend(leftovers);
    if *reach == Reach::Weave {
        violations.extend(scan_workweave_orphans(views, ctx));
    }
    violations.extend(scan_ignored_manifest_keys(&input.projects));
    let mut unjudged: Vec<String> = Vec::new();
    let mut unrecorded: Vec<UnrecordedCheckout> = Vec::new();
    let accounting = crate::alignment::Accounting::scan(views, ctx.primary_path());
    violations.extend(scan_history_disagreements(
        &input.projects,
        &accounting,
        &mut unjudged,
    ));
    violations.extend(scan_pins(views, ctx, world, &mut unjudged));

    match primary_pointer(ctx.primary_path()) {
        Some(PointerContent::Selects(active_name)) => {
            let project_dir = project_dir(ctx.primary_path(), &active_name);
            if !project_dir.is_dir() {
                violations.push(CheckViolation::DanglingActiveProject {
                    project: active_name,
                    missing_dir: project_dir,
                });
            }
        }
        Some(PointerContent::Unreadable { path, detail }) => {
            violations.push(CheckViolation::UnreadableActiveProject {
                path: path.reported(),
                detail,
            });
        }
        None => {}
    }

    violations.extend(scan_weave_root_identity(
        ctx.primary_path(),
        ctx.active_path(),
        reach,
    ));

    for unparseable in world.unparseable_projects.iter().filter(|p| !p.earlier) {
        violations.push(CheckViolation::UnparseableProject {
            project: unparseable.project.clone(),
            manifest_path: unparseable.manifest_path.clone(),
            message: unparseable.message.clone(),
            sub_kind: unparseable.sub_kind,
        });
    }

    violations.extend(
        crate::migrate::scan(views, ctx.primary_path(), reach)
            .into_iter()
            .map(|site| CheckViolation::Unmigrated { site }),
    );

    violations.extend(scan_workweave_tree_integrity(
        views,
        ctx.primary_path(),
        reach,
    ));
    violations.extend(scan_unreadable_owned_state(workspace_dir));
    violations.extend(scan_confusable_siblings(
        ctx.primary_path(),
        &input.projects,
    ));
    violations.extend(scan_provenance(views, ctx, workspace_dir, &input.projects));
    violations.extend(scan_phantom_merge_drivers(workspace_dir, &input.projects));

    // Warning severity throughout, so `--json` reports them while the default
    // exit status stays 0. The scan needs an `IntegrationContext`, which is
    // why it is not part of `find_violations`.
    {
        use crate::integration::Integration;
        let builtin = crate::integrations::builtin_integrations();
        let integrations: Vec<&dyn Integration> = builtin.iter().map(|b| b.as_ref()).collect();
        let cargo = crate::integrations::CargoWorkspace;
        for project in &input.projects {
            let detection_cache = crate::integration_runner::build_detection_cache(
                &integrations,
                workspace_dir,
                project.manifest.iter_entries(),
            );
            let ctx_base = IntegrationContextBase::new(
                &world.session,
                &project.name,
                &detection_cache,
                project.manifest.workweave.as_ref(),
            );
            let default_cfg = crate::manifest::IntegrationConfig::default();
            let cargo_cfg = project
                .manifest
                .integrations
                .get(cargo.name())
                .unwrap_or(&default_cfg);
            let cargo_ctx = ctx_base.build_context(cargo_cfg, &project.manifest);
            if let Ok(vs) = scan_cargo_ecosystem(&cargo_ctx) {
                violations.extend(vs);
            }
        }
    }

    violations.extend(scan_uninitialized_submodules_in_workweaves(
        views,
        ctx,
        project_scope,
    ));

    violations.extend(scan_clone_topology(
        backends,
        views,
        ctx.primary_path(),
        &input.known_repos,
        reach,
    ));

    violations.extend(scan_alignment(
        views,
        ctx.primary_path(),
        &input.projects,
        reach,
        &accounting,
        &mut unjudged,
    ));

    // Index-drift and working-tree-drift over every materialized worktree a
    // manifest names, plus — from primary — each workweave's copy. Deduped by
    // `(workweave, abs)` so repos shared between projects cost one round of
    // git subprocesses, and classified in a single pass by `classify_drift`.
    let mut workweave_dirs: std::collections::HashMap<WorkweaveId, std::path::PathBuf> =
        std::collections::HashMap::new();
    let mut index_scan: Vec<(Option<WorkweaveId>, std::path::PathBuf, RepoPath)> = Vec::new();
    let mut scan_seen: std::collections::HashSet<(Option<WorkweaveId>, std::path::PathBuf)> =
        std::collections::HashSet::new();

    for project in &input.projects {
        for repo_path in project.manifest.iter_repo_paths() {
            let abs = workspace_dir.join(repo_path.as_path());
            if abs.exists() && scan_seen.insert((None, abs.clone())) {
                index_scan.push((None, abs, repo_path.clone()));
            }
        }
    }

    if matches!(ctx.checkout, Checkout::Primary { .. }) {
        for (ww, ww_dir) in reach.workweaves(views, ctx.primary_path()) {
            workweave_dirs.insert(ww.clone(), ww_dir.clone());
            if !reach.reads_workweave_checkouts() {
                continue;
            }
            for project in &input.projects {
                for repo_path in project.manifest.iter_repo_paths() {
                    let abs = ww_dir.join(repo_path.as_path());
                    if abs.exists() && scan_seen.insert((Some(ww.clone()), abs.clone())) {
                        index_scan.push((Some(ww.clone()), abs, repo_path.clone()));
                    }
                }
            }
        }
    }
    let mut project_repos: std::collections::HashSet<std::path::PathBuf> =
        std::collections::HashSet::new();
    for project in &input.projects {
        let Ok(project_repo_path) = RepoPath::new(project_rel_path(&project.name)) else {
            continue;
        };
        let homes = std::iter::once((None, workspace_dir.clone())).chain(
            workweave_dirs
                .iter()
                .filter(|_| reach.reads_workweave_checkouts())
                .map(|(ww, dir)| (Some(ww.clone()), dir.clone())),
        );
        for (ww, dir) in homes {
            let abs = dir.join(project_repo_path.as_path());
            if abs.is_dir() && scan_seen.insert((ww.clone(), abs.clone())) {
                project_repos.insert(abs.clone());
                index_scan.push((ww, abs, project_repo_path.clone()));
            }
        }
    }
    drop(scan_seen);

    let this_workweave = workweaves_in_scope(views, ctx, None)
        .into_iter()
        .find(|_| matches!(ctx.checkout, Checkout::Workweave { .. }))
        .map(|(workweave, _, _)| workweave);
    let total_scans = index_scan.len();
    let progress_every = total_scans.div_ceil(20).max(1);
    if progress == ScanProgress::Heartbeat && total_scans > 0 {
        eprintln!("doctor: scanning {total_scans} checkout(s) for drift...");
    }

    for (i, (ww_label, repo_abs, repo_path)) in index_scan.iter().enumerate() {
        let vcs = &*backends.at(repo_abs);
        if progress == ScanProgress::Heartbeat && total_scans >= 50 && (i + 1) % progress_every == 0
        {
            eprintln!("doctor: scanned {}/{total_scans}", i + 1);
        }
        // A worktree whose link names a git directory that is gone fails
        // every git command in it, so classifying it would misreport that as
        // live edits. It is reported as missing-canonical-clone when the
        // store it named is gone, and as workweave-drift otherwise.
        if crate::workweave::is_dangling_link(repo_abs) {
            let workweave = ww_label.clone().or_else(|| this_workweave.clone());
            let canonical_path = ctx.primary_path().join(repo_path.as_path());
            if let (Some(workweave), false) = (workweave, canonical_path.exists()) {
                violations.push(CheckViolation::MissingCanonicalClone {
                    workweave,
                    repo: repo_path.clone(),
                    canonical_path,
                });
            }
            continue;
        }

        if views
            .checkout(vcs, repo_abs)
            .is_ok_and(|view| !view.reports_edits())
            || stopped_in_recorded_operation(vcs, views, repo_abs)
        {
            continue;
        }
        let project_repo = project_repos.contains(repo_abs);
        let ((index_kinds, working_tree_kinds), moved) = match read_drift(vcs, views, repo_abs) {
            Ok(reading) if reading.left.is_none() && project_repo => continue,
            Err(_) if project_repo => continue,
            Err(crate::cause::Cause::Vcs(e)) if e.is_marked_bare() => continue,
            Ok(reading) => (drift_findings(&reading), reading.moved_under()),
            Err(e) => {
                let at = |action| {
                    crate::vcs::spelled(vcs, action)
                        .replace("<checkout>", &crate::workspace::quoted(repo_abs))
                };
                let marked = crate::diagnosis::marked_to_add(vcs, views, repo_abs);
                let unmark = match marked.is_empty() {
                    true => String::new(),
                    false => format!(
                        "`{}`, which leaves each path marked to be added an untracked file, \
                         then ",
                        at(crate::vcs::Action::TakeOutOfNextCommit(&["<paths>"]))
                            .replace("<paths>", &marked.join(" "))
                    ),
                };
                let said = format!(
                    "{repo_path}: its drift could not be read, so nothing it holds is judged an \
                     edit, and a commit there could record the move's reverse: {e:#}; {unmark}`{}` \
                     keeps every difference and leaves the checkout's files matching what it stands on",
                    at(crate::vcs::Action::SetAsideEdits(crate::vcs::Including::Nothing))
                );
                match e {
                    crate::cause::Cause::Unrecorded { .. } => unrecorded.push(UnrecordedCheckout {
                        workweave: ww_label.clone(),
                        repo: repo_path.clone(),
                        at: repo_abs.to_path_buf(),
                        said,
                    }),
                    _ => unjudged.push(said),
                }
                continue;
            }
        };
        for kind in index_kinds {
            violations.push(CheckViolation::RecordDrift {
                workweave: ww_label.clone(),
                repo: repo_path.clone(),
                kind,
                moved: moved.clone(),
            });
        }
        for kind in working_tree_kinds {
            violations.push(CheckViolation::WorkingTreeDrift {
                workweave: ww_label.clone(),
                repo: repo_path.clone(),
                kind,
                moved: moved.clone(),
            });
        }
    }

    let hygiene_targets: Vec<StateHygieneScanTarget> = index_scan
        .iter()
        .map(|(ww, abs, repo)| StateHygieneScanTarget {
            workweave: ww.clone(),
            abs: abs.clone(),
            repo: repo.clone(),
        })
        .collect();

    let mut hygiene_op_state_targets: Vec<StateHygieneOpStateTarget> =
        vec![StateHygieneOpStateTarget {
            workspace_dir: workspace_dir.clone(),
        }];
    for ww_dir in workweave_dirs.values() {
        if !hygiene_op_state_targets
            .iter()
            .any(|t| &t.workspace_dir == ww_dir)
        {
            hygiene_op_state_targets.push(StateHygieneOpStateTarget {
                workspace_dir: ww_dir.clone(),
            });
        }
    }

    violations.extend(scan_state_hygiene(
        backends,
        views,
        &hygiene_targets,
        &hygiene_op_state_targets,
        ctx.primary_path(),
        &StaleRegistrationFacts::new(views, ctx),
    ));
    violations.extend(marked_bare_clones(views, ctx.primary_path(), reach));
    let mut linked_stores: Vec<PathBuf> = hygiene_targets.iter().map(|t| t.abs.clone()).collect();
    linked_stores.extend(primary_stores(ctx.primary_path(), reach));
    let mut linked_seen = std::collections::HashSet::new();
    for store in &linked_stores {
        violations.extend(interrupted_checkout_writes(
            &*backends.at(store),
            views,
            ctx.primary_path(),
            store,
            &mut linked_seen,
        ));
    }
    violations.extend(hygiene_targets.iter().filter_map(|target| {
        checkout_hold_finding(
            &*backends.at(&target.abs),
            views,
            ctx.primary_path(),
            target.workweave.clone(),
            target.repo.clone(),
            &target.abs,
        )
    }));
    violations.extend(hygiene_targets.iter().filter_map(|target| {
        let vcs = &*backends.at(&target.abs);
        let view = views.checkout(vcs, &target.abs).ok()?;
        crate::unrecorded::recordable(&view).then(|| CheckViolation::CheckoutUnrecordedClean {
            workweave: target.workweave.clone(),
            repo: target.repo.clone(),
            dir: target.abs.clone(),
        })
    }));

    for project in &input.projects {
        let project_repo = project_dir(workspace_dir, &project.name);
        if !project_repo.is_dir() {
            continue;
        }
        match crate::lock_driver::driver_state(project_vcs.as_ref(), views, &project_repo) {
            Ok(None) => {}
            Ok(Some(setup)) => {
                violations.extend(MissingLockMergeDriverKind::of(setup).into_iter().map(
                    |sub_kind| CheckViolation::MissingLockMergeDriver {
                        project: project.name.clone(),
                        sub_kind,
                    },
                ))
            }
            Err(e) => violations.push(CheckViolation::LockMergeDriverUnreadable {
                project: project.name.clone(),
                error: format!("{e:#}"),
            }),
        }
    }

    // Doctor is the diagnostic of last resort; a repo whose HEAD would not
    // read, or a lock entry the local clone has never seen, is exactly the
    // wrong signal to swallow.
    for (repo, error) in &world.head_read_failures {
        violations.push(CheckViolation::HeadUnreadable {
            repo: repo.clone(),
            error: error.clone(),
        });
    }
    if let Some((path, error)) = &world.projects_dir_read_error {
        violations.push(CheckViolation::ProjectsDirUnreadable {
            path: path.clone(),
            error: error.clone(),
        });
    }
    let (trash_roots, trash_workweaves) = match reach {
        Reach::Seat { dir, .. } => (Vec::new(), vec![dir.clone()]),
        Reach::Weave | Reach::Project(_) => (
            vec![ctx.primary_path().to_path_buf()],
            reach
                .projects(ctx.primary_path())
                .into_iter()
                .filter_map(|project| {
                    crate::workweave_index::read(ctx.primary_path(), &project)
                        .ok()
                        .flatten()
                })
                .flat_map(|index| index.workweaves.into_values())
                .map(|workweave| workweave.path.as_path().to_path_buf())
                .collect(),
        ),
    };
    for (trash, trees) in crate::trash::abandoned(trash_roots, &trash_workweaves) {
        violations.push(CheckViolation::AbandonedTrash { trash, trees });
    }
    for dir in &world.project_scan.projectless {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        violations.push(CheckViolation::ProjectlessDir {
            dir: dir.clone(),
            entry_count: names.len(),
            first_entries: names.iter().take(3).cloned().collect(),
        });
    }
    for unnameable in &world.project_scan.unnameable {
        violations.push(CheckViolation::UnnameableProject {
            dir: unnameable.dir.clone(),
            derived: unnameable.derived.clone(),
            error: format!("{:#}", unnameable.error),
        });
    }

    // In a workweave the per-repo scans read the slot itself, so a gap there —
    // nothing at the slot, or a link into the canonical clone — would also
    // surface as their findings, with remedies that do not apply. While the
    // workweave records an operation, a member not on disk is that
    // operation's to place.
    if matches!(ctx.checkout, Checkout::Workweave { .. }) {
        let is_gap = |repo: &RepoPath| member_gaps.iter().any(|gap| &gap.repo == repo);
        let op_places = matches!(crate::op_state::read_owner(workspace_dir), Ok(Some(_)));
        violations.retain(|v| match v {
            CheckViolation::DanglingReference { repo, .. } => !is_gap(repo) && !op_places,
            CheckViolation::Pin { repo, sub_kind, .. } if *sub_kind != PinKind::None => {
                !is_gap(repo)
            }
            _ => true,
        });
    }

    let repo_locations = hygiene_targets
        .into_iter()
        .map(|t| ((t.workweave, t.repo), t.abs))
        .collect();

    DoctorFindings {
        unrecorded,
        violations,
        issues: unjudged
            .into_iter()
            .map(|message| Issue {
                kind: IssueKind::CoreFinding,
                source: IssueSource::Core,
                severity: crate::integration::Severity::Error,
                message: message.into(),
                safe_to_fix: false,
            })
            .collect(),
        filtered: false,
        workweave_dirs,
        repo_locations,
    }
}

/// Run `rwv doctor --json`.
///
/// Emits `{ "$schema": "...", "violations": [...], "issues": [...] }` to
/// stdout, from the same two collection passes [`run_check`] renders as text.
///
/// Returns the [`Verdict`] under the same contract [`run_check`] follows, so
/// a caller scripting against `--json` reads the same signal a human reads off
/// the text report.
///
/// There is no `--fix` on this path, so nothing here repairs and nothing mints
/// a `--fix` failure.
///
/// [`Scope::ActiveProject`] checks only the active project and skips orphan
/// detection; [`Scope::Weave`] is the weave-wide scan.
pub fn run_check_json(
    ctx: &crate::workspace::WorkspaceContext,
    scope: Scope,
    kind_filter: Option<&KindFilter>,
) -> anyhow::Result<Verdict> {
    let views = &crate::views::Views::new();
    let world = load_doctor_world(views, ctx, scope)?;
    let findings = collect_doctor_violations(views, ctx, &world, ScanProgress::Silent)
        .reporting_unrecorded(&std::collections::HashSet::new(), &Homes::default())
        .with_issues(collect_doctor_issues(
            views,
            ctx,
            &world,
            Repair::Report,
            None,
        ))
        .admitting(kind_filter);
    let verdict = doctor_verdict(
        kind_filter,
        findings
            .violations
            .iter()
            .map(CheckViolation::severity)
            .chain(findings.issues.iter().map(|issue| issue.severity)),
    );
    // Discover `rwv-*` executables on PATH for the inventory. This is
    // reporting only — the presence or absence of plugins never affects the
    // verdict or the doctor exit code.
    let plugins = crate::plugins::discover_plugins(None::<&std::ffi::OsStr>);
    let advisories = stale_generation_findings(&world.workspace_dir, &world.input.projects)
        .iter()
        .map(stale_generation_advisory)
        .collect();
    let payload = build_doctor_json(
        findings,
        &world.workspace_dir,
        Some(ctx.resolution()),
        plugins,
        advisories,
    );
    let out =
        serde_json::to_string_pretty(&payload).context("failed to serialize doctor output")?;
    outln!("{out}");
    Ok(verdict)
}

/// `word` as one shell argument: bare when no shell would split, expand or
/// unescape it, single-quoted otherwise.
pub(crate) fn shell_word(word: &str) -> std::borrow::Cow<'_, str> {
    let bare = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_alphanumeric() || "/:._-+=@,".contains(c));
    if bare {
        word.into()
    } else {
        format!("'{}'", word.replace('\'', "'\\''")).into()
    }
}

#[cfg(test)]
mod shell_word_tests {
    use super::shell_word;

    #[test]
    fn a_path_a_shell_would_split_is_quoted_whole() {
        assert_eq!(shell_word("/a/b-c_d.e"), "/a/b-c_d.e");
        assert_eq!(shell_word("/my weave/lib"), "'/my weave/lib'");
        assert_eq!(shell_word("/it's"), "'/it'\\''s'");
        assert_eq!(shell_word(r"C:\w\lib"), r"'C:\w\lib'");
    }
}

#[cfg(test)]
mod verdict_tests {
    use super::*;
    use crate::integration::Severity::{Error, Warning};

    #[test]
    fn without_a_filter_only_an_error_fails_the_run() {
        assert_eq!(doctor_verdict(None, []), Verdict::Pass);
        assert_eq!(doctor_verdict(None, [Warning, Warning]), Verdict::Pass);
        assert_eq!(doctor_verdict(None, [Warning, Error]), Verdict::Fail);
    }

    #[test]
    fn with_a_filter_any_finding_it_admitted_fails_the_run_whatever_its_severity() {
        let filter = KindFilter::new(&["tool-missing".to_owned()]).unwrap();

        assert_eq!(doctor_verdict(Some(&filter), []), Verdict::Pass);
        assert_eq!(doctor_verdict(Some(&filter), [Warning]), Verdict::Fail);
        assert_eq!(doctor_verdict(Some(&filter), [Error]), Verdict::Fail);
    }

    #[test]
    fn scope_is_asked_for_by_the_all_flag_alone() {
        assert_eq!(Scope::from_all_flag(true), Scope::Weave);
        assert_eq!(Scope::from_all_flag(false), Scope::ActiveProject);
        assert_eq!(Repair::from_fix_flag(true), Repair::Apply);
        assert_eq!(Repair::from_fix_flag(false), Repair::Report);
    }
}

#[cfg(test)]
mod misnamed_dir_text_tests {
    use super::*;

    #[test]
    fn a_misnamed_directory_with_no_valid_identity_says_what_removing_it_destroys() {
        let finding = CheckViolation::WorkweaveTreeIntegrity {
            workweave_dir: PathBuf::from("/ws/.workweaves/stray"),
            sub_kind: WorkweaveTreeIntegrityKind::MisnamedDir {
                expected_dir_name: None,
                detail: "the marker names no project".to_owned(),
            },
        };
        let workweaves = std::collections::HashMap::new();
        let text = finding
            .into_text_issue(&Places {
                here: Path::new("/ws"),
                primary: Path::new("/ws"),
                workweaves: &workweaves,
                all: false,
            })
            .unwrap()
            .message
            .to_string();
        assert!(
            text.contains("remove the directory, which deletes every checkout in it"),
            "{text}"
        );
    }
}

#[cfg(test)]
mod finishing_verb_tests {
    use super::finishing_verbs;
    use crate::vcs::Operation as O;

    #[test]
    fn each_keyless_write_names_the_verb_that_makes_writes_of_its_kind() {
        for (operation, verb) in [
            (O::BringUp, "`rwv doctor --fix`"),
            (O::Advance, "`rwv switch`"),
            (O::Switch, "`rwv switch`"),
            (O::Detach, "`rwv switch`"),
            (O::Commit, "`rwv lock --commit`"),
            (
                O::Carry,
                "`rwv doctor --fix --merge-edited-drift /ws/github/o/r`",
            ),
            (
                O::SetAside,
                "`rwv doctor --fix --set-aside-edited-drift /ws/github/o/r`",
            ),
            (O::RestoreBackup, "`rwv restore-point restore`, run again"),
        ] {
            let checkout = std::path::Path::new("/ws/github/o/r");
            let said = finishing_verbs(operation, None, None, checkout);
            assert!(said.contains(verb), "{operation:?}: {said}");
            assert!(
                said.contains("`rwv doctor --fix --abandon-interrupted`"),
                "{operation:?}: {said}"
            );
        }
    }
}
