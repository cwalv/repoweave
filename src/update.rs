//! `rwv update` — clone the members missing on disk, align the rest to the
//! checked-out branch's record, and report what the lock leaves unpinned.

use crate::activate::ActivateOptions;
use crate::alignment::{Aligner, ProjectStanding};
use crate::diagnosis::JudgedOutput;
use crate::manifest::{LockEntry, LockFile, Manifest, RepoEntry, RepoPath};
use crate::member_selection::MemberSelection;
use crate::parallel::{run_in_parallel, OutputMode};
use crate::placement::PlacementOutput;
use crate::refusal::RefusalKind;
use crate::registry;
use crate::skipped::{SkipReason, SkippedEffect};
use crate::switch::planned::Then;
use crate::vcs::{vcs_for, CommitId, PinOutcome, Spelled, Vcs, VcsError};
use crate::workspace::{observe_root, Checkout, Resolution, RootObservation, WorkspaceContext};
use anyhow::Context;
use planned::Updating;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

pub(crate) mod planned;

pub(crate) use crate::alignment::one_by_one::{
    align_after, align_after_landing, align_after_sync, bring_lacking, lacking,
};

/// Schema URL embedded in `rwv update --json` output. Pins to the committed
/// artifact under `docs/reference/schemas/update.json`.
pub const UPDATE_SCHEMA_URL: &str = crate::schema_url::schema_url!("update");

/// Per-member outcome record for `rwv update --json` and `rwv clone --json`.
///
/// `status` is one of `"ok"`, `"skipped"`, or `"failed"`. `message` carries
/// a human-readable description of the outcome (always present for `"failed"`;
/// present for `"skipped"` to say why; `null` for `"ok"`).
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct MemberOutcomeOutput {
    pub path: String,
    pub absolute_path: crate::path_spelling::WirePath,
    pub status: MemberOutcomeStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The refusal token of a `failed` repo, resolvable with `rwv explain
    /// <token>`. Absent when the failure carries no classified refusal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
    /// The branch the checkout was moved off, when it was neither a declared
    /// branch nor named after a recorded weave branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_from: Option<String>,
    /// What holds for the member in its expected state, such as the branch
    /// it would sit on being checked out in another workspace.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facts: Vec<crate::diagnosis::FactOutput>,
}

impl MemberOutcomeOutput {
    /// Of the member at `place`, which `failed` says why it isn't as it should be.
    pub(crate) fn of(member: &RepoPath, place: &Path, failed: Option<&anyhow::Error>) -> Self {
        let refusal = failed.and_then(crate::refusal::kind_of);
        Self {
            path: member.to_string(),
            absolute_path: crate::path_spelling::WirePath::of(place),
            status: failed.map_or(MemberOutcomeStatus::Ok, |_| MemberOutcomeStatus::Failed),
            message: failed.map(|why| format!("{why:#}")),
            refusal: refusal.map(RefusalKind::token),
            moved_from: None,
            facts: Vec::new(),
        }
    }
}

/// Status discriminant for [`MemberOutcomeOutput`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum MemberOutcomeStatus {
    Ok,
    Failed,
}

/// Top-level envelope for `rwv update --json`.
///
/// Shape: `{ "$schema": "<url>", "outcomes": [<MemberOutcomeOutput>, ...] }`.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct UpdateJsonOutput {
    #[serde(rename = "$schema")]
    pub schema: String,
    pub outcomes: Vec<MemberOutcomeOutput>,
    /// Each member the update left where it was, judged on the `alignment`
    /// axis (and `edits`, where uncommitted changes kept it), with that
    /// state's choices. Empty, not absent, when it left none.
    pub judged: Vec<JudgedOutput>,
    /// How the files of each checkout the update moved or created were placed:
    /// a canonical clone it realigned, and from a workweave each worktree it
    /// created there. Empty, not absent, when it placed none.
    pub placements: Vec<PlacementOutput>,
    /// Resolved workspace coordinates (weave root, optional workweave
    /// identity, project). Absent when no project is resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
    /// The materialization side effects this update skipped, each naming the
    /// command that performs it. Empty, not absent, when it skipped none.
    #[serde(default)]
    pub skipped: Vec<SkippedEffect>,
}

impl UpdateJsonOutput {
    pub(crate) fn print(&self) -> anyhow::Result<()> {
        let out =
            serde_json::to_string_pretty(self).context("failed to serialize update output")?;
        outln!("{out}");
        Ok(())
    }
}

/// `rwv update` without `--remote`: each member of the active project where the branch
/// that is checked out has it, cloned where it isn't there. Nothing writes the lock.
pub fn run_update(
    ctx: &WorkspaceContext,
    selection: &MemberSelection,
    jobs: usize,
    output: OutputMode,
    activation: ActivateOptions,
) -> anyhow::Result<()> {
    let updated = update_members(ctx, selection, jobs, output, activation, &BTreeSet::new())?;
    match output.is_json() {
        true => updated.print(),
        false => Ok(()),
    }
}

/// [`run_update`] without the printing of its envelope. The remotes of `asked` have
/// been asked for the pins of their members already.
pub(crate) fn update_members(
    ctx: &WorkspaceContext,
    selection: &MemberSelection,
    jobs: usize,
    output: OutputMode,
    activation: ActivateOptions,
    asked: &BTreeSet<RepoPath>,
) -> anyhow::Result<UpdateJsonOutput> {
    let updating = Updating {
        verb: "update",
        selection,
        jobs,
        output,
        activation,
        asked,
        then: Then::Done,
        has_submodules_follow: true,
    };
    updating.runs(ctx)
}

/// The same for the members of `selection` alone, in the name of a `verb` whose own plan
/// can't bring them.
pub(crate) fn align_carrying(
    ctx: &WorkspaceContext,
    verb: &'static str,
    selection: &MemberSelection,
) -> anyhow::Result<()> {
    let updating = Updating {
        verb,
        selection,
        jobs: crate::parallel::resolve_jobs(None),
        output: OutputMode::Text,
        activation: ActivateOptions::default(),
        asked: &BTreeSet::new(),
        then: Then::Rest,
        has_submodules_follow: true,
    };
    updating.runs(ctx).map(drop)
}

/// Bring each commit in `lacking`, which the lock pins the member at, into the clone
/// that `primary` has of the member, `jobs` at a time. What each says comes in the
/// order of `lacking`. Where it `leaves` them, one that nobody gives is named and no
/// more than that.
pub(crate) fn brings_pins(
    verb: &'static str,
    primary: &Path,
    lacking: &[(RepoPath, RepoEntry, CommitId)],
    jobs: usize,
    leaves: bool,
) -> anyhow::Result<()> {
    let brought = run_in_parallel(lacking, jobs, |_, (path, entry, pin)| {
        let (vcs, clone) = (vcs_for(entry.vcs_type), primary.join(path.as_path()));
        let lines = std::cell::RefCell::new(Vec::new());
        let says = |line: &str| lines.borrow_mut().push(line.to_owned());
        let (vcs, views) = (vcs.as_ref(), &crate::views::Views::new());
        let brought = make_pin_local(verb, vcs, views, path, entry, &clone, pin, leaves, &says);
        (lines.into_inner(), brought)
    });
    let mut failed = 0;
    for (lines, brought) in brought {
        lines.iter().for_each(|line| outln!("{line}"));
        if let Err(why) = brought {
            eprintln!("rwv {verb}: error: {why:#}");
            failed += 1;
        }
    }
    if failed == 0 {
        return Ok(());
    }
    crate::refuse!(
        RefusalKind::PartialRunAborted,
        "nothing was changed: {failed} member(s) can't be put at the commit that rwv.lock pins"
    )
}

/// Move the populated submodules of each member checkout of `workspace`
/// that recurses into them to the commits their members record. The ones left
/// where they stand are returned.
pub(crate) fn follow_member_submodules(
    views: &crate::views::Views,
    workspace: &Path,
    project_dir: &Path,
    selection: &MemberSelection,
    verb: &str,
) -> anyhow::Result<Vec<String>> {
    let manifest = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))?;
    let mut left = Vec::new();
    for (repo_path, entry) in manifest.iter_entries() {
        if !selection.covers(repo_path, entry.role)
            || entry.recurse_submodules == crate::manifest::SubmoduleRecursion::Skip
        {
            continue;
        }
        let member = workspace.join(repo_path.as_path());
        if !member.exists() {
            continue;
        }
        let done =
            crate::share::follow_submodules(vcs_for(entry.vcs_type).as_ref(), views, &member);
        done.report(&format!("rwv {verb}: "), repo_path);
        for (submodule, _) in &done.left {
            left.push(format!("{repo_path}/{submodule}"));
        }
    }
    Ok(left)
}

/// The members an operation may have left off what the project repo at
/// `dir` records at `now`: each whose entry or pin differs from what it
/// recorded at `before`, one either side lacks, and each of `moved`. `None`
/// where either side's entries or lock do not read, so every member is
/// aligned.
pub(crate) fn changed_between(
    vcs: &dyn Vcs,
    dir: &Path,
    before: &CommitId,
    now: &CommitId,
    moved: impl IntoIterator<Item = RepoPath>,
) -> Option<Vec<RepoPath>> {
    let entries = |at: &CommitId| crate::land::manifest_at(vcs, dir, at);
    let lock = |at: &CommitId| {
        crate::lock::lock_held(
            crate::vcs::text_at(vcs, dir, at, LockFile::FILE_NAME).as_deref(),
            dir,
            crate::lock::LockSite::Commit(at),
        )
        .ok()
        .flatten()
    };
    let (was, is) = (entries(before)?, entries(now)?);
    let (was_lock, is_lock) = (lock(before)?, lock(now)?);
    let entry = |m: &Manifest, path: &RepoPath| {
        m.get_entry(path)
            .and_then(|entry| serde_json::to_value(entry).ok())
    };
    let pin = |l: &LockFile, path: &RepoPath| l.get_entry(path).map(|e| e.version.clone());
    let mut changed: std::collections::BTreeSet<RepoPath> = moved.into_iter().collect();
    for path in was.iter_repo_paths().chain(is.iter_repo_paths()) {
        if entry(&was, path) != entry(&is, path) || pin(&was_lock, path) != pin(&is_lock, path) {
            changed.insert(path.clone());
        }
    }
    Some(changed.into_iter().collect())
}

/// The alignment half of `rwv activate --update`: every member of the project
/// `ctx` is bound to, cloned where missing and aligned as `rwv update` aligns
/// them, the ones it shares with the presented project included.
pub(crate) fn align_for_activation(ctx: &WorkspaceContext) -> anyhow::Result<()> {
    let updating = Updating {
        verb: "update",
        selection: &MemberSelection::new(crate::selector::RepoFilter::every_member()),
        jobs: crate::parallel::resolve_jobs(None),
        output: OutputMode::Text,
        activation: ActivateOptions::default(),
        asked: &BTreeSet::new(),
        then: Then::Tools,
        has_submodules_follow: true,
    };
    updating.runs(ctx).map(drop)
}

/// In a workweave, the primary's working lock, which says where the shared
/// store's clones are born: read as every writer reads a lock, so one this
/// rwv cannot read refuses naming the primary's checkout. `None` in the
/// primary, and where the primary holds no lock.
pub(crate) fn shared_store_lock(
    ctx: &WorkspaceContext,
    project: &crate::manifest::ProjectName,
) -> anyhow::Result<Option<LockFile>> {
    match &ctx.checkout {
        Checkout::Workweave { .. } => {
            crate::lock::read_old_lock(&crate::workspace::project_dir(ctx.primary_path(), project))
        }
        Checkout::Primary { .. } => Ok(None),
    }
}

/// Say that no install hook ran for the checkouts that changed, where one has work.
pub(crate) fn says_no_hook_ran(
    ctx: &WorkspaceContext,
    name: &crate::manifest::ProjectName,
) -> Option<SkippedEffect> {
    if !crate::activate::hooks_have_work(ctx.active_path(), name) {
        return None;
    }
    let observed = observe_root(ctx.active_path());
    let presented = observed
        .as_ref()
        .and_then(RootObservation::presented_project);
    let skip = match presented {
        Some(active) if active == name => SkippedEffect::hooks_while_active(active),
        _ => SkippedEffect::install_hooks(SkipReason::NotPresented {
            project: name.clone(),
        }),
    };
    skip.report();
    Some(skip)
}

/// Warn of what `lock` pins and `manifest` doesn't list.
pub(crate) fn warns_of_orphans(verb: &str, manifest: &Manifest, lock: Option<&LockFile>) {
    let pinned = lock.iter().flat_map(|lock| lock.iter_repo_paths());
    for path in pinned.filter(|path| !manifest.contains_repo(path)) {
        eprintln!("rwv {verb}: warning: orphan in lock: {path} (lock entry has no manifest entry)");
    }
}

/// What `rwv.toml` and `rwv.lock` in `project_dir` have, for `verb`, which warns
/// of each entry of the lock that no member has.
pub(crate) fn declared_and_pinned(
    verb: &str,
    project_dir: &Path,
) -> anyhow::Result<(Manifest, Option<LockFile>)> {
    let manifest_path = project_dir.join(Manifest::FILE_NAME);
    let manifest = Manifest::from_path(&manifest_path)
        .with_context(|| format!("failed to read manifest from {}", manifest_path.display()))?;
    let lock_path = LockFile::path_in(project_dir);
    if !lock_path.exists() {
        return Ok((manifest, None));
    }
    let lock = LockFile::from_state(&lock_path)
        .with_context(|| format!("failed to read lock file at {lock_path}"))?;
    warns_of_orphans(verb, &manifest, Some(&lock));
    Ok((manifest, Some(lock)))
}

/// Say that a member of `verb`'s run failed, and which pages tell more.
pub(crate) fn tell_failed(verb: &str, why: &anyhow::Error) {
    eprintln!("rwv {verb}: error: {why:#}");
    for route in crate::refusal::routes(why) {
        eprintln!("rwv explain {route}");
    }
}

pub(crate) fn refuse_detached_project(
    views: &crate::views::Views,
    aligner: &Aligner,
    verb: &'static str,
) -> anyhow::Result<()> {
    if aligner.standing != ProjectStanding::Detached {
        return Ok(());
    }
    Err(aligner
        .project_detached(views)?
        .by_verb(verb)
        .judge(crate::vcs::project_vcs().as_ref())
        .refused())
}

/// What is said of a member's new clone, by what became of the pin of `birth`.
pub(crate) fn born_line(
    verb: &str,
    member: &RepoPath,
    entry: &RepoEntry,
    pin: PinOutcome,
    birth: Option<&LockEntry>,
) -> String {
    let at = match (pin, birth) {
        (PinOutcome::Reached, Some(pin)) => pin.version.to_string(),
        (PinOutcome::Unreachable, Some(pin)) => {
            format!("the branch tip: the clone holds no {}", pin.version)
        }
        _ => "the branch tip: the lock has no entry for it".to_owned(),
    };
    let onto = entry.branch.local_counterpart();
    format!("rwv {verb}: cloned {member} onto {onto} at {at}")
}

/// Where a member's new clone at `dest` is born: at `birth`'s pin where the
/// clone holds it, read in the clone alone so a pin the remote has and the
/// clone lacks is not fetched for, else at `remote`'s copy of the declared
/// branch.
pub(crate) fn birth_point(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dest: &Path,
    remote: &crate::vcs::RemoteHandle,
    entry: &RepoEntry,
    birth: Option<&LockEntry>,
) -> anyhow::Result<(crate::vcs::ResolvedRevisionId, PinOutcome)> {
    if let Some(birth) = birth {
        if let Some(at) = views
            .handle(vcs, dest)?
            .resolve(&Spelled::in_lock(birth.version.as_str()))?
        {
            return Ok((at.into(), PinOutcome::Reached));
        }
    }
    let declared = crate::vcs::RawRefName::new(entry.branch.on_remote().branch());
    let tip = views
        .store(vcs, dest)?
        .on_remote(remote, &declared)
        .with_context(|| format!("the remote holds no branch {declared}"))?;
    let outcome = match birth {
        Some(_) => PinOutcome::Unreachable,
        None => PinOutcome::None,
    };
    Ok((tip, outcome))
}

/// `pin` as the clone at `store` holds it, if it does.
pub(crate) fn resolve_pin(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    store: &Path,
    pin: &CommitId,
) -> Result<Option<CommitId>, VcsError> {
    views
        .handle(vcs, store)?
        .resolve(&Spelled::in_lock(pin.as_str()))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn make_pin_local(
    verb: &'static str,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo_path: &RepoPath,
    entry: &RepoEntry,
    store: &Path,
    pin: &CommitId,
    leaves: bool,
    emit: &dyn Fn(&str),
) -> anyhow::Result<()> {
    if matches!(resolve_pin(vcs, views, store, pin), Ok(Some(_))) {
        return Ok(());
    }
    emit(&format!(
        "rwv {verb}: fetching {pin} into the canonical clone of {}",
        repo_path.as_str()
    ));
    let ensured = registry::resolve_to_clone_info(&entry.url)
        .and_then(|info| crate::url_remote::ensure(vcs, views, repo_path, verb, store, &info.url));
    let url_remote = match ensured {
        Ok(remote) => remote,
        Err(e) => {
            return Err(e.context(format!(
                "{}: no url remote to fetch from",
                repo_path.as_str()
            )));
        }
    };
    let failed = |cause: anyhow::Error| {
        Err(cause.context(format!(
            "{}: failed to fetch {url_remote} into the canonical clone",
            repo_path.as_str(),
        )))
    };
    match crate::fetch::pruning_fetch_of(vcs, views, store, std::slice::from_ref(&url_remote)) {
        Err(e) => return failed(e),
        Ok(fetched) => {
            if let Some(unconfirmed) = fetched.fetch.unconfirmed.first() {
                return failed(crate::untokened!(
                    EnvironmentPassthrough,
                    "{}",
                    unconfirmed.cause
                ));
            }
        }
    }
    let mut why = None;
    if matches!(resolve_pin(vcs, views, store, pin), Ok(None)) {
        let asked = views.store_handle(vcs, store);
        let asked =
            asked.and_then(|s| s.bring_commits(&url_remote, std::slice::from_ref(pin), None));
        why = asked.err();
    }
    let found = resolve_pin(vcs, views, store, pin)
        .map_err(anyhow::Error::from)
        .and_then(|found| found.ok_or_else(|| crate::refusal::revision_not_found(store, pin)));
    let repo = repo_path.as_str();
    let lacked = crate::fetch::LackedPin {
        pin: pin.clone(),
        declared: crate::vcs::RawRefName::new(entry.branch.on_remote().branch()),
    };
    if let (Err(_), Some(why), true) = (&found, &why, leaves) {
        let not_given = lacked.not_given(vcs, views, store, repo, &url_remote, why);
        eprintln!("rwv {verb}: {repo}: {not_given}");
        return Ok(());
    }
    match found {
        Ok(_) => Ok(()),
        Err(e) => {
            let repair = lacked.repair(vcs, views, store, repo, &url_remote);
            Err(e.context(format!(
                "{repo}: {pin} is not on {url_remote} either; {repair}"
            )))
        }
    }
}
