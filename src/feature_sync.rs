//! `rwv sync`: a feature takes in the branch its record lands into, or any
//! weave branch merges another's history with `--from`.
//!
//! Every refusal is judged before anything moves. Then, under the op record,
//! each member takes in its merge source, the project branch takes in the
//! target's tip, and the relock records the three-way merge of pins with each
//! moved member at its new tip.

pub mod one_plan;

use crate::diagnosis::{ChoiceId, Fact, FactKind, Form, Judged, Judging, Report, State};
use crate::lineage::{Lineage, PinHistory, Verdict};
use crate::lock_merge::{merge_pins, Held, Parent, PinMerge};
use crate::manifest::{
    History, LockFile, Manifest, ProjectName, RepoEntry, RepoKey, RepoOperand, RepoPath, Role,
};
use crate::merge_upstream::Op;
use crate::one_run_take::Standing;
use crate::op_state::{OpVerb, SavepointKey, SyncFrom, TakeInRecord};
use crate::parallel::OutputMode;
use crate::project_merge::{MemberMerging, MemberStop, Order, ProjectMerge, Sides};
use crate::records::{Mode, Record};
use crate::refusal::RefusalKind;
use crate::set_history::Integration;
use crate::uncommitted::{Counting, JudgedCheckout};
use crate::vcs::{
    project_vcs, vcs_for, BackupSource, CommitId, CommitSummary, ConflictOp, DerivedContentPolicy,
    Edit, Range, RawRefName, Relation, ResolvedRevisionId, Spelled, Vcs, VcsError,
};
use crate::workspace::{project_dir, project_rel_path, Checkout, WorkspaceContext};
use anyhow::Context;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What `rwv sync` was asked to do.
#[derive(Debug, Clone)]
pub struct Args {
    pub from: Option<String>,
    pub target: Option<String>,
    pub reset_to_target: Vec<RepoOperand>,
    /// What `--taken-own` and `--taken-landed` state of the branches this one
    /// took in for one run.
    pub stated: crate::one_run_take::Stated,
    /// How a repo whose target records no `history` integrates, for this run.
    pub history: Option<History>,
    pub jobs: usize,
}

pub enum Run {
    Fresh(Args),
    Continue,
}

/// How one repo takes in its source.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Act {
    /// It already contains the source.
    Nothing,
    /// The branch moves forward to the source.
    FastForward(CommitId),
    /// A member with no new work moves to the source, which lacks it, after a
    /// restore point.
    Follow(CommitId),
    /// The branch's commits are replayed onto the source.
    Rebase(CommitId),
    /// The branch's own commits, those beyond `base`, are replayed onto the
    /// source: `base` is off the source's lineage, rewritten there.
    Carry { onto: CommitId, base: CommitId },
    /// The source is merged in, always as a merge commit.
    Merge(CommitId),
    /// Named by `--reset-to-target`: the branch moves to the source after a
    /// restore point.
    Reset(CommitId),
}

struct Member {
    path: RepoPath,
    dir: PathBuf,
    vcs: Box<dyn Vcs>,
    act: Act,
    /// Commits the receiving branch holds beyond the target's pin.
    beyond_pin: Vec<CommitSummary>,
    /// For a reset: its new work, every commit the restore point holds that the
    /// branch no longer reaches, and the tip it leaves.
    new_work: Vec<CommitSummary>,
    dropped: Vec<CommitSummary>,
    was: Option<CommitId>,
    /// The merge its range holds, where that range is integrated by a merge
    /// commit under a rebasing setting.
    merged: Option<CommitId>,
    /// Pins of the target's history the lineage rule considered that this
    /// clone lacks.
    absent: Vec<crate::lineage::HistoryPin>,
    already_holds: Option<CommitId>,
    /// The branch it takes in, by its name.
    lands_on: Option<String>,
}

struct Sync<'a> {
    /// What the sync has read of its stores and checkouts since its last
    /// wait.
    views: &'a crate::views::Views,
    ctx: &'a WorkspaceContext,
    project: ProjectName,
    dir: PathBuf,
    vcs: Box<dyn Vcs>,
    branch: String,
    from: SyncFrom,
    /// The record's target, where the branch is a feature.
    target: Option<String>,
    history: Option<History>,
    jobs: usize,
    /// What the run was told of the branch's one-run takes, and the takes it
    /// held as the run began; none for a `--from`, which rewrites nothing.
    one_run: Option<crate::one_run_take::Recorded>,
    is_continued: bool,
    /// Whoever moves a checkout then asks of its edits path by path, and a conflict
    /// may stay open from one run to the next.
    in_one_plan: bool,
}

impl Sync<'_> {
    fn label(&self) -> String {
        project_rel_path(&self.project)
    }

    fn source_name(&self) -> &str {
        match &self.from {
            SyncFrom::Target(name) | SyncFrom::From(name) => name,
        }
    }

    /// The `rwv sync` this run was typed as, short of its display flags.
    fn typed(&self, resets: &[RepoOperand]) -> Vec<String> {
        let mut words = vec!["rwv".to_owned(), "sync".to_owned()];
        if !self.takes_in_its_target() {
            words.extend(["--target".to_owned(), self.source_name().to_owned()]);
        }
        if let Some(history) = self.history {
            words.extend(["--history".to_owned(), history.to_string()]);
        }
        for repo in resets {
            words.extend(["--reset-to-target".to_owned(), repo.to_string()]);
        }
        if let Some(recorded) = &self.one_run {
            words.extend(recorded.stated.words());
        }
        words
    }

    /// Whether the plan takes each member to where its role has it.
    fn plans_all_members(&self) -> bool {
        let checkout = &self.ctx.checkout;
        self.in_one_plan && matches!(checkout, crate::workspace::Checkout::Workweave { .. })
    }

    /// Whether the plan takes a member of `role` to its pin, wherever it stands now.
    fn takes_to_its_pin(&self, role: Role) -> bool {
        self.plans_all_members() && !matches!(role, Role::Owned | Role::Fork)
    }

    /// Whether `path` has no checkout in its place, which the plan makes then.
    fn is_to_be_made(&self, path: &RepoPath) -> bool {
        let dir = self.ctx.active_path().join(path.as_path());
        self.plans_all_members() && !crate::git::store_path_in(&dir).exists()
    }

    /// Whether `member` is owned again and still on no branch, as the plan then takes
    /// it onto its own.
    fn takes_to_its_branch(
        &self,
        state: &crate::alignment::WorkspaceState,
        member: &RepoPath,
        entry: &RepoEntry,
    ) -> bool {
        let was = state.role_of(&self.branch, member);
        let is_owned_again =
            was.is_some_and(|was| self.takes_to_its_pin(was)) && !self.takes_to_its_pin(entry.role);
        let dir = self.ctx.active_path().join(member.as_path());
        let on = || self.views.on(&*vcs_for(entry.vcs_type), &dir);
        is_owned_again && on().is_ok_and(|on| on.attached().is_none())
    }

    fn merging(&self) -> bool {
        matches!(self.from, SyncFrom::From(_))
    }

    /// The branch's one-run takes, read against `source`, the project tip the
    /// run takes in.
    fn takes_against(
        &self,
        source: &CommitId,
    ) -> anyhow::Result<Option<crate::one_run_take::Reading>> {
        match &self.one_run {
            None => Ok(None),
            Some(recorded) => crate::one_run_take::Reading::of(
                &recorded.held,
                &recorded.stated,
                self.vcs.as_ref(),
                self.views,
                &self.dir,
                source,
            ),
        }
    }

    /// The repo a record keys as `repo`, with its checkout here; none for a
    /// member `manifest` does not list.
    fn repo_keyed(
        &self,
        manifest: &Manifest,
        repo: &str,
    ) -> Option<(RepoKey, PathBuf, Box<dyn Vcs>)> {
        if repo == crate::alignment::took_in_key(&RepoKey::Project, &self.project) {
            return Some((RepoKey::Project, self.dir.clone(), project_vcs()));
        }
        let (path, entry) = manifest
            .iter_entries()
            .find(|(path, _)| path.as_str() == repo)?;
        Some((
            RepoKey::Member(path.clone()),
            self.ctx.active_path().join(path.as_path()),
            vcs_for(entry.vcs_type),
        ))
    }

    /// Whether this run takes in the branch its record lands it into, the
    /// one its took-in record is read against and written for; not a
    /// one-run `--target`, nor `--from`.
    fn takes_in_its_target(&self) -> bool {
        matches!(&self.from, SyncFrom::Target(name) if self.target.as_deref() == Some(name.as_str()))
    }
}

/// The branch and its upstream each hold commits the other lacks.
struct DivergedTips {
    local: ResolvedRevisionId,
    upstream: ResolvedRevisionId,
}

/// The newer of `branch` and its upstream; `None` where it is nowhere.
fn newer(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    branch: &RawRefName,
    home: Option<&crate::vcs::RemoteHandle>,
) -> Result<Result<Option<ResolvedRevisionId>, DivergedTips>, VcsError> {
    use crate::push_branch::NewerOfBranchAndUpstream as Newer;
    Ok(
        match crate::push_branch::newer_of_branch_and_upstream(vcs, views, repo, branch, home)? {
            Newer::Tip(tip) => Ok(Some(tip)),
            Newer::Nowhere => Ok(None),
            Newer::Diverged {
                local,
                upstream_tip,
                ..
            } => Err(DivergedTips {
                local,
                upstream: upstream_tip,
            }),
        },
    )
}

fn rev(commit: &CommitId) -> ResolvedRevisionId {
    ResolvedRevisionId::from(commit.clone())
}

/// What a run reports beyond its refusal.
#[derive(Default)]
struct Reported {
    members: Vec<crate::sync::MemberOutput>,
    placements: Vec<crate::placement::PlacementOutput>,
    advisories: Vec<crate::workspace::AdvisoryOutput>,
    reports: Vec<crate::op_state::LandingReport>,
}

/// Keep `report` for the run's report, once, saying `line` with it: a fact
/// is journaled in the op record, so a resumed run reports it again from
/// there; a move a resumed run already reported from its step is not
/// reported twice.
fn report_integration(
    output: OutputMode,
    workspace: &Path,
    reported: &mut Reported,
    report: crate::op_state::LandingReport,
    line: Option<String>,
) -> anyhow::Result<()> {
    let new = match report.is_move() {
        true => !reported.reports.contains(&report),
        false => crate::op_state::journal_planned(workspace, &report)?,
    };
    if new {
        if let Some(line) = line {
            say(output, &line);
        }
        reported.reports.push(report);
    }
    Ok(())
}

/// Report again what an earlier run of the resumed op found, and each move
/// its replays already made, read from their steps.
fn replay_reports(
    views: &crate::views::Views,
    output: OutputMode,
    reported: &mut Reported,
    owner: &crate::op_state::OwnerRecord,
    root: &Path,
) {
    let planned = owner
        .take_in
        .iter()
        .flat_map(|take_in| take_in.planned_reports.iter().cloned());
    for report in planned.chain(crate::backup::replays_reported(views, owner, root)) {
        let line = match &report {
            crate::op_state::LandingReport::Merged { repo, merge } => {
                crate::set_history::merged_line(repo, merge)
            }
            crate::op_state::LandingReport::Rebased { repo, was, backup } => format!(
                "{repo}: rebased; the tip it left, {}, is kept in the rebased restore point {backup} \
                 while the operation runs",
                was.short()
            ),
            crate::op_state::LandingReport::TakenKept {
                repo,
                taken,
                was,
                backup,
            } => crate::one_run_take::kept_line(
                &RepoOperand::of(repo, &owner.project),
                taken,
                was,
                backup,
            ),
            crate::op_state::LandingReport::HistoryPinAbsent {
                repo: RepoKey::Member(member),
                lock,
                pin,
            } => crate::lineage::absent_line(member, lock, pin),
            _ => continue,
        };
        say(output, &line);
        reported.reports.push(report);
    }
}

pub fn run_sync(ctx: &WorkspaceContext, run: Run, output: OutputMode) -> anyhow::Result<()> {
    let views = &crate::views::Views::new();
    let mut reported = Reported::default();
    let result = take(views, ctx, run, output, &mut reported);
    let Reported {
        members,
        placements,
        advisories,
        reports,
    } = reported;
    if output.is_json() {
        let envelope = crate::sync::SyncJsonOutput {
            schema: crate::sync::SYNC_JSON_SCHEMA_URL.to_owned(),
            outcomes: Vec::new(),
            placements,
            members: members.clone(),
            complete: result.is_ok(),
            refused: result
                .as_ref()
                .err()
                .map(crate::diagnosis::refused_output)
                .unwrap_or_default(),
            advisories,
            reports: reports
                .iter()
                .map(crate::sync::LandingReportOutput::of)
                .collect(),
            resolution: Some(ctx.resolution()),
        };
        outln!(
            "{}",
            serde_json::to_string_pretty(&envelope).context("failed to serialize sync output")?
        );
    }
    result?;
    crate::left_clone::end_over(members.iter().filter_map(crate::sync::MemberOutput::left))
}

fn take(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    run: Run,
    output: OutputMode,
    reported: &mut Reported,
) -> anyhow::Result<()> {
    let project = ctx.require_bound_project()?.clone();
    let dir = project_dir(ctx.active_path(), &project);
    let vcs = project_vcs();
    if let Run::Fresh(_) = run {
        crate::uncommitted::settle_project_drift(views, &project, &dir)?;
    }
    let held = match run {
        Run::Fresh(_) => None,
        Run::Continue => branch_left_by_a_stop(views, ctx.active_path())?,
    };
    let Some(branch) = crate::branch::checked_out(vcs.as_ref(), views, &dir)?.or(held) else {
        return Err(
            crate::alignment::detached_project(vcs.as_ref(), views, &dir, &project)
                .judge(vcs.as_ref())
                .refused(),
        );
    };
    match run {
        Run::Fresh(args) => {
            crate::branch::require_recorded(views, ctx)?;
            fresh(
                views, ctx, project, dir, vcs, branch, args, output, reported,
            )
        }
        Run::Continue => {
            let (op, recorded, take_in) = Op::resume(ctx, OpVerb::Sync)?;
            views.enter_operation(op.id.clone());
            if recorded != project {
                return Err(crate::untokened!(
                    Owed,
                    "the op was started for project `{recorded}`, not `{project}`"
                ));
            }
            views
                .store(&*vcs, &dir)
                .ok()
                .and_then(|view| view.saved_tip(&SavepointKey::Op(op.id.clone())))
                .context("the op's starting state of the project repo is gone")?;
            op.refile(
                views,
                &savepoint_repos_in(ctx.active_path(), &dir, &take_in),
            )?;
            let owner = crate::op_state::read_owner(&op.workspace)?
                .context("the op record vanished while it was resumed")?;
            let from = take_in
                .sync_from
                .clone()
                .context("the op record names no branch the sync takes in")?;
            let target = feature_target(vcs.as_ref(), views, ctx, &dir, &branch);
            let sync = Sync {
                views,
                ctx,
                project,
                dir,
                vcs,
                target,
                branch,
                from,
                history: owner.history,
                jobs: 1,
                one_run: take_in.one_run.clone(),
                is_continued: true,
                in_one_plan: false,
            };
            replay_reports(views, output, reported, &owner, ctx.active_path());
            act(&sync, &op, &take_in, output, reported)
        }
    }
}

/// The branch a stopped sync's project checkout is put back on once the
/// replay that stopped there ends: a carry's, or the sync's own rebase of
/// it, each begun on that branch and left detached by the stop.
fn branch_left_by_a_stop(
    views: &crate::views::Views,
    workspace: &Path,
) -> anyhow::Result<Option<String>> {
    let Some(owner) = crate::op_state::read_owner(workspace)? else {
        return Ok(None);
    };
    let Some(take_in) = &owner.take_in else {
        return Ok(None);
    };
    let left = crate::take_in::uncomposed_project_carries(views, &owner, workspace)
        .into_iter()
        .next()
        .map(|c| c.checkout_on)
        .or_else(|| {
            take_in
                .rebases()
                .find(|r| r.repo == RepoKey::Project)
                .map(|r| r.branch.clone())
        });
    Ok(left)
}

fn feature_target(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    dir: &Path,
    branch: &str,
) -> Option<String> {
    let project = ctx.require_bound_project().ok()?;
    let name = crate::branch::named(vcs, project, dir, branch).ok()?;
    match crate::branch::recorded_value(vcs, views, project, dir, &name).ok()? {
        Record::Feature { target, .. } => Some(target.to_string()),
        Record::Declared => None,
    }
}

/// What the typed sync takes in, and how its record has the feature land.
fn asked<'a>(
    views: &'a crate::views::Views,
    ctx: &'a WorkspaceContext,
    project: ProjectName,
    dir: PathBuf,
    vcs: Box<dyn Vcs>,
    branch: String,
    args: &Args,
) -> anyhow::Result<(Sync<'a>, Option<Mode>)> {
    let name = crate::branch::named(vcs.as_ref(), &project, &dir, &branch)?;
    let record = crate::branch::recorded_value(vcs.as_ref(), views, &project, &dir, &name)?;
    if let Some(line) = crate::alignment::unseen_record_change(
        vcs.as_ref(),
        views,
        &project,
        &dir,
        &name,
        &record,
        "sync",
    )? {
        return Err(line.refused());
    }
    if args.from.is_some() && args.history.is_some() {
        crate::refuse!(
            RefusalKind::InapplicableFlag,
            "`--from` merges the branch it names whatever the setting, so `--history` has nothing to set; pass one"
        );
    }
    if let (Some(_), Some(flag)) = (&args.from, args.stated.words().first()) {
        crate::refuse!(
            RefusalKind::InapplicableFlag,
            "`--from` merges the branch it names and replays nothing, so `{flag}` has nothing to \
             settle; state it on the `rwv sync` or `rwv land` that moves the commits"
        );
    }
    let from = match (&args.from, &record, &args.target) {
        (Some(from), _, None) => SyncFrom::From(from.clone()),
        (Some(_), _, Some(_)) => crate::refuse!(
            RefusalKind::InapplicableFlag,
            "`--from` merges the branch it names, so `--target` has nothing to set; pass one"
        ),
        (None, Record::Feature { .. }, Some(target)) => SyncFrom::Target(target.clone()),
        (None, Record::Feature { target, .. }, None) => SyncFrom::Target(target.to_string()),
        (None, Record::Declared, _) => {
            return Err(State::TargetNoTarget
                .of(project_rel_path(&project))
                .project_repo()
                .subject(&branch)
                .bind("<W>", &branch)
                .checkout(&dir)
                .by_verb("sync")
                .judge(vcs.as_ref())
                .refused())
        }
    };
    let as_mode = match (&record, &from) {
        (Record::Feature { target, .. }, SyncFrom::Target(name)) if target.as_str() != name => {
            let one_run = crate::branch::named(vcs.as_ref(), &project, &dir, name)?;
            Some(
                crate::branch::recorded_value_unwritten(
                    vcs.as_ref(),
                    views,
                    &project,
                    &dir,
                    &one_run,
                )?
                .mode(),
            )
        }
        (Record::Feature { as_mode, .. }, _) => Some(*as_mode),
        (Record::Declared, _) => None,
    };
    if matches!(ctx.checkout, Checkout::Primary { .. }) {
        crate::shared_members::refuse_moving(views, ctx.primary_path(), &project, &|_, _| true)?;
    }
    let one_run = match &from {
        SyncFrom::From(_) => None,
        SyncFrom::Target(_) => Some(crate::one_run_take::Recorded::of(
            vcs.as_ref(),
            views,
            &dir,
            &branch,
            args.stated.clone(),
        )?),
    };
    let sync = Sync {
        views,
        ctx,
        project,
        dir,
        vcs,
        branch,
        from,
        target: match &record {
            Record::Feature { target, .. } => Some(target.to_string()),
            Record::Declared => None,
        },
        history: args.history,
        jobs: args.jobs,
        one_run,
        is_continued: false,
        in_one_plan: false,
    };
    refuse_taking_in_mid_operation(&sync)?;
    Ok((sync, as_mode))
}

#[allow(clippy::too_many_arguments)]
fn fresh(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    project: ProjectName,
    dir: PathBuf,
    vcs: Box<dyn Vcs>,
    branch: String,
    args: Args,
    output: OutputMode,
    reported: &mut Reported,
) -> anyhow::Result<()> {
    let (sync, as_mode) = asked(views, ctx, project, dir, vcs, branch, &args)?;
    let planned = plan(&sync, as_mode, &args.reset_to_target)?;

    let source_entries = manifest_at(sync.vcs.as_ref(), &sync.dir, &planned.source);
    let ours = Manifest::from_path(&sync.dir.join(Manifest::FILE_NAME))?;
    let mut take_in = TakeInRecord {
        sync_from: Some(sync.from.clone()),
        dropping: ours
            .iter_repo_paths()
            .filter(|path| {
                source_entries
                    .as_ref()
                    .is_none_or(|source| !source.contains_repo(path))
            })
            .cloned()
            .collect(),
        reset_to_target: args
            .reset_to_target
            .iter()
            .map(ToString::to_string)
            .collect(),
        relocked: planned
            .followed
            .iter()
            .map(|followed| (followed.repo.clone(), followed.checkout.clone()))
            .collect(),
        one_run: sync
            .one_run
            .clone()
            .filter(|recorded| !recorded.held.is_empty() || !sync.takes_in_its_target()),
        ..TakeInRecord::default()
    };
    take_in
        .upstream_tips
        .insert(RepoKey::Project, planned.source.clone());
    if matches!(planned.project, Act::Merge(_)) && !sync.merging() {
        take_in.merged.push(RepoKey::Project);
    }
    if let Act::Carry { base, .. } = &planned.project {
        take_in.carried_from.insert(RepoKey::Project, base.clone());
    }
    for member in &planned.members {
        if let Some(source) = member.source() {
            take_in
                .upstream_tips
                .insert(RepoKey::Member(member.path.clone()), source.clone());
        }
        if matches!(member.act, Act::Merge(_)) && !sync.merging() {
            take_in.merged.push(RepoKey::Member(member.path.clone()));
        }
        if let Act::Carry { base, .. } = &member.act {
            take_in
                .carried_from
                .insert(RepoKey::Member(member.path.clone()), base.clone());
        }
    }
    if sync.takes_in_its_target() {
        record_already_held(&sync, &planned)?;
    }
    for into in &planned.as_own {
        say(
            output,
            &crate::one_run_take::as_own_line(&sync.branch, into, sync.source_name()),
        );
    }
    let nothing =
        planned.project == Act::Nothing && planned.members.iter().all(|m| m.act == Act::Nothing);
    if nothing {
        settle_takes(&sync, &take_in, &ours, output)?;
        say(
            output,
            &format!("{}: already contains {}", sync.label(), sync.source_name()),
        );
        return Ok(());
    }
    {
        let commits = |act: &Act| matches!(act, Act::Rebase(_) | Act::Carry { .. } | Act::Merge(_));
        let members_commit = planned.members.iter().any(|m| commits(&m.act));
        let mut repos: Vec<(&dyn Vcs, &Path)> = Vec::new();
        if members_commit || commits(&planned.project) {
            repos.push((sync.vcs.as_ref(), sync.dir.as_path()));
        }
        repos.extend(
            planned
                .members
                .iter()
                .filter(|m| commits(&m.act))
                .map(|m| (m.vcs.as_ref(), m.dir.as_path())),
        );
        crate::commit_identity::require("sync", repos)?;
    }
    let repos = savepoint_repos(&sync, &take_in);
    let op = Op::begin(
        views,
        ctx.active_path(),
        &sync.project,
        OpVerb::Sync,
        sync.history,
        take_in.clone(),
        &repos,
    )?;
    for line in planned.followed.iter().filter_map(|f| f.follows.as_ref()) {
        say(output, line);
    }
    if let Some(merge) = &planned.merged {
        report_integration(
            output,
            &op.workspace,
            reported,
            crate::op_state::LandingReport::Merged {
                repo: RepoKey::Project,
                merge: merge.clone(),
            },
            Some(crate::set_history::merged_line(&sync.label(), merge)),
        )?;
    }
    for member in &planned.members {
        if let Some(merge) = &member.merged {
            report_integration(
                output,
                &op.workspace,
                reported,
                crate::op_state::LandingReport::Merged {
                    repo: RepoKey::Member(member.path.clone()),
                    merge: merge.clone(),
                },
                Some(crate::set_history::merged_line(&member.path, merge)),
            )?;
        }
        for absent in &member.absent {
            report_integration(
                output,
                &op.workspace,
                reported,
                crate::op_state::LandingReport::HistoryPinAbsent {
                    repo: RepoKey::Member(member.path.clone()),
                    lock: absent.lock.clone(),
                    pin: absent.pin.clone(),
                },
                Some(absent.absent_line(&member.path)),
            )?;
        }
        for line in member.report_lines() {
            say(output, &line);
        }
    }
    act(&sync, &op, &take_in, output, reported)
}

impl Member {
    fn source(&self) -> Option<&CommitId> {
        match &self.act {
            Act::Nothing => None,
            Act::FastForward(to)
            | Act::Follow(to)
            | Act::Rebase(to)
            | Act::Carry { onto: to, .. }
            | Act::Merge(to)
            | Act::Reset(to) => Some(to),
        }
    }

    fn report_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if !self.beyond_pin.is_empty() {
            lines.push(format!(
                "{}: the branch it lands on holds {} commit(s) beyond the target's pin, which the \
                 landing will pin: {}",
                self.path,
                self.beyond_pin.len(),
                listed(&self.beyond_pin)
            ));
        }
        if let (Act::Reset(_), Some(was)) = (&self.act, &self.was) {
            if !self.dropped.is_empty() {
                let checkout = crate::workspace::quoted(&self.dir);
                let merge = crate::vcs::spelled(
                    self.vcs.as_ref(),
                    crate::vcs::Action::MergeRecorded("<pin>"),
                )
                .replace("<checkout>", &checkout)
                .replace("<pin>", was.as_str());
                let mut text = if self.new_work.is_empty() {
                    format!(
                        "{}: the reset leaves in the restore point only commits a pin of the target's \
                         history reaches: {}\n  merge",
                        self.path,
                        listed(&self.dropped),
                    )
                } else {
                    let ids: Vec<&str> =
                        self.new_work.iter().rev().map(|c| c.id.as_str()).collect();
                    let pick = crate::vcs::spelled(
                        self.vcs.as_ref(),
                        crate::vcs::Action::CopyCommits {
                            ids: "<ids>",
                            of_merges: false,
                            into: None,
                        },
                    )
                    .replace("<checkout>", &checkout)
                    .replace("<ids>", &ids.join(" "));
                    format!(
                        "{}: new work the reset leaves in the restore point: {}\n  copy these commits \
                         onto the branch: {pick}\n  or merge",
                        self.path,
                        listed(&self.new_work),
                    )
                };
                text.push_str(&format!(
                    " the restore point in as a merge commit, bringing {}: {merge}",
                    listed(&self.dropped)
                ));
                lines.push(text);
            }
        }
        lines
    }
}

fn listed(commits: &[CommitSummary]) -> String {
    commits
        .iter()
        .map(|c| format!("{} {}", c.id.short(), c.subject))
        .collect::<Vec<_>>()
        .join("; ")
}

fn say(output: OutputMode, line: &str) {
    if output == OutputMode::Text {
        eprintln!("rwv sync: {line}");
    }
}

fn savepoint_repos(sync: &Sync<'_>, take_in: &TakeInRecord) -> Vec<(PathBuf, Box<dyn Vcs>)> {
    savepoint_repos_in(sync.ctx.active_path(), &sync.dir, take_in)
}

/// The repos the sync moves while its record stands: the project repo and
/// each member it takes a merge source into. The relock writes only the
/// project repo, and the members it re-pins are aligned once the record is
/// gone, so no other repo has a starting state to file or to restore.
fn savepoint_repos_in(
    workspace: &Path,
    dir: &Path,
    take_in: &TakeInRecord,
) -> Vec<(PathBuf, Box<dyn Vcs>)> {
    let mut repos: Vec<(PathBuf, Box<dyn Vcs>)> = vec![(dir.to_path_buf(), project_vcs())];
    if let Ok(manifest) = Manifest::from_path(&dir.join(Manifest::FILE_NAME)) {
        for (path, entry) in manifest
            .iter_entries()
            .filter(|(path, _)| take_in.moves(path))
        {
            let member = workspace.join(path.as_path());
            if member.exists() {
                repos.push((member, vcs_for(entry.vcs_type)));
            }
        }
    }
    repos
}

struct Planned {
    source: CommitId,
    project: Act,
    /// The merge the project branch's range holds, where that range is
    /// integrated by a merge commit under a rebasing setting.
    merged: Option<CommitId>,
    members: Vec<Member>,
    /// Those off their pin whose rewritten branch the lock follows.
    followed: Vec<crate::land::CheckoutAhead>,
    /// Those that no take-in moves, for they are only read, or were till now.
    by_role: BTreeSet<RepoPath>,
    /// The branches this one landed into for one run whose landing the target
    /// does not hold, where the sync replays what it landed there.
    as_own: BTreeSet<String>,
}

fn manifest_at(vcs: &dyn Vcs, dir: &Path, commit: &CommitId) -> Option<Manifest> {
    Manifest::reads_at_commit(&crate::vcs::text_at(vcs, dir, commit, Manifest::FILE_NAME)?)
}

fn lock_at(vcs: &dyn Vcs, dir: &Path, commit: &CommitId) -> anyhow::Result<Option<LockFile>> {
    crate::lock::lock_held(
        crate::vcs::text_at(vcs, dir, commit, LockFile::FILE_NAME).as_deref(),
        dir,
        crate::lock::LockSite::Commit(commit),
    )
}

/// The branch a member's work lands on: the member's branch named after the
/// target when the target is itself a feature, else the branch the merged
/// entries declare; `None` where the two sides changed that entry
/// differently.
pub(crate) fn receiving_branch(
    path: &RepoPath,
    target: &str,
    as_mode: Option<Mode>,
    ours: &Manifest,
    theirs: Option<&Manifest>,
    base: Option<&Manifest>,
) -> Option<RawRefName> {
    if as_mode == Some(Mode::Feature) {
        return Some(RawRefName::new(target));
    }
    let declared = |m: &Manifest| {
        m.get_entry(path)
            .map(|e| e.branch.local_counterpart().as_str().to_owned())
    };
    let (mine, theirs, was) = (
        declared(ours),
        theirs.and_then(declared),
        base.and_then(declared),
    );
    let chosen = match (mine, theirs) {
        (Some(mine), Some(theirs)) if mine == theirs => mine,
        (Some(mine), Some(theirs)) => {
            if Some(&mine) == was.as_ref() {
                theirs
            } else if Some(&theirs) == was.as_ref() {
                mine
            } else {
                return None;
            }
        }
        (Some(only), None) | (None, Some(only)) => only,
        (None, None) => return None,
    };
    Some(RawRefName::new(chosen))
}

/// Record, as taken in, each repo whose branch already holds its target's
/// tip: a sync that moves nothing there has taken it in all the same.
fn record_already_held(sync: &Sync<'_>, planned: &Planned) -> anyhow::Result<()> {
    let project = (planned.project == Act::Nothing).then_some((RepoKey::Project, &planned.source));
    let members = planned.members.iter().filter_map(|member| {
        let tip = member.already_holds.as_ref()?;
        Some((RepoKey::Member(member.path.clone()), tip))
    });
    let held = project
        .into_iter()
        .chain(members)
        .map(|(key, tip)| {
            (
                crate::alignment::took_in_key(&key, &sync.project),
                tip.clone(),
            )
        })
        .collect();
    crate::alignment::record_took_in(
        sync.vcs.as_ref(),
        sync.views,
        &sync.dir,
        &sync.branch,
        &held,
    )
}

fn plan(sync: &Sync<'_>, as_mode: Option<Mode>, resets: &[RepoOperand]) -> anyhow::Result<Planned> {
    let views = sync.views;
    let vcs = sync.vcs.as_ref();
    let dir = &sync.dir;
    let label = sync.label();
    let mut report = Report::default();
    let url_remote = views
        .store(vcs, dir)
        .map(|view| view.project_url_remote())
        .ok()
        .flatten();
    let source_branch = RawRefName::new(sync.source_name());
    let source = match newer(vcs, views, dir, &source_branch, url_remote.as_ref())? {
        Ok(Some(tip)) => tip.id().clone(),
        Ok(None) => {
            let judging = match &sync.from {
                SyncFrom::Target(target) => crate::branch::target_gone(
                    vcs,
                    views,
                    &sync.project,
                    dir,
                    &crate::branch::named(vcs, &sync.project, dir, &sync.branch)?,
                    &crate::branch::named(vcs, &sync.project, dir, target)?,
                )?,
                SyncFrom::From(_) => State::NameNoSuchBranch
                    .of(&label)
                    .project_repo()
                    .subject(sync.source_name())
                    .bind("<W>", &sync.branch)
                    .bind_path("<records>", &sync.dir)
                    .bind("<T>", sync.source_name())
                    .checkout(dir),
            };
            return Err(judging.by_verb("sync").judge(vcs).refused());
        }
        Err(diverged) => {
            let (ahead, behind) = views
                .store_handle(vcs, dir)
                .and_then(|store| {
                    store
                        .history()
                        .ahead_behind(diverged.upstream.id(), diverged.local.id())
                })
                .unwrap_or((0, 0));
            return Err(State::PushBranchDiverged
                .of(&label)
                .project_repo()
                .subject(format!(
                    "{} and its upstream have diverged ({ahead} ahead, {behind} behind); take \
                     theirs in where it is checked out",
                    sync.source_name()
                ))
                .bind("<repo>", &label)
                .checkout(dir)
                .judge(vcs)
                .refused());
        }
    };
    let head = views.head(vcs, dir)?.id().clone();
    // An answer to an open entry is in the file only, and nothing here goes by it yet.
    let committed = sync
        .in_one_plan
        .then(|| manifest_at(vcs, dir, &head))
        .flatten();
    let ours = match committed {
        Some(ours) => ours,
        None => Manifest::from_path(&dir.join(Manifest::FILE_NAME))?,
    };
    let our_lock = lock_at(vcs, dir, &head)?;
    let state = crate::alignment::read_state(vcs, views, dir)?.state;
    let by_role = ours.iter_entries().filter(|(path, entry)| {
        sync.takes_to_its_pin(entry.role) || sync.takes_to_its_branch(&state, path, entry)
    });
    let by_role: BTreeSet<_> = by_role.map(|(path, _)| path.clone()).collect();
    let mut followed = Vec::new();
    if !resets.contains(&RepoOperand::Project(sync.project.clone())) {
        let named: Vec<RepoPath> = resets
            .iter()
            .filter_map(|reset| match reset {
                RepoOperand::Member(path) => Some(path.clone()),
                RepoOperand::Project(_) => None,
            })
            .chain(by_role.iter().cloned())
            .chain(
                ours.iter_repo_paths()
                    .filter(|path| sync.is_to_be_made(path))
                    .cloned(),
            )
            .collect();
        followed = crate::sync::judge_source_pins(
            &crate::pins::Following::of(
                views,
                sync.ctx,
                &sync.project,
                match &sync.from {
                    SyncFrom::Target(target) => Some(target),
                    SyncFrom::From(_) => None,
                },
            ),
            &crate::manifest::Project::from_dir(dir, sync.project.clone())?,
            "sync",
            &named,
            &mut report,
        );
    }
    let source_manifest = views
        .store_handle(vcs, dir)?
        .history()
        .text(&source, Manifest::FILE_NAME);
    let theirs = match source_manifest
        .map_err(anyhow::Error::from)
        .and_then(|text| {
            text.ok_or_else(|| crate::refusal::file_not_at(dir, &source, Manifest::FILE_NAME))
        })
        .and_then(|text| {
            match crate::migrate::recognize(crate::migrate::Subject::Manifest(&text)) {
                Some(earlier @ crate::migrate::Earlier::Arm(_)) => Err(earlier.refusal(dir)),
                _ => Manifest::at_commit(&text, dir, &source),
            }
        }) {
        Ok(theirs) => Some(theirs),
        Err(e) if crate::refusal::kind_of(&e) == Some(crate::refusal::RefusalKind::Unmigrated) => {
            return Err(e)
        }
        Err(e) => {
            let judging = State::UnparseableProjectAt
                .of(&label)
                .project_repo()
                .subject(sync.source_name())
                .listing([format!("{e:#}")])
                .bind("<b>", sync.source_name())
                .fixed_on_branch(sync.source_name())
                .by_verb("sync")
                .where_checked_out(vcs, views, dir, sync.source_name(), &sync.project)?;
            return Err(judging.judge(vcs).refused());
        }
    };
    let their_lock = lock_at(vcs, dir, &source)?;
    let base_commit = views
        .store_handle(vcs, dir)?
        .history()
        .merge_bases(&head, &source)?
        .into_iter()
        .next();
    let base_manifest = base_commit
        .as_ref()
        .and_then(|b| crate::land::manifest_at(vcs, dir, b));
    let history = match &sync.from {
        SyncFrom::Target(_) => PinHistory::of(views, vcs, dir, &source)?.since(&head),
        SyncFrom::From(_) => PinHistory::default(),
    };

    for named in resets {
        let known = match named {
            RepoOperand::Project(p) => *p == sync.project,
            RepoOperand::Member(path) => ours.contains_repo(path),
        };
        if !known || sync.merging() {
            crate::refuse!(
                RefusalKind::InapplicableFlag,
                "`--reset-to-target {named}` names no repo this sync takes its target into"
            );
        }
    }
    let resets_project = resets.iter().any(|r| matches!(r, RepoOperand::Project(_)));

    let aligner = crate::alignment::Aligner::open(
        views,
        sync.ctx.active_path(),
        &sync.project,
        crate::alignment::Accounting::default(),
    )?;
    let dependents = crate::merge_upstream::dependents_of(views, vcs, dir, &sync.branch)?;
    let takes = sync.takes_against(&source)?;
    let mut refusing = crate::one_run_take::Refusing::default();
    let mut as_own = BTreeSet::new();
    let mut members = Vec::new();
    let took_in = state.took_in.get(&sync.branch).cloned().unwrap_or_default();
    let entry_in = |of: Option<&Manifest>, path: &RepoPath| {
        let entry = of.and_then(|of| of.get_entry(path));
        entry.and_then(|entry| serde_json::to_value(entry).ok())
    };
    let is_dropped = |path: &RepoPath| {
        theirs
            .as_ref()
            .is_some_and(|theirs| !theirs.contains_repo(path))
    };
    let is_as_it_was =
        |path: &RepoPath| entry_in(Some(&ours), path) == entry_in(base_manifest.as_ref(), path);
    // Wherever one stands that goes, the others are planned.
    let goes = |path: &RepoPath| sync.plans_all_members() && is_dropped(path) && is_as_it_was(path);
    for (path, entry) in ours.iter_entries() {
        let mdir = sync.ctx.active_path().join(path.as_path());
        let mvcs = vcs_for(entry.vcs_type);
        if goes(path) || !views.handle(&*mvcs, &mdir).is_ok() {
            continue;
        }
        let own = RepoEntry {
            role: Role::Owned,
            ..entry.clone()
        };
        let entry = match by_role.contains(path) {
            false => entry,
            // One that is only read from now on is still taken in as owned, till a plan
            // has taken it off its branch.
            true => match views.on(&*mvcs, &mdir)?.attached() {
                Some(on) if on.as_str() == sync.branch => &own,
                _ => continue,
            },
        };
        let checked = crate::alignment::Member {
            path,
            entry,
            dir: &mdir,
            vcs: mvcs.as_ref(),
        };
        let aligned = aligner.plan(views, &checked, our_lock.as_ref())?;
        if let Some(off) = aligner.refusal(views, &checked, &aligned, path)? {
            report.add(off);
            continue;
        }
        let member = plan_member(
            sync,
            path,
            entry,
            mdir,
            mvcs,
            PlanInputs {
                as_mode,
                ours: &ours,
                theirs: theirs.as_ref(),
                base: base_manifest.as_ref(),
                their_lock: their_lock.as_ref(),
                history: &history,
                reset: resets.contains(&RepoOperand::Member(path.clone())),
                dependents: !dependents.is_empty(),
                took_in: took_in
                    .get(path.as_str())
                    .filter(|_| sync.takes_in_its_target()),
                takes: takes.as_ref(),
            },
            &mut refusing,
            &mut report,
        )?;
        if let Some(member) = member {
            if let (Some(takes), Some(head), Some(onto)) =
                (&takes, &member.was, member.act.replays_onto())
            {
                as_own.extend(takes.moves_as_own(
                    path.as_str(),
                    member.vcs.as_ref(),
                    views,
                    &member.dir,
                    head,
                    onto,
                )?);
            }
            members.push(member);
        }
    }

    let attached = match views.on(vcs, dir)?.attached() {
        Some(attached) => attached.clone(),
        None => {
            return Err(crate::untokened!(
                EnvironmentPassthrough,
                "the project repo left its branch while sync judged it"
            ))
        }
    };
    let project_scoped = |state: State| {
        state
            .of(&label)
            .project_repo()
            .checkout(dir)
            .bind_path("<records>", &sync.dir)
            .bind("<T>", sync.source_name())
            .by_verb("sync")
    };
    let project_recorded = theirs.as_ref().and_then(|m| m.history);
    let mut project_merged = None;
    let mut project_act = if let Some(judged) = crate::set_history::contradicted(
        project_recorded,
        sync.history,
        false,
        project_scoped,
        vcs,
        views,
    ) {
        report.add(judged);
        Act::Nothing
    } else if resets_project {
        judge_reset_site(
            vcs,
            views,
            &sync.project,
            dir,
            &label,
            &sync.branch,
            &mut report,
        )?;
        Act::Reset(source.clone())
    } else if let Some(took) = project_took_in(sync, &head, &source)? {
        match took {
            ProjectTook::Follow => Act::Follow(source.clone()),
            ProjectTook::Carry(base) => Act::Carry {
                onto: source.clone(),
                base,
            },
        }
    } else if views
        .store_handle(vcs, dir)?
        .history()
        .is_ancestor(&source, &head)?
    {
        Act::Nothing
    } else if views
        .store_handle(vcs, dir)?
        .history()
        .is_ancestor(&head, &source)?
    {
        Act::FastForward(source.clone())
    } else if sync.merging() {
        Act::Merge(source.clone())
    } else {
        let scoped = |state: State| {
            state
                .of(&label)
                .project_repo()
                .checkout(dir)
                .bind_path("<records>", &sync.dir)
                .bind("<T>", sync.source_name())
                .by_verb("sync")
        };
        match crate::set_history::governing(
            theirs.as_ref().and_then(|m| m.history),
            sync.history,
            false,
            scoped,
            vcs,
            views,
        ) {
            Ok(history) => {
                let in_range = crate::set_history::merge_in_range(vcs, views, dir, &head, &source)?;
                let (how, merged) = crate::set_history::integration(history, in_range);
                project_merged = merged;
                match how {
                    Integration::Rebase => Act::Rebase(source.clone()),
                    Integration::Merge => Act::Merge(source.clone()),
                }
            }
            Err(unsettled) => {
                unsettled.into_report(&mut report)?;
                Act::Nothing
            }
        }
    };
    if let (Some(takes), false) = (&takes, resets_project) {
        let key = crate::alignment::took_in_key(&RepoKey::Project, &sync.project);
        match takes.standing(&key, vcs, views, dir, &head, &source)? {
            Standing::Clear => {}
            Standing::Landed { base, .. } => {
                let judging = Rebasing {
                    recorded: project_recorded,
                    one_run: sync.history,
                    member: false,
                    vcs,
                    dir,
                };
                if let Some(base) =
                    judging.carries(views, &project_act, &head, base, project_scoped)?
                {
                    project_merged = None;
                    project_act = Act::Carry {
                        onto: source.clone(),
                        base,
                    };
                }
            }
            Standing::Unlanded(unlanded)
                if project_act.replays() || matches!(project_act, Act::Follow(_)) =>
            {
                refusing.add(
                    || {
                        State::PinTakenForOneRun
                            .of(&label)
                            .project_repo()
                            .checkout(dir)
                            .bind("<m>", &label)
                    },
                    unlanded,
                );
            }
            Standing::Unlanded(_) => {}
        }
    }
    if let (Some(takes), Some(onto)) = (&takes, project_act.replays_onto()) {
        let key = crate::alignment::took_in_key(&RepoKey::Project, &sync.project);
        as_own.extend(takes.moves_as_own(&key, vcs, views, dir, &head, onto)?);
    }
    refusing.judge(
        vcs,
        views,
        &crate::one_run_take::Run {
            verb: "sync",
            project: &sync.project,
            project_dir: dir,
            onto: sync.source_name(),
            syncing: sync.typed(resets),
            landing: None,
        },
        &mut report,
    )?;
    if project_act != Act::Nothing && !sync.in_one_plan {
        let authored =
            crate::activate::authored_paths(sync.ctx.active_path(), &sync.project, &ours);
        let not_authored = |edit: &Edit| edit.is_tracked() && !authored.contains(&edit.path);
        let held = JudgedCheckout::here(&label, dir).held_by_edits(
            vcs,
            views,
            Counting::Where(&not_authored),
        )?;
        report.extend(held.map(|held| held.judge(vcs)));
    }
    if !resets_project && !sync.merging() {
        let receiving = [source.clone()];
        judge_push_branch(
            vcs,
            views,
            dir,
            &label,
            &attached,
            &receiving,
            (true, sync.in_one_plan),
            &mut report,
        )?;
    }
    if !resets_project {
        // One that is dropped and was changed here is asked about in `rwv.toml`, and
        // keeps its pin until that is answered.
        let mut judged = ours.clone();
        judged
            .retain_repos(|path, _| !(sync.in_one_plan && is_dropped(path) && !is_as_it_was(path)));
        crate::project_merge::judge_joined_pins(
            &crate::project_merge::MemberReach {
                views,
                root: sync.ctx.active_path(),
                manifest: &judged,
            },
            dir,
            "sync",
            (&head, &source, &format!("'{}'", sync.source_name())),
            &mut report,
        )?;
    }
    let carried_along =
        |act: &Act| matches!(act, Act::Follow(_) | Act::Rebase(_) | Act::Carry { .. });
    let mut moved = Vec::new();
    if carried_along(&project_act) {
        moved.push((RepoKey::Project, views.head(vcs, dir)?.id().clone()));
    }
    for member in &members {
        if carried_along(&member.act) {
            moved.push((
                RepoKey::Member(member.path.clone()),
                views.head(&*member.vcs, &member.dir)?.id().clone(),
            ));
        }
    }
    if !moved.is_empty() {
        let manifest = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
        let repos = crate::stack::Repos {
            root: sync.ctx.active_path(),
            primary: sync.ctx.primary_path(),
            project: &sync.project,
            manifest: &manifest,
        };
        let branch = crate::records::BranchName::parse(vcs, &sync.branch)
            .map_err(|e| crate::untokened!(EnvironmentPassthrough, "{}: {e:?}", sync.branch))?;
        let stack = crate::stack::walk(views, &repos, &branch, &moved, &[])?;
        crate::stack::judge(
            views,
            &stack,
            &repos,
            sync.source_name(),
            !sync.takes_in_its_target(),
            "sync",
            None,
            &mut report,
        )?;
    }
    report.into_result()?;
    Ok(Planned {
        source,
        project: project_act,
        merged: project_merged,
        members,
        followed,
        by_role,
        as_own: match sync.takes_in_its_target() {
            true => as_own,
            false => BTreeSet::new(),
        },
    })
}

fn judge_reset_site(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    dir: &Path,
    label: &str,
    branch: &str,
    report: &mut Report,
) -> anyhow::Result<()> {
    crate::merge_upstream::judge_dependents(vcs, views, project, dir, branch, report)?;
    let held = JudgedCheckout::here(label, dir).held_by_edits(vcs, views, Counting::Reported)?;
    report.extend(held.map(|held| held.judge(vcs)));
    Ok(())
}

struct PlanInputs<'a> {
    as_mode: Option<Mode>,
    ours: &'a Manifest,
    theirs: Option<&'a Manifest>,
    base: Option<&'a Manifest>,
    their_lock: Option<&'a LockFile>,
    history: &'a PinHistory,
    reset: bool,
    dependents: bool,
    /// The commit of this member the branch last took in, where recorded.
    took_in: Option<&'a CommitId>,
    /// What the branch's one-run takes bound of its work.
    takes: Option<&'a crate::one_run_take::Reading>,
}

/// Where a branch stands against its push branch, when they have diverged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Diverged {
    /// It holds commits no remote-tracking branch and no superseded tip
    /// reaches.
    Unpushed(Vec<CommitSummary>),
    /// Everything it holds beyond its push branch is on the branches it
    /// lands on: a reset or a landing.
    Landed,
    /// Everything it holds beyond its upstream is reached only by a
    /// superseded tip of it: the upstream was rewritten.
    Rewritten,
    /// Neither: commits other remote branches reach.
    Other,
}

/// How a branch that has diverged from its push branch `upstream` stands,
/// `receiving` being the tips it lands on.
pub(crate) fn diverged_standing(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    branch: &RawRefName,
    local: &ResolvedRevisionId,
    upstream: &ResolvedRevisionId,
    receiving: &[CommitId],
) -> Result<Diverged, VcsError> {
    let unpushed = views.unpushed_on(vcs, dir, branch)?;
    if !unpushed.is_empty() {
        return Ok(Diverged::Unpushed(unpushed));
    }
    let mut landed = receiving.to_vec();
    landed.push(upstream.id().clone());
    if views
        .store_handle(vcs, dir)?
        .history()
        .commits(&Range {
            to: vec![local.id().clone()],
            excluding: landed,
            ..Range::default()
        })?
        .is_empty()
    {
        return Ok(Diverged::Landed);
    }
    let mut excluding = views.store(vcs, dir)?.superseded_tips();
    excluding.push(upstream.id().clone());
    let rewritten = Range {
        to: vec![local.id().clone()],
        excluding,
        ..Range::default()
    };
    if views
        .store_handle(vcs, dir)?
        .history()
        .commits(&rewritten)?
        .is_empty()
    {
        return Ok(Diverged::Rewritten);
    }
    Ok(Diverged::Other)
}

/// Judge the branch `on` against its push branch: behind refuses, and a
/// divergence by what [`diverged_standing`] finds.
#[allow(clippy::too_many_arguments)]
fn judge_push_branch(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    repo: &str,
    on: &RawRefName,
    receiving: &[CommitId],
    (project, in_one_plan): (bool, bool),
    report: &mut Report,
) -> anyhow::Result<()> {
    let branch = on.clone();
    let Some(upstream) = views
        .store(vcs, dir)
        .map(|view| view.takes_in_from(&branch).cloned())?
    else {
        return Ok(());
    };
    let Some(tip) = views
        .store(vcs, dir)
        .map(|view| view.copies_of(&upstream.branch))?
        .into_iter()
        .find(|c| c.remote == upstream.remote)
        .map(|c| c.tip)
    else {
        return Ok(());
    };
    let local = views.head(vcs, dir)?;
    let scoped = |state: State| {
        let judging = state
            .of(repo)
            .checkout(dir)
            .bind("<repo>", repo)
            .bind("<m>", repo);
        if project {
            judging.project_repo()
        } else {
            judging.member()
        }
    };
    match views
        .store_handle(vcs, dir)?
        .history()
        .relation(local.id(), tip.id())?
    {
        Relation::Same | Relation::Ahead(_) => {}
        Relation::Behind(_) => report.add(
            scoped(State::PushBranchBehind)
                .subject(format!("'{branch}' is behind its push branch"))
                .by_verb("sync")
                .judge(vcs),
        ),
        // The push that is to follow waits for the answer where a conflict is open.
        Relation::Diverged { .. } | Relation::Unrelated
            if in_one_plan && crate::backup::rebased_from(vcs, views, dir, &branch, tip.id())? => {}
        Relation::Diverged { .. } | Relation::Unrelated => {
            let (ahead, behind) = views
                .store_handle(vcs, dir)
                .and_then(|store| store.history().ahead_behind(tip.id(), local.id()))
                .unwrap_or((0, 0));
            match diverged_standing(vcs, views, dir, &branch, &local, &tip, receiving)? {
                Diverged::Landed => eprintln!(
                    "rwv sync: {repo}: '{branch}' and its push branch have diverged ({ahead} \
                     ahead, {behind} behind); what it holds beyond the push branch is on the \
                     branch it lands on (landed)"
                ),
                Diverged::Rewritten => report.add(
                    scoped(State::PushBranchDiverged)
                        .subject(format!(
                            "'{branch}': {ahead} ahead, {behind} behind; what it holds beyond its \
                             upstream only a superseded tip reaches"
                        ))
                        .fact(Fact {
                            kind: FactKind::Rewritten,
                            about: None,
                        })
                        .judge(vcs),
                ),
                Diverged::Unpushed(_) => {
                    let judging = scoped(State::PushBranchDiverged)
                        .subject(format!("'{branch}': {ahead} ahead, {behind} behind"));
                    report.add(
                        if crate::backup::rebased_holding(vcs, views, dir, &branch, tip.id()) {
                            judging.by_verb("sync")
                        } else {
                            judging
                        }
                        .judge(vcs),
                    );
                }
                Diverged::Other => report.add(
                    scoped(State::PushBranchDiverged)
                        .subject(format!("'{branch}': {ahead} ahead, {behind} behind"))
                        .judge(vcs),
                ),
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn plan_member(
    sync: &Sync<'_>,
    path: &RepoPath,
    entry: &RepoEntry,
    dir: PathBuf,
    vcs: Box<dyn Vcs>,
    inputs: PlanInputs<'_>,
    refusing: &mut crate::one_run_take::Refusing,
    report: &mut Report,
) -> anyhow::Result<Option<Member>> {
    let views = sync.views;
    if !matches!(entry.role, Role::Owned | Role::Fork) {
        return Ok(None);
    }
    let attached = match views.on(&*vcs, &dir)?.attached() {
        Some(attached) => attached.clone(),
        None => return Ok(None),
    };
    let head = views.head(&*vcs, &dir)?.id().clone();
    let mut member = Member {
        path: path.clone(),
        dir,
        vcs,
        act: Act::Nothing,
        beyond_pin: Vec::new(),
        absent: Vec::new(),
        new_work: Vec::new(),
        dropped: Vec::new(),
        was: Some(head.clone()),
        merged: None,
        already_holds: None,
        lands_on: None,
    };
    let mvcs = member.vcs.as_ref();
    let mdir = member.dir.clone();
    let pin = inputs
        .their_lock
        .and_then(|lock| lock.get_entry(path))
        .map(|e| e.version.clone());
    let Some(pin) = pin else {
        return Ok(Some(member));
    };
    let unreachable = |what: String| {
        State::PinUnreachable
            .of(path)
            .member()
            .checkout(&mdir)
            .bind("<m>", path)
            .subject(what)
            .by_verb("sync")
            .judge(mvcs)
    };
    if !views
        .handle(mvcs, &mdir)
        .and_then(|checkout| checkout.resolve(&Spelled::in_lock(pin.as_str())))
        .is_ok_and(|found| found.is_some())
    {
        report.add(unreachable(format!(
            "{} pins {} for it, which this clone lacks",
            sync.source_name(),
            pin.short()
        )));
        return Ok(Some(member));
    }

    if let SyncFrom::From(_) = sync.from {
        let declared = |m: &Manifest| {
            m.get_entry(path)
                .map(|e| e.branch.local_counterpart().as_str().to_owned())
        };
        let theirs = inputs.theirs.and_then(declared);
        if sync.target.is_none() && theirs.is_some() && theirs != declared(inputs.ours) {
            report.add(
                State::PinNotOnDeclaredBranch
                    .of(path)
                    .member()
                    .checkout(&mdir)
                    .bind("<m>", path)
                    .bind("<b>", theirs.unwrap_or_default())
                    .subject(format!(
                        "{} declares it on another branch; declare that branch here first",
                        sync.source_name()
                    ))
                    .only(&[ChoiceId::C11])
                    .judge(mvcs),
            );
            return Ok(Some(member));
        }
        if !views
            .store_handle(mvcs, &mdir)?
            .history()
            .is_ancestor(&pin, &head)?
        {
            member.act = Act::Merge(pin);
            judge_member_moves(sync, &member, &attached, report)?;
        }
        return Ok(Some(member));
    }

    let receiving = receiving_branch(
        path,
        sync.source_name(),
        inputs.as_mode,
        inputs.ours,
        inputs.theirs,
        inputs.base,
    );
    let Some(receiving) = receiving else {
        return Ok(Some(member));
    };
    member.lands_on = Some(receiving.to_string());
    let home = crate::url_remote::present(mvcs, views, &mdir, &entry.url)
        .ok()
        .flatten();
    let source = match newer(mvcs, views, &mdir, &receiving, home.as_ref())?
        .map(|tip| tip.map(|t| t.id().clone()).unwrap_or_else(|| pin.clone()))
    {
        Ok(source) => source,
        Err(diverged) => {
            let (ahead, behind) = views
                .store_handle(mvcs, &mdir)
                .and_then(|store| {
                    store
                        .history()
                        .ahead_behind(diverged.upstream.id(), diverged.local.id())
                })
                .unwrap_or((0, 0));
            report.add(
                State::PushBranchDiverged
                    .of(path)
                    .member()
                    .checkout(&mdir)
                    .bind("<m>", path)
                    .bind("<repo>", path)
                    .subject(format!(
                        "'{receiving}', where it lands, and its upstream have diverged ({ahead} \
                         ahead, {behind} behind)"
                    ))
                    .judge(mvcs),
            );
            return Ok(Some(member));
        }
    };
    if source != pin {
        member.beyond_pin = views
            .store_handle(mvcs, &mdir)?
            .history()
            .commits(&Range::beyond(&source, &pin))?
            .into_iter()
            .map(CommitSummary::from)
            .collect();
    }
    let own = match inputs.takes {
        Some(takes) => takes.own_beside(path.as_str(), mvcs, views, &mdir, &head, &source)?,
        None => BTreeSet::new(),
    };
    let history = inputs.history.less(path, &own);
    let pins = history.of_member(path);

    let recorded = inputs.theirs.and_then(|m| m.history_for(path));
    let member_scoped = |state: State| {
        state
            .of(path)
            .member()
            .checkout(&mdir)
            .bind("<m>", path)
            .bind_path("<records>", &sync.dir)
            .bind("<T>", sync.source_name())
            .by_verb("sync")
    };
    if let Some(judged) =
        crate::set_history::contradicted(recorded, sync.history, true, member_scoped, mvcs, views)
    {
        report.add(judged);
        return Ok(Some(member));
    }
    if inputs.reset {
        let live = crate::pins::live_pins_sharing(
            views,
            sync.ctx.primary_path(),
            sync.ctx.active_path(),
            &sync.project,
        )?;
        let branch = crate::branch_ref::BranchRef::Local(attached.clone());
        let (was, now) = (rev(&head), rev(&source));
        let change = crate::pins::RefChange {
            branch: &branch,
            was: &was,
            now: Some(&now),
            was_backed_up: true,
        };
        let held = live.get(path).map(Vec::as_slice).unwrap_or_default();
        let stranded = crate::pins::stranded_by(mvcs, views, &mdir, held, &change, |_| false)?;
        if !stranded.is_empty() {
            report.add(
                State::PinWouldBeUnreachable
                    .of(path)
                    .member()
                    .checkout(&mdir)
                    .bind("<m>", path)
                    .listing(stranded.iter().map(|s| s.line(&change)))
                    .judge(mvcs),
            );
        }
        member.new_work =
            crate::lineage::new_work(mvcs, views, &mdir, &head, Some(&source), &pins)?;
        member.dropped =
            crate::lineage::new_work(mvcs, views, &mdir, &head, Some(&source), &BTreeSet::new())?;
        member.act = Act::Reset(source);
        judge_member_moves(sync, &member, &attached, report)?;
        return Ok(Some(member));
    }
    let standing_at_source = source == head;
    let new_work = if standing_at_source {
        Vec::new()
    } else {
        crate::lineage::new_work(mvcs, views, &mdir, &head, Some(&source), &pins)?
    };
    let follows = new_work.is_empty();
    let contained = standing_at_source
        || views
            .store_handle(mvcs, &mdir)?
            .history()
            .is_ancestor(&source, &head)?;
    if contained {
        member.already_holds = Some(source.clone());
    }
    member.act = if contained {
        Act::Nothing
    } else if follows {
        if views
            .store_handle(mvcs, &mdir)?
            .history()
            .is_ancestor(&head, &source)?
        {
            Act::FastForward(source.clone())
        } else {
            Act::Follow(source.clone())
        }
    } else {
        let scoped = |state: State| {
            state
                .of(path)
                .member()
                .checkout(&mdir)
                .bind("<m>", path)
                .bind_path("<records>", &sync.dir)
                .bind("<T>", sync.source_name())
                .by_verb("sync")
        };
        match crate::set_history::governing(
            inputs.theirs.and_then(|m| m.history_for(path)),
            sync.history,
            true,
            scoped,
            mvcs,
            views,
        ) {
            Ok(history) => {
                let in_range =
                    crate::set_history::merge_in_range(mvcs, views, &mdir, &head, &source)?;
                let (how, merged) = crate::set_history::integration(history, in_range);
                member.merged = merged;
                match how {
                    Integration::Rebase => Act::Rebase(source.clone()),
                    Integration::Merge => Act::Merge(source.clone()),
                }
            }
            Err(unsettled) => {
                unsettled.into_report(report)?;
                Act::Nothing
            }
        }
    };
    let took_nothing_own =
        !contained && took_nothing_beyond(sync, path, mvcs, &mdir, &head, &source)?;
    if took_nothing_own {
        member.act = Act::Follow(source.clone());
    }
    if let (Act::Rebase(_), Some(took_in)) = (&member.act, inputs.took_in) {
        let history = views.store_handle(mvcs, &mdir)?;
        let history = history.history();
        if took_in != &head
            && history.is_ancestor(took_in, &head)?
            && !history.is_ancestor(took_in, &source)?
        {
            member.act = Act::Carry {
                onto: source.clone(),
                base: took_in.clone(),
            };
        }
    }
    if let Some(takes) = inputs.takes {
        match takes.standing(path.as_str(), mvcs, views, &mdir, &head, &source)? {
            Standing::Clear => {}
            Standing::Landed { base, .. } => {
                let judging = Rebasing {
                    recorded,
                    one_run: sync.history,
                    member: true,
                    vcs: mvcs,
                    dir: &mdir,
                };
                if let Some(base) =
                    judging.carries(views, &member.act, &head, base, member_scoped)?
                {
                    member.merged = None;
                    member.act = Act::Carry {
                        onto: source.clone(),
                        base,
                    };
                }
            }
            Standing::Unlanded(unlanded) if member.act.replays() => {
                refusing.add(
                    || {
                        State::PinTakenForOneRun
                            .of(path)
                            .member()
                            .checkout(&mdir)
                            .bind("<m>", path)
                    },
                    unlanded,
                );
                return Ok(Some(member));
            }
            Standing::Unlanded(_) => {}
        }
    }
    if !took_nothing_own
        && !matches!(member.act, Act::Carry { .. })
        && (!follows || (inputs.dependents && !contained))
    {
        let judged = crate::lineage::judge_by_history(
            project_vcs().as_ref(),
            &history,
            path,
            mvcs,
            views,
            &mdir,
            &head,
            &source,
        )?;
        match judged {
            Verdict::Passes { absent, .. } => member.absent = absent,
            Verdict::Off { base } if matches!(&member.act, Act::Rebase(_)) => {
                member.act = Act::Carry {
                    onto: source.clone(),
                    base,
                };
            }
            Verdict::Off { base } => {
                let mut judging = State::PinOffLineage
                    .of(path)
                    .member()
                    .checkout(&mdir)
                    .bind("<m>", path)
                    .bind("<b>", &receiving)
                    .subject(format!(
                        "its base {} is not on '{receiving}' ({})",
                        base.short(),
                        source.short()
                    ));
                if let Some(fact) = patch_fact(mvcs, views, &mdir, &head, &source) {
                    judging = judging.fact(fact);
                }
                report.add(judging.judge(mvcs));
            }
        }
    }
    judge_push_branch(
        mvcs,
        views,
        &mdir,
        path.as_str(),
        &attached,
        std::slice::from_ref(&source),
        (false, sync.in_one_plan),
        report,
    )?;
    if member.act != Act::Nothing {
        judge_member_moves(sync, &member, &attached, report)?;
    }
    Ok(Some(member))
}

/// Which of `unlanded`'s commits beyond its merge-base with `onto` carry a
/// change `onto` holds beyond that merge-base; `None` where the backend
/// cannot tell.
pub(crate) fn patch_equivalents(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    unlanded: &CommitId,
    onto: &CommitId,
) -> Option<crate::vcs::PatchEquivalents> {
    let store = views.store_handle(vcs, dir).ok()?;
    let history = store.history();
    let base = history
        .merge_bases(unlanded, onto)
        .ok()?
        .into_iter()
        .next()?;
    let of: Vec<CommitId> = history
        .commits(&Range::beyond(unlanded, &base))
        .ok()?
        .into_iter()
        .map(|commit| commit.id)
        .collect();
    history
        .patch_equivalents(&of, &Range::beyond(onto, &base))
        .ok()
}

/// The `patch-equivalent` fact for a member's unlanded commits, where the
/// backend names any.
pub(crate) fn patch_fact(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    unlanded: &CommitId,
    onto: &CommitId,
) -> Option<Fact> {
    let found = patch_equivalents(vcs, views, dir, unlanded, onto)?;
    if !found.names_any() {
        return None;
    }
    let mut about: Vec<String> = found
        .matched
        .iter()
        .map(|(mine, theirs)| format!("{} matches {}", mine.short(), theirs.short()))
        .collect();
    if let Some(combined) = &found.combined {
        about.push(format!("the whole change matches {}", combined.short()));
    }
    if !found.unmatched.is_empty() && found.combined.is_none() {
        about.push(format!(
            "no match for {}",
            found
                .unmatched
                .iter()
                .map(|c| c.short().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    Some(Fact {
        kind: FactKind::PatchEquivalent,
        about: Some(about.join("; ")),
    })
}

/// What a member that moves needs judged: no edits, and its branch checked
/// out nowhere else.
fn judge_member_moves(
    sync: &Sync<'_>,
    member: &Member,
    on: &RawRefName,
    report: &mut Report,
) -> anyhow::Result<()> {
    let views = sync.views;
    let vcs = member.vcs.as_ref();
    let dir = &member.dir;
    if !sync.in_one_plan {
        let held =
            JudgedCheckout::here(&member.path, dir).held_by_edits(vcs, views, Counting::Tracked)?;
        report.extend(held.map(|held| held.judge(vcs)));
    }
    let branch = on.clone();
    let own = crate::path_spelling::CanonicalPath::of(dir);
    let elsewhere: Vec<PathBuf> = views
        .store(vcs, dir)
        .map(|view| view.holders(&branch))?
        .into_iter()
        .filter(|other| crate::path_spelling::CanonicalPath::of(other) != own)
        .collect();
    if !elsewhere.is_empty() {
        report.add(
            State::CheckoutInAnotherWorkspace
                .of(&member.path)
                .member()
                .checkout(dir)
                .subject(format!("'{branch}'"))
                .listing(elsewhere.iter().map(|p| p.display().to_string()))
                .judge(vcs),
        );
    }
    Ok(())
}

/// Carry out what was planned, or resume it: every step finds what an
/// earlier run already did and leaves it.
fn act(
    sync: &Sync<'_>,
    op: &Op,
    take_in: &TakeInRecord,
    output: OutputMode,
    reported: &mut Reported,
) -> anyhow::Result<()> {
    let views = sync.views;
    crate::update::shared_store_lock(sync.ctx, &sync.project)?;
    let key = SavepointKey::Op(op.id.clone());
    let source = take_in
        .upstream_tips
        .get(&RepoKey::Project)
        .context("the op record holds no tip of the branch the sync takes in")?
        .clone();
    let resets: Vec<RepoOperand> = take_in
        .reset_to_target
        .iter()
        .filter_map(|r| r.parse().ok())
        .collect();
    let pre_head = views
        .store(&*sync.vcs, &sync.dir)
        .ok()
        .and_then(|view| view.saved_tip(&key))
        .context("the op's starting state of the project repo is gone")?
        .id()
        .clone();
    let pre_manifest = manifest_at(sync.vcs.as_ref(), &sync.dir, &pre_head)
        .context("the project's rwv.toml did not parse when the sync began")?;
    let branch = crate::records::BranchName::parse(sync.vcs.as_ref(), &sync.branch)
        .map_err(|e| crate::untokened!(EnvironmentPassthrough, "{}: {e:?}", sync.branch))?;
    let carrier = crate::stack::Carrier {
        repos: crate::stack::Repos {
            root: sync.ctx.active_path(),
            primary: sync.ctx.primary_path(),
            project: &sync.project,
            manifest: &pre_manifest,
        },
        op: &op.id,
        workspace: &op.workspace,
        verb: OpVerb::Sync,
        w: &branch,
        t: sync.source_name(),
    };
    carrier.finish_stopped(views)?;

    let mut moved: BTreeMap<RepoPath, CommitId> = take_in.relocked.clone();
    for (path, entry) in pre_manifest.iter_entries() {
        let Some(member_source) = take_in.upstream_tips.get(&RepoKey::Member(path.clone())) else {
            continue;
        };
        let dir = sync.ctx.active_path().join(path.as_path());
        let vcs = vcs_for(entry.vcs_type);
        crate::sync::hold_on_drift(
            vcs.as_ref(),
            views,
            path,
            &dir,
            Judging::member,
            OpVerb::Sync,
        )?;
        let reset = resets.contains(&RepoOperand::Member(path.clone()));
        let how = if take_in.merged.contains(&RepoKey::Member(path.clone())) {
            Integration::Merge
        } else {
            Integration::Rebase
        };
        let tip = take_member(
            sync,
            op,
            path,
            &dir,
            vcs.as_ref(),
            Taking {
                source: member_source,
                carried_from: take_in.carried_from.get(&RepoKey::Member(path.clone())),
                reset,
                how,
            },
            output,
            reported,
        )?;
        let before = views
            .store(&*vcs, &dir)
            .ok()
            .and_then(|view| view.saved_tip(&key))
            .map(|r| r.id().clone());
        if before.as_ref() != Some(&tip) || reset {
            moved.insert(path.clone(), tip);
        }
    }
    for (path, entry) in pre_manifest.iter_entries() {
        let dir = sync.ctx.active_path().join(path.as_path());
        let vcs = vcs_for(entry.vcs_type);
        if views.handle(&*vcs, &dir).is_ok() {
            crate::sync::refresh_drift_after("sync", path, vcs.as_ref(), views, &dir);
        }
    }

    let resets_project = resets.iter().any(|r| matches!(r, RepoOperand::Project(_)));
    let vcs = sync.vcs.as_ref();
    let head = views.head(vcs, &sync.dir)?.id().clone();
    let project_merges = sync.merging()
        || take_in.merged.contains(&RepoKey::Project)
        || (!resets_project
            && views
                .checkout(vcs, &sync.dir)?
                .stopped_in_conflict()
                .is_none()
            && !views
                .store_handle(vcs, &sync.dir)?
                .history()
                .is_ancestor(&source, &head)?
            && !views
                .store_handle(vcs, &sync.dir)?
                .history()
                .is_ancestor(&head, &source)?
            && {
                let (now, merged) =
                    integration_now(sync, op, None, &sync.dir, vcs, views, &head, &source)?;
                if let Some(merge) = merged {
                    report_integration(
                        output,
                        &op.workspace,
                        reported,
                        crate::op_state::LandingReport::Merged {
                            repo: RepoKey::Project,
                            merge: merge.clone(),
                        },
                        Some(crate::set_history::merged_line(&sync.label(), &merge)),
                    )?;
                }
                now == Integration::Merge
            });
    if project_merges {
        if !views
            .store_handle(vcs, &sync.dir)?
            .history()
            .is_ancestor(&source, &head)?
            || crate::take_in::stopped_in(
                &*views.checkout(vcs, &sync.dir)?,
                crate::vcs::StoppedKind::Merge,
            )
        {
            let (commit, pruning) = ProjectMerge {
                ctx: sync.ctx,
                project: &sync.project,
                verb: "sync",
                resume: crate::op_state::resume_command_at(OpVerb::Sync, sync.ctx.active_path()),
                opts: crate::activate::ActivateOptions::default(),
                message: format!("Merge {} into {}", sync.source_name(), sync.branch),
                head: Parent::First,
                incoming: format!("'{}'", sync.source_name()),
                members: MemberMerging::Done(moved.clone()),
                rebases: journaled_rebases(sync)?,
            }
            .run(
                views,
                &Sides {
                    first: head.clone(),
                    second: source.clone(),
                },
            )?;
            for line in pruning
                .iter()
                .filter_map(crate::sync::MemberOutput::prune_line)
            {
                say(output, &line);
            }
            reported.members.extend(pruning);
            say(
                output,
                &format!(
                    "{}: merged {} into {}",
                    sync.label(),
                    sync.source_name(),
                    commit.short()
                ),
            );
        } else if !moved.is_empty() {
            relock(sync, &pre_head, &source, &moved, false, &resets)?;
        }
    } else {
        let authored =
            crate::activate::authored_paths(sync.ctx.active_path(), &sync.project, &pre_manifest);
        if let Some(set_aside) =
            crate::activate::set_aside_authored(vcs, views, &sync.dir, &authored)?
        {
            say(output, &set_aside.line(&sync.label()));
        }
        take_project(
            sync,
            op,
            &head,
            &source,
            ProjectTaking {
                carried_from: take_in.carried_from.get(&RepoKey::Project),
                reset: resets_project,
            },
            output,
            reported,
        )?;
        let fix = crate::project_merge::settle_replayed_manifest(
            vcs,
            views,
            sync.label(),
            &sync.dir,
            sync.ctx.active_path(),
            OpVerb::Sync,
        )?;
        remap(views, sync, op, output, fix.as_deref())?;
        relock(sync, &pre_head, &source, &moved, resets_project, &resets)?;
    }
    let carries = carrier.carry(views)?;
    for landed in &carries.landed {
        say(output, &landed.line());
    }
    for left in &carries.left {
        say(output, &left.line());
    }
    for line in &carries.held {
        say(output, line);
    }
    for carried in carries.carried {
        say(
            output,
            &format!(
                "{}: {}",
                carried.label,
                crate::stack::carried_line(
                    &carried.branch,
                    &carried.was,
                    &carried.now,
                    &carried.backup,
                    carried.outlives_op
                )
            ),
        );
        for moved in &carried.remapped {
            say(
                output,
                &format!(
                    "{}: re-pinned {} to {} in the carried '{}': the rebase dropped the commit \
                     it pinned",
                    moved.member,
                    moved.was.short(),
                    moved.now.short(),
                    carried.branch,
                ),
            );
        }
    }
    settle(sync, &pre_manifest, reported, output)?;
    let before = |vcs: &dyn Vcs, dir: &Path| {
        let view = views.store(vcs, dir).ok()?;
        view.saved_tip(&key).map(|tip| tip.id().clone())
    };
    let moves = |path: &RepoPath| take_in.moves(path);
    let hits = delivered_materialized_inputs(views, sync.ctx, &sync.project, &moves, &before);
    if !hits.is_empty() {
        say(
            output,
            &format!(
                "delivered changes touch materialized inputs ({}); run `rwv materialize` to \
                 bring the generated ecosystem state up to date",
                hits.iter()
                    .map(|(repo, file)| format!("{repo}: {file}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
        reported.advisories.push(crate::workspace::AdvisoryOutput {
            kind: crate::workspace::AdvisoryKindOutput::DerivedStateStale,
            remedy: "rwv materialize".to_owned(),
            inputs: hits
                .iter()
                .map(|(repo, file)| match repo {
                    RepoKey::Project => format!("{}/{file}", sync.label()),
                    RepoKey::Member(path) => format!("{path}/{file}"),
                })
                .collect(),
        });
    }
    let mut repos = savepoint_repos(sync, take_in);
    for (path, entry) in pre_manifest
        .iter_entries()
        .filter(|(path, _)| take_in.moves(path))
    {
        let store = sync.ctx.primary_path().join(path.as_path());
        if !sync.ctx.active_path().join(path.as_path()).exists() && store.exists() {
            repos.push((store, vcs_for(entry.vcs_type)));
        }
    }
    let owner = crate::op_state::read_owner(&op.workspace)?;
    let backends = owner
        .as_ref()
        .map(|owner| owner.backends.clone())
        .unwrap_or_default();
    let kept = owner
        .as_ref()
        .map(|owner| crate::backup::made_by(views, owner, sync.ctx.active_path()))
        .unwrap_or_default();
    if let Some(owner) = &owner {
        let root = sync.ctx.active_path();
        crate::backup::keep_left_out(views, owner, root, sync.is_continued)?;
    }
    settle_takes(sync, take_in, &pre_manifest, output)?;
    crate::landing_claim::LandingClaim::release_held_by(
        sync.vcs.as_ref(),
        views,
        &sync.dir,
        &op.id,
    )?;
    op.finish(views, &repos);
    crate::backup::drop_rebased(
        views,
        sync.ctx.primary_path(),
        sync.ctx.active_path(),
        &sync.project,
        &backends,
        kept.iter().filter(|k| !k.outlives_op),
    );
    crate::alignment::record_took_in(
        sync.vcs.as_ref(),
        views,
        &sync.dir,
        &sync.branch,
        &take_in
            .upstream_tips
            .iter()
            .filter(|_| sync.takes_in_its_target())
            .map(|(key, tip)| {
                (
                    crate::alignment::took_in_key(key, &sync.project),
                    tip.clone(),
                )
            })
            .collect(),
    )?;
    let changed = crate::update::changed_between(
        sync.vcs.as_ref(),
        &sync.dir,
        &pre_head,
        views.head(sync.vcs.as_ref(), &sync.dir)?.id(),
        pre_manifest
            .iter_repo_paths()
            .filter(|path| take_in.moves(path))
            .cloned(),
    );
    align(views, sync, reported, output, changed.as_deref())?;
    say(output, &format!("took in {}", sync.source_name()));
    Ok(())
}

fn conflict_refusal(
    sync: &Sync<'_>,
    repo: &str,
    dir: &Path,
    vcs: &dyn Vcs,
    op: ConflictOp,
) -> anyhow::Error {
    let views = sync.views;
    let paths = views
        .checkout(vcs, dir)
        .map(|view| view.unresolved_paths())
        .unwrap_or_default();
    let workspace = sync.ctx.active_path();
    let resume = crate::op_state::resume_command_at(OpVerb::Sync, workspace);
    let entries = if dir == sync.dir {
        crate::manifest_conflict::enter_stop(vcs, views, dir, workspace, &resume)
    } else {
        Vec::new()
    };
    crate::refusal::refusal(
        RefusalKind::OpParked,
        format!(
            "rwv sync: the {} of {repo} onto {} stopped on a conflict ({}) at {}.\n{}{}then run \
             `{resume}`, or `{}` to put everything back as it was, keeping first as a \
             restore point each edit and commit it would discard",
            match op {
                ConflictOp::Rebase => "rebase",
                _ => "merge",
            },
            sync.source_name(),
            paths.join(", "),
            dir.display(),
            crate::manifest_conflict::resolution_hint(vcs, dir, op, &paths, &entries),
            entries
                .iter()
                .map(|line| format!("{line}\n"))
                .collect::<String>(),
            crate::op_state::abort_command_at(workspace),
        ),
    )
}

fn rebase_refusal(
    sync: &Sync<'_>,
    repo: &str,
    dir: &Path,
    vcs: &dyn Vcs,
    error: crate::cause::Cause,
) -> anyhow::Error {
    let views = sync.views;
    if matches!(error, crate::cause::Cause::Conflicted { .. }) {
        return conflict_refusal(sync, repo, dir, vcs, ConflictOp::Rebase);
    }
    let gone = views
        .checkout(vcs, dir)
        .ok()
        .and_then(|seen| seen.stopped.clone())
        .and_then(|stopped| stopped.moves_when_done)
        .filter(|branch| {
            matches!(
                views.store(vcs, dir).map(|view| view.resolved_tip(branch)),
                Ok(None)
            )
        });
    if let Some(branch) = gone {
        return crate::refusal::refusal(
            RefusalKind::OpParked,
            format!(
                "rwv sync: the rebase of {repo} onto {} cannot finish at {}: the branch it moves, '{branch}', is gone. Abort puts everything back as it was, '{branch}' included:\n{}",
                sync.source_name(),
                dir.display(),
                crate::op_state::abort_command_at(sync.ctx.active_path()),
            ),
        );
    }
    crate::refusal::refusal(
        RefusalKind::OpParked,
        format!(
            "rwv sync: the rebase of {repo} onto {} failed at {}: {error:#}\nfix the cause, then \
             run `{}`, or `{}` to put everything back as it was",
            sync.source_name(),
            dir.display(),
            crate::op_state::resume_command_at(OpVerb::Sync, sync.ctx.active_path()),
            crate::op_state::abort_command_at(sync.ctx.active_path()),
        ),
    )
}

/// Replay the checkout at `dir` onto `source` as the step keyed `step`, or
/// drive on the replay that step stopped.
/// What a sync takes into one member: the source it takes in, the base its
/// own commits begin after where they are carried across a rewritten source,
/// and how.
struct Taking<'a> {
    source: &'a CommitId,
    carried_from: Option<&'a CommitId>,
    reset: bool,
    how: Integration,
}

fn replay(
    dir: &Path,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    source: &CommitId,
    from: &CommitId,
    step: crate::vcs::RecordKey,
    derived: DerivedContentPolicy,
) -> Result<(), crate::cause::Cause> {
    crate::take_in::integrate_or_conflict(
        vcs,
        views,
        dir,
        crate::vcs::Integration::Replay {
            onto: source.clone(),
            from: from.clone(),
            derived,
            key: step,
        },
    )
    .map(drop)
}

#[allow(clippy::too_many_arguments)]
fn take_member(
    sync: &Sync<'_>,
    op: &Op,
    path: &RepoPath,
    dir: &Path,
    vcs: &dyn Vcs,
    taking: Taking<'_>,
    output: OutputMode,
    reported: &mut Reported,
) -> anyhow::Result<CommitId> {
    let Taking {
        source,
        carried_from,
        reset,
        how,
    } = taking;
    let views = sync.views;
    let workspace = &op.workspace;
    let seen = views.checkout(vcs, dir)?;
    if let Some(step) = crate::take_in::own_stop(&seen, &op.id)
        .filter(|_| crate::take_in::stopped_in(&seen, crate::vcs::StoppedKind::Replay))
    {
        replay(
            dir,
            vcs,
            views,
            source,
            carried_from.unwrap_or(source),
            step.clone(),
            DerivedContentPolicy::keep_target_side(),
        )
        .map_err(|e| rebase_refusal(sync, path.as_str(), dir, vcs, e))?;
        report_dropped_derived(path.as_str(), dir, vcs, views, &step);
    }
    let attached = match views.on(vcs, dir)?.attached() {
        Some(attached) => attached.clone(),
        None => {
            return Err(crate::refusal::refusal(
                RefusalKind::OpParked,
                format!(
                    "rwv sync: {path} left its branch during the sync; `{}` puts everything back \
                     as it was",
                    crate::op_state::abort_command_at(sync.ctx.active_path())
                ),
            ))
        }
    };
    let head = views.head(vcs, dir)?;
    let branch = attached.clone();
    let src = rev(source);
    if reset {
        if head.id() != source {
            let kept = views.store_write(vcs, dir, |store, _| {
                store.keep(&BackupSource::Branch(branch.clone()), head.id(), None)
            })?;
            views.bring_to(
                vcs,
                dir,
                crate::vcs::BringTo::Advance {
                    to: src.id().clone(),
                    warrant: crate::vcs::MoveWarrant::Kept(kept.clone()),
                },
                None,
            )?;
            say(
                output,
                &format!(
                    "{path}: reset '{branch}' to {}, keeping {} in restore point {}",
                    source.short(),
                    head.id().short(),
                    kept.backup().name
                ),
            );
        }
        return Ok(source.clone());
    }
    let carrying = match carried_from {
        Some(base) => yet_to_carry(vcs, views, dir, head.id(), base, source)?,
        None => false,
    };
    if !carrying
        && views
            .store_handle(vcs, dir)?
            .history()
            .is_ancestor(src.id(), head.id())?
    {
        return Ok(head.id().clone());
    }
    let mut follows = took_nothing_beyond(sync, path, vcs, dir, head.id(), source)?;
    let mut merges = !follows && (sync.merging() || how == Integration::Merge);
    if let Some(base) = carried_from {
        return carry(sync, op, path, dir, vcs, source, base, output, reported);
    }
    if !follows
        && !merges
        && !views
            .store_handle(vcs, dir)?
            .history()
            .is_ancestor(head.id(), src.id())?
    {
        let taking_in = take_in_tip(op)?.unwrap_or_else(|| source.clone());
        let own = match sync.takes_against(&taking_in)? {
            Some(takes) => takes.own_beside(path.as_str(), vcs, views, dir, head.id(), source)?,
            None => BTreeSet::new(),
        };
        let pins = PinHistory::of(views, sync.vcs.as_ref(), &sync.dir, &taking_in)
            .map(|h| h.less(path, &own).of_member(path))
            .unwrap_or_default();
        follows =
            crate::lineage::new_work(vcs, views, dir, head.id(), Some(source), &pins)?.is_empty();
        if !follows {
            let (now, merged) =
                integration_now(sync, op, Some(path), dir, vcs, views, head.id(), source)?;
            merges = now == Integration::Merge;
            if let Some(merge) = merged {
                report_integration(
                    output,
                    workspace,
                    reported,
                    crate::op_state::LandingReport::Merged {
                        repo: RepoKey::Member(path.clone()),
                        merge: merge.clone(),
                    },
                    Some(crate::set_history::merged_line(path, &merge)),
                )?;
            }
        }
    }
    if merges {
        let message = format!(
            "Merge {}'s pin of {path} into {}",
            sync.source_name(),
            sync.branch
        );
        return match crate::project_merge::merge_member(
            views,
            false,
            workspace,
            path,
            &sync_entry(sync, path)?,
            dir,
            source,
            if sync.target.as_deref() == Some(sync.source_name()) {
                Order::HeadFirst
            } else {
                Order::HeadFirstAlwaysMerge
            },
            &message,
            crate::vcs::DerivedContentPolicy::keep_incoming(source.clone()),
        ) {
            Ok(joined) => {
                let tip = joined.tip().cloned().unwrap_or_else(|| head.id().clone());
                say(output, &format!("{path}: merged {}", source.short()));
                Ok(tip)
            }
            Err(MemberStop::Conflict(conflicted)) => Err(crate::project_merge::conflict_stop(
                "sync",
                sync.ctx.active_path(),
                &crate::op_state::resume_command_at(OpVerb::Sync, sync.ctx.active_path()),
                &conflicted,
                vcs,
                &[],
            )),
            Err(MemberStop::Refused(e)) => Err(e),
        };
    }
    if views
        .store_handle(vcs, dir)?
        .history()
        .is_ancestor(head.id(), src.id())?
    {
        views.bring_to(
            vcs,
            dir,
            crate::vcs::BringTo::Advance {
                to: src.id().clone(),
                warrant: crate::vcs::MoveWarrant::FastForward,
            },
            None,
        )?;
        say(
            output,
            &format!("{path}: fast-forwarded to {}", source.short()),
        );
        return Ok(source.clone());
    }
    if follows {
        return follow(
            views,
            workspace,
            path,
            dir,
            vcs,
            &branch,
            head.id(),
            source,
            output,
        );
    }
    let step = crate::op_state::journal_rebasing(
        workspace,
        crate::op_state::Rebasing {
            repo: RepoKey::Member(path.clone()),
            branch: branch.as_str().to_owned(),
            base: source.clone(),
            from: head.id().clone(),
            onto: source.clone(),
        },
    )?;
    let backup = crate::backup::keep_rebased(vcs, views, dir, &branch, &head)?;
    report_integration(
        output,
        workspace,
        reported,
        crate::op_state::LandingReport::Rebased {
            repo: RepoKey::Member(path.clone()),
            was: head.id().clone(),
            backup,
        },
        None,
    )?;
    replay(
        dir,
        vcs,
        views,
        source,
        source,
        step.clone(),
        DerivedContentPolicy::keep_target_side(),
    )
    .map_err(|e| rebase_refusal(sync, path.as_str(), dir, vcs, e))?;
    report_dropped_derived(path.as_str(), dir, vcs, views, &step);
    let tip = views.head(vcs, dir)?.id().clone();
    say(output, &format!("{path}: rebased onto {}", source.short()));
    Ok(tip)
}

/// Move the member, which holds no work of its own at `head`, to `source`,
/// keeping the tip it leaves.
#[allow(clippy::too_many_arguments)]
fn follow(
    views: &crate::views::Views,
    workspace: &Path,
    path: &RepoPath,
    dir: &Path,
    vcs: &dyn Vcs,
    branch: &RawRefName,
    head: &CommitId,
    source: &CommitId,
    output: OutputMode,
) -> anyhow::Result<CommitId> {
    crate::op_state::journal_rebasing(
        workspace,
        crate::op_state::Rebasing {
            repo: RepoKey::Member(path.clone()),
            branch: branch.as_str().to_owned(),
            base: head.clone(),
            from: head.clone(),
            onto: source.clone(),
        },
    )?;
    let kept = views.store_write(vcs, dir, |store, _| {
        store.keep(&BackupSource::Branch(branch.clone()), head, None)
    })?;
    views.bring_to(
        vcs,
        dir,
        crate::vcs::BringTo::Advance {
            to: source.clone(),
            warrant: crate::vcs::MoveWarrant::Kept(kept.clone()),
        },
        None,
    )?;
    crate::test_pause::point("sync-member-followed");
    say(
        output,
        &format!(
            "{path}: has no new work, so it follows {} (was {}, kept in restore point {})",
            source.short(),
            head.short(),
            kept.backup().name
        ),
    );
    Ok(source.clone())
}

/// Replay the member's own commits, those beyond `base`, onto `source`, as
/// the journaled step a stop resumes and abort undoes.
#[allow(clippy::too_many_arguments)]
fn carry(
    sync: &Sync<'_>,
    op: &Op,
    path: &RepoPath,
    dir: &Path,
    vcs: &dyn Vcs,
    source: &CommitId,
    base: &CommitId,
    output: OutputMode,
    reported: &mut Reported,
) -> anyhow::Result<CommitId> {
    let views = sync.views;
    let workspace = &op.workspace;
    let Some(attached) = views.on(vcs, dir)?.attached().cloned() else {
        return Err(crate::untokened!(
            EnvironmentPassthrough,
            "{path}: left its branch during the sync"
        ));
    };
    let branch = RawRefName::new(attached.to_string());
    let head = views.head(vcs, dir)?;
    let stated_landed = keep_what_it_took(
        sync,
        &RepoKey::Member(path.clone()),
        dir,
        vcs,
        &branch,
        head.id(),
        source,
        output,
        reported,
    )?;
    if base == head.id() {
        return follow(
            views, workspace, path, dir, vcs, &branch, base, source, output,
        );
    }
    let own = views
        .store_handle(vcs, dir)?
        .history()
        .commits(&Range::beyond(head.id(), base))?
        .len();
    let step = crate::op_state::journal_rebasing(
        workspace,
        crate::op_state::Rebasing {
            repo: RepoKey::Member(path.clone()),
            branch: branch.as_str().to_owned(),
            base: base.clone(),
            from: head.id().clone(),
            onto: source.clone(),
        },
    )?;
    let backup = crate::backup::keep_rebased(vcs, views, dir, &branch, &head)?;
    report_integration(
        output,
        workspace,
        reported,
        crate::op_state::LandingReport::Rebased {
            repo: RepoKey::Member(path.clone()),
            was: head.id().clone(),
            backup,
        },
        None,
    )?;
    say(
        output,
        &format!(
            "{path}: its base {} is not on {} ({}){}; carrying its {own} own commit(s) beyond that \
             base onto {}",
            base.short(),
            sync.source_name(),
            source.short(),
            rewritten_under_it(stated_landed),
            source.short()
        ),
    );
    replay(
        dir,
        vcs,
        views,
        source,
        base,
        step.clone(),
        DerivedContentPolicy::keep_target_side(),
    )
    .map_err(|e| rebase_refusal(sync, path.as_str(), dir, vcs, e))?;
    report_dropped_derived(path.as_str(), dir, vcs, views, &step);
    let tip = views.head(vcs, dir)?.id().clone();
    say(
        output,
        &format!("{path}: carried onto {} as {}", source.short(), tip.short()),
    );
    Ok(tip)
}

/// Name the declared derived paths the replay keyed `step` resolved to the
/// target's side, so what it replayed there is not what landed.
fn report_dropped_derived(
    repo: &str,
    dir: &Path,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    step: &crate::vcs::RecordKey,
) {
    match crate::take_in::integrated(vcs, views, dir, step) {
        Ok(None) => {}
        Ok(Some(done)) if done.derived_resolved.is_empty() => {}
        Ok(Some(done)) => eprintln!(
            "rwv sync: {repo}: the rebase kept the target's version of these declared derived \
             paths, so what was replayed is not what landed:\n    {}\n  regenerate them from \
             their source of record in {repo} and commit; until then the tree is stale at those \
             paths",
            done.derived_resolved.join("\n    ")
        ),
        Err(e) => eprintln!(
            "rwv sync: {repo}: could not read which declared derived paths the rebase resolved: \
             {e:#}"
        ),
    }
}

/// How a repo whose branch and source have each moved takes the source in,
/// judged from the repository as it stands, so a `--continue` re-judges what
/// a stop let the operator change: the target's setting at the tip taken in
/// (the member's entry, else the top level), else the run's `--history`; a
/// range holding a merge is merged; a rebase refuses a declared branch, and
/// carries the branch's dependents along, judging them again as it does.
/// `repo` is the member, `None` for the project.
#[allow(clippy::too_many_arguments)]
fn integration_now(
    sync: &Sync<'_>,
    op: &Op,
    repo: Option<&RepoPath>,
    dir: &Path,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    head: &CommitId,
    source: &CommitId,
) -> anyhow::Result<(Integration, Option<CommitId>)> {
    let label = repo.map_or_else(|| sync.label(), ToString::to_string);
    let scoped = |state: State| {
        let judging = state.of(&label);
        let judging = match repo {
            Some(path) => judging.member().bind("<m>", path),
            None => judging.project_repo(),
        };
        judging
            .checkout(dir)
            .bind_path("<records>", &sync.dir)
            .bind("<T>", sync.source_name())
            .by_verb("sync")
    };
    let theirs = take_in_tip(op)?.and_then(|tip| manifest_at(sync.vcs.as_ref(), &sync.dir, &tip));
    let recorded = theirs.and_then(|m| match repo {
        Some(path) => m.history_for(path),
        None => m.history,
    });
    let history =
        crate::set_history::governing(recorded, sync.history, repo.is_some(), scoped, vcs, views)
            .map_err(crate::set_history::Unsettled::refused)?;
    let in_range = crate::set_history::merge_in_range(vcs, views, dir, head, source)?;
    let (how, merged) = crate::set_history::integration(history, in_range);
    if how == Integration::Merge {
        return Ok((how, merged));
    }
    let mut report = Report::default();
    let manifest = Manifest::from_path(&sync.dir.join(Manifest::FILE_NAME))?;
    let repos = crate::stack::Repos {
        root: sync.ctx.active_path(),
        primary: sync.ctx.primary_path(),
        project: &sync.project,
        manifest: &manifest,
    };
    let branch = crate::records::BranchName::parse(sync.vcs.as_ref(), &sync.branch)
        .map_err(|e| crate::untokened!(EnvironmentPassthrough, "{}: {e:?}", sync.branch))?;
    let key = repo.map_or(RepoKey::Project, |path| RepoKey::Member(path.clone()));
    let moved = crate::stack::moved_with_journaled(&op.workspace, (key, head.clone()))?;
    let stack = crate::stack::walk(views, &repos, &branch, &moved, &[])?;
    crate::stack::judge(
        views,
        &stack,
        &repos,
        sync.source_name(),
        !sync.takes_in_its_target(),
        "sync",
        None,
        &mut report,
    )?;
    report.into_result()?;
    Ok((how, merged))
}

/// Whether `head` is the relock commit `op` made: a continue after it finds
/// the reset done and relocked over.
fn relocked_by(
    op: &Op,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    head: &CommitId,
) -> anyhow::Result<bool> {
    let Some(owner) = crate::op_state::read_owner(&op.workspace)? else {
        return Ok(false);
    };
    let Some(relock) = owner.relock() else {
        return Ok(false);
    };
    Ok(crate::take_in::committed(vcs, views, dir, &relock.key)?.as_ref() == Some(head))
}

fn take_in_tip(op: &Op) -> anyhow::Result<Option<CommitId>> {
    let owner = crate::op_state::read_owner(&op.workspace)?;
    Ok(owner
        .and_then(|o| o.take_in)
        .and_then(|t| t.upstream_tips.get(&RepoKey::Project).cloned()))
}

fn sync_entry(sync: &Sync<'_>, path: &RepoPath) -> anyhow::Result<RepoEntry> {
    let manifest = Manifest::from_path(&sync.dir.join(Manifest::FILE_NAME))?;
    manifest
        .get_entry(path)
        .cloned()
        .with_context(|| format!("{path} is no member of the project"))
}

/// How the project branch takes its source in: the base its own commits are
/// carried from, or a reset.
struct ProjectTaking<'a> {
    carried_from: Option<&'a CommitId>,
    reset: bool,
}

fn take_project(
    sync: &Sync<'_>,
    op: &Op,
    head: &CommitId,
    source: &CommitId,
    taking: ProjectTaking<'_>,
    output: OutputMode,
    reported: &mut Reported,
) -> anyhow::Result<()> {
    let ProjectTaking {
        carried_from,
        reset,
    } = taking;
    let views = sync.views;
    let vcs = sync.vcs.as_ref();
    let dir = &sync.dir;
    let label = sync.label();
    let seen = views.checkout(vcs, dir)?;
    if let Some(step) = crate::take_in::own_stop(&seen, &op.id)
        .filter(|_| crate::take_in::stopped_in(&seen, crate::vcs::StoppedKind::Replay))
    {
        replay(
            dir,
            vcs,
            views,
            source,
            source,
            step,
            DerivedContentPolicy::rewritten_after(),
        )
        .map_err(|e| rebase_refusal(sync, &label, dir, vcs, e))?;
        return Ok(());
    }
    let attached = match views.on(vcs, dir)?.attached() {
        Some(attached) => attached.clone(),
        None => {
            crate::project_merge::settle_replayed_manifest(
                vcs,
                views,
                &label,
                dir,
                sync.ctx.active_path(),
                OpVerb::Sync,
            )?;
            return Err(crate::untokened!(
                EnvironmentPassthrough,
                "{label}: left its branch during the sync"
            ));
        }
    };
    let branch = attached.clone();
    let src = rev(source);
    let here = rev(head);
    crate::sync::clear_for_project_move(
        vcs,
        views,
        sync.ctx.active_path(),
        sync.ctx.active_path(),
        &sync.project,
        &src,
        "sync",
    )?;
    if reset {
        if head != source && !relocked_by(op, vcs, views, dir, head)? {
            let kept = views.store_write(vcs, dir, |store, _| {
                store.keep(&BackupSource::Branch(branch.clone()), here.id(), None)
            })?;
            views.bring_to(
                vcs,
                dir,
                crate::vcs::BringTo::Advance {
                    to: src.id().clone(),
                    warrant: crate::vcs::MoveWarrant::Kept(kept.clone()),
                },
                None,
            )?;
            say(
                output,
                &format!(
                    "{label}: reset '{branch}' to {} with its lock, keeping {} in restore point {}",
                    source.short(),
                    head.short(),
                    kept.backup().name
                ),
            );
        }
        return Ok(());
    }
    let mut stated_landed = false;
    let took = match carried_from {
        Some(base) if yet_to_carry(vcs, views, dir, head, base, source)? => {
            stated_landed = keep_what_it_took(
                sync,
                &RepoKey::Project,
                dir,
                vcs,
                &branch,
                head,
                source,
                output,
                reported,
            )?;
            Some(match base == head {
                true => ProjectTook::Follow,
                false => ProjectTook::Carry(base.clone()),
            })
        }
        _ => project_took_in(sync, head, source)?,
    };
    if let Some(ProjectTook::Follow) = took {
        let kept = views.store_write(vcs, dir, |store, _| {
            store.keep(&BackupSource::Branch(branch.clone()), here.id(), None)
        })?;
        views.bring_to(
            vcs,
            dir,
            crate::vcs::BringTo::Advance {
                to: src.id().clone(),
                warrant: crate::vcs::MoveWarrant::Kept(kept.clone()),
            },
            None,
        )?;
        say(
            output,
            &format!(
                "{label}: holds nothing beyond what it took in{}: moved '{branch}' to {}, keeping \
                 {} in restore point {}",
                match stated_landed {
                    true => String::new(),
                    false => format!(" from {}, which was rewritten since", sync.source_name()),
                },
                source.short(),
                head.short(),
                kept.backup().name
            ),
        );
        return Ok(());
    }
    if took.is_none()
        && views
            .store_handle(vcs, dir)?
            .history()
            .is_ancestor(src.id(), here.id())?
    {
        return Ok(());
    }
    if views
        .store_handle(vcs, dir)?
        .history()
        .is_ancestor(here.id(), src.id())?
    {
        views.bring_to(
            vcs,
            dir,
            crate::vcs::BringTo::Advance {
                to: src.id().clone(),
                warrant: crate::vcs::MoveWarrant::FastForward,
            },
            None,
        )?;
        say(
            output,
            &format!("{label}: fast-forwarded to {}", source.short()),
        );
        return Ok(());
    }
    let base = match &took {
        Some(ProjectTook::Carry(base)) => base.clone(),
        _ => source.clone(),
    };
    let step = crate::op_state::journal_rebasing(
        sync.ctx.active_path(),
        crate::op_state::Rebasing {
            repo: RepoKey::Project,
            branch: branch.as_str().to_owned(),
            base: base.clone(),
            from: head.clone(),
            onto: source.clone(),
        },
    )?;
    let backup = crate::backup::keep_rebased(vcs, views, dir, &branch, &here)?;
    report_integration(
        output,
        sync.ctx.active_path(),
        reported,
        crate::op_state::LandingReport::Rebased {
            repo: RepoKey::Project,
            was: head.clone(),
            backup,
        },
        None,
    )?;
    if let Some(ProjectTook::Carry(base)) = &took {
        say(
            output,
            &format!(
                "{label}: what it took in, {}, is not on {} ({}){}; carrying its own commits beyond \
                 it",
                base.short(),
                sync.source_name(),
                source.short(),
                rewritten_under_it(stated_landed)
            ),
        );
    }
    replay(
        dir,
        vcs,
        views,
        source,
        &base,
        step,
        DerivedContentPolicy::rewritten_after(),
    )
    .map_err(|e| rebase_refusal(sync, &label, dir, vcs, e))?;
    say(output, &format!("{label}: rebased onto {}", source.short()));
    Ok(())
}

/// Refuse taking in a branch while another workspace that has it checked out
/// stands in an operation: until that operation ends, the branch is part
/// rewritten (the project branch of a landing moves before its members do),
/// and taking it in would record as taken in a state that operation leaves.
fn refuse_taking_in_mid_operation(sync: &Sync<'_>) -> anyhow::Result<()> {
    let source = RawRefName::new(sync.source_name());
    let own = crate::path_spelling::CanonicalPath::of(sync.ctx.active_path());
    for checkout in sync
        .views
        .store(sync.vcs.as_ref(), &sync.dir)
        .map(|view| view.holders(&source))?
    {
        let Some(workspace) = crate::workspace::root_of_project_dir(&checkout, &sync.project)
        else {
            continue;
        };
        if crate::path_spelling::CanonicalPath::of(&workspace) == own {
            continue;
        }
        let Some(record) = crate::op_state::read_owner(&workspace)? else {
            continue;
        };
        let at = crate::workspace::quoted(&workspace);
        crate::refuse!(
            RefusalKind::OpInProgress,
            "rwv sync: '{source}' is in the middle of `rwv {verb}` at {at}, which has moved part \
             of it and not the rest; taking it in now would take in a state that operation does \
             not leave. Rerun once it ends, or end it there:\n  rwv -C {at} {verb} --continue\n  \
             rwv -C {at} abort",
            verb = record.verb,
        );
    }
    Ok(())
}

/// Whether the member's branch, at `head`, holds nothing beyond the commit
/// its workspace recorded taking in from the target, and the target's tip
/// `source` no longer holds that commit: it was rewritten since, and the
/// branch follows it rather than replay old copies of what it now holds.
fn took_nothing_beyond(
    sync: &Sync<'_>,
    path: &RepoPath,
    vcs: &dyn Vcs,
    dir: &Path,
    head: &CommitId,
    source: &CommitId,
) -> anyhow::Result<bool> {
    if !sync.takes_in_its_target() {
        return Ok(false);
    }
    let Some(took_in) =
        crate::alignment::took_in(sync.vcs.as_ref(), sync.views, &sync.dir, &sync.branch)?
            .remove(path.as_str())
    else {
        return Ok(false);
    };
    let store = sync.views.store_handle(vcs, dir)?;
    let history = store.history();
    Ok(history.is_ancestor(head, &took_in)? && !history.is_ancestor(&took_in, source)?)
}

/// How the project branch takes in where the commit its workspace recorded
/// taking in from the target is no longer on the target's tip.
enum ProjectTook {
    /// The branch holds nothing beyond it: it moves to the target's tip.
    Follow,
    /// The branch's own commits, those beyond it, are replayed.
    Carry(CommitId),
}

fn project_took_in(
    sync: &Sync<'_>,
    head: &CommitId,
    source: &CommitId,
) -> anyhow::Result<Option<ProjectTook>> {
    if !sync.takes_in_its_target() {
        return Ok(None);
    }
    let vcs = sync.vcs.as_ref();
    let key = crate::alignment::took_in_key(&RepoKey::Project, &sync.project);
    let Some(took_in) =
        crate::alignment::took_in(vcs, sync.views, &sync.dir, &sync.branch)?.remove(&key)
    else {
        return Ok(None);
    };
    let store = sync.views.store_handle(vcs, &sync.dir)?;
    let history = store.history();
    if history.is_ancestor(source, head)? || history.is_ancestor(&took_in, source)? {
        return Ok(None);
    }
    if history.is_ancestor(head, &took_in)? {
        return Ok(Some(ProjectTook::Follow));
    }
    Ok(history
        .is_ancestor(&took_in, head)?
        .then_some(ProjectTook::Carry(took_in)))
}

impl Act {
    /// Whether it writes the branch's commits anew onto the source.
    fn replays(&self) -> bool {
        self.replays_onto().is_some()
    }

    /// The commit a replay writes anew onto, and the base it carries from
    /// where it has one; `None` where it replays nothing.
    fn replays_onto(&self) -> Option<(&CommitId, Option<&CommitId>)> {
        match self {
            Act::Rebase(onto) => Some((onto, None)),
            Act::Carry { onto, base } => Some((onto, Some(base))),
            _ => None,
        }
    }
}

/// The setting one repo's work is integrated under.
struct Rebasing<'a> {
    recorded: Option<History>,
    one_run: Option<History>,
    member: bool,
    vcs: &'a dyn Vcs,
    dir: &'a Path,
}

impl Rebasing<'_> {
    /// The base above which `head`'s own commits are carried, `taken` being
    /// the newest commit it took in for one run of a branch that landed in the
    /// source since: `taken`, or the base `act` carries from where that is
    /// newer. None where `act` stands: the branch moves to the source whole,
    /// its setting merges, or its own commits hold a merge, which a rebase
    /// would flatten.
    fn carries(
        &self,
        views: &crate::views::Views,
        act: &Act,
        head: &CommitId,
        taken: CommitId,
        scoped: impl Fn(State) -> Judging,
    ) -> anyhow::Result<Option<CommitId>> {
        if matches!(act, Act::Follow(_) | Act::FastForward(_) | Act::Reset(_)) {
            return Ok(None);
        }
        let base = match act {
            Act::Carry { base, .. } => crate::lineage::base_of(
                self.vcs,
                views,
                self.dir,
                head,
                &[taken.clone(), base.clone()],
            )?
            .unwrap_or(taken),
            _ => taken,
        };
        let history = crate::set_history::governing(
            self.recorded,
            self.one_run,
            self.member,
            scoped,
            self.vcs,
            views,
        )
        .map_err(crate::set_history::Unsettled::refused)?;
        let merge = crate::set_history::merge_in_range(self.vcs, views, self.dir, head, &base)?;
        let (how, _) = crate::set_history::integration(history, merge);
        Ok((how == Integration::Rebase).then_some(base))
    }
}

/// Whether the repo at `dir`, at `head`, still holds the commit `base` its
/// own commits are carried from, off `source`'s lineage: the carry onto
/// `source` is yet to be made.
fn yet_to_carry(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    head: &CommitId,
    base: &CommitId,
    source: &CommitId,
) -> anyhow::Result<bool> {
    let store = views.store_handle(vcs, dir)?;
    let history = store.history();
    Ok(history.is_ancestor(base, head)? && !history.is_ancestor(base, source)?)
}

fn rewritten_under_it(stated_landed: bool) -> &'static str {
    match stated_landed {
        true => "",
        false => ", which was rewritten under it",
    }
}

/// Keep `head`, which a carry of `repo`'s own commits onto `source` is about
/// to leave, as a restore point of its own where it holds commits of a branch
/// `--taken-landed` stated landed, and say so: no rebased commit holds those.
/// Returns whether it does.
#[allow(clippy::too_many_arguments)]
fn keep_what_it_took(
    sync: &Sync<'_>,
    repo: &RepoKey,
    dir: &Path,
    vcs: &dyn Vcs,
    branch: &RawRefName,
    head: &CommitId,
    source: &CommitId,
    output: OutputMode,
    reported: &mut Reported,
) -> anyhow::Result<bool> {
    let Some(recorded) = &sync.one_run else {
        return Ok(false);
    };
    let views = sync.views;
    let key = crate::alignment::took_in_key(repo, &sync.project);
    let left = recorded.left_behind_as_landed(&key, vcs, views, dir, head, source)?;
    if left.is_empty() {
        return Ok(false);
    }
    let kept = views.store_write(vcs, dir, |store, _| {
        store.keep(&BackupSource::Branch(branch.clone()), head, None)
    })?;
    let backup = kept.backup().name.as_str();
    for taken in left {
        say(
            output,
            &crate::one_run_take::kept_line(
                &RepoOperand::of(repo, &sync.project),
                &taken,
                head,
                backup,
            ),
        );
        reported
            .reports
            .push(crate::op_state::LandingReport::TakenKept {
                repo: repo.clone(),
                taken,
                was: head.clone(),
                backup: backup.to_owned(),
            });
    }
    Ok(true)
}

/// Settle the branch's one-run takes once the run has taken its branch in:
/// record what a one-run `--target` took; let go each take stated of, and,
/// where the run took in its record's target, what it took in of a branch
/// whose landing that target holds, whose old commits it has carried past or
/// merged with what landed, and each commit that bounds no repo's work: the
/// repo's branch no longer reaches it, or the target's tip holds it. What the
/// run's replays made of a commit any branch landed into another for one run
/// is recorded first.
fn settle_takes(
    sync: &Sync<'_>,
    take_in: &TakeInRecord,
    manifest: &Manifest,
    output: OutputMode,
) -> anyhow::Result<()> {
    let vcs = sync.vcs.as_ref();
    let views = sync.views;
    let root = sync.ctx.active_path();
    if let Some(owner) = crate::op_state::read_owner(root)? {
        crate::one_run_take::follow(vcs, views, &sync.dir, &owner, root)?;
    }
    let Some(recorded) = &sync.one_run else {
        return Ok(());
    };
    let stated = &recorded.stated;
    let mut settling = crate::one_run_take::Settling {
        let_go: stated.landed.iter().cloned().collect(),
        ..crate::one_run_take::Settling::default()
    };
    let source = take_in
        .upstream_tips
        .get(&RepoKey::Project)
        .context("the sync recorded no tip of the branch it takes in")?;
    let takes = crate::one_run_take::held_by(vcs, views, &sync.dir, &sync.branch)?;
    let mut landed = BTreeSet::new();
    if sync.takes_in_its_target() {
        landed = crate::one_run_take::landed_on(&takes, vcs, views, &sync.dir, source)?;
    } else {
        let tips = take_in.upstream_tips.iter();
        let tips = tips
            .map(|(key, tip)| {
                let key = crate::alignment::took_in_key(key, &sync.project);
                (key, tip.clone())
            })
            .collect();
        settling.took = Some((
            sync.source_name().to_owned(),
            crate::one_run_take::Took {
                tips,
                bases: bases_taken(sync, take_in, manifest)?,
            },
        ));
    }
    settling.now = crate::one_run_take::Bounds::changed(&takes, &landed, &stated.own, |repo| {
        stood(sync, take_in, manifest, repo)
    })?;
    crate::one_run_take::settle(vcs, views, &sync.dir, &sync.branch, settling)?;
    for line in recorded.settled_lines(sync.source_name()) {
        say(output, &line);
    }
    Ok(())
}

/// The base of each member's commit a one-run `--target` took in, by the pins
/// the history of the branch's own target holds: what the other branch holds
/// of that target, and none of its work.
fn bases_taken(
    sync: &Sync<'_>,
    take_in: &TakeInRecord,
    manifest: &Manifest,
) -> anyhow::Result<BTreeMap<String, CommitId>> {
    let views = sync.views;
    let vcs = sync.vcs.as_ref();
    let mut bases = BTreeMap::new();
    let target = crate::alignment::recorded_target(vcs, views, &sync.dir, &sync.branch)?;
    let Some(target) = target else {
        return Ok(bases);
    };
    let store = views.store(vcs, &sync.dir)?;
    let Some(target) = store.resolved_tip(&crate::vcs::RawRefName::new(&target)) else {
        return Ok(bases);
    };
    let pins = PinHistory::of(views, vcs, &sync.dir, target.id())?;
    for (key, tip) in &take_in.upstream_tips {
        let RepoKey::Member(path) = key else { continue };
        let Some((_, dir, vcs)) = sync.repo_keyed(manifest, path.as_str()) else {
            continue;
        };
        let (present, _) =
            crate::lineage::split_present(vcs.as_ref(), views, &dir, &pins.of_member(path));
        if let Some(base) = crate::lineage::base_of(vcs.as_ref(), views, &dir, tip, &present)? {
            bases.insert(path.to_string(), base);
        }
    }
    Ok(bases)
}

/// Where the repo a take keys as `repo` stands once the run is done.
fn stood(
    sync: &Sync<'_>,
    take_in: &TakeInRecord,
    manifest: &Manifest,
    repo: &str,
) -> anyhow::Result<crate::one_run_take::Stood> {
    use crate::one_run_take::Stood;
    let Some((key, dir, vcs)) = sync.repo_keyed(manifest, repo) else {
        return Ok(Stood::Unlisted);
    };
    let Ok(head) = sync.views.head(vcs.as_ref(), &dir) else {
        return Ok(Stood::Unread);
    };
    let target = take_in.upstream_tips.get(&key);
    Ok(Stood::At {
        store: sync.views.store_handle(vcs.as_ref(), &dir)?,
        head: head.id().clone(),
        target: target.filter(|_| sync.takes_in_its_target()).cloned(),
    })
}

/// Pin each replayed project commit at what the member rebases made of the
/// commits it pinned.
fn remap(
    views: &crate::views::Views,
    sync: &Sync<'_>,
    op: &Op,
    output: OutputMode,
    fix: Option<&str>,
) -> anyhow::Result<()> {
    let rebases = crate::op_state::read_owner(&op.workspace)?
        .map(|owner| owner.keyed_rebases())
        .unwrap_or_default();
    let Some(remapped) = crate::remap::remap_rebased_project(
        sync.vcs.as_ref(),
        views,
        &sync.dir,
        sync.ctx.active_path(),
        &rebases,
        &op.workspace,
        fix,
    )?
    else {
        return Ok(());
    };
    if let Some(dropped) = &remapped.emptied {
        say(output, &format!("{}: {}", sync.label(), dropped));
    }
    let manifest = match fix {
        Some(text) => Manifest::in_checkout(text, &sync.dir)?,
        None => Manifest::from_path(&sync.dir.join(Manifest::FILE_NAME))?,
    };
    let root = sync.ctx.active_path();
    for moved in crate::remap::remapped_by_project_replay(
        sync.vcs.as_ref(),
        views,
        &sync.dir,
        sync.ctx.active_path(),
        &manifest,
        &rebases,
        &op.workspace,
    )? {
        let dropped = match crate::remap::left_out(views, root, &manifest, &rebases, &moved) {
            Some(subject) => format!(
                "left out the commit it pinned, {} ({subject}), whose change is not on {}",
                moved.was.short(),
                sync.source_name()
            ),
            None => format!(
                "dropped the commit it pinned, already on {}",
                sync.source_name()
            ),
        };
        say(
            output,
            &format!(
                "{}: re-pinned {} to {}: the rebase {dropped}",
                moved.member,
                moved.was.short(),
                moved.now.short(),
            ),
        );
    }
    Ok(())
}

/// The members `--reset-to-target` names: the lock commit re-pins them by
/// name.
fn journaled_rebases(
    sync: &Sync<'_>,
) -> anyhow::Result<Vec<crate::op_state::Keyed<crate::op_state::Rebasing>>> {
    Ok(crate::op_state::read_owner(sync.ctx.active_path())?
        .map(|owner| owner.keyed_rebases())
        .unwrap_or_default())
}

fn by_name_resets(resets: &[RepoOperand]) -> crate::repin::Naming {
    crate::repin::Naming::by_name(
        "sync",
        resets.iter().filter_map(|r| match r {
            RepoOperand::Member(path) => Some(path.clone()),
            RepoOperand::Project(_) => None,
        }),
    )
}

/// The lock a sync leaves: the three-way merge of pins against the merge
/// base's lock, each moved member at its new tip; with the project repo reset,
/// the target's lock with the moved members at theirs.
fn relock(
    sync: &Sync<'_>,
    pre_head: &CommitId,
    source: &CommitId,
    moved: &BTreeMap<RepoPath, CommitId>,
    reset_project: bool,
    resets: &[RepoOperand],
) -> anyhow::Result<()> {
    let views = sync.views;
    let vcs = sync.vcs.as_ref();
    let dir = &sync.dir;
    let manifest = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
    let reach = crate::project_merge::MemberReach {
        views,
        root: sync.ctx.active_path(),
        manifest: &manifest,
    };
    let held = |commit: &CommitId| crate::unmerged::held_at(vcs, dir, commit);
    let theirs = held(source)?;
    let pins = if reset_project {
        let mut pins = theirs.pins.clone();
        pins.extend(moved.clone());
        pins
    } else {
        let base: Option<Held> = views
            .store_handle(vcs, dir)?
            .history()
            .merge_bases(pre_head, source)?
            .into_iter()
            .next()
            .map(|b| held(&b))
            .transpose()?;
        let ours = held(pre_head)?;
        let merged_declared = crate::lock_merge::Held::declaring(&manifest).declared;
        let merged = merge_pins(
            &PinMerge {
                base: base.as_ref(),
                first: &ours,
                second: &theirs,
                merged_declared: &merged_declared,
                member_merges: moved,
            },
            &reach,
        );
        let name = format!("'{}'", sync.source_name());
        reach.say_again("sync", ("this branch", &name), &merged, |_| {
            Ok(reach.root.to_owned())
        })?;
        merged.pins
    };
    let resolved: Vec<(RepoPath, ResolvedRevisionId)> =
        pins.iter().map(|(p, c)| (p.clone(), rev(c))).collect();
    let lock = crate::lock::with_pins(&manifest, None, resolved.iter().map(|(p, c)| (p, c)));
    let named = by_name_resets(resets);
    let jumps = crate::remap::rebase_jumps(
        views,
        sync.ctx.active_path(),
        &manifest,
        &journaled_rebases(sync)?,
        &held(views.head(vcs, dir)?.id())?.pins,
        &pins,
        sync.ctx.active_path(),
    )?;
    let jumps = jumps
        .into_iter()
        .filter(|jump| !named.names(&jump.member))
        .map(|jump| jump.annotation())
        .collect();
    let key = crate::sync::journal_relock(
        sync.ctx.active_path(),
        sync.ctx.active_path(),
        &manifest,
        vcs,
        views,
        dir,
    )?;
    let committed = crate::lock::relock_keyed(
        vcs,
        views,
        dir,
        &lock,
        &format!("lock: relock after sync from {}", sync.source_name()),
        &named,
        jumps,
        &key,
    )?;
    if committed {
        crate::test_pause::point("sync-relock-committed");
    }
    Ok(())
}

/// Align the workspace to the branch as the sync left it: members the new
/// entries drop are pruned or left, missing ones cloned, and the rest aligned.
fn settle(
    sync: &Sync<'_>,
    before: &Manifest,
    reported: &mut Reported,
    output: OutputMode,
) -> anyhow::Result<()> {
    let views = sync.views;
    let members = &mut reported.members;
    let now = Manifest::from_path(&sync.dir.join(Manifest::FILE_NAME))?;
    for (path, entry) in before.iter_entries() {
        let checkout = sync.ctx.active_path().join(path.as_path());
        let judged = members.iter().any(|m| m.settles(path));
        if !now.contains_repo(path) && checkout.exists() && !judged {
            let vcs = vcs_for(entry.vcs_type);
            let settled =
                crate::sync::prune_dropped_repo(vcs.as_ref(), views, sync.ctx, &sync.project, path);
            let Some(member) = settled else { continue };
            if let Some(line) = member.prune_line() {
                say(output, &line);
            }
            members.push(member);
        }
    }
    Ok(())
}

/// Align the workspace once the sync's record is gone: the members its
/// project branch now names are made and moved only then, so `rwv abort`
/// never meets a checkout the sync made.
fn align(
    views: &crate::views::Views,
    sync: &Sync<'_>,
    reported: &mut Reported,
    output: OutputMode,
    changed: Option<&[RepoPath]>,
) -> anyhow::Result<()> {
    crate::test_pause::point("aligning-source");
    let run = crate::update::align_after_sync(views, sync.ctx, sync.jobs, output, (changed, true))?;
    reported.placements.extend(run.envelope.placements);
    run.tail
}

/// The inputs of the materialized project the sync changed, each with the
/// repo it is in: the project's `rwv.toml` and `rwv.lock`, and each member's
/// detection manifest for an integration the project enables. Empty where the
/// weave root does not present the project, since nothing is materialized
/// there to go stale.
fn delivered_materialized_inputs(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    project_name: &ProjectName,
    moves: &dyn Fn(&RepoPath) -> bool,
    before: &dyn Fn(&dyn Vcs, &Path) -> Option<CommitId>,
) -> Vec<(RepoKey, String)> {
    use crate::integration::Integration;
    let (root, project_vcs) = (ctx.active_path(), project_vcs());
    let project_dir = project_dir(root, project_name);
    let presented =
        crate::workspace::observe_root(root).and_then(|obs| obs.presented_project().cloned());
    if presented.as_ref() != Some(project_name) {
        return Vec::new();
    }
    let Ok(project) =
        crate::manifest::Project::from_dir_skip_lock(&project_dir, project_name.clone())
    else {
        return Vec::new();
    };
    let builtin = crate::integrations::builtin_integrations();
    let integrations: Vec<&dyn Integration> = builtin.iter().map(|b| b.as_ref()).collect();
    let config = crate::manifest::IntegrationConfig::default();
    let member_inputs: BTreeSet<&str> =
        crate::integration_runner::enabled_integrations(&integrations, &project.manifest, &config)
            .flat_map(|(integration, _)| integration.detection_manifests().iter().copied())
            .collect();
    let changed = |vcs: &dyn Vcs, dir: &Path| -> Vec<String> {
        let Some(pre) = before(vcs, dir) else {
            return Vec::new();
        };
        match views.head(vcs, dir) {
            Ok(head) if *head.id() != pre => views
                .store_handle(vcs, dir)
                .and_then(|store| store.history().changed_paths(&pre, head.id()))
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    };
    let mut hits = Vec::new();
    let in_project = changed(project_vcs.as_ref(), &project_dir);
    for file in [Manifest::FILE_NAME, LockFile::FILE_NAME] {
        if in_project.iter().any(|p| p == file) {
            hits.push((RepoKey::Project, file.to_owned()));
        }
    }
    for (path, entry) in project
        .manifest
        .iter_entries()
        .filter(|(path, _)| moves(path))
    {
        let dir = root.join(path.as_path());
        if !dir.exists() {
            continue;
        }
        for file in changed(vcs_for(entry.vcs_type).as_ref(), &dir)
            .into_iter()
            .filter(|p| member_inputs.contains(p.as_str()))
        {
            hits.push((RepoKey::Member(path.clone()), file));
        }
    }
    hits
}

/// Where `rwv sync --reset-to-target <m>` stands for a feature's member: the
/// tip of the branch it lands on, and whether that spelling, run here, would
/// plan without a refusal.
pub(crate) struct ResetOffer {
    pub(crate) landing_tip: CommitId,
    /// The branch the member lands on, whose tip `landing_tip` is.
    pub(crate) landing_branch: String,
    pub(crate) runs: bool,
}

impl ResetOffer {
    /// `pin` is on the branch the member lands on.
    pub(crate) fn landed(
        &self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        pin: &CommitId,
    ) -> bool {
        views
            .store_handle(vcs, dir)
            .and_then(|store| store.history().is_ancestor(pin, &self.landing_tip))
            .unwrap_or(false)
    }

    /// The `patch-equivalent` fact for `unlanded` against where it lands.
    pub(crate) fn patch_fact(
        &self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        unlanded: &CommitId,
    ) -> Option<Fact> {
        patch_fact(vcs, views, dir, unlanded, &self.landing_tip)
    }
}

/// The reset offer for `path` in the feature `ctx` has checked out; `None`
/// where the branch is no feature or the member lands nowhere.
pub(crate) fn reset_offer(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    project: &ProjectName,
    path: &RepoPath,
) -> Option<ResetOffer> {
    let dir = project_dir(ctx.active_path(), project);
    let vcs = project_vcs();
    let branch = crate::branch::checked_out(vcs.as_ref(), views, &dir).ok()??;
    let name = crate::branch::named(vcs.as_ref(), project, &dir, &branch).ok()?;
    let Record::Feature { target, as_mode } =
        crate::branch::recorded_value(vcs.as_ref(), views, project, &dir, &name).ok()?
    else {
        return None;
    };
    let url_remote = views
        .store(&*vcs, &dir)
        .map(|view| view.project_url_remote())
        .ok()
        .flatten();
    let tip = newer(
        vcs.as_ref(),
        views,
        &dir,
        &RawRefName::new(target.to_string()),
        url_remote.as_ref(),
    )
    .ok()?
    .ok()??;
    let ours = Manifest::from_path(&dir.join(Manifest::FILE_NAME)).ok()?;
    let entry = ours.get_entry(path)?;
    let theirs = manifest_at(vcs.as_ref(), &dir, tip.id());
    let receiving = receiving_branch(
        path,
        target.as_str(),
        Some(as_mode),
        &ours,
        theirs.as_ref(),
        None,
    )?;
    let mdir = ctx.active_path().join(path.as_path());
    let mvcs = vcs_for(entry.vcs_type);
    let landing_branch = receiving.to_string();
    let landing_tip = newer(mvcs.as_ref(), views, &mdir, &receiving, None)
        .ok()?
        .ok()??
        .id()
        .clone();
    let views = &crate::views::Views::new();
    let one_run = crate::one_run_take::Recorded::of(
        vcs.as_ref(),
        views,
        &dir,
        &branch,
        crate::one_run_take::Stated::default(),
    )
    .ok()?;
    let sync = Sync {
        views,
        ctx,
        project: project.clone(),
        dir,
        vcs,
        branch,
        from: SyncFrom::Target(target.to_string()),
        target: Some(target.to_string()),
        history: None,
        jobs: 1,
        one_run: Some(one_run),
        is_continued: false,
        in_one_plan: false,
    };
    let runs = plan(&sync, Some(as_mode), &[RepoOperand::Member(path.clone())]).is_ok();
    Some(ResetOffer {
        landing_tip,
        landing_branch,
        runs,
    })
}

/// What the lineage rule reads for a feature's members: its target's pins
/// and entries.
pub(crate) struct FeatureLineage {
    target: String,
    as_mode: Mode,
    pins: Box<PinHistory>,
    theirs: Option<Manifest>,
}

/// The lineage a feature checked out in `ctx` lands on; `None` for a branch
/// that is no feature, or whose target exists nowhere.
pub(crate) fn feature_lineage(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    project: &ProjectName,
) -> anyhow::Result<Option<FeatureLineage>> {
    let dir = project_dir(ctx.active_path(), project);
    let vcs = project_vcs();
    let Some(branch) = crate::branch::checked_out(vcs.as_ref(), views, &dir)? else {
        return Ok(None);
    };
    let name = crate::branch::named(vcs.as_ref(), project, &dir, &branch)?;
    let Record::Feature { target, as_mode } =
        crate::branch::recorded_value(vcs.as_ref(), views, project, &dir, &name)?
    else {
        return Ok(None);
    };
    let url_remote = views
        .store(&*vcs, &dir)
        .map(|view| view.project_url_remote())
        .ok()
        .flatten();
    let Ok(Some(tip)) = newer(
        vcs.as_ref(),
        views,
        &dir,
        &RawRefName::new(target.to_string()),
        url_remote.as_ref(),
    )?
    else {
        return Ok(None);
    };
    Ok(Some(FeatureLineage {
        target: target.to_string(),
        as_mode,
        pins: Box::new(PinHistory::of(views, vcs.as_ref(), &dir, tip.id())?),
        theirs: manifest_at(vcs.as_ref(), &dir, tip.id()),
    }))
}

/// Which `--merge-upstream` merges a member: `update --remote` with the
/// member's upstream, or `pull` with the pin the project branch's upstream
/// holds for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MergeUpstreamBy {
    UpdateRemote,
    Pull { project: String },
}

impl FeatureLineage {
    /// Judge each member a project merge merges, its checkout's commit taking
    /// the pin the other side holds, by the lineage rule.
    pub(crate) fn judge_member_merges(
        &self,
        views: &crate::views::Views,
        root: &Path,
        merged: &Manifest,
        merging: &[crate::project_merge::MemberMerge],
        project: &str,
        report: &mut Report,
    ) -> anyhow::Result<()> {
        for member in merging {
            let dir = root.join(member.path.as_path());
            let vcs = vcs_for(member.entry.vcs_type);
            if !views.handle(&*vcs, &dir).is_ok() {
                continue;
            }
            let local = views.head(&*vcs, &dir)?.id().clone();
            report.extend(self.judge_merge_upstream(
                merged,
                &member.path,
                &dir,
                vcs.as_ref(),
                views,
                &local,
                &member.first,
                MergeUpstreamBy::Pull {
                    project: project.to_owned(),
                },
            )?);
        }
        Ok(())
    }

    /// Judge a merge of `upstream` into the member's work `local` by the
    /// lineage rule: refused where the upstream lacks the work's base, with
    /// C3 where the upstream's own base is on the branch the member lands
    /// on, else C27.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn judge_merge_upstream(
        &self,
        ours: &Manifest,
        path: &RepoPath,
        dir: &Path,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        local: &CommitId,
        upstream: &CommitId,
        by: MergeUpstreamBy,
    ) -> anyhow::Result<Option<Judged>> {
        let pins = self.pins.of_member(path);
        let Lineage::Off { base } = crate::lineage::judge(vcs, views, dir, local, &pins, upstream)?
        else {
            return Ok(None);
        };
        let (present, _) = crate::lineage::split_present(vcs, views, dir, &pins);
        let their_base = crate::lineage::base_of(vcs, views, dir, upstream, &present)?;
        let receiving = receiving_branch(
            path,
            &self.target,
            Some(self.as_mode),
            ours,
            self.theirs.as_ref(),
            None,
        );
        let on_receiving = match (their_base, receiving) {
            (Some(their_base), Some(receiving)) => {
                match newer(vcs, views, dir, &receiving, None)? {
                    Ok(Some(u)) => views
                        .store_handle(vcs, dir)?
                        .history()
                        .is_ancestor(&their_base, u.id())?,
                    _ => false,
                }
            }
            _ => false,
        };
        let judging = State::PinOffLineage
            .of(path)
            .checkout(dir)
            .bind("<m>", path);
        let judging = match by {
            MergeUpstreamBy::UpdateRemote => judging
                .member()
                .bind("<repo>", path)
                .subject(format!(
                    "its base {} is not on its upstream ({})",
                    base.short(),
                    upstream.short()
                ))
                .by_verb("update")
                .only_forms(&[if on_receiving {
                    Form::C3UpdateRemote
                } else {
                    Form::C27
                }]),
            MergeUpstreamBy::Pull { project } => judging
                .bind("<repo>", project)
                .subject(format!(
                    "its base {} is not on the pin the upstream holds ({})",
                    base.short(),
                    upstream.short()
                ))
                .by_verb("pull")
                .only_forms(&[if on_receiving {
                    Form::C3Pull
                } else {
                    Form::C27
                }]),
        };
        Ok(Some(judging.judge(vcs)))
    }
}
