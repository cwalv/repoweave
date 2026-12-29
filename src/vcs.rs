//! Version control system abstraction.
//!
//! repoweave operates on repos and worktrees. The VCS layer abstracts over
//! the specific tool (git, jj, sl, hg) so core logic doesn't hardcode git.

use crate::cli::consent::{DiscardUnlandedConsent, DroppingKeptVersionsConsent, Lease};
use crate::naming::FlatAddress;
use crate::op_state::SavepointKey;
use crate::registry::CloneUrl;
use crate::tree_path::TreePath;
use crate::wire_token::{parse_wire_token, wire_token};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

mod advice;
mod backup_read;
mod bring;
mod capability;
mod checkouts;
mod clone_at;
mod config_file;
mod handle;
mod history;
mod integrate;
mod kept_texts;
mod nested;
mod reach;
mod ref_writes;
mod remote_writes;
mod restore;
mod store_view;
#[cfg(test)]
pub(crate) mod testing;
mod untouched;
mod view;
mod whole_checkout;

pub use advice::{resolving, spelled, spelled_in, Action, Arg, Args, Including, Spelling, Unseen};
pub use backup_read::{
    BackupGuard, BackupHeld, BackupHistoryEntry, BackupPath, BackupRead, BackupReading,
    BackupRestore, BackupVersion, Differs, HeldState, LeftWhy, NamedPath, RestoredBackup,
};
pub use bring::{
    BringPlan, BringTo, Brought, Carried, CommitWhat, Committed, Conflict, EditsOutcome,
    EditsPolicy, Held, HeldWhy, KeptVersion, Meaning, Now, OnTheWay, OpRecord, Outcome, RecoverHow,
    Recovered, Refusal, Version, Why,
};
pub use capability::{
    Birth, Born, CheckoutFiles, Declaration, DeclareIn, Holding, LinkedCheckouts, LinkedRecovered,
    MergeDriver, NestedCheckouts, NestedFrom, NestedGoes, NestedStore, Placed, Placer, Placing,
    ProjectStore, RegistrationRepair, Removed, Repaired,
};
pub use checkouts::{
    Bit, Bits, Files, FilesOnDisk, LacksCommit, MakesCommits, OnDisk, Paths, Place, Places,
    ReadsCheckouts, Stages, Stand, Stands, SubmoduleAt, SubmoduleBehind, ToMake, Tracked, WriteBit,
    WritesCheckouts,
};
pub use clone_at::{AtPlace, CloneSeen, LinkText, Linked, LinkedAt, Look, StoreSeen, WholeClones};
pub use config_file::ConfigFile;
pub use handle::{Checkout, CheckoutOps, Identity, Staging, Store, StoreId, StoreOps};
pub use history::{
    Annotation, CommitInfo, ContentAt, History, Range, Relation, Spelled, SpelledBy,
};
pub use integrate::{
    Authorship, Conclude, Integrated, Integration, MergeOrder, Merged, MessageFrom, NewCommit,
    Resumed, Rewrites, TreeFrom, VcsStop,
};
pub use kept_texts::KeepsTexts;
pub use nested::{
    counted, first_few, nested_lines, nested_name, read_each, refuse_over_nested,
    refuse_over_nested_since, several, NestedEdit, NestedHolds, RemotesLeft, RunRemoves,
};
pub use reach::{
    all_reached, held_beyond, held_by_no_ref, held_by_no_remote, listed_backups,
    reached_by_no_branch, reached_by_remote, stray_commits, summaries, unpushed_on,
    unpushed_on_each, RemotesHold,
};
pub use ref_writes::{ListedRefs, Logged, PreparedRefs, Process, RefMove, RefWrites, StandingRefs};
pub use remote_writes::{Answered, RemoteWrites};
pub(crate) use restore::RestoreStep;
pub use restore::{
    Attached, LineOutcome, LostWithIt, RepositoryInTheWay, RestoreConsent, RestoreLine,
    RestorePlan, RestoreTarget, RestoreWhat, Restored,
};
pub use store_view::{
    create_branch, destroy, BranchFacts, BranchMove, Effect, Expect, Kept, LinkedWrite,
    MoveWarrant, Named, OtherKind, OtherRef, Publish, Pushed, RecordRelease, Registered,
    RemoteFacts, RemoteRefs, RemoteRoles, SavepointDrop, SavepointEntry, SavepointFiling,
    StoreView, Unclaimed,
};
pub use untouched::{
    BranchesHeld, CheckoutHolds, RecordHolds, Recorded, SetBy, StoreHolds, Untouched,
};
pub use view::{
    Busy, BusyBy, CheckoutView, ConflictKind, Edit, EditKind, Hold, Holder, Interrupted,
    NotCompared, On, Operation, Progress, Standing, StepFailed, Stopped, StoppedKind, Unknown,
};
pub use whole_checkout::{
    AtCheckout, CheckoutSeen, GoneRecord, OnCommit, Which, WholeCheckouts, WritesWholeCheckouts,
};

/// The key the operation `op` writes the checkout at `dir` under: one key
/// per checkout and operation.
/// What a VCS wrote beside its own record of a merge, as an operator reads
/// it: each line once, in the order written, or nothing where it wrote
/// nothing but space.
pub fn said_beside(written: &str) -> Option<String> {
    let mut lines: Vec<&str> = Vec::new();
    for line in written.split(['\n', '\r']).map(str::trim_end) {
        if !line.trim().is_empty() && !lines.contains(&line) {
            lines.push(line);
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

pub fn op_step_key(op: &crate::op_state::OpId, dir: &Path) -> RecordKey {
    let spelled = crate::path_spelling::CanonicalPath::of(dir);
    let n = spelled
        .as_path()
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .copied()
        .fold(0x811c_9dc5u32, |h, b| {
            (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
        });
    RecordKey::Op { op: op.clone(), n }
}

/// Whether a verb about to make a `writing` write outside any operation
/// finishes the keyless `interrupted` write it meets: every such verb
/// finishes a bring-up, and a move or a commit is finished by a verb that
/// makes writes of its own row: advances, switches and detaches are one row.
pub fn recovers_keyless(interrupted: Operation, writing: Operation) -> bool {
    let row = |o: Operation| match o {
        Operation::Advance | Operation::Switch | Operation::Detach => Some(Operation::Advance),
        Operation::Commit => Some(Operation::Commit),
        _ => None,
    };
    interrupted == Operation::BringUp || row(interrupted).is_some_and(|r| row(writing) == Some(r))
}

/// Refuse `Interrupted` where `seen`, the checkout at `dir`, holds an
/// interrupted write.
pub fn refuse_interrupted(dir: &Path, seen: CheckoutView) -> Result<(), VcsError> {
    if seen.interrupted.is_none() {
        return Ok(());
    }
    Err(VcsError::Refused {
        repo: dir.to_path_buf(),
        refusal: Box::new(Refusal {
            why: Why::Interrupted,
            now: Some(Now::Checkout(Box::new(seen))),
            effect: None,
        }),
    })
}

/// The verb that finishes `interrupted`: its own operation's for a keyed
/// write, and for a keyless one the verb that makes writes of its row.
pub fn recovering_verb(interrupted: &Interrupted, checkout: &std::path::Path) -> String {
    if let (None, Operation::RestoreBackup, Some(name)) = (
        &interrupted.key,
        interrupted.operation,
        &interrupted.restoring,
    ) {
        return format!("the `rwv restore-point restore` of restore point {name}, run again,");
    }
    match (&interrupted.key, interrupted.operation) {
        (Some(_), _) => "the operation's own `--continue` or `rwv abort`",
        (None, Operation::BringUp) => "`rwv doctor --fix`",
        (None, Operation::Advance | Operation::Switch | Operation::Detach) => {
            "`rwv switch` or `rwv update`"
        }
        (None, Operation::Commit) => "`rwv lock --commit`",
        (None, Operation::Carry) => {
            return format!("`{}`", crate::consent_lines::merge_edited_drift(checkout))
        }
        (None, Operation::SetAside) => {
            return format!(
                "`{}`",
                crate::consent_lines::set_aside_edited_drift(checkout)
            )
        }
        (None, Operation::CreateCheckout | Operation::RemoveCheckout) => "`rwv doctor --fix`",
        (
            None,
            Operation::Replay
            | Operation::Merge
            | Operation::Copy
            | Operation::Resume
            | Operation::Restore
            | Operation::RestoreBackup
            | Operation::Rewritten,
        ) => "`rwv doctor --fix --abandon-interrupted`",
    }
    .to_owned()
}

/// The key a backend keeps what one write left behind under.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecordKey {
    /// Made by step `n` of the core operation `op`.
    Op { op: crate::op_state::OpId, n: u32 },
    /// Made by a write no core operation keys: it lives and dies with the
    /// checkout at `dir`.
    Checkout { dir: PathBuf, id: RecordId },
}

/// Which of one checkout's records a [`RecordKey::Checkout`] names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RecordId(pub u64);

/// A full commit id: a lowercase-hex object name of the width the
/// repository's hash function produces (40 for SHA-1, 64 for SHA-256 repos —
/// `extensions.objectFormat = sha256`).
///
/// [`CommitId::parse`] is the only way to obtain one, and deserializing goes
/// through it, so a tag or branch name read from a state file is refused
/// where the file is read. Abbreviated ids are rejected: they are ambiguous
/// by construction. Uppercase is rejected because no VCS emits it for a
/// resolved object name, so its appearance means the string came from
/// somewhere other than a resolution.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CommitId(String);

/// Why a string is not a [`CommitId`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitIdError(String);

impl fmt::Display for CommitIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "'{}' is not a commit id: expected 40 or 64 lowercase hex digits",
            self.0
        )
    }
}

impl std::error::Error for CommitIdError {}

impl CommitId {
    pub const SHORT_WIDTH: usize = 12;

    pub fn parse(s: &str) -> Result<Self, CommitIdError> {
        if is_canonical_commit_id(s) {
            Ok(Self(s.to_owned()))
        } else {
            Err(CommitIdError(s.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The abbreviation every operator surface prints.
    pub fn short(&self) -> &str {
        &self.0[..Self::SHORT_WIDTH]
    }
}

impl fmt::Display for CommitId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for CommitId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl JsonSchema for CommitId {
    fn schema_name() -> String {
        "CommitId".to_owned()
    }

    fn json_schema(_: &mut schemars::gen::SchemaGenerator) -> schemars::schema::Schema {
        schemars::schema::SchemaObject {
            instance_type: Some(schemars::schema::InstanceType::String.into()),
            string: Some(Box::new(schemars::schema::StringValidation {
                pattern: Some("^([0-9a-f]{40}|[0-9a-f]{64})$".to_owned()),
                ..Default::default()
            })),
            metadata: Some(Box::new(schemars::schema::Metadata {
                description: Some(
                    "A full commit id: 40 lowercase hex digits, or 64 in a SHA-256 repository."
                        .to_owned(),
                ),
                ..Default::default()
            })),
            ..Default::default()
        }
        .into()
    }
}

impl<'de> serde::Deserialize<'de> for CommitId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// A resolved commit identifier: a [`CommitId`], and the name it was
/// reached by when there was one.
///
/// `display` optionally preserves a tag/branch name when the value was
/// constructed from a tag-form input (e.g., `v0.3.4`). Equality compares
/// only the canonical SHA so two `ResolvedRevisionId`s referring to the
/// same commit — one tag-form, one SHA-form — compare equal.
///
/// Every constructor takes a [`CommitId`] or parses into one
/// ([`ResolvedRevisionId::from_rev_parse_output`]), so there is no way to
/// mint a `ResolvedRevisionId` from a free string.
///
/// Serde: only `Serialize`, and it writes the commit id, never the
/// display form. What is serialized is read back as a pin, and a tag or
/// branch name can move or vanish after it is written. Deserialization
/// deliberately is not implemented; lock-file parsing yields a
/// [`CommitId`], which is then resolved against the on-disk repo.
#[derive(Debug, Clone)]
pub struct ResolvedRevisionId {
    canonical: CommitId,
    display: Option<String>,
}

impl ResolvedRevisionId {
    /// Construct from a commit id and optional display form. When `display`
    /// spells the id itself it is suppressed.
    pub fn from_canonical(canonical: CommitId, display: Option<String>) -> Self {
        let display = display.filter(|d| d != canonical.as_str());
        Self { canonical, display }
    }

    /// Mint from the raw output of a ref-resolution command, **verifying**
    /// the canonical form this type exists to guarantee.
    ///
    /// Returns `None` when `s` is not a canonical commit id, so a value
    /// obtained this way is canonical by construction rather than by
    /// assertion. Callers resolving a fully-qualified ref (a starting state, a
    /// restore point) use this instead of resolving the value again: it costs no
    /// extra VCS invocation, and it runs the check.
    ///
    /// No display form is preserved: the input is a ref name that resolved
    /// to this commit, not a name that identifies the commit anywhere else
    /// (`refs/rwv/pre-op/<op-id>` is meaningless outside the repo that
    /// holds it), so serializing it would produce an unresolvable scalar.
    pub fn from_rev_parse_output(s: &str) -> Option<Self> {
        CommitId::parse(s.trim()).ok().map(Self::from)
    }

    pub fn id(&self) -> &CommitId {
        &self.canonical
    }

    /// The display form (tag-form when present), falling back to the id.
    pub fn display_str(&self) -> &str {
        self.display.as_deref().unwrap_or(self.canonical.as_str())
    }

    /// The display form when present, falling back to the abbreviated id.
    pub fn short_display(&self) -> &str {
        self.display
            .as_deref()
            .unwrap_or_else(|| self.canonical.short())
    }
}

impl From<CommitId> for ResolvedRevisionId {
    fn from(canonical: CommitId) -> Self {
        Self {
            canonical,
            display: None,
        }
    }
}

/// A revision as operator text shows it: a commit id abbreviated as
/// [`CommitId::short`] abbreviates one, a name in full.
pub fn short_revision(text: &str) -> &str {
    if is_canonical_commit_id(text) {
        &text[..CommitId::SHORT_WIDTH]
    } else {
        text
    }
}

fn is_canonical_commit_id(s: &str) -> bool {
    matches!(s.len(), 40 | 64)
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl PartialEq for ResolvedRevisionId {
    fn eq(&self, other: &Self) -> bool {
        self.canonical == other.canonical
    }
}

impl Eq for ResolvedRevisionId {}

impl fmt::Display for ResolvedRevisionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_str())
    }
}

impl serde::Serialize for ResolvedRevisionId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.canonical.serialize(serializer)
    }
}

// Deliberately no `Deserialize` impl: see the type-level docs. The only way to
// obtain a `ResolvedRevisionId` is via path-rooted resolution.

/// One commit of a [`Range`] as a one-line summary.
///
/// `subject` is the first line of the commit message. The type carries no
/// git-specific spelling, so callers render the same shape regardless of the
/// underlying VCS.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitSummary {
    pub id: CommitId,
    pub subject: String,
}

/// `path` as committed at `commit` in the store of `dir`, as text; `None`
/// where it is absent or anything about the read fails.
pub fn text_at(vcs: &dyn Vcs, dir: &Path, commit: &CommitId, path: &str) -> Option<String> {
    vcs.open_store(dir)
        .ok()?
        .history()
        .text(commit, path)
        .ok()?
}

impl From<CommitInfo> for CommitSummary {
    fn from(commit: CommitInfo) -> Self {
        Self {
            id: commit.id,
            subject: commit.summary,
        }
    }
}

/// What a branch's unlanded commits are equivalent to on the branch they
/// land on: each commit with an equivalent there, paired with it, the
/// commits with none, and the commit that carries their whole change as one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PatchEquivalents {
    pub matched: Vec<(CommitId, CommitId)>,
    pub unmatched: Vec<CommitId>,
    pub combined: Option<CommitId>,
}

impl PatchEquivalents {
    /// Whether the backend found anything to name.
    pub fn names_any(&self) -> bool {
        !self.matched.is_empty() || self.combined.is_some()
    }
}

/// What copying one commit onto a checkout came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Copied {
    /// The new commit, which records the one it copies.
    Commit(CommitId),
    /// Its change was already on the checkout: nothing was committed.
    Empty,
    /// The copy stopped on a conflict in these paths, the checkout left in
    /// the VCS's own copy in progress for the operator to resolve and stage.
    Conflicted(Vec<String>),
}

/// A commit of a pushed range and the commits it joins: one for an ordinary
/// commit, several for a merge, the first the branch the merge was made on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeCommit {
    pub id: CommitId,
    pub parents: Vec<CommitId>,
}

/// What setting aside the uncommitted state a restore would discard must
/// take with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InTheWay {
    /// Tracked edits and untracked files.
    Edits,
    /// An ignored file as well.
    Ignored,
    /// An operation stopped there, or an index one left unresolved, which
    /// no stash sets aside: it is ended first.
    Unresolved,
}

/// The three sides a merge or replay recorded for a file it left conflicted:
/// the common ancestor's, the side of the branch checked out ("yours") and
/// the side it takes in ("incoming"), each `None` where that side has no
/// such file. In a replay, yours is the branch being replayed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConflictSides {
    pub base: Option<String>,
    pub yours: Option<String>,
    pub incoming: Option<String>,
}

/// In-flight VCS operation whose conflict needs human resolution.
///
/// Passed to the backend's conflict-resolution hint so sync's conflict-bail
/// messages embed VCS-appropriate "how do I resume this?" text without
/// hardcoding git vocabulary.
///
/// A repo's on-disk state can construct any variant, but a given field can be
/// narrower than the type: every rebase conflict raised carries `Rebase`, so
/// `Rebase` is the only value that field will actually carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ConflictOp {
    /// Native rebase (`git rebase`).
    ///
    /// The operator resumes it with `rwv sync --continue` / `rwv land
    /// --continue`, never the VCS's own continue, which resumes without rwv's
    /// hold on the lock merge driver, so the clone's own definition merges
    /// the lock of each remaining pick.
    Rebase,
    /// Merge (`git merge`) — resumes with `git merge --continue`.
    Merge,
    /// Cherry-pick (`git cherry-pick`) — resumes with `git cherry-pick --continue`.
    /// Used by sync's project-repo rebase-with-lock-exclusion path.
    CherryPick,
    /// Revert (`git revert`) — resumes with `git revert --continue`.
    Revert,
}

impl ConflictOp {
    pub const ALL: [Self; 4] = [Self::Rebase, Self::Merge, Self::CherryPick, Self::Revert];

    /// The kind of stop this operation leaves a checkout in.
    pub fn stopped(self) -> StoppedKind {
        match self {
            Self::Rebase => StoppedKind::Replay,
            Self::Merge => StoppedKind::Merge,
            Self::CherryPick => StoppedKind::Copy,
            Self::Revert => StoppedKind::Undo,
        }
    }
}

impl std::fmt::Display for ConflictOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&wire_token(self))
    }
}

/// The operation a repository is stopped in, spelled `mid-<operation>`.
///
/// A conflict has a resume path and is a [`ConflictOp`]. A bisect has none, so
/// no conflict-resume code sees it, but it is operator state that a
/// repositioned HEAD would lose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidOperation {
    Conflict(ConflictOp),
    Bisect,
}

impl MidOperation {
    const PREFIX: &'static str = "mid-";
    const BISECT: &'static str = "bisect";

    pub fn all() -> impl Iterator<Item = Self> {
        ConflictOp::ALL
            .into_iter()
            .map(Self::Conflict)
            .chain([Self::Bisect])
    }

    pub fn conflict(self) -> Option<ConflictOp> {
        match self {
            Self::Conflict(op) => Some(op),
            Self::Bisect => None,
        }
    }

    /// The kind of stop this is.
    pub fn stopped(self) -> StoppedKind {
        match self {
            Self::Conflict(op) => op.stopped(),
            Self::Bisect => StoppedKind::Search,
        }
    }

    /// The operation's own name, `rebase` for a repo stopped mid-rebase.
    pub fn operation(self) -> String {
        match self {
            Self::Conflict(op) => op.to_string(),
            Self::Bisect => Self::BISECT.to_owned(),
        }
    }

    fn parse(token: &str) -> Option<Self> {
        let word = token.strip_prefix(Self::PREFIX)?;
        if word == Self::BISECT {
            return Some(Self::Bisect);
        }
        parse_wire_token(word).map(Self::Conflict)
    }
}

impl fmt::Display for MidOperation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(Self::PREFIX)?;
        match self {
            Self::Conflict(op) => write!(f, "{op}"),
            Self::Bisect => f.write_str(Self::BISECT),
        }
    }
}

impl Serialize for MidOperation {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for MidOperation {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let token = String::deserialize(deserializer)?;
        Self::parse(&token).ok_or_else(|| {
            serde::de::Error::custom(format!("`{token}` is not a mid-operation token"))
        })
    }
}

impl JsonSchema for MidOperation {
    fn schema_name() -> String {
        "MidOperation".to_owned()
    }

    fn json_schema(_: &mut schemars::gen::SchemaGenerator) -> schemars::schema::Schema {
        schemars::schema::SchemaObject {
            instance_type: Some(schemars::schema::InstanceType::String.into()),
            enum_values: Some(
                Self::all()
                    .map(|op| serde_json::Value::String(op.to_string()))
                    .collect(),
            ),
            metadata: Some(Box::new(schemars::schema::Metadata {
                description: Some(
                    "The operation a repository is stopped in: a conflict being resolved, or a bisect."
                        .to_owned(),
                ),
                ..Default::default()
            })),
            ..Default::default()
        }
        .into()
    }
}

/// Whether the tool a backend drives can carry rwv's operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolReadiness {
    Ready,
    /// The tool runs, and its release is below [`Identity::minimum_release`].
    TooOld {
        installed: String,
    },
    /// The tool runs, and what it answered names no release.
    Unreadable {
        reported: String,
    },
    /// The tool could not be started: `cause` is what the OS said.
    Unrunnable {
        cause: String,
    },
}

/// Refuse unless every backend this binary can resolve has a tool it runs on.
///
/// Every backend, not only the ones a weave's manifests name: the project
/// repo has no manifest entry, and the check runs before anything is read.
pub(crate) fn refuse_unready_tools() -> anyhow::Result<()> {
    match crate::manifest::VcsType::Git {
        vcs_type @ crate::manifest::VcsType::Git => refuse_unready(vcs_for(vcs_type).as_ref()),
    }
}

fn refuse_unready(vcs: &dyn Vcs) -> anyhow::Result<()> {
    use crate::refusal::RefusalKind;
    let Identity {
        name: tool,
        minimum_release: minimum,
        readiness,
        ..
    } = vcs.identity();
    match readiness {
        ToolReadiness::Ready => Ok(()),
        ToolReadiness::TooOld { installed } => crate::refuse!(
            RefusalKind::UnsupportedVcsTool,
            "rwv needs {tool} {minimum} or newer, the oldest release with every command it \
             runs, and the `{tool}` on PATH is {installed}: install {tool} {minimum} or newer \
             and put it first on PATH"
        ),
        ToolReadiness::Unreadable { reported } => crate::refuse!(
            RefusalKind::UnsupportedVcsTool,
            "rwv needs {tool} {minimum} or newer, and the `{tool}` on PATH names no release \
             when asked its version (it answered {reported:?}): install {tool} {minimum} or \
             newer and put it first on PATH"
        ),
        ToolReadiness::Unrunnable { cause } => crate::refuse!(
            RefusalKind::MissingVcsTool,
            "rwv runs `{tool}`, and none could be started from PATH ({cause}): install {tool} \
             {minimum} or newer and put it on PATH"
        ),
    }
}

/// Resolve a VCS implementation from a [`crate::manifest::VcsType`].
pub(crate) fn vcs_for(vcs_type: crate::manifest::VcsType) -> Box<dyn Vcs> {
    match vcs_type {
        crate::manifest::VcsType::Git => crate::git::git_vcs(),
    }
}

/// Resolve the VCS backing `projects/<project>/`, which has no manifest entry
/// and therefore no [`crate::manifest::VcsType`] to resolve from.
///
/// It is git by construction: `rwv init` creates the project repo with `git
/// init` and `rwv clone` clones it with git, so no other backend can reach it.
/// Call this once per invocation at a verb's entry point and pass the handle
/// down; the frames below it must not re-resolve.
pub(crate) fn project_vcs() -> Box<dyn Vcs> {
    crate::git::git_vcs()
}

/// Typed errors returned by [`Vcs`] trait methods.
///
/// A backend maps to the most specific variant it can detect; core reads a
/// refusal's reason and never matches a failure's text.
///
/// What fits no other variant is [`VcsError::Failed`].
#[derive(Debug)]
pub enum VcsError {
    /// `repo` could not be opened as a checkout.
    Open { repo: PathBuf, failure: OpenFailure },
    /// The store at `repo` holds no object `id` names.
    NotInStore { repo: PathBuf, id: String },
    /// A write on the checkout at `repo` refused; nothing was written unless
    /// the refusal's effect says what was.
    Refused {
        repo: PathBuf,
        refusal: Box<Refusal>,
    },
    /// What failed and the backend's account of it, for the operator; core
    /// never matches either. `ran` is whether the VCS ran and answered with a
    /// failure, as against a failure to run it or read what it said: a
    /// backend may read the first as an answer, never the second.
    Failed {
        what: String,
        detail: String,
        ran: bool,
    },
}

/// Which [`VcsError`] variant a failure is, as the tag it travels under in
/// `--json` output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum VcsErrorKind {
    NotACheckout,
    CheckoutUnreadable,
    NotInStore,
    RebaseConflict,
    MidOperation,
    HookRejected,
    UntrackedCollision,
    CheckoutUnrecorded,
    BranchRewritten,
    MoveTakenInPart,
    Refused,
    #[serde(rename = "vcs-failed")]
    Failed,
}

impl VcsErrorKind {
    pub const ALL: [Self; 12] = [
        Self::NotACheckout,
        Self::CheckoutUnreadable,
        Self::NotInStore,
        Self::RebaseConflict,
        Self::MidOperation,
        Self::HookRejected,
        Self::UntrackedCollision,
        Self::CheckoutUnrecorded,
        Self::BranchRewritten,
        Self::MoveTakenInPart,
        Self::Refused,
        Self::Failed,
    ];
}

impl fmt::Display for VcsErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&wire_token(self))
    }
}

/// The first link on the way to `path`, or at it. Every workspace is resolved
/// before a verb acts in it, so a link here has come since, or stands below
/// the workspace's root.
pub(crate) fn link_on_the_way(path: &Path) -> Option<PathBuf> {
    directories_on_the_way(path).find(|at| is_a_link(at))
}

/// Each directory from the top to `path`, itself included. A drive alone names
/// the current directory on it, and a path that ends in a separator is read
/// through its last link: neither is among them.
fn directories_on_the_way(path: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    let mut at = PathBuf::new();
    path.components().filter_map(move |part| {
        at.push(part);
        matches!(part, std::path::Component::Normal(_)).then(|| at.clone())
    })
}

/// Whether a link stands at `at`. Windows reads a volume mounted in a folder as
/// one too, though the folder is then the directory's only name.
pub(crate) fn is_a_link(at: &Path) -> bool {
    use crate::path_spelling::resolve;
    at.is_symlink()
        && leads_away(
            at,
            resolve(at).ok(),
            at.parent().and_then(|p| resolve(p).ok()),
        )
}

fn leads_away(at: &Path, to: Option<PathBuf>, above: Option<PathBuf>) -> bool {
    match (to, above, at.file_name()) {
        (Some(to), Some(above), Some(name)) => to != above.join(name),
        _ => true,
    }
}

/// `link` and where it leads.
pub(crate) fn a_link_stands(link: &Path) -> String {
    let to = crate::path_spelling::resolve(link).or_else(|_| std::fs::read_link(link));
    let to = to.unwrap_or_default();
    format!(
        "a link stands at {}, leading to {}",
        link.display(),
        to.display()
    )
}

/// The way on where `link` stands on the way to a checkout of the store in
/// `home`. Git follows the link and empties what it leads to, so no removal is
/// named.
pub(crate) fn way_past_a_link(link: &Path, home: &Path) -> String {
    format!(
        "{}. Nothing behind it was touched. Take the link away; \
         `rwv -C {} doctor --fix` then drops the record of the checkout that stood there",
        a_link_stands(link),
        crate::workspace::quoted(home)
    )
}

/// Refuse to write or remove at the checkout `dir` of the store at
/// `common_dir` through a link.
pub(crate) fn refuse_through_a_link(dir: &Path, common_dir: &Path) -> Result<(), VcsError> {
    let home = common_dir.parent().unwrap_or(common_dir);
    let Some(link) = link_on_the_way(dir) else {
        return Ok(());
    };
    Err(VcsError::Failed {
        what: format!("remove the checkout at {}", dir.display()),
        detail: way_past_a_link(&link, home),
        ran: false,
    })
}

impl VcsError {
    /// A write at `repo` that did `effect` and then failed with `cause`: the
    /// caller applies the effect, and the failure is still reported.
    pub fn after_write(repo: &Path, effect: Effect, cause: VcsError) -> VcsError {
        VcsError::Refused {
            repo: repo.to_path_buf(),
            refusal: Box::new(Refusal {
                why: Why::Unfinished(format!("{cause:#}")),
                now: None,
                effect: Some(effect),
            }),
        }
    }
}

impl VcsError {
    /// Why it failed, on one line: what the command said, without naming it.
    pub fn cause(&self) -> String {
        match self {
            Self::Failed { detail, .. } => {
                let lines = detail
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty());
                lines.collect::<Vec<_>>().join("; ")
            }
            other => format!("{other:#}"),
        }
    }

    pub fn kind(&self) -> VcsErrorKind {
        match self {
            Self::Open {
                failure: OpenFailure::NotACheckout,
                ..
            } => VcsErrorKind::NotACheckout,
            Self::Open {
                failure: OpenFailure::Unreadable { .. } | OpenFailure::MarkedBare,
                ..
            } => VcsErrorKind::CheckoutUnreadable,
            Self::NotInStore { .. } => VcsErrorKind::NotInStore,
            Self::Refused { .. } if self.hook_said().is_some() => VcsErrorKind::HookRejected,
            Self::Refused { .. } if self.stopped_in().is_some() => VcsErrorKind::MidOperation,
            Self::Refused { .. } if self.in_the_way().is_some() => VcsErrorKind::UntrackedCollision,
            Self::Refused { .. } => VcsErrorKind::Refused,
            Self::Failed { .. } => VcsErrorKind::Failed,
        }
    }
}

/// Wire-output mirror of [`VcsError`] for `--json` emission.
///
/// `VcsError` itself can't derive `Serialize` cleanly because tuple variants
/// (and `io::Error`) don't play nicely with serde's internally-tagged enum
/// representation. This struct-only mirror does: every variant carries
/// named fields, and a `From<&VcsError>` impl converts at JSON-emission time.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum VcsErrorOutput {
    NotACheckout {
        path: crate::path_spelling::WirePath,
    },
    CheckoutUnreadable {
        repo: crate::path_spelling::WirePath,
        detail: String,
    },
    NotInStore {
        repo: crate::path_spelling::WirePath,
        id: String,
    },
    RebaseConflict {
        repo: crate::path_spelling::WirePath,
        op: ConflictOp,
    },
    MidOperation {
        repo: crate::path_spelling::WirePath,
        operation: MidOperation,
    },
    HookRejected {
        repo: crate::path_spelling::WirePath,
        stderr: String,
    },
    UntrackedCollision {
        repo: crate::path_spelling::WirePath,
        paths: Vec<String>,
    },
    CheckoutUnrecorded {
        repo: crate::path_spelling::WirePath,
        recording_off: bool,
    },
    BranchRewritten {
        repo: crate::path_spelling::WirePath,
        stood_at: String,
        head: String,
    },
    MoveTakenInPart {
        repo: crate::path_spelling::WirePath,
        paths: Vec<String>,
    },
    Refused {
        repo: crate::path_spelling::WirePath,
        why: String,
    },
    #[serde(rename = "vcs-failed")]
    Failed { what: String, detail: String },
}

impl From<&VcsError> for VcsErrorOutput {
    fn from(e: &VcsError) -> Self {
        match e {
            VcsError::Open {
                repo,
                failure: OpenFailure::NotACheckout,
            } => Self::NotACheckout {
                path: crate::path_spelling::WirePath::of(repo),
            },
            VcsError::Open {
                repo,
                failure: OpenFailure::Unreadable { detail },
            } => Self::CheckoutUnreadable {
                repo: crate::path_spelling::WirePath::of(repo),
                detail: detail.clone(),
            },
            VcsError::Open {
                repo,
                failure: OpenFailure::MarkedBare,
            } => Self::CheckoutUnreadable {
                repo: crate::path_spelling::WirePath::of(repo),
                detail: marked_bare_message(repo),
            },
            VcsError::NotInStore { repo, id } => Self::NotInStore {
                repo: crate::path_spelling::WirePath::of(repo),
                id: id.clone(),
            },
            VcsError::Refused { repo, .. } if e.stopped_in().is_some() => Self::MidOperation {
                repo: crate::path_spelling::WirePath::of(repo),
                operation: e.stopped_in().expect("matched as stopped"),
            },
            VcsError::Refused { repo, .. } if e.hook_said().is_some() => Self::HookRejected {
                repo: crate::path_spelling::WirePath::of(repo),
                stderr: e.hook_said().unwrap_or_default().to_owned(),
            },
            VcsError::Refused { repo, .. } if e.in_the_way().is_some() => {
                Self::UntrackedCollision {
                    repo: crate::path_spelling::WirePath::of(repo),
                    paths: e.in_the_way().unwrap_or_default(),
                }
            }
            VcsError::Refused { repo, refusal } => Self::Refused {
                repo: crate::path_spelling::WirePath::of(repo),
                why: refusal.why.to_string(),
            },
            VcsError::Failed { what, detail, .. } => Self::Failed {
                what: what.clone(),
                detail: detail.clone(),
            },
        }
    }
}

/// Why a directory could not be opened as a checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenFailure {
    /// Nothing there is a checkout of its own, or the directory is absent.
    NotACheckout,
    /// A checkout is meant to be there and its records do not read: the VCS
    /// answers for an enclosing checkout, or cannot read the one here.
    Unreadable { detail: String },
    /// The checkout holds a working copy, and the VCS's own record of it says
    /// the repository has none, so the VCS refuses every command that needs
    /// one.
    MarkedBare,
}

/// What a checkout marked as having no working copy says to an operator.
pub fn marked_bare_message(repo: &Path) -> String {
    format!(
        "{} holds a working copy and its repository is recorded as having none, so no \
         command that needs one runs there; `rwv doctor --fix` repairs the record",
        repo.display()
    )
}

impl VcsError {
    /// Git ran `args` in `repo` and exited with a failure, saying `stderr`.
    pub fn command_failed(
        args: Vec<String>,
        repo: impl AsRef<Path>,
        stderr: impl Into<String>,
    ) -> Self {
        let stderr: String = stderr.into();
        Self::Failed {
            what: format!(
                "VCS action (git: `git -C {} {}`) failed",
                crate::workspace::quoted(repo.as_ref()),
                args.iter()
                    .map(|arg| crate::path_spelling::shell_word(arg))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            detail: stderr.trim().to_owned(),
            ran: true,
        }
    }

    /// `what` could not be run, or what it said could not be read.
    pub fn io(what: impl Into<String>, source: io::Error) -> Self {
        Self::Failed {
            what: what.into(),
            detail: source.to_string(),
            ran: false,
        }
    }

    pub fn not_a_checkout(repo: impl Into<PathBuf>) -> Self {
        Self::Open {
            repo: repo.into(),
            failure: OpenFailure::NotACheckout,
        }
    }

    pub fn marked_bare(repo: impl Into<PathBuf>) -> Self {
        Self::Open {
            repo: repo.into(),
            failure: OpenFailure::MarkedBare,
        }
    }

    /// Whether this is [`OpenFailure::MarkedBare`].
    pub fn is_marked_bare(&self) -> bool {
        matches!(
            self,
            Self::Open {
                failure: OpenFailure::MarkedBare,
                ..
            }
        )
    }

    pub fn unreadable(repo: impl Into<PathBuf>, detail: impl Into<String>) -> Self {
        Self::Open {
            repo: repo.into(),
            failure: OpenFailure::Unreadable {
                detail: detail.into(),
            },
        }
    }

    /// A refusal of a write on `repo` for `why`, nothing written.
    pub fn refused(repo: impl Into<PathBuf>, why: Why) -> Self {
        Self::Refused {
            repo: repo.into(),
            refusal: Box::new(Refusal {
                why,
                now: None,
                effect: None,
            }),
        }
    }

    /// The operation stopped in the checkout, where this write refused for
    /// that and the operation is one the VCS names.
    pub fn stopped_in(&self) -> Option<MidOperation> {
        match self {
            Self::Refused { refusal, .. } if refusal.why == Why::Stopped => match &refusal.now {
                Some(Now::Checkout(view)) => view.stopped.as_ref()?.kind.mid_operation(),
                _ => None,
            },
            _ => None,
        }
    }

    /// What a hook said when it refused this write.
    pub fn hook_said(&self) -> Option<&str> {
        match self.why()? {
            Why::HookRefused { said } => Some(said),
            _ => None,
        }
    }

    /// The untracked and ignored files in the way, where this write refused for
    /// those alone.
    pub fn in_the_way(&self) -> Option<Vec<String>> {
        match self.why()? {
            Why::EditsHeld(held)
                if !held.is_empty()
                    && held
                        .iter()
                        .all(|h| matches!(h.why, HeldWhy::InTheWay | HeldWhy::Ignored)) =>
            {
                Some(held.iter().map(|h| h.path.clone()).collect())
            }
            _ => None,
        }
    }

    /// Why a write refused, where this is a refusal.
    pub fn why(&self) -> Option<&Why> {
        match self {
            Self::Refused { refusal, .. } => Some(&refusal.why),
            _ => None,
        }
    }
}

impl fmt::Display for VcsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open {
                repo,
                failure: OpenFailure::NotACheckout,
            } => write!(f, "{} is not a vcs repository", repo.display()),
            Self::Open {
                repo,
                failure: OpenFailure::Unreadable { detail },
            } => write!(
                f,
                "{} is meant to be a checkout and its records do not read: {detail}",
                repo.display()
            ),
            Self::Open {
                repo,
                failure: OpenFailure::MarkedBare,
            } => write!(f, "{}", marked_bare_message(repo)),
            Self::NotInStore { repo, id } => {
                write!(f, "{} holds no object {id}", repo.display())
            }
            Self::Refused { repo, .. } if self.stopped_in().is_some() => write!(
                f,
                "{} is {}; finish or cancel it before rwv moves the checkout",
                repo.display(),
                self.stopped_in().expect("matched as stopped")
            ),
            Self::Refused { repo, .. } if self.hook_said().is_some() => write!(
                f,
                "a hook in {} rejected the operation: {}",
                repo.display(),
                self.hook_said().unwrap_or_default().trim()
            ),
            Self::Refused { repo, .. } if self.in_the_way().is_some() => write!(
                f,
                "{} has untracked file(s) that would be overwritten: {}. Move or remove \
                 them, then re-run.",
                repo.display(),
                self.in_the_way().unwrap_or_default().join(", ")
            ),
            Self::Refused { repo, refusal } => {
                let step_failed = match (&refusal.why, &refusal.now) {
                    (Why::Interrupted, Some(Now::Checkout(view))) => view
                        .interrupted
                        .as_ref()
                        .and_then(|interrupted| interrupted.failed.as_ref()),
                    _ => None,
                };
                match step_failed {
                    Some(failed) => write!(
                        f,
                        "rwv did not finish writing {}: a step of the write failed, and the VCS said: {}",
                        repo.display(),
                        failed.vcs_said.trim()
                    )?,
                    None => write!(f, "rwv did not write {}: {}", repo.display(), refusal.why)?,
                }
                match (&refusal.why, &refusal.now) {
                    (Why::Interrupted, Some(Now::Checkout(view))) => match &view.interrupted {
                        Some(interrupted) => {
                            write!(f, "; {} finishes it", recovering_verb(interrupted, repo))
                        }
                        None => Ok(()),
                    },
                    _ => Ok(()),
                }
            }
            Self::Failed { what, detail, .. } => write!(f, "{what}: {detail}"),
        }
    }
}

impl std::error::Error for VcsError {}

/// Whether an op's own steps run in a checkout, so an operation stopped there
/// may be one it started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Integrates {
    /// The op rebases, merges or copies here.
    #[default]
    Yes,
    /// The op never starts an operation here.
    No,
}

/// A VCS operation an op journaled starting in a repo, by what it takes in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnStep {
    Merge {
        source: CommitId,
    },
    /// The commits `base..from` replayed onto `onto`.
    Rebase {
        base: CommitId,
        from: CommitId,
        onto: CommitId,
    },
    Copy {
        commit: CommitId,
    },
}

/// What an op recorded about one checkout: whether its own steps run there,
/// and which. It decides only whether a stopped operation is the op's to
/// cancel, never whether abort keeps what it discards.
#[derive(Debug, Clone, Copy, Default)]
pub struct Attribution<'a> {
    pub integrates: Integrates,
    /// The operations the op journaled starting here.
    pub own_steps: &'a [OwnStep],
}

/// How a restore of one checkout to its starting state went.
///
/// Encodes the classification of the repo's current tip *before* any
/// restore happened, plus what (if anything) was restored. A foreign tip is
/// reported with a named violation so the caller can decline the destructive
/// action and surface recovery hints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifiedRestoreOutcome {
    /// No starting state exists for the key in this repo. Nothing to do.
    NoSavepoint,
    /// The current tip equals the starting state — the op never moved this
    /// repo. Restore is a no-op; HEAD was not touched.
    Untouched,
    /// The checkout was reset to its starting state.
    Restored,
    /// The checkout was stopped in an operation the op started, or one the
    /// operator gave up by name: it was canceled, and `then` is the outcome
    /// of judging the tip it returned to.
    Canceled {
        stopped: ConflictOp,
        then: Box<VerifiedRestoreOutcome>,
    },
    /// The checkout is stopped in an operation the op never starts there,
    /// begun at the starting state: it is left as it is and the starting state dropped.
    LeftStopped { stopped: ConflictOp },
    /// The checkout is stopped in an operation abort would cancel, and the
    /// VCS refused to cancel it, saying `why`. Its edits, where any were kept
    /// first, are in the restore point the restore reports.
    CancelRefused { stopped: ConflictOp, why: String },
    /// The checkout, at a tip abort may restore, is off the branch its
    /// starting state names, and that branch cannot be checked out here: it is
    /// gone, or another checkout holds it. Nothing was touched.
    CannotSwitchBack {
        branch: RawRefName,
        savepoint: CommitId,
        /// The checkouts holding the branch; empty where it is gone.
        held_at: Vec<PathBuf>,
    },
    /// What the restore discarded was kept first, in the restore point slots of the
    /// checkout and of the branch it reset; `then` is what the restore did.
    Kept {
        kept: Vec<BackupWitness>,
        then: Box<VerifiedRestoreOutcome>,
    },
    /// The checkout moved after abort planned its restore: nothing of it
    /// was touched.
    ForeignTip {
        /// The repo's current tip at the moment of classification.
        observed_tip: CommitId,
        /// The starting state the op recorded at start.
        savepoint: CommitId,
        /// The converged tip recorded for this repo by the owner record,
        /// if any. `None` when the op crashed before relock recorded any
        /// converged tips, or when no entry exists for this repo.
        recorded_converged_tip: Option<CommitId>,
    },
    /// The checkout was on another branch than the one its starting state names,
    /// or detached where it was not; it was put back where the starting state was
    /// taken, leaving the branch it was on where it stands, and `then` is
    /// that restored checkout's own outcome.
    SwitchedBack {
        /// The branch the checkout was on, or `None` where it was detached.
        off: Option<RawRefName>,
        then: Box<VerifiedRestoreOutcome>,
    },
}

/// A branch's tip as it was before an operation moved that branch as a ref.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefSavepoint {
    pub branch: RawRefName,
    pub at: CommitId,
}

/// What a backend's restore of one branch filed as a starting state did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefRestoreOutcome {
    /// The branch was still at its starting state.
    Untouched,
    /// The branch was at the tip the op wrote and was put back.
    Restored,
    /// The branch is somewhere the op did not put it, or gone, or checked
    /// out: it is left as it is and the starting state kept.
    Foreign {
        observed: Option<CommitId>,
        why: String,
    },
    /// The branch held a commit nothing else reaches: its tip was kept in
    /// the branch's restore point slot and the branch put back.
    Kept {
        tip: CommitId,
        backup: BackupWitness,
    },
}

/// What restoring a checkout to its starting state would do, judged from what
/// the checkout holds before anything moves. Each step names the state it
/// expects, and executing it writes nothing where the checkout no longer
/// holds that state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckoutRestorePlan {
    NoSavepoint,
    /// Stopped in an operation the op never starts there: left as it is,
    /// its starting state dropped.
    LeaveStopped {
        stopped: ConflictOp,
    },
    /// At its starting state: the starting state is dropped.
    Untouched {
        at: CommitId,
    },
    /// Move the checkout hard from `from` to its starting state, `from` kept
    /// first where it holds a commit nothing else reaches.
    Reset {
        from: CommitId,
        savepoint: CommitId,
    },
    /// Cancel the operation the checkout is stopped in, its working copy,
    /// or the commits its HEAD holds that no branch reaches, kept in the
    /// checkout's restore point slot first. Where the VCS would refuse the cancel,
    /// `clear_first` names the untracked paths in its way, removed with the
    /// working copy's edits once it is kept.
    Cancel {
        stopped: ConflictOp,
        clear_first: Option<Vec<String>>,
        then: Box<CheckoutRestorePlan>,
    },
    /// Put the checkout back where its starting state was taken: onto `onto`, or
    /// detached at the starting state where `onto` is `None`.
    SwitchBack {
        off: Option<RawRefName>,
        from: CommitId,
        onto: Option<RawRefName>,
        savepoint: CommitId,
        /// Whether the detached HEAD it leaves holds commits to keep.
        keep_detached: bool,
        then: Box<CheckoutRestorePlan>,
    },
    /// Something abort may not move past: the outcome that says what, with
    /// nothing of this checkout touched.
    Blocked(VerifiedRestoreOutcome),
}

impl CheckoutRestorePlan {
    /// What stops the plan, where something does.
    pub fn blocked(&self) -> Option<&VerifiedRestoreOutcome> {
        match self {
            Self::Blocked(outcome) => Some(outcome),
            Self::Cancel { then, .. } | Self::SwitchBack { then, .. } => then.blocked(),
            Self::NoSavepoint
            | Self::LeaveStopped { .. }
            | Self::Untouched { .. }
            | Self::Reset { .. } => None,
        }
    }

    /// The tip this plan moves the checkout to, where it moves it.
    pub fn restores_to(&self) -> Option<&CommitId> {
        match self {
            Self::Reset { savepoint, .. } | Self::SwitchBack { savepoint, .. } => Some(savepoint),
            Self::Cancel { then, .. } => then.restores_to(),
            Self::NoSavepoint
            | Self::LeaveStopped { .. }
            | Self::Untouched { .. }
            | Self::Blocked(_) => None,
        }
    }

    /// The branches this plan switches the checkout off.
    pub fn switches_off(&self) -> Vec<&RawRefName> {
        match self {
            Self::SwitchBack { off, then, .. } => off.iter().chain(then.switches_off()).collect(),
            Self::Cancel { then, .. } => then.switches_off(),
            _ => Vec::new(),
        }
    }
}

/// What restoring a branch moved as a ref to its starting state would do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefRestorePlan {
    /// At its starting state: the starting state is dropped.
    Untouched,
    /// Move the branch from `from` to its starting state by compare-and-swap,
    /// keeping `from` in the branch's restore point slot first where it holds a
    /// commit nothing else reaches.
    Restore { from: CommitId },
    /// Left as it is: gone where `held_at` is empty, else checked out
    /// there.
    Blocked {
        observed: Option<CommitId>,
        held_at: Vec<PathBuf>,
    },
}

// ===========================================================================
// Backups
// ===========================================================================
//
// A backup is a ref an rwv verb makes before any step that would leave a
// commit or an edit unpreserved. It is named for the branch it backs up and
// an id, listed and dropped by name, and counts as a ref that reaches its
// commits wherever the design asks whether something is preserved. How a
// backend spells one is its own business: core holds [`BackupName`]s it was
// handed and never composes one.

/// What a restore point says about the step that made it. An ordinary restore point says
/// nothing.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum RestorePointMark {
    /// Made before a rebase rewrote the branch.
    Rebased,
    /// The tip of a remote-tracking branch a fetch found rewritten.
    Superseded,
    /// The branch's one slot for the tip `rwv abort` last reset it from;
    /// the next abort that resets the branch overwrites it.
    Aborted,
    /// The checkout's one slot for the working copy `rwv abort` last
    /// discarded on it; the next abort that discards one there overwrites it.
    AbortedWorkingCopy,
    /// What stood in a checkout before `rwv restore-point restore` wrote over it.
    KeptBeforeRestore,
    /// Edits a bring set aside, until taken back.
    SetAside,
    /// Edits a bring set aside, every one of them since taken back into the
    /// checkout: no longer the only home of what it holds.
    SetAsideTakenBack,
    /// The whole state before a carry, naming its plan; or what a carry's
    /// finish replaced.
    Carry,
    /// A generated file as it stood before it was written over.
    Generated,
}

/// What a restore point backs up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupSource {
    /// A branch's tip, or the edits made on it.
    Branch(RawRefName),
    /// What a detached HEAD held, or the edits made on it.
    DetachedHead,
}

/// The name a restore point is listed and dropped by: the branch it backs up and an
/// id, in the backend's spelling.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BackupName(String);

impl BackupName {
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BackupName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A restore point a repo holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backup {
    pub name: BackupName,
    pub tip: ResolvedRevisionId,
    pub mark: Option<RestorePointMark>,
    pub source: BackupSource,
}

/// A restore point and the commits it keeps that nothing else does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedBackup {
    pub backup: Backup,
    /// The commits it reaches that no branch reaches, newest first.
    pub held: Vec<CommitSummary>,
}

impl ListedBackup {
    /// A branch reaches everything the restore point holds, so dropping it loses
    /// nothing.
    pub fn redundant(&self) -> bool {
        self.held.is_empty()
    }
}

/// Something a repository's store holds whose commits no remote-tracking
/// branch reaches: removing the store removes them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HeldAlone {
    pub kind: HeldKind,
    /// The name the backend gives it; empty for edits set aside.
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HeldKind {
    Branch,
    /// A remote's copy of a branch, as last fetched.
    RemoteCopy,
    Tag,
    Backup,
    /// Uncommitted edits the VCS keeps aside from the working copy.
    SetAsideEdits,
    /// A starting state an operation keeps until it ends.
    Savepoint,
    /// The commit a checkout stands on, on no branch.
    CheckedOut,
    /// A ref in rwv's namespace that no key or restore point names.
    Unclaimed,
    /// A commit the VCS keeps for its log and lists to its user.
    Listed,
    /// A ref of one checkout alone, as a search for a faulty commit keeps.
    OfOneCheckout,
    Other,
}

impl fmt::Display for HeldAlone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = &self.name;
        match self.kind {
            HeldKind::Branch => write!(f, "branch {name}"),
            HeldKind::RemoteCopy => write!(f, "remote branch {name}"),
            HeldKind::Tag => write!(f, "tag {name}"),
            HeldKind::Backup => write!(f, "restore point {name}"),
            HeldKind::SetAsideEdits => f.write_str("edits set aside"),
            HeldKind::Savepoint => write!(f, "an operation's starting state {name}"),
            HeldKind::CheckedOut => write!(f, "the checked-out commit {name}"),
            HeldKind::Listed => write!(f, "commit {name}"),
            HeldKind::Unclaimed | HeldKind::OfOneCheckout | HeldKind::Other => f.write_str(name),
        }
    }
}

/// Which branches count as reaching a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteTracking {
    /// Local branches and remote-tracking branches, as last fetched.
    Counted,
    /// Local branches only: the remote-tracking branches are not known to be
    /// current.
    Ignored,
}

/// A remote a pruning fetch could not complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnconfirmedRemote {
    pub remote: String,
    pub cause: String,
}

/// A remote of a repo, as its backend names one.
///
/// Core receives a handle from the method that resolved a role and gives it
/// back to the methods that act on it; it never spells one. Rendering a handle
/// into an operator message is the one use of its name, so it displays and
/// does nothing else: it has no `as_str`, no constructor outside the backends
/// and no comparison with text.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RemoteHandle(String);

/// Where a repository came from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MadeFrom {
    /// Those of its remotes that are at a server and whose branches it has from
    /// there. What it has under another's name may be a branch of a store on
    /// this machine, which no server ever had.
    pub of_servers: BTreeSet<RemoteHandle>,
    /// What a push wrote under a remote's name, which may have been made in it.
    pub pushed: BTreeSet<CommitId>,
    /// The store here its log names, and the clone's own copy of a submodule
    /// of a linked checkout.
    pub here: Vec<FetchedFrom>,
}

/// Where a remote would be fetched from now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchedFrom {
    /// Not a directory of this machine by its url.
    Elsewhere {
        /// Whether a push goes to this very url and to no other. Where it does
        /// not, the VCS records as the remote's what that may never have had.
        is_pushed_to: bool,
    },
    /// The repository that opens at `at`.
    Repository {
        at: PathBuf,
        /// Each directory its refs and commits are read out of.
        stands_on: Vec<PathBuf>,
        /// Whether its history is cut, so that older commits are nowhere in it.
        is_shallow: bool,
    },
    /// Nothing the VCS fetches from stands at this path of this machine now.
    NoneThere(PathBuf),
    /// This machine, or it may be, and what stands there cannot be read.
    Unread { at: String, why: String },
}

impl RemoteHandle {
    pub(crate) fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    pub(crate) fn name(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RemoteHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// How a repo stands to the remote that has a url.
#[derive(Debug, Clone)]
pub enum UrlRemote {
    /// A remote has the url.
    Present(RemoteHandle),
    /// No remote has the url and the name one would take is free:
    /// [`StoreOps::add_remote`] adds it.
    Absent(AbsentRemote),
    /// No remote has the url, and the name one would take holds another.
    NameTaken(RemoteNameTaken),
}

/// A remote [`StoreOps::url_remote`] found missing, and the name it would take.
#[derive(Debug, Clone)]
pub struct AbsentRemote {
    remote: RemoteHandle,
    url: CloneUrl,
}

impl AbsentRemote {
    pub(crate) fn new(remote: RemoteHandle, url: CloneUrl) -> Self {
        Self { remote, url }
    }

    pub(crate) fn remote(&self) -> &RemoteHandle {
        &self.remote
    }

    pub(crate) fn url(&self) -> &CloneUrl {
        &self.url
    }
}

impl fmt::Display for AbsentRemote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} for {}", self.remote, self.url)
    }
}

/// The name a url remote would take is held by a remote with another url.
#[derive(Debug, Clone)]
pub struct RemoteNameTaken {
    pub remote: RemoteHandle,
    /// The url the remote holds, as recorded.
    pub holds: String,
    /// The url the remote was wanted for.
    pub wanted: CloneUrl,
}

/// One remote of a repo and the url it records, as configured: not as a
/// rewrite rule resolves it for a transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedUrl {
    pub remote: RemoteHandle,
    pub url: String,
}

/// The remote branch a branch takes in from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstream {
    pub remote: RemoteHandle,
    /// The branch on that remote.
    pub branch: RawRefName,
}

/// A remote's copy of a branch, as last fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTip {
    pub remote: RemoteHandle,
    pub tip: ResolvedRevisionId,
}

/// A branch of a repo and where it stands, local or remote-tracking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchTip {
    /// The branch as the backend spells it for an operator.
    pub label: String,
    pub branch: crate::branch_ref::BranchRef,
    pub tip: ResolvedRevisionId,
}

/// A file of a committed tree: its path below the tree's root, `/`-separated,
/// and its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedFile {
    pub path: String,
    pub content: Vec<u8>,
}

/// A change to one file of a tree: its new bytes, or `None` to remove it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: TreePath,
    pub content: Option<Vec<u8>>,
}

/// What a replay made of the commits it replayed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Replayed {
    /// Each commit replayed, oldest first, with the commit it became; `None`
    /// where the replay dropped it.
    pub images: Vec<(CommitId, Option<CommitId>)>,
    /// Each commit the replay wrote, oldest first, those that are no
    /// commit's image included.
    pub written: Vec<CommitId>,
}

impl Replayed {
    /// The commit `old` became; `None` where it was dropped or not replayed.
    pub fn image(&self, old: &CommitId) -> Option<&CommitId> {
        self.images
            .iter()
            .find(|(o, _)| o == old)
            .and_then(|(_, new)| new.as_ref())
    }

    /// The commit replayed into `new`; `None` for one no commit became.
    pub fn original(&self, new: &CommitId) -> Option<&CommitId> {
        self.images
            .iter()
            .find(|(_, n)| n.as_ref() == Some(new))
            .map(|(old, _)| old)
    }
}

/// A tree of files, named by the backend's object name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeId(String);

impl TreeId {
    pub(crate) fn from_object_name(name: &str) -> Self {
        Self(name.trim().to_owned())
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// How a merge computed with no checkout and no ref moved ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefMerge {
    Merged(CommitId),
    Conflicted { paths: Vec<String> },
}

/// Where the records branch is read: this repo's own, or a remote's as last
/// fetched.
#[derive(Debug, Clone, Copy)]
pub enum RecordsSite<'a> {
    Local,
    Remote(&'a RemoteHandle),
}

/// How a compare-and-swap of the local records branch ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordsAdvance {
    /// The branch held the tip the caller expected and now holds the new one.
    Advanced,
    /// The branch held another tip, and nothing was written.
    Lost,
}

/// How publishing a records commit to a remote ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordsPublish {
    /// The remote's records branch now holds the commit.
    Published,
    /// The remote's records branch moved past the tip the commit was built
    /// on, and nothing was written.
    RemoteMoved,
    /// The remote refused the records branch, for the reason it gave.
    Rejected(String),
}

/// A branch of a repo, local or only on a remote, with the tip a reader of its
/// files uses: the local branch's, else a remote-tracking branch's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedBranch {
    pub name: String,
    pub tip: CommitId,
    pub local: bool,
}

/// Proof that a restore point has been written.
///
/// Minted only by a store's [`StoreOps::keep`] once the restore point is written — so
/// a value of this type is proof the restore point exists, not a claim that one will
/// be written. [`DestroyProof::backed_up`] takes the proof by running the
/// restore point itself, which is what makes a discard without one unrepresentable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupWitness {
    store: StoreId,
    backup: Backup,
    unhidden: Vec<Unhidden>,
}

/// A file the VCS had been told not to look at, whose edit a restore point
/// holds: it is looked at again, until each command of `hides_again` is run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unhidden {
    pub path: String,
    pub hides_again: Vec<String>,
}

impl BackupWitness {
    pub(crate) fn written(store: StoreId, backup: Backup) -> Self {
        Self {
            store,
            backup,
            unhidden: Vec::new(),
        }
    }

    pub(crate) fn unhiding(self, unhidden: Vec<Unhidden>) -> Self {
        Self { unhidden, ..self }
    }

    /// A restore point a listing of `store` read just now.
    pub(crate) fn listed(store: StoreId, backup: Backup) -> Self {
        Self::written(store, backup)
    }

    /// The store holding the restore point.
    pub fn store(&self) -> &StoreId {
        &self.store
    }

    pub fn backup(&self) -> &Backup {
        &self.backup
    }

    /// A line for each file the VCS looks at again.
    pub fn says_unhidden(&self) -> impl Iterator<Item = String> + '_ {
        self.unhidden.iter().map(|file| {
            let commands = match &file.hides_again[..] {
                [one] => format!(" {one}"),
                several => format!("\n    {}", several.join("\n    ")),
            };
            format!(
                "{} had an edit hidden from view: it is kept in restore point {}, and the file is \
                 no longer hidden; once you have brought it back, this hides it again:{commands}",
                file.path, self.backup.name
            )
        })
    }
}

// ===========================================================================
// The branch model
// ===========================================================================
//
// A ref name means one of three notions: the branch a manifest entry DECLARES
// it tracks, the ephemeral name a create REQUESTS, and the ref a checkout is
// actually ON. Comparing any two of them is a legal line that is usually wrong,
// so each has its own type.
//
// The split is the same move `ResolvedRevisionId` / `CommitId` make in
// this file: one parse boundary, one refined value per notion, no cross-type
// comparison, and a `compile_fail` doctest per invariant so a later "make it
// easier" `PartialEq`/`From` impl fails CI rather than passing review. A name
// read from the VCS that none of the three claims stays a `RawRefName`.
//
// Destroying a branch is a fourth thing, and takes no name at all: a
// `DestroyProof` carries the branch, its store and the tip it was proved
// about, and is minted only by a check that ran.

/// A ref name as observed or as written: the parse boundary of the branch
/// model.
///
/// `RawRefName` wraps a ref name string verbatim and, at the type level, we do not know whether
/// it names a branch a manifest declared, a branch rwv minted, a branch a
/// checkout is on, or a branch a human made by hand. Everything that
/// enters the model from outside — a manifest scalar, a porcelain listing,
/// a flag argument — arrives as one of these, and the named conversions in
/// this section are the only ways out.
///
/// It deliberately keeps [`RawRefName::as_str`]: raw VCS output has to stay
/// inspectable. The types that must *not* be inspected as strings
/// ([`TrackingRef`]) are exactly the ones
/// carrying a claim that a string comparison would silently discard.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct RawRefName(String);

impl RawRefName {
    /// Construct from any string. Public because deserialization, VCS
    /// listings, and tests all need to mint raw values; the string is
    /// treated as opaque.
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    /// Borrow the underlying string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Ord for RawRefName {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.cmp(&other.0)
    }
}

impl PartialOrd for RawRefName {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for RawRefName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

pub use crate::naming::RefNameError;

/// Width at which an all-hex name stops reading as a branch name and
/// starts reading as an abbreviated commit id.
///
/// git's default `core.abbrev` floor is 7, so a 7-hex `branch` is
/// overwhelmingly a pin someone tried to smuggle through the tracking
/// field. Below that, hex-looking names (`cafe`, `beef`, `dad`) are
/// ordinary words and are accepted.
const SHA_SHAPED_MIN_LEN: usize = 7;

/// True when `s` reads as a commit id rather than a branch name.
fn is_sha_shaped(s: &str) -> bool {
    s.len() >= SHA_SHAPED_MIN_LEN && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// True for release-shape names (e.g. `v1.2.3`, `v0.3.4-rc1`).
///
/// Two callers, deliberately sharing one definition: [`TrackingRef::parse`]
/// rejects names of this shape (`branch` is a declaration, not a pin), and
/// git's [`StoreOps::display_names`] uses it as a tiebreaker so a release
/// tag wins over an arbitrary lightweight tag. Both are asking
/// "does this read as a release tag"; one answer.
pub(crate) fn is_release_shape_name(s: &str) -> bool {
    let rest = match s.strip_prefix('v') {
        Some(r) => r,
        None => return false,
    };
    // Require at least "N.N" (e.g., "1.0") to count as release-shape.
    let mut parts = rest.split(['.', '-', '+']);
    let first = parts.next().unwrap_or("");
    let second = parts.next().unwrap_or("");
    !first.is_empty()
        && first.chars().all(|c| c.is_ascii_digit())
        && !second.is_empty()
        && second.chars().next().is_some_and(|c| c.is_ascii_digit())
}

/// Notion (1): the branch a manifest entry **declares** it tracks
/// (`branch`).
///
/// A `TrackingRef` is a statement of intent about a *remote* channel. It is
/// not a claim that any local ref of that name exists, and it is not a
/// revision — [`TrackingRef::parse`] refuses commit-id-shaped and
/// tag-shaped input for exactly that reason.
///
/// # Display only, deliberately
///
/// There is no `as_str()`. Both shipped comparison sites in `push.rs` are
/// written with `.as_str()` on *both* sides, so a `TrackingRef` carrying
/// one would let them compile verbatim after the split and the whole
/// exercise would report nothing. To compare a declaration against an
/// observation an author must first pick a projection —
/// [`TrackingRef::local_counterpart`] or [`TrackingRef::on_remote`] — and
/// the pick is the decision the comparison was hiding.
///
/// # Compile-time invariant
///
/// A `TrackingRef` cannot be compared against the branch a checkout is on:
/// a declared channel and an observed attachment are different notions, and
/// the shipped bugs came from treating them as one.
///
/// ```compile_fail
/// use repoweave::vcs::{RawRefName, TrackingRef};
/// fn compare(on: RawRefName) {
///     let declared = TrackingRef::parse(RawRefName::new("main")).unwrap();
///     let _ = on == declared; // E0308: expected RawRefName, found TrackingRef
/// }
/// ```
///
/// Nor can the comparison be laundered back through the parse boundary.
/// The probe names **one** type: a two-sided `a.as_str() != b.as_str()`
/// emits an error per side, so it keeps failing after either type regains
/// the method and would pin neither.
///
/// ```compile_fail
/// use repoweave::vcs::{RawRefName, TrackingRef};
/// fn spell() -> String {
///     let declared = TrackingRef::parse(RawRefName::new("main")).unwrap();
///     declared.as_str().to_owned() // E0599: no such method
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Deserialize)]
#[serde(try_from = "RawRefName")]
pub struct TrackingRef(String);

impl TrackingRef {
    /// Parse a manifest-declared `branch` scalar.
    ///
    /// Rejects commit-id-shaped and release-tag-shaped values, and anything
    /// that is not a usable ref name. Deserializing and every `TryFrom` impl
    /// go through here.
    pub fn parse(raw: RawRefName) -> Result<Self, RefNameError> {
        let s = raw.as_str();
        crate::naming::validate_ref_name(s)?;
        if is_sha_shaped(s) {
            return Err(RefNameError::ShaShaped(s.to_owned()));
        }
        if is_release_shape_name(s) {
            return Err(RefNameError::TagShaped(s.to_owned()));
        }
        Ok(Self(raw.0))
    }

    /// The remote branch this declaration names.
    ///
    /// The projection stops at the branch: which *remote* carries it is a
    /// VCS convention, and naming it here would put `origin` on the domain
    /// side of the seam.
    pub fn on_remote(&self) -> RemoteRef {
        RemoteRef {
            branch: self.0.clone(),
        }
    }

    /// "The local branch of the same name."
    ///
    /// **This is not an identity.** It is a projection across namespaces,
    /// and the assumption is stated here rather than at the dozens of sites
    /// that would otherwise make it silently: rwv assumes a local branch
    /// named the same as the declared tracking branch is that branch's
    /// local counterpart. Nothing verifies it — a local `main` may have
    /// been created from anywhere.
    pub fn local_counterpart(&self) -> LocalRefName {
        LocalRefName(self.0.clone())
    }
}

impl TryFrom<RawRefName> for TrackingRef {
    type Error = RefNameError;

    fn try_from(raw: RawRefName) -> Result<Self, Self::Error> {
        Self::parse(raw)
    }
}

impl TryFrom<&RemoteDefaultBranch> for TrackingRef {
    type Error = RefNameError;

    fn try_from(remote_default: &RemoteDefaultBranch) -> Result<Self, Self::Error> {
        Self::parse(RawRefName(remote_default.0.clone()))
    }
}

impl Serialize for TrackingRef {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl fmt::Display for TrackingRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A branch in the remote namespace, carrying no remote name.
///
/// Produced by [`TrackingRef::on_remote`]. Which remote holds it is the
/// backend's to decide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRef {
    branch: String,
}

impl RemoteRef {
    /// The branch name on the remote.
    pub fn branch(&self) -> &str {
        &self.branch
    }
}

impl fmt::Display for RemoteRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} on the remote", self.branch)
    }
}

/// What a member's lock entry came to when its checkout was placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinOutcome {
    /// The checkout is at the commit the lock pins.
    Reached,
    /// The lock holds no entry for the member: the checkout sits where the
    /// declared branch is.
    None,
    /// The lock pins a commit no ref in the clone reaches: the checkout sits
    /// where the declared branch is.
    Unreachable,
}

/// Where a commit whose author is asked about is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitIn<'a> {
    /// In the repository at this path, whose own settings count.
    Repo(&'a Path),
    /// In a repository not made yet, which has no settings of its own: the
    /// user's and the system's answer, never those of a repository that
    /// happens to enclose the place it will go.
    NewRepo,
}

/// What a new clone's checkout stands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloneCheckout {
    /// The branch the remote names as its default, made from the remote's
    /// copy, with its files written.
    RemoteDefault,
    /// A branch with no commit, and no file: the clone makes no local branch,
    /// so nothing stands to be moved when core brings the checkout onto the
    /// branch it belongs on.
    Unborn,
}

/// What a pruning fetch does with tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tags {
    /// Bring the remote's, and delete those it lacks where the repo's settings
    /// say so.
    Taken,
    /// Bring, move and delete none, whatever the repo's settings say.
    Left,
}

/// What a pruning fetch did, and what the VCS said while it did it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PruningFetch {
    /// The remotes the fetch completed.
    pub fetched: Vec<RemoteHandle>,
    /// The VCS's own progress report, for a caller that relays it.
    pub log: String,
    /// The remotes the fetch could not complete. The others are fetched and
    /// pruned all the same.
    pub unconfirmed: Vec<UnconfirmedRemote>,
    /// The tags a remote moved to a different commit than the repo holds,
    /// which the fetch left where they were.
    pub moved_tags: Vec<MovedTag>,
    /// The tags the fetch deleted because the remote lacks them.
    pub pruned_tags: Vec<PrunedTag>,
    /// The repo's own branches that a fetch line of its settings deleted, or took
    /// off the commit they were at.
    pub branches_gone: Vec<BranchGone>,
}

/// A branch of the repo's own that a fetch took off `was`, to `now` or away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchGone {
    pub branch: String,
    pub was: String,
    pub now: Option<String>,
}

/// A tag deleted because `remote` lacks it: what it named, and the restore point
/// that keeps the commit where no other ref holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrunedTag {
    pub remote: RemoteHandle,
    pub tag: String,
    pub was: String,
    pub kept: Option<Backup>,
}

/// A tag a remote moved, as the repo still holds it and as the remote now
/// has it; `from` and `to` are the commits each reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedTag {
    pub remote: RemoteHandle,
    pub tag: String,
    pub from: String,
    pub to: String,
}

/// A local branch name arrived at through a *named* projection.
///
/// The only producers are [`TrackingRef::local_counterpart`] and
/// [`RemoteDefaultBranch::local_counterpart`] — each a function whose doc
/// comment is where the assumption behind the projection lives. Keeping
/// `as_str()` here is safe: a `LocalRefName` is already the output of a
/// stated assumption, so reading it as a string launders nothing.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LocalRefName(String);

impl LocalRefName {
    /// The local branch the engine found for a member, named at the point it
    /// attaches a checkout to it.
    pub fn of_branch(found: &RawRefName) -> Self {
        Self(found.as_str().to_owned())
    }

    /// Borrow the underlying string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for LocalRefName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Notion (2): the ephemeral branch name a create **requests**.
///
/// [`EphemeralRefName::mint`] is total and takes one input, the workweave's
/// [`FlatAddress`]: the rendering of its (project, workweave) identity. There
/// is no third component: the three derivation sites in the tree disagreed
/// about what it should be, no consumer read it, and it was deleted rather
/// than a winner picked. Nothing observed can be fed in — a `FlatAddress`
/// has one producer, [`crate::naming::WorkweaveId::flat`] — so a name can never be derived
/// from the branch a checkout happens to be on.
///
/// `mint` itself performs no validation and cannot fail:
/// [`crate::manifest::ProjectName::new`] and
/// [`crate::manifest::WorkweaveName::new`] already reject anything that would make two
/// distinct (project, workweave) pairs mint the same name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EphemeralRefName(String);

impl EphemeralRefName {
    /// Mint the ephemeral name for the workweave `flat` renders.
    ///
    /// Total: no other input, no failure, no read of the current ref.
    pub fn mint(flat: &FlatAddress) -> Self {
        Self(flat.as_str().to_owned())
    }

    /// The branch a create was told to put the workweave on, rather than the
    /// name its identity mints.
    pub fn chosen(branch: &str) -> Self {
        Self(branch.to_owned())
    }

    /// The requested name at the parse boundary, for the VCS impl to spell.
    ///
    /// Deliberately not `as_str()`: handing back a [`RawRefName`] grants
    /// nothing `RawRefName::new` did not already grant — a raw name can
    /// destroy nothing.
    pub fn to_raw(&self) -> RawRefName {
        RawRefName(self.0.clone())
    }
}

impl fmt::Display for EphemeralRefName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The branch a checkout is placed on: its name, the store it lives in, and
/// the revision it starts at when it is created.
///
/// Carries its store, so a birth derives its target from the branch rather
/// than from an independent path argument — the same carry-your-provenance
/// rule a move's target follows: the place comes with what names it.
///
/// Display only, deliberately: no `as_str()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundBranch {
    store: PathBuf,
    name: RawRefName,
    start: ResolvedRevisionId,
}

impl FoundBranch {
    /// The branch the workweave `name` mints, in `store`, created at `start`
    /// when it does not exist.
    pub fn minted(store: PathBuf, name: &EphemeralRefName, start: ResolvedRevisionId) -> Self {
        Self {
            store,
            name: name.to_raw(),
            start,
        }
    }

    /// `name` in `store`, created at `start` where it is absent.
    pub(crate) fn new_at(store: PathBuf, name: RawRefName, start: ResolvedRevisionId) -> Self {
        Self { store, name, start }
    }

    /// A branch already in `store` at `tip`.
    pub(crate) fn existing(store: PathBuf, name: RawRefName, tip: ResolvedRevisionId) -> Self {
        Self {
            store,
            name,
            start: tip,
        }
    }

    #[cfg(test)]
    pub(crate) fn named(store: PathBuf, name: &str, start: ResolvedRevisionId) -> Self {
        Self {
            store,
            name: RawRefName::new(name),
            start,
        }
    }

    pub fn store(&self) -> &Path {
        &self.store
    }

    pub fn start(&self) -> &ResolvedRevisionId {
        &self.start
    }

    pub(crate) fn name(&self) -> &RawRefName {
        &self.name
    }
}

impl fmt::Display for FoundBranch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name.as_str())
    }
}

/// Whether a worktree birth wrote its branch or took one that was already
/// there.
///
/// Rollback destroys a branch only when the birth authored it, so the two
/// outcomes are named rather than left to a bool whose `true` an
/// implementation could read the other way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefOrigin {
    /// This call created the branch.
    Authored,
    /// A branch of that name already existed, and the worktree was put on it.
    Adopted,
}

/// The remote's own declaration of its primary branch.
///
/// This is none of the four notions and it is not a fifth kind: rwv never
/// writes it, so it sits outside the MOVE/ATTACH/DESTROY classification
/// entirely. It is a read-only *input* to the L1 publish gate. It gets its
/// own type rather than reusing [`RemoteRef`] because provenance differs —
/// a `RemoteRef` is the projection of a *declared* [`TrackingRef`], a
/// `RemoteDefaultBranch` is *observed* remote state.
///
/// Its sole producer is the store view's reading of each remote
/// ([`StoreView::remote_default`]), which answers `None` when the remote's
/// HEAD is unset or malformed. **There is no
/// fallback** — a guessed name here would let a caller compare an
/// observation against an invention instead of refusing and saying the
/// remote's HEAD is unset. *Which* ref publishes, and where a non-default
/// channel's identity is recorded, is policy and stays open.
///
/// Display only, like the other types the publish gate touches: the gate
/// compares through [`RemoteDefaultBranch::local_counterpart`], the same
/// assumption-stating move [`TrackingRef::local_counterpart`] makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteDefaultBranch(String);

impl RemoteDefaultBranch {
    /// Parse the target of the remote's HEAD symbolic ref.
    ///
    /// `target` is the raw symref target (git: the contents of
    /// `refs/remotes/origin/HEAD`, e.g.
    /// `refs/remotes/origin/main`); `namespace` is the prefix that target
    /// must sit under. `None` when the target does not sit under
    /// `namespace` or names nothing after it — a malformed symref is an
    /// absence, never a default.
    ///
    /// The rule lives here rather than in the VCS impl so "malformed means
    /// absent" is stated once and testable without a repo.
    pub(crate) fn from_symref_target(target: &str, namespace: &str) -> Option<Self> {
        let branch = target.trim().strip_prefix(namespace)?;
        if branch.is_empty() || crate::naming::validate_ref_name(branch).is_err() {
            return None;
        }
        Some(Self(branch.to_owned()))
    }

    /// "The local branch of the same name." Not an identity — the same
    /// cross-namespace projection [`TrackingRef::local_counterpart`] makes,
    /// stated in one place so the publish gate cannot make it silently.
    pub fn local_counterpart(&self) -> LocalRefName {
        LocalRefName(self.0.clone())
    }
}

impl fmt::Display for RemoteDefaultBranch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a publish sends: the commit that was judged, to the branch of that
/// name on the remote. The local branch may have moved since; the commit is
/// what goes out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishRef {
    name: RawRefName,
    commit: ResolvedRevisionId,
}

impl PublishRef {
    /// Publish `commit` as the local branch `l`'s push branch.
    pub(crate) fn judged(l: &LocalRefName, commit: ResolvedRevisionId) -> Self {
        Self {
            name: RawRefName(l.0.clone()),
            commit,
        }
    }

    /// The branch name the remote receives it under.
    pub(crate) fn name(&self) -> &RawRefName {
        &self.name
    }

    pub(crate) fn commit(&self) -> &ResolvedRevisionId {
        &self.commit
    }
}

impl fmt::Display for PublishRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}", self.name.as_str(), self.commit.id().short())
    }
}

// ---------------------------------------------------------------------------
// "No current branch" is not one state
// ---------------------------------------------------------------------------

/// What one of a path's index entry or file holds, against `HEAD` and the
/// tip the checkout's branch moved from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holds {
    /// `HEAD`'s content, or its absence where `HEAD` lacks the path.
    Head,
    /// The moved-from tip's content, or its absence where that tip lacks the
    /// path, and not `HEAD`'s.
    LeftTip,
    /// Anything else, a conflicted entry and an unreadable one included.
    Other,
}

/// What a drift refresh writes for a path: its file alone, or its record
/// entry alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshScope {
    FilesOnly,
    RecordOnly,
}

/// What one drift refresh write did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshWrite {
    Written,
    /// Nothing was written to the index: a path no longer held what it was
    /// read holding, something stood in the way of a file, or the VCS could
    /// not write. `vcs_said` is the VCS's own account, for the operator only.
    /// A failure while writing files may have written some before it stopped.
    Declined {
        vcs_said: String,
    },
    /// Nothing was written: the index holds unresolved conflicts.
    Unresolved,
}

/// A checkout rwv left set back: detached at the tip its files hold, off
/// the branch it was on, so that only the edits differ from its HEAD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetBack {
    pub at: CommitId,
    pub branch: String,
}

impl SetBack {
    /// The set-back a view shows: a carry stopped set back, standing
    /// detached where its record says.
    pub fn of(view: &CheckoutView) -> Option<SetBack> {
        let stopped = view.stopped.as_ref()?;
        if stopped.kind != StoppedKind::Carry || stopped.hold != Some(Hold::SetBack) {
            return None;
        }
        let On::Detached { at } = &view.on else {
            return None;
        };
        Some(SetBack {
            at: at.clone(),
            branch: stopped.moves_when_done.as_ref()?.as_str().to_owned(),
        })
    }
}

/// What a VCS command did that the VCS may refuse: its result, or its own
/// account of the refusal, nothing having been written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusable<T> {
    Done(T),
    Refused(String),
}

/// What the merge of edits onto a moved tip does with each edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditResolution {
    /// Merge it onto the moved tip.
    Merge,
    /// Keep it in the VCS's set-aside record, the file taking the moved
    /// tip's content.
    SetAside,
}

/// Paths the VCS does not compare with what it records: `ignored` files its
/// index lacks, and entries marked `assumed` unchanged or `skipped` as
/// outside the working copy.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UncomparedPaths {
    pub ignored: Vec<String>,
    pub assumed: Vec<String>,
    pub skipped: Vec<String>,
}

impl UncomparedPaths {
    pub fn is_empty(&self) -> bool {
        self.ignored.is_empty() && self.assumed.is_empty() && self.skipped.is_empty()
    }

    pub fn marked(&self) -> Vec<String> {
        let mut marked = self.assumed.clone();
        for path in &self.skipped {
            if !marked.contains(path) {
                marked.push(path.clone());
            }
        }
        marked
    }
}

/// One path of a checkout whose index entry or file differs from `HEAD`, or
/// that the move under it changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathStanding {
    pub path: String,
    /// The moved-from tip and `HEAD` differ at this path.
    pub moved: bool,
    pub index: Holds,
    pub file: Holds,
    /// The VCS compares this path's file with its recorded entry: it has one,
    /// or no file stands there, and nothing marks it to be skipped.
    pub compared: bool,
}

// ---------------------------------------------------------------------------
// Consent and proof tokens
// ---------------------------------------------------------------------------
//
// The consent tokens live in `crate::cli::consent` — the CLI layer's flag
// module, which is the only place that can construct them. This module
// takes each as an opaque parameter and never constructs one, and that is
// not a promise a reviewer has to keep: both of their construction routes
// are sealed against this module by the compiler (private field, and a mint
// visible only within `crate::cli`), so a mint written here does not build.
// See that module's doc comment.
//
// The proof types below stay in this module: they are minted from checks
// this module runs (`DestroyProof::landed`), or from a backup this module
// writes (`DestroyProof::backed_up`).
//
// House rule: escape hatches are named for the precondition they waive,
// never a bare `--force`.

/// Whether a push may replace a remote tip that is not an ancestor of the one
/// it pushes.
#[derive(Debug, Clone)]
pub enum Replace {
    FastForwardOnly,
    /// Replaces the push branch only while it still holds the lease's tip.
    Leased(Lease),
}

/// What a repo's starting state namespace holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavepointListing {
    /// The starting states rwv filed.
    pub keys: Vec<SavepointKey>,
    /// Refs under the namespace that no key names, spelled as the backend
    /// spells a reference. rwv filed none of them.
    pub unrecognized: Vec<String>,
}

/// Where a branch is destroyed: in the repo's own refs, or on a remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Site {
    Local,
    Remote(RemoteHandle),
}

/// Why a branch or a restore point may be destroyed now. A branch: every commit on
/// it is reached by a ref that outlives it (**landed**), or a restore point of it
/// was made first. A restore point: no checkout's marker or record names it, and it
/// is redundant, or named by the operator (with their consent where it is
/// the only home of a version rwv kept for them), or one of rwv's own
/// rebased restore points whose use is over.
///
/// The proof names what it is about, the store it lives in and the tip it
/// was proved about, and a deletion ([`BranchMove::Gone`], [`Publish::Gone`],
/// [`StoreOps::drop_backup`]) takes nothing else, so there is no way to spell
/// "delete this branch I recognized". What has moved since the proof was
/// made is not deleted.
///
/// An opaque struct over a private enum, not a `pub enum`: Rust cannot make a
/// public enum's variant constructors private, so a public enum would let any
/// code in the crate write the landed variant without running the ancestry
/// check it certifies. The constructors below **run** the check.
#[derive(Debug)]
pub struct DestroyProof {
    store: PathBuf,
    subject: Subject,
}

#[derive(Debug)]
enum Subject {
    Branch {
        site: Site,
        branch: RawRefName,
        tip: ResolvedRevisionId,
        ground: Ground,
    },
    Backup {
        backup: BackupWitness,
        ground: BackupGround,
    },
}

#[derive(Debug)]
enum Ground {
    Landed { onto: ResolvedRevisionId },
    BackedUp { backup: BackupWitness },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackupGround {
    Redundant,
    Named,
    SpentRebased,
}

/// The branch a branch proof is about.
pub(crate) struct BranchSubject<'a> {
    pub(crate) site: &'a Site,
    pub(crate) branch: &'a RawRefName,
    pub(crate) tip: &'a ResolvedRevisionId,
}

/// Why a restore point was not proved droppable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupKept {
    /// A checkout's marker or record names it.
    Held(BackupHeld),
    /// It is the only home of a version rwv kept for the operator.
    SoleHome,
    /// It holds a commit no branch or remote-tracking branch reaches.
    NotRedundant,
    /// It is not one of rwv's own rebased restore points.
    NotRebased,
    /// No restore point of that name holds that tip any more.
    Gone,
}

impl DestroyProof {
    fn tip_at(
        vcs: &dyn Vcs,
        store: &Path,
        site: &Site,
        branch: &RawRefName,
    ) -> Result<Option<ResolvedRevisionId>, VcsError> {
        match site {
            Site::Local => vcs
                .open_store(store)?
                .view()
                .map(|view| view.resolved_tip(branch)),
            Site::Remote(remote) => Ok(vcs
                .open_store(store)?
                .view()
                .map(|view| view.copies_of(branch))?
                .into_iter()
                .find(|copy| copy.remote == *remote)
                .map(|copy| copy.tip)),
        }
    }

    fn of_branch(
        store: &Path,
        site: Site,
        branch: &RawRefName,
        tip: ResolvedRevisionId,
        ground: Ground,
    ) -> Self {
        Self {
            store: store.to_path_buf(),
            subject: Subject::Branch {
                site,
                branch: branch.clone(),
                tip,
                ground,
            },
        }
    }

    /// `Some` iff the branch exists at `site` and its tip is an ancestor of
    /// one of `onto`: every commit on it is reached by a name that outlives it.
    pub fn landed(
        vcs: &dyn Vcs,
        store: &Path,
        site: Site,
        branch: &RawRefName,
        onto: &[ResolvedRevisionId],
    ) -> Result<Option<Self>, VcsError> {
        let Some(tip) = Self::tip_at(vcs, store, &site, branch)? else {
            return Ok(None);
        };
        let history = vcs.open_store(store)?;
        for target in onto {
            if history.history().is_ancestor(tip.id(), target.id())? {
                return Ok(Some(Self::of_branch(
                    store,
                    site,
                    branch,
                    tip,
                    Ground::Landed {
                        onto: target.clone(),
                    },
                )));
            }
        }
        Ok(None)
    }

    /// [`Self::landed`] onto named branches. A branch of the destroyed
    /// branch's own name, at any site, is never what it landed on.
    pub fn landed_on(
        vcs: &dyn Vcs,
        store: &Path,
        site: Site,
        branch: &RawRefName,
        onto: &[(crate::branch_ref::BranchRef, ResolvedRevisionId)],
    ) -> Result<Option<Self>, VcsError> {
        let others: Vec<ResolvedRevisionId> = onto
            .iter()
            .filter(|(named, _)| named.name() != branch)
            .map(|(_, tip)| tip.clone())
            .collect();
        Self::landed(vcs, store, site, branch, &others)
    }

    /// The branch's tip is kept as a restore point, and the proof rests on that
    /// restore point. `consent` is not otherwise inspected: its field is private to
    /// `cli::consent`, so holding one is the operator's say-so.
    pub fn backed_up(
        vcs: &dyn Vcs,
        store: &Path,
        site: Site,
        branch: &RawRefName,
        consent: DiscardUnlandedConsent,
    ) -> Result<Self, VcsError> {
        let _ = consent;
        let tip = Self::tip_at(vcs, store, &site, branch)?
            .ok_or_else(|| VcsError::refused(store, Why::Moved))?;
        let (backup, _) =
            vcs.open_store(store)?
                .keep(&BackupSource::Branch(branch.clone()), tip.id(), None)?;
        Ok(Self::of_branch(
            store,
            site,
            branch,
            tip,
            Ground::BackedUp { backup },
        ))
    }

    fn backup_guarded(
        vcs: &dyn Vcs,
        store: &Path,
        backup: &BackupWitness,
    ) -> Result<Result<BackupGuard, BackupKept>, VcsError> {
        let opened = vcs.open_store(store)?;
        if opened.id() != backup.store() {
            return Ok(Err(BackupKept::Gone));
        }
        let held = opened
            .view()?
            .kept
            .backups
            .iter()
            .any(|b| b.name == backup.backup().name && b.tip.id() == backup.backup().tip.id());
        if !held {
            return Ok(Err(BackupKept::Gone));
        }
        let guard = opened
            .guard_backups(std::slice::from_ref(&backup.backup().name))?
            .into_iter()
            .next()
            .expect("one guard per name asked");
        Ok(match &guard.held {
            Some(by) => Err(BackupKept::Held(by.clone())),
            None => Ok(guard),
        })
    }

    fn of_backup(store: &Path, backup: BackupWitness, ground: BackupGround) -> Self {
        Self {
            store: store.to_path_buf(),
            subject: Subject::Backup { backup, ground },
        }
    }

    /// A branch or remote-tracking branch (as `counted` says) reaches
    /// everything the restore point holds, nothing names it, and it is the only
    /// home of no kept version.
    pub fn redundant_backup(
        vcs: &dyn Vcs,
        store: &Path,
        view: &StoreView,
        backup: BackupWitness,
        counted: RemoteTracking,
    ) -> Result<Result<Self, BackupKept>, VcsError> {
        let guard = match Self::backup_guarded(vcs, store, &backup)? {
            Ok(guard) => guard,
            Err(kept) => return Ok(Err(kept)),
        };
        if guard.sole_home {
            return Ok(Err(BackupKept::SoleHome));
        }
        if !reached_by_no_branch(
            &vcs.open_store(store)?,
            view,
            backup.backup().tip.id(),
            counted,
        )?
        .is_empty()
        {
            return Ok(Err(BackupKept::NotRedundant));
        }
        Ok(Ok(Self::of_backup(store, backup, BackupGround::Redundant)))
    }

    /// The operator named the restore point. Nothing may name it, and where it is
    /// the only home of a kept version the operator consented to that.
    pub fn named_backup(
        vcs: &dyn Vcs,
        store: &Path,
        backup: BackupWitness,
        kept_versions: Option<DroppingKeptVersionsConsent>,
    ) -> Result<Result<Self, BackupKept>, VcsError> {
        let guard = match Self::backup_guarded(vcs, store, &backup)? {
            Ok(guard) => guard,
            Err(kept) => return Ok(Err(kept)),
        };
        if guard.sole_home && kept_versions.is_none() {
            return Ok(Err(BackupKept::SoleHome));
        }
        Ok(Ok(Self::of_backup(store, backup, BackupGround::Named)))
    }

    /// One of rwv's own rebased restore points whose use, by the caller's account,
    /// is over. Nothing may name it.
    pub fn spent_rebased_backup(
        vcs: &dyn Vcs,
        store: &Path,
        backup: BackupWitness,
    ) -> Result<Result<Self, BackupKept>, VcsError> {
        if backup.backup().mark != Some(RestorePointMark::Rebased) {
            return Ok(Err(BackupKept::NotRebased));
        }
        let guard = match Self::backup_guarded(vcs, store, &backup)? {
            Ok(guard) => guard,
            Err(kept) => return Ok(Err(kept)),
        };
        if guard.sole_home {
            return Ok(Err(BackupKept::SoleHome));
        }
        Ok(Ok(Self::of_backup(
            store,
            backup,
            BackupGround::SpentRebased,
        )))
    }

    pub(crate) fn store(&self) -> &Path {
        &self.store
    }

    /// The branch the proof is about, `None` for a restore point's proof.
    pub(crate) fn branch_subject(&self) -> Option<BranchSubject<'_>> {
        match &self.subject {
            Subject::Branch {
                site, branch, tip, ..
            } => Some(BranchSubject { site, branch, tip }),
            Subject::Backup { .. } => None,
        }
    }

    /// The restore point the proof is about, `None` for a branch's proof.
    pub(crate) fn backup_subject(&self) -> Option<&BackupWitness> {
        match &self.subject {
            Subject::Backup { backup, .. } => Some(backup),
            Subject::Branch { .. } => None,
        }
    }

    /// The restore point a branch's proof rests on, when it rests on one.
    pub fn backup(&self) -> Option<&BackupWitness> {
        match &self.subject {
            Subject::Branch {
                ground: Ground::BackedUp { backup },
                ..
            } => Some(backup),
            Subject::Branch { .. } | Subject::Backup { .. } => None,
        }
    }

    pub fn describe(&self) -> String {
        match &self.subject {
            Subject::Branch { ground, .. } => match ground {
                Ground::Landed { onto } => format!("landed on {}", onto.display_str()),
                Ground::BackedUp { backup } => {
                    format!("kept as restore point {}", backup.backup().name)
                }
            },
            Subject::Backup { backup, ground } => format!(
                "restore point {}, {}",
                backup.backup().name,
                match ground {
                    BackupGround::Redundant => "redundant",
                    BackupGround::Named => "named by the operator",
                    BackupGround::SpentRebased => "a rebased restore point no longer used",
                }
            ),
        }
    }
}

// ===========================================================================
// Derived content
// ===========================================================================
//
// Some tracked paths are not authored, they are *derived*: regenerated from
// a source of record rather than edited by hand. `rwv.lock` is derived from
// the manifest tips; a repo's generated reference material is derived from
// its own sources. Carrying one side's edit to such a path across a replay
// is noise — the content that ships is whatever the generator next produces,
// and the repo's own blocking gates are what force it to run.
//
// The mechanism has two halves, and they live in different places on
// purpose:
//
//   - WHICH paths are derived is the repo's own declaration, recorded in
//     tracked metadata so it travels with a clone (for git: `.gitattributes`
//     — see [`MergeDriver::state`]). Per-repo, self-contained.
//   - HOW a derived path resolves is a definition the declaration only names
//     and cannot carry. rwv is the carrier, supplying it per operation.
//
// `DerivedContentPolicy` is that supply, named and typed. It is a parameter
// on every seam operation that can honor it, so which operations do is
// visible in the signature rather than buried in an impl — and a call site
// picks a resolution by name instead of spelling one VCS's flags.
//
// The resolution is a deterministic side-pick and nothing else: no generator
// runs while an operation is in flight, no clock or environment is read. A
// resolver that regenerated mid-replay would make the resolved content
// depend on the machine that happened to run it.

/// How an operation that replays or merges content resolves the paths a repo
/// has declared **derived**.
///
/// Values name a resolution; they do not describe a mechanism. A VCS impl
/// translates the one it is handed into whatever its own merge machinery
/// takes (git: an inline merge-driver
/// definition), which is what keeps the choice spellable by callers that
/// know nothing about git.
///
/// # Minted here, spelled nowhere else
///
/// The field is private and the resolution vocabulary is crate-internal:
/// the only values that exist are the ones the constructors below name.
/// A caller states which resolution it wants; it cannot assemble one, and
/// it cannot reach past the seam to the flags that implement one.
///
/// ```compile_fail
/// use repoweave::vcs::DerivedContentPolicy;
/// // E0603/E0616: the resolution vocabulary is private to `vcs`.
/// let _ = DerivedContentPolicy(repoweave::vcs::DerivedContentResolution::KeepTargetSide);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DerivedContentPolicy(DerivedContentResolution);

/// The closed set of resolutions rwv defines for derived content.
///
/// Crate-internal: a VCS impl matches on it to translate, and the match is
/// exhaustive, so adding a resolution is a compile error in every impl until
/// that impl says what the new one means.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum DerivedContentResolution {
    /// rwv supplies nothing. A declaration that names a resolver finds none
    /// defined *by this operation*, and the VCS resolves the path the way it
    /// resolves any other content — for git, a textual three-way merge that
    /// can conflict.
    VcsDefault,
    /// rwv supplies its deterministic side-pick: a declared path keeps the
    /// version already on the side being replayed onto (rebase) or merged
    /// into (merge), and the incoming edit is discarded.
    KeepTargetSide,
    /// [`DerivedContentResolution::KeepTargetSide`], keeping a replayed
    /// commit that ends up empty, for a caller that writes the declared paths
    /// of every replayed commit itself afterward.
    KeepTargetSideKeepingEmpty,
    /// A declared path keeps the version of `incoming`, one of the two
    /// commits a merge joins, for a merge whose checkout holds the work and
    /// whose incoming side is the one receiving it, so the result is the one
    /// a rebase onto that side reaches. An operation that joins no such
    /// commit refuses it.
    KeepIncoming { incoming: CommitId },
}

impl DerivedContentPolicy {
    /// Declared derived paths keep the **target-side** version.
    ///
    /// The policy rwv operations carry: a replayed edit to derived content
    /// is dropped in favor of the version at the destination, so a
    /// derived-only commit lands as an empty patch instead of a conflict.
    /// What makes the result correct is not this resolution — it is the
    /// regeneration the repo's gates force afterwards. The resolution only
    /// has to be *mechanical*, so that two machines replaying the same
    /// histories reach the same tree.
    pub fn keep_target_side() -> Self {
        Self(DerivedContentResolution::KeepTargetSide)
    }

    /// rwv supplies no resolver to this operation.
    ///
    /// The shape of an operation rwv did not make — a hand-run VCS command
    /// resolves declared paths textually, because the definition a
    /// declaration names does not travel with the repo. Available as a value
    /// so a call site that wants that behavior *states* it rather than
    /// omitting an argument.
    ///
    /// Not a promise that no resolver is defined: a definition the repo
    /// already carries durably in its own configuration still applies (for
    /// git, the clone's `merge.rwv-lock.driver`). This value governs what the operation supplies,
    /// which is the only half rwv owns per invocation.
    pub fn vcs_default() -> Self {
        Self(DerivedContentResolution::VcsDefault)
    }

    /// Declared derived paths keep the target-side version while the replay
    /// runs, and a replayed commit left with no change is kept rather than
    /// dropped: the caller rewrites each replayed commit's declared paths
    /// once the replay ends, so a commit that changed only them still has a
    /// change to carry.
    pub fn rewritten_after() -> Self {
        Self(DerivedContentResolution::KeepTargetSideKeepingEmpty)
    }

    /// Declared derived paths keep the version of `incoming`, the side a
    /// merge brings in. For a merge made in the checkout of the work being
    /// integrated, with the receiving side incoming: it resolves a path both
    /// sides regenerated to the receiving side, as
    /// [`DerivedContentPolicy::keep_target_side`] does for a rebase onto it.
    pub fn keep_incoming(incoming: CommitId) -> Self {
        Self(DerivedContentResolution::KeepIncoming { incoming })
    }

    /// Which resolution this policy names, for a [`Vcs`] impl to translate.
    ///
    /// `pub(crate)`: the vocabulary belongs to the seam and its impls. A
    /// caller chooses a policy, hands it to an operation, and never asks
    /// what is inside it.
    pub(crate) fn resolution(&self) -> &DerivedContentResolution {
        &self.0
    }
}

/// One half of the lock merge driver's setup in a project repo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockDriverPart {
    /// Set up as this release sets it up.
    Current,
    /// Not set up.
    Absent,
    /// Set up by an earlier release, for a driver that kept one side. It is
    /// never honored.
    Superseded,
}

/// How the lock merge driver stands in a project repo, as of one read: the
/// declaration the checked-out commit carries, and the command the clone
/// defines for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockDriverSetup {
    pub declaration: LockDriverPart,
    pub definition: LockDriverPart,
}

/// What [`CheckoutOps::discard_captured`] did with one path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscardOutcome {
    /// The path is back to what the working copy's parent commit records.
    Discarded,
    /// Left alone: the working file no longer holds the captured bytes.
    ChangedSinceCapture,
    /// Left alone: the VCS holds an uncommitted version of the path that the
    /// working file does not show, so the captured bytes are not all of it.
    HoldsUncapturedChange,
}

/// What [`RegistrationRepair::DropGone`] did with one registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistrationPrune {
    /// The registration is gone; its directory already was.
    Pruned,
    /// Left alone: the registration is locked.
    Locked,
    /// Left alone: something stands at the registered path.
    DirectoryPresent,
    /// The store registers no worktree at that path.
    NotRegistered,
}

/// What a checkout writes at one tracked path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedFile {
    /// Relative to the workspace root, `/`-separated.
    pub path: String,
    pub kind: TrackedFileKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackedFileKind {
    File {
        executable: bool,
    },
    Symlink,
    /// Another repository's checkout, which this one records only a
    /// placeholder for.
    NestedRepository,
}

/// A tracked regular file a file placed from elsewhere can be verified to
/// hold: what the checkout writes at `path` is what `identity` names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareableFile {
    /// Relative to the workspace root, `/`-separated.
    pub path: String,
    pub executable: bool,
    pub identity: ContentIdentity,
}

/// The bytes a checkout writes for a file, opaque outside the backend that
/// minted it.
///
/// Equal identities from workspaces of one repository check out to equal
/// bytes. Unequal identities promise nothing.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContentIdentity(String);

impl ContentIdentity {
    pub(crate) fn new(minted: impl Into<String>) -> Self {
        Self(minted.into())
    }

    pub(crate) fn minted(&self) -> &str {
        &self.0
    }
}

/// Where a checkout's branch stands against where the checkout last put it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeftBehind {
    /// Nothing shows the branch moved under the checkout.
    No,
    /// The branch moved forward from this commit by a move the checkout did
    /// not make.
    At(CommitId),
    /// The branch moved from this commit, by a move the checkout did not
    /// make, to a commit that does not contain it.
    Rewritten(CommitId),
}

/// Operations repoweave needs from a version control system.
///
/// Implementations exist for git (and eventually jj, sl, hg). Each method
/// takes a repo path and operates on it — the trait is stateless.
///
/// Methods return [`VcsError`] (rather than `anyhow::Error`) so callers
/// can pattern-match on failure modes. Application-level glue may convert
/// to `anyhow::Error` at the boundary via the `?` operator.
///
/// `Send + Sync` is required because a `&dyn Vcs` is captured by the closure
/// `run_in_parallel` hands to worker threads. Implementations use interior
/// mutability (e.g. `Mutex`) for any mutable state.
///
/// Each method below says what git does under **For git:**. The git
/// implementation is a private type; [`crate::git::git_vcs`] hands out the
/// only handle to it, so a caller documents against this trait and can be
/// given a different backend.
/// Create a checkout on `found` at `dest` through the linked checkouts of
/// its store, saying whether this call authored the branch.
pub fn create_on(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    found: &FoundBranch,
    dest: &Path,
    files: CheckoutFiles,
    key: Option<&RecordKey>,
) -> Result<RefOrigin, VcsError> {
    create_placing_on(vcs, views, found, dest, files, key).map(|(authored, _)| authored)
}

/// [`create_on`], with what placing the checkout's files came to.
pub fn create_placing_on(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    found: &FoundBranch,
    dest: &Path,
    files: CheckoutFiles,
    key: Option<&RecordKey>,
) -> Result<(RefOrigin, Option<Placed>), VcsError> {
    let (authored, placed) = views.linked_creating(vcs, found.store(), dest, |linked| {
        let born = linked.create_checkout(dest, Birth::OnBranch(found), files, key)?;
        Ok(((born.ref_origin, born.placed), born.effect))
    })?;
    Ok((
        authored.expect("a checkout born on a branch says whether it authored it"),
        placed,
    ))
}

impl dyn Vcs + '_ {
    /// Run `f` on the linked checkouts of the store at `store`, refusing
    /// [`Why::Unsupported`] where its backend makes none.
    pub fn linked_in<T>(
        &self,
        store: &Path,
        f: impl FnOnce(&dyn LinkedCheckouts) -> Result<T, VcsError>,
    ) -> Result<T, VcsError> {
        let handle = self.open_store(store)?;
        let linked = handle.linked().ok_or_else(|| VcsError::Refused {
            repo: store.to_path_buf(),
            refusal: Box::new(Refusal {
                why: Why::Unsupported,
                now: None,
                effect: None,
            }),
        })?;
        f(linked)
    }

    /// [`Vcs::project_store`] for the project repo at `repo`, refusing
    /// [`Why::Unsupported`] for a backend that keeps no project repo.
    pub fn project(&self, repo: &Path) -> Result<&dyn ProjectStore, VcsError> {
        self.project_store().ok_or_else(|| VcsError::Refused {
            repo: repo.to_path_buf(),
            refusal: Box::new(Refusal {
                why: Why::Unsupported,
                now: None,
                effect: None,
            }),
        })
    }
}

pub trait Vcs: Send + Sync {
    /// The backend's name, its tool's floor and whether the installed tool
    /// reaches it, read once per process.
    fn identity(&self) -> &Identity;

    /// The checkout at `dir`, resolved once: its directory, the directory its
    /// VCS keeps its own state in, and its store.
    ///
    /// [`OpenFailure::NotACheckout`] where `dir` holds no checkout of its
    /// own, though it sits inside another's; [`OpenFailure::Unreadable`]
    /// where a checkout is meant to be at `dir` and its records do not read.
    fn open(&self, dir: &Path) -> Result<Checkout, VcsError>;

    /// Put right a checkout at `dir` whose open fails as
    /// [`OpenFailure::MarkedBare`]: the repository's record of having no
    /// working copy is replaced by one that it has. A checkout that opens, or
    /// fails otherwise, is left as it is.
    ///
    /// For git: `core.bare` in the clone's own config set to `false`.
    fn mend_marked_bare(&self, dir: &Path) -> Result<(), VcsError>;

    /// The store at `at`: a store with no checkout of its own, or the
    /// directory a checkout keeps it in. Every open of one store in a process
    /// returns the one [`Store`].
    fn open_store(&self, at: &Path) -> Result<Store, VcsError>;

    /// The records branch and the lock's merge driver, where this backend
    /// keeps a project repo.
    fn project_store(&self) -> Option<&dyn ProjectStore>;

    /// The reads that leave a repository byte for byte as it was.
    fn untouched(&self) -> &dyn Untouched;

    /// Create an empty repository at `dest`, creating the directory and any
    /// missing parents first.
    ///
    /// For git: runs
    /// `git init --initial-branch=main`.
    fn init_repo(&self, dest: &Path) -> Result<(), VcsError>;

    /// Create an empty **bare** repository at `dest` — no working tree —
    /// creating the directory and any missing parents first.
    ///
    /// A registry that creates its own upstream (`local`) needs one: a
    /// non-bare `init_repo` upstream refuses a push to its checked-out
    /// branch, so the first `git push` from the member it backs would fail
    /// against the very thing creation was for.
    fn init_bare_repo(&self, dest: &Path) -> Result<(), VcsError>;

    /// Clone `url` into `dest`, its checkout standing on what `checkout`
    /// says, and the remote the clone made.
    ///
    /// The VCS names it as it names the remote of any clone it makes, and no
    /// caller relies on the name: every later use of a remote resolves its
    /// role, the url remote of a member by the url it records.
    fn clone_repo(
        &self,
        url: &CloneUrl,
        dest: &Path,
        checkout: CloneCheckout,
    ) -> Result<RemoteHandle, VcsError>;

    /// Whether a commit made `at` has an author to record.
    ///
    /// For git: `git var GIT_COMMITTER_IDENT` succeeds there.
    fn has_commit_identity(&self, at: CommitIn<'_>) -> Result<bool, VcsError>;

    /// The line an operator runs in `<checkout>` for `action`; `None` where
    /// the VCS has no command for it.
    fn advice(&self, action: &Action) -> Option<Spelling>;

    // =======================================================================
    // The branch model
    // =======================================================================
    //
    // Every ref write rwv performs is exactly one of four kinds — MOVE,
    // ATTACH, DESTROY, DESTROY-STORE — and the kind decides what consent is
    // required. The methods below are grouped by kind, and each
    // takes the proof its kind needs: a witness for a MOVE, a consent token
    // for an ATTACH that is not a birth, a `DestroyProof` for a DESTROY.
    // Store-level destroys are not ref operations and have no method here.

    // ---- observation -------------------------------------------------------

    // ---- MOVE --------------------------------------------------------------

    // ---- ATTACH ------------------------------------------------------------

    // ---- publish ----------------------------------------------------------

    // ---- listing ----------------------------------------------------------

    // ---- backups ----------------------------------------------------------

    // ---- population -------------------------------------------------------
}

/// A repository a workspace records as checked out at `path`, at `commit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedSubmodule {
    pub name: String,
    pub path: String,
    pub commit: CommitId,
    pub checkout: SubmoduleCheckout,
}

/// Whether the repository's own configuration asks for a submodule to be
/// checked out. A declined one is left empty and is not reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmoduleCheckout {
    Wanted,
    /// git: `submodule.<name>.update = none`.
    Declined,
}

/// Where a nested checkout stands that is not at the commit its workspace
/// records for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NestedStanding {
    pub at: CommitId,
    /// How many commits it has that the recorded one lacks, and how many it
    /// lacks; none where its store lacks the recorded one.
    pub apart: Option<(usize, usize)>,
    /// The files no commit records, those the VCS ignores among them, that a
    /// move to the recorded commit would overwrite; empty where `apart` is none.
    pub in_the_way: Vec<String>,
    /// Whether a branch, a tag or a remote's copy of a branch in its store
    /// holds the commit it stands at, or a tag or a remote's copy in the
    /// canonical clone's copy of its repository does.
    pub is_named: bool,
    /// The operation it is stopped in, which a move would take HEAD from under.
    pub stopped: Option<MidOperation>,
}

impl NestedStanding {
    /// Where it stands, seen from the recorded commit.
    pub(crate) fn distance(&self) -> String {
        let commits = |n: usize| match n {
            1 => "1 commit".to_owned(),
            n => format!("{n} commits"),
        };
        match self.apart {
            Some((0, behind)) => format!("{} behind the recorded one", commits(behind)),
            Some((beyond, 0)) => format!("{} beyond the recorded one", commits(beyond)),
            Some((beyond, behind)) => format!(
                "parted from the recorded one, {} beyond it and {} behind it",
                commits(beyond),
                commits(behind)
            ),
            None => format!(
                "at {}, and its store lacks the recorded one",
                self.at.short()
            ),
        }
    }

    /// Whether the recorded commit has all that this one has.
    pub fn is_behind(&self) -> bool {
        matches!(self.apart, Some((0, _)))
    }

    /// Whether moving it to the recorded commit would leave a commit that
    /// nothing names.
    pub fn would_lose_commits(&self) -> bool {
        !self.is_named && !self.is_behind()
    }

    /// What moving it to the recorded commit overwrites, said before the move.
    pub fn overwrites(&self) -> Option<String> {
        let Some(_) = self.apart else {
            let may = "moving it overwrites an ignored file that commit has under the same name";
            return Some(may.to_owned());
        };
        let paths = self.in_the_way.join(", ");
        let has = "it has untracked file(s) that would be overwritten";
        (!paths.is_empty()).then(|| format!("{has}: {paths}. Move or remove them first"))
    }
}

impl std::fmt::Display for NestedStanding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.distance())?;
        if let Some(op) = self.stopped {
            return write!(f, "; a {} is in progress in it", op.operation());
        }
        match self.would_lose_commits() {
            true => write!(
                f,
                "; no branch, tag or remote's copy holds {}",
                self.at.short()
            ),
            false => Ok(()),
        }
    }
}

/// What [`NestedCheckouts::follow`] came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmoduleFollow {
    /// Its checkout stands at the recorded commit, or it has none.
    Standing,
    /// Its checkout was moved, detached, to the recorded commit; its own
    /// submodules' copies are under `module_data`.
    Moved { module_data: PathBuf },
    /// Its checkout was left where it stands: `why`, and `by_hand`, the VCS
    /// line that moves it, that first gives its commits a name where the move
    /// would leave them none, or that says how the operation in progress in
    /// it ends.
    Left {
        standing: NestedStanding,
        why: String,
        by_hand: String,
    },
}

/// What [`NestedCheckouts::create`] came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmoduleBirth {
    /// The checkout exists, its repository at `source`, with what placing
    /// its files came to where they were placed.
    Born {
        source: PathBuf,
        placed: Option<Placed>,
        /// What came of the hook that runs in a new checkout, where that failed. The
        /// checkout stands all the same.
        hooks_no: Option<String>,
    },
    /// The module data holds no copy of the repository with the recorded
    /// commit.
    NotLocal,
    /// The workspace already keeps a repository for this submodule at
    /// `existing`, which is not replaced.
    RepositoryPresent { existing: PathBuf },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_keyless_backup_restore_is_finished_by_that_restore_run_again() {
        let interrupted = Interrupted {
            operation: Operation::RestoreBackup,
            key: None,
            since: None,
            progress: None,
            failed: None,
            restoring: Some(BackupName::new("main/kept-before-restore-0123")),
        };

        let said = recovering_verb(&interrupted, std::path::Path::new("/ws/r"));

        assert!(
            said.contains(
                "`rwv restore-point restore` of restore point main/kept-before-restore-0123"
            ),
            "{said}"
        );
        assert!(!said.contains("abandon"), "{said}");
    }

    #[test]
    fn a_commit_id_deserializes_only_through_parse() {
        let tag: Result<CommitId, _> = serde_json::from_str("\"v2.0\"");
        assert!(tag.is_err());
        let id: CommitId = serde_json::from_str(&format!("\"{}\"", "c".repeat(40))).unwrap();
        assert_eq!(id.short(), "c".repeat(CommitId::SHORT_WIDTH));
    }

    // -----------------------------------------------------------------------
    // The rules that live in the types rather than in a VCS impl. Each is
    // exercised here because "malformed means absent" and "canonical means
    // checked" have to hold without a repo to consult.
    // -----------------------------------------------------------------------

    #[test]
    fn a_commit_id_is_a_full_width_lowercase_hex_object_name() {
        assert!(CommitId::parse(&"a".repeat(40)).is_ok());
        assert!(CommitId::parse(&"0123456789abcdef".repeat(4)[..64]).is_ok());
        // Abbreviated ids are ambiguous by construction; uppercase means the
        // string did not come from a resolution.
        assert!(CommitId::parse(&"a".repeat(7)).is_err());
        assert!(CommitId::parse(&"a".repeat(39)).is_err());
        assert!(CommitId::parse(&"a".repeat(41)).is_err());
        assert!(CommitId::parse(&"A".repeat(40)).is_err());
        assert!(CommitId::parse(&"g".repeat(40)).is_err());
        assert!(CommitId::parse("").is_err());
    }

    #[test]
    fn operator_text_abbreviates_a_commit_id_and_nothing_else() {
        let sha1 = "a".repeat(40);
        let sha256 = "b".repeat(64);
        assert_eq!(short_revision(&sha1), &sha1[..12]);
        assert_eq!(short_revision(&sha256), &sha256[..12]);
        for name in ["v1.0.0", "main", "aaaaaaa", "A".repeat(40).as_str()] {
            assert_eq!(short_revision(name), name);
        }
    }

    #[test]
    fn the_published_commit_id_pattern_admits_what_parse_admits() {
        let schema = serde_json::to_value(schemars::schema_for!(CommitId)).unwrap();
        let pattern = regex::Regex::new(schema["pattern"].as_str().expect("a pattern")).unwrap();
        let mut candidates = vec!["0123456789abcdef".repeat(4), format!("{} ", "a".repeat(40))];
        for width in [0, 7, 39, 40, 41, 63, 64, 65] {
            for digit in ['0', 'a', 'f', 'A', 'F', 'g'] {
                candidates.push(std::iter::repeat_n(digit, width).collect());
            }
        }
        for candidate in candidates {
            assert_eq!(
                pattern.is_match(&candidate),
                CommitId::parse(&candidate).is_ok(),
                "{candidate:?}"
            );
        }
    }

    #[test]
    fn a_malformed_remote_head_symref_names_no_default() {
        const NS: &str = "refs/remotes/origin/";
        // Outside the namespace entirely.
        assert!(RemoteDefaultBranch::from_symref_target("refs/heads/main", NS).is_none());
        // Inside the namespace but naming nothing.
        assert!(RemoteDefaultBranch::from_symref_target(NS, NS).is_none());
        // Empty output — git printed nothing.
        assert!(RemoteDefaultBranch::from_symref_target("", NS).is_none());
        // Inside the namespace but not a usable ref name.
        assert!(RemoteDefaultBranch::from_symref_target(&format!("{NS}bad..name"), NS).is_none());
        // The one shape that yields a value.
        let ok = RemoteDefaultBranch::from_symref_target(&format!("{NS}main\n"), NS)
            .expect("well-formed symref");
        assert_eq!(ok.to_string(), "main");
        assert_eq!(ok.local_counterpart().as_str(), "main");
    }

    #[test]
    fn sha_shape_has_a_stated_floor() {
        assert!(is_sha_shaped(&"a".repeat(40)));
        assert!(is_sha_shaped("0123456"));
        assert!(!is_sha_shaped("012345"), "below git's abbreviation floor");
        assert!(!is_sha_shaped("main"));
        assert!(!is_sha_shaped("deadbeefs"), "s is not hex");
    }

    #[test]
    fn release_shape_is_one_definition_for_two_questions() {
        for yes in ["v1.0", "v1.2.3", "v0.3.4-rc1", "v10.0+build"] {
            assert!(is_release_shape_name(yes), "{yes}");
        }
        for no in ["main", "v1", "vnext", "1.2.3", "release/1.x", "v"] {
            assert!(!is_release_shape_name(no), "{no}");
        }
    }

    // -----------------------------------------------------------------------
    // Derived-content policy
    // -----------------------------------------------------------------------

    #[test]
    fn each_constructor_names_the_resolution_it_is_named_for() {
        // The constructors are the entire public vocabulary, so a swapped
        // body would hand every rwv replay the opposite resolution while
        // every call site still read correctly.
        assert_eq!(
            DerivedContentPolicy::keep_target_side().resolution(),
            &DerivedContentResolution::KeepTargetSide
        );
        assert_eq!(
            DerivedContentPolicy::vcs_default().resolution(),
            &DerivedContentResolution::VcsDefault
        );
    }

    #[test]
    fn the_policies_are_distinguishable() {
        // A parameter with one inhabitant is a token, not a policy: the
        // operations that take one would be free to ignore it and no caller
        // could tell.
        assert_ne!(
            DerivedContentPolicy::keep_target_side(),
            DerivedContentPolicy::vcs_default()
        );
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;

    #[test]
    fn each_directory_asked_for_a_link_is_below_a_root() {
        let tmp = crate::tempdir().unwrap();
        let asked: Vec<PathBuf> = directories_on_the_way(&tmp.path().join("a").join("")).collect();
        assert!(asked
            .iter()
            .all(|at| at.is_absolute() && at.parent().is_some()));
        assert_eq!(asked.last(), Some(&tmp.path().join("a")));
    }

    #[test]
    fn a_folder_that_resolves_to_itself_is_no_link() {
        let (above, at) = (PathBuf::from("weave"), PathBuf::from("weave/mounted"));
        assert!(!leads_away(&at, Some(at.clone()), Some(above.clone())));
        assert!(leads_away(
            &at,
            Some("elsewhere".into()),
            Some(above.clone())
        ));
        assert!(leads_away(&at, None, Some(above)));
    }
}
