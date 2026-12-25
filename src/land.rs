//! `rwv land`: where a feature lands, and what refuses its landing.
//!
//! [`resolve`] reads the record of the checked-out feature `W` and finds its
//! target `T`, `T`'s tip and the workspace `T` is checked out in. [`judge`]
//! plans each member's receiving branch `U` and judges every refusal the
//! landing owes before anything moves; the phase machine in `crate::sync`
//! composes in the source and fast-forwards the receiving branches.

use crate::diagnosis::{Form, Judged, Report, State};
use crate::lineage::{PinHistory, Verdict};
use crate::lock_merge::Held;
use crate::manifest::{
    History, LockFile, Manifest, ProjectName, RepoEntry, RepoKey, RepoOperand, RepoPath, Role,
};
use crate::merge_base::{MergeBase, Unsettled};
use crate::op_state::{CreatedRef, LeftBehind, Moves};
use crate::project_merge::PinsToMerge;
use crate::records::{BranchName, Mode, Record, Store};
use crate::refusal::RefusalKind;
use crate::set_history::Integration;
use crate::vcs::{
    project_vcs, vcs_for, CommitId, CommitSummary, DestroyProof, Range, RawRefName,
    ResolvedRevisionId, Site, Vcs, VcsError,
};
use crate::verbs::meaning::Why;
use crate::workspace::{project_dir, project_rel_path, Checkout, WorkspaceContext};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

/// A landing as resolved before it claims its target: what it lands and
/// where, from records no landing changes. [`read_target`] reads the rest
/// under the claim.
#[derive(Debug)]
pub struct Request {
    pub project: ProjectName,
    pub feature: BranchName,
    pub target: BranchName,
    target_mode: Mode,
    judged: Report,
    allow_member_change: Vec<RepoOperand>,
    one_run: Option<crate::one_run_take::Recorded>,
}

/// A landing of the checked-out feature into its target, as read under its
/// claim on the target, before the op composes.
#[derive(Debug)]
pub struct Landing {
    pub project: ProjectName,
    /// The checked-out feature, `W`.
    pub feature: BranchName,
    /// The branch it lands into, `T`.
    pub target: BranchName,
    /// The workspace that has `T` checked out; none where `T` is checked out
    /// nowhere, and the landing moves it and its receiving branches as refs.
    pub target_workspace: Option<PathBuf>,
    /// The primary, where it is the source and `T` is checked out nowhere: it
    /// switches to `T` once `T` landed.
    pub switches_primary: Option<PathBuf>,
    /// The workspace the landing runs in.
    pub source: PathBuf,
    /// The weave's primary.
    pub primary: PathBuf,
    /// The newer of `T` and its upstream.
    pub target_tip: CommitId,
    /// `T`'s mode as its record holds it now.
    pub target_mode: Mode,
    /// Refusals judged while resolving, reported with the rest.
    pub judged: Report,
    /// The repos whose entries in `T` the landing may change, as
    /// `--allow-member-change` names them.
    pub allow_member_change: Vec<RepoOperand>,
    /// What `--taken-own` states of the branches `W` took in for one run, and
    /// the takes `W` holds; none where it states nothing and `T` is the
    /// record's target, so the landing changes none of them.
    pub one_run: Option<crate::one_run_take::Recorded>,
}

impl Landing {
    /// The workspace on `T` once the landing is done: `T`'s, or the primary
    /// that switches to it; none where `T` stays checked out nowhere.
    pub fn aligns(&self) -> Option<&Path> {
        self.target_workspace
            .as_deref()
            .or(self.switches_primary.as_deref())
    }
}

/// What [`judge`] planned.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// Each member's receiving branch: the one map of every branch the
    /// landing composes onto, moves, creates or follows.
    pub receiving: BTreeMap<RepoPath, Receiving>,
    /// For each named declared-branch change, the commits `T`'s pin reaches
    /// that the new receiving branch lacks.
    pub left_behind: Vec<LeftBehind>,
    /// The commits each moved member's receiving branch holds beyond `T`'s
    /// pin, which the landing pins into `T` with the member's work.
    pub beyond_pin: BTreeMap<RepoPath, Vec<CommitSummary>>,
    /// Each pin of `T`'s history the lineage rule considered that this
    /// clone lacks.
    pub absent_pins: Vec<crate::op_state::LandingReport>,
    /// Each change to `T`'s entries `--allow-member-change` named.
    pub landed_changes: Vec<crate::op_state::LandingReport>,
    /// Each member whose checkout the landing records in place of `W`'s
    /// committed pin, at that checkout's commit: the pins every judgment
    /// here read and the relock writes.
    pub relocked: BTreeMap<RepoPath, CommitId>,
    /// The pin each member in `relocked` replaces.
    pub relocks: Vec<Relock>,
    /// The repos composed by a merge commit, first parent the receiving
    /// branch, rather than rebased onto it.
    pub merged: BTreeSet<RepoKey>,
    /// The merge each repo's range holds, where that range is integrated by
    /// a merge commit under a rebasing setting.
    pub merged_ranges: Vec<(RepoKey, CommitId)>,
    /// The members of `T`'s workspace the landing moves by re-pinning them
    /// alone: none of their branches move, but `T`'s pin does, and aligning
    /// `T`'s workspace afterwards moves their checkouts to it.
    pub realigned: BTreeSet<RepoPath>,
    /// Each repo whose source branch the landing rewrites, by a rebase or a
    /// follow, with its tip before.
    pub rewritten: Vec<(RepoKey, CommitId)>,
    /// The branches `W` landed into for one run whose landing `T` does not
    /// hold, where the landing moves what `W` landed there.
    pub as_own: BTreeSet<String>,
}

impl Plan {
    /// The repos the landing commits in: each it composes by a rebase or a
    /// merge, and the project repo when it records a pin there.
    pub fn commits_in(&self) -> BTreeSet<RepoKey> {
        let following = |key: &RepoKey| match key {
            RepoKey::Member(path) => self
                .receiving
                .get(path)
                .is_some_and(|r| matches!(r.moves, crate::op_state::Moves::Follows { .. })),
            RepoKey::Project => false,
        };
        let mut repos: BTreeSet<RepoKey> = self
            .rewritten
            .iter()
            .map(|(key, _)| key)
            .filter(|key| !following(key))
            .cloned()
            .collect();
        repos.extend(self.merged.iter().cloned());
        if !self.relocked.is_empty() {
            repos.insert(RepoKey::Project);
        }
        repos
    }
}

/// A receiving branch `U`, its tip as the landing read it (the newer of it
/// and its upstream; for a branch the landing creates, where it starts), and
/// how the landing moves it: to the member's composed checkout, or to `pinned`
/// where the feature pins it behind that checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receiving {
    pub branch: RawRefName,
    pub tip: CommitId,
    pub moves: Moves,
    pub pinned: Option<CommitId>,
}

/// A source checkout whose commit descends from the pin `W`'s lock commits
/// for it.
#[derive(Debug, Clone)]
pub struct CheckoutAhead {
    pub repo: RepoPath,
    pub pin: CommitId,
    pub checkout: CommitId,
}

/// A checkout `now` the landing records in place of the pin `was` the
/// source's lock committed, `commits` beyond it.
#[derive(Debug, Clone)]
pub struct Relock {
    pub repo: RepoPath,
    pub was: CommitId,
    pub now: CommitId,
    pub commits: Option<usize>,
}

/// Each relock of `relocked`, the source's checkout tips a landing recorded,
/// against the lock the source committed at `source_tip`.
pub fn relocks_recorded(
    workspace: &Path,
    project: &ProjectName,
    source_tip: &CommitId,
    relocked: &BTreeMap<RepoPath, CommitId>,
) -> Vec<Relock> {
    let vcs = project_vcs();
    let dir = project_dir(workspace, project);
    let lock = lock_at(vcs.as_ref(), &dir, source_tip).ok().flatten();
    let manifest = manifest_at(vcs.as_ref(), &dir, source_tip);
    relocked
        .iter()
        .filter_map(|(repo, now)| {
            let was = pin_of(lock.as_ref(), repo)?;
            let entry = manifest.as_ref()?.get_entry(repo)?;
            let commits = vcs_for(entry.vcs_type)
                .open_store(&workspace.join(repo.as_path()))
                .and_then(|store| store.history().commits(&Range::beyond(now, &was)))
                .map(|commits| commits.len())
                .ok();
            Some(Relock {
                repo: repo.clone(),
                was,
                now: now.clone(),
                commits,
            })
        })
        .collect()
}

/// How the landing was typed: the words of its `rwv land`, and the
/// checkouts ahead of their pins it judges.
pub struct Source<'a> {
    pub typed: &'a [String],
    pub ahead: &'a [CheckoutAhead],
}

impl Plan {
    /// Every member whose checkout in `T`'s workspace the landing moves.
    pub fn moving(&self) -> impl Iterator<Item = &RepoPath> {
        self.receiving.keys().chain(&self.realigned)
    }

    /// The members the landing composes onto their receiving branch's tip.
    pub fn composed(&self) -> impl Iterator<Item = (&RepoPath, &Receiving)> {
        self.receiving.iter().filter(|(_, r)| {
            matches!(
                r.moves,
                Moves::InCheckout | Moves::AsRef { .. } | Moves::InPlace { .. }
            )
        })
    }
}

/// Resolve the landing the checked-out feature makes: `--target` for one run,
/// else the record's. A refusal that leaves nothing to land into refuses here,
/// with every refusal judged before it.
pub fn resolve(
    ctx: &WorkspaceContext,
    target_flag: Option<&str>,
    allow_member_change: Vec<RepoOperand>,
    stated: crate::one_run_take::Stated,
    retire: bool,
) -> anyhow::Result<Request> {
    let views = &crate::views::Views::new();
    resolve_resumed(views, ctx, target_flag, allow_member_change, stated, retire)
}

/// [`resolve`] for a landing whose own op record stands in the workspace
/// already: one taken up by `--continue` before it recorded its plan.
pub fn resolve_resumed(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    target_flag: Option<&str>,
    allow_member_change: Vec<RepoOperand>,
    stated: crate::one_run_take::Stated,
    retire: bool,
) -> anyhow::Result<Request> {
    if retire {
        crate::workweave::refuse_in_a_linked_workweave(ctx)?;
    }
    let project = ctx.require_bound_project()?.clone();
    let dir = project_dir(ctx.active_path(), &project);
    let vcs = project_vcs();
    let vcs = vcs.as_ref();
    let label = project_rel_path(&project);
    let mut judged = Report::default();
    let Some(checked_out) = crate::branch::checked_out(vcs, views, &dir)? else {
        judged.add(crate::alignment::detached_project(vcs, views, &dir, &project).judge(vcs));
        return Err(refused_before_target(views, ctx, retire, judged));
    };
    let feature = crate::branch::named(vcs, &project, &dir, &checked_out)?;
    let record = crate::branch::recorded_value(vcs, views, &project, &dir, &feature)?;
    judged.extend(crate::alignment::unseen_record_change(
        vcs, views, &project, &dir, &feature, &record, "land",
    )?);
    let (target, as_mode) = match (&record, target_flag) {
        (Record::Declared, _) => {
            judged.add(
                State::TargetNoTarget
                    .of(&label)
                    .project_repo()
                    .subject(&feature)
                    .bind("<W>", &feature)
                    .checkout(&dir)
                    .by_verb("land")
                    .judge(vcs),
            );
            return Err(refused_before_target(views, ctx, retire, judged));
        }
        (Record::Feature { .. }, Some(flag)) => {
            match crate::branch::named(vcs, &project, &dir, flag) {
                Ok(target) => (target, None),
                Err(e) => {
                    judged.absorb(Err(e))?;
                    return Err(refused_before_target(views, ctx, retire, judged));
                }
            }
        }
        (Record::Feature { target, as_mode }, None) => (target.clone(), Some(*as_mode)),
    };
    let target_record = match crate::branch::recorded_value(vcs, views, &project, &dir, &target) {
        Ok(record) => record,
        Err(e) => {
            judged.absorb(Err(e))?;
            return Err(refused_before_target(views, ctx, retire, judged));
        }
    };
    if let Some(recorded_as) = as_mode {
        let now = target_record.mode();
        if now != recorded_as {
            judged.add(
                State::TargetModeChanged
                    .of(&label)
                    .project_repo()
                    .subject(format!(
                        "'{target}' was {} when {feature}'s record was written; it is {} now",
                        recorded_as.token(),
                        now.token()
                    ))
                    .bind("<W>", &feature)
                    .bind("<T>", &target)
                    .bind("<as>", recorded_as.token())
                    .checkout(&dir)
                    .by_verb("land")
                    .only_forms(match recorded_as {
                        Mode::Declared => &[Form::C12Feature, Form::C12RestoreTarget],
                        Mode::Feature => &[Form::C12Feature],
                    })
                    .judge(vcs),
            );
        }
    }
    if target_flag.is_none() {
        if let Some(gone) = judge_unrelated_target(vcs, views, &project, &dir, &feature, &target)? {
            judged.add(gone);
            return Err(refused_before_target(views, ctx, retire, judged));
        }
    }
    let into_its_target =
        matches!(&record, Record::Feature { target: recorded, .. } if *recorded == target);
    let one_run = match stated.is_empty() && into_its_target {
        true => None,
        false => Some(crate::one_run_take::Recorded::of(
            vcs,
            views,
            &dir,
            feature.as_str(),
            stated,
        )?),
    };
    Ok(Request {
        project,
        feature,
        target,
        target_mode: target_record.mode(),
        judged,
        allow_member_change,
        one_run,
    })
}

impl Request {
    pub(crate) fn one_run(&self) -> Option<&crate::one_run_take::Recorded> {
        self.one_run.as_ref()
    }

    pub fn allow_member_change(&self) -> &[RepoOperand] {
        &self.allow_member_change
    }
}

/// Read what the landing `request` lands onto: the newer of `T` and its
/// upstream, and the workspace that has `T` checked out. Read only under the
/// landing's claim on `T`, since another landing into `T` moves both.
pub fn read_target(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    request: Request,
    retire: bool,
) -> anyhow::Result<Landing> {
    let Request {
        project,
        feature,
        target,
        target_mode,
        mut judged,
        allow_member_change,
        one_run,
    } = request;
    let dir = project_dir(ctx.active_path(), &project);
    let vcs = project_vcs();
    let vcs = vcs.as_ref();
    let label = project_rel_path(&project);
    let target_ref = RawRefName::new(target.as_str());
    let url_remote = views
        .store(vcs, &dir)
        .map(|view| view.project_url_remote())
        .ok()
        .flatten();
    use crate::push_branch::NewerOfBranchAndUpstream as Newer;
    let target_tip = match crate::push_branch::newer_of_branch_and_upstream(
        vcs,
        views,
        &dir,
        &target_ref,
        url_remote.as_ref(),
    )? {
        Newer::Tip(tip) => tip.id().clone(),
        Newer::Nowhere => {
            judged.add(
                crate::branch::target_gone(vcs, views, &project, &dir, &feature, &target)?
                    .by_verb("land")
                    .judge(vcs),
            );
            return Err(refused_before_target(views, ctx, retire, judged));
        }
        Newer::Diverged {
            local,
            upstream_tip,
            ..
        } => {
            let (ahead, behind) = views
                .store_handle(vcs, &dir)
                .and_then(|store| store.history().ahead_behind(upstream_tip.id(), local.id()))
                .unwrap_or((0, 0));
            judged.add(
                State::PushBranchDiverged
                    .of(&label)
                    .project_repo()
                    .subject(format!(
                        "'{target}', which this lands into, and its upstream have diverged \
                             ({ahead} ahead, {behind} behind)"
                    ))
                    .bind("<repo>", &label)
                    .checkout(&dir)
                    .by_verb("land")
                    .only_forms(&[Form::C2Pull])
                    .judge(vcs),
            );
            local.id().clone()
        }
    };
    let target_workspace = match target_checkout(views, ctx, &project, &dir, &target, &label)? {
        Ok(workspace) => workspace,
        Err(refused) => {
            judged.add(refused);
            return Err(refused_before_target(views, ctx, retire, judged));
        }
    };
    Ok(Landing {
        project,
        feature,
        target,
        switches_primary: (target_workspace.is_none()
            && matches!(ctx.checkout, Checkout::Primary { .. }))
        .then(|| ctx.primary_path().to_path_buf()),
        source: ctx.active_path().to_path_buf(),
        primary: ctx.primary_path().to_path_buf(),
        target_workspace,
        target_tip,
        target_mode,
        judged,
        allow_member_change,
        one_run,
    })
}

/// The refusal of a landing with nothing to land into: what refused it, and
/// beside it every refusal the source owes on its own.
fn refused_before_target(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    retire: bool,
    mut judged: Report,
) -> anyhow::Error {
    if let Err(e) = judge_source(views, ctx, retire, &mut judged) {
        judged.note(format!("{e:#}"));
    }
    refusal(judged)
}

/// The refusals the source owes whatever it lands into: its edits, where its
/// checkouts stand to its lock and to the branch they are aligned for, and
/// what retiring it refuses.
fn judge_source(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    retire: bool,
    report: &mut Report,
) -> anyhow::Result<()> {
    let read = crate::sync::judge_landing_source(views, ctx, report);
    let project = ctx.require_bound_project()?;
    judge_source_members(views, ctx.active_path(), project, report)?;
    if retire {
        let manifest = Manifest::from_path(
            &project_dir(ctx.active_path(), project).join(Manifest::FILE_NAME),
        )?;
        crate::sync::judge_retiring_checkouts(
            views,
            project_vcs().as_ref(),
            ctx,
            &manifest,
            &[],
            report,
        )?;
    }
    read
}

/// The members of the source refused for their alignment, each judged into
/// `report`.
fn judge_source_members(
    views: &crate::views::Views,
    source_root: &Path,
    project: &ProjectName,
    report: &mut Report,
) -> anyhow::Result<BTreeSet<RepoPath>> {
    let vcs = project_vcs();
    let vcs = vcs.as_ref();
    let dir = project_dir(source_root, project);
    let ours = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
    let head = views.head(vcs, &dir)?.id().clone();
    let our_lock = lock_at(vcs, &dir, &head)?;
    let aligner = crate::alignment::Aligner::open(
        views,
        source_root,
        project,
        crate::alignment::Accounting::default(),
    )?;
    let mut refused = BTreeSet::new();
    for (path, entry) in ours.iter_entries() {
        let mdir = source_root.join(path.as_path());
        let mvcs = vcs_for(entry.vcs_type);
        if !views.handle(&*mvcs, &mdir).is_ok() {
            continue;
        }
        let checked = crate::alignment::Member {
            path,
            entry,
            dir: &mdir,
            vcs: mvcs.as_ref(),
        };
        let aligned = aligner.plan(views, &checked, our_lock.as_ref())?;
        if let Some(off) = aligner.refusal(views, &checked, &aligned, path)? {
            report.add(off);
            refused.insert(path.clone());
        }
    }
    Ok(refused)
}

fn refusal(report: Report) -> anyhow::Error {
    match report.into_result() {
        Err(e) => e,
        Ok(()) => crate::untokened!(InternalInvariant, "a refusal judged nothing"),
    }
}

/// A record published on a remote names a target this machine resolves only
/// through that remote: its branch published there, and a local branch of
/// that name taking in from that branch there, or configured to publish there
/// and taking in from no branch of another name. Anything else, a local
/// branch with a foreign upstream included, is that target gone here, never
/// an unrelated branch that happens to share its name.
fn judge_unrelated_target(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    dir: &Path,
    feature: &BranchName,
    target: &BranchName,
) -> anyhow::Result<Option<Judged>> {
    let store = Store::open(vcs, views, dir)?;
    let view = store.view()?;
    let holding = store.remotes_holding(&view, feature)?;
    if holding.is_empty() {
        return Ok(None);
    }
    let target_ref = RawRefName::new(target.as_str());
    let published: Vec<_> = views
        .store(vcs, dir)
        .map(|view| view.copies_of(&target_ref))?
        .into_iter()
        .filter(|copy| holding.contains(&copy.remote))
        .collect();
    let local = views
        .store(vcs, dir)
        .map(|view| view.resolved_tip(&target_ref))?;
    let same_branch_there = match &local {
        None => true,
        Some(_) => match views
            .store(vcs, dir)
            .map(|view| view.takes_in_from(&target_ref).cloned())?
        {
            Some(up) if up.branch.as_str() != target.as_str() => false,
            Some(up) if holding.contains(&up.remote) => true,
            _ => views
                .store(vcs, dir)
                .map(|view| view.push_target(&target_ref, None))?
                .is_some_and(|remote| holding.contains(&remote)),
        },
    };
    if !published.is_empty() && same_branch_there {
        return Ok(None);
    }
    let remotes = holding
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let why = if published.is_empty() {
        format!("{feature}'s record was published on {remotes}, where '{target}' is not published")
    } else {
        format!(
            "{feature}'s record was published on {remotes}; the local '{target}' neither takes in \
             from there nor publishes there, so it is another branch of that name"
        )
    };
    Ok(Some(
        crate::branch::target_gone(vcs, views, project, dir, feature, target)?
            .subject(why)
            .by_verb("land")
            .judge(vcs),
    ))
}

/// The workspace that has `target` checked out, none where nothing has: never
/// the source, and from the primary never a workweave, which a landing from
/// the primary would leave on the branch the primary switches to.
fn target_checkout(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    project: &ProjectName,
    dir: &Path,
    target: &BranchName,
    label: &str,
) -> anyhow::Result<Result<Option<PathBuf>, Judged>> {
    let vcs = project_vcs();
    let vcs = vcs.as_ref();
    let own = crate::path_spelling::CanonicalPath::of(dir);
    let checkouts: Vec<PathBuf> = views
        .store(vcs, dir)
        .map(|view| view.holders(&RawRefName::new(target.as_str())))?
        .into_iter()
        .filter(|c| crate::path_spelling::CanonicalPath::of(c) != own)
        .collect();
    let Some(checkout) = checkouts.first() else {
        return Ok(Ok(None));
    };
    let at = crate::path_spelling::CanonicalPath::of(checkout);
    let root = crate::workspace::workspace_of_checkout([ctx.primary_path()], project, checkout);
    let recorded =
        crate::sync::recorded_workweaves_sharing(ctx.primary_path(), ctx.active_path(), project)?;
    let raw = || {
        crate::sync::judge_checkout(
            vcs,
            views,
            label,
            checkout,
            dir,
            &recorded,
            Some(("land", target.as_str())),
        )
    };
    let Some(root) = root else {
        return Ok(Err(raw()));
    };
    let in_workweave = recorded
        .iter()
        .any(|(id, at_root)| &id.project == project && at_root.contains(&at));
    if in_workweave && matches!(ctx.checkout, Checkout::Primary { .. }) {
        return Ok(Err(raw()));
    }
    if WorkspaceContext::resolve_for_project(&root, project).is_err() {
        return Ok(Err(raw()));
    }
    Ok(Ok(Some(root)))
}

/// The inputs a landing judges its members against: `W`'s `rwv.toml` and
/// lock, `T`'s at its tip, and their merge base's, `None` where it cannot be
/// read, with the entries of it a merge of several bases leaves unsettled.
pub(crate) struct Sides {
    pub(crate) ours: Manifest,
    pub(crate) theirs: Manifest,
    pub(crate) base: Option<Manifest>,
    pub(crate) our_lock: Option<LockFile>,
    pub(crate) their_lock: Option<LockFile>,
    pub(crate) base_lock: Option<LockFile>,
    unsettled: Unsettled,
    pub(crate) history: PinHistory,
    relocked: BTreeMap<RepoPath, CommitId>,
}

impl Sides {
    /// The sides of a landing of `ours`, whose lock is `head`'s, into
    /// `target_tip`, in the project repo at `dir`.
    pub(crate) fn read(
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        ours: Manifest,
        head: &CommitId,
        target_tip: &CommitId,
        theirs: Manifest,
    ) -> anyhow::Result<Self> {
        let base = MergeBase::of(vcs, views, dir, head, target_tip)?;
        Ok(Self {
            ours,
            theirs,
            base: base.as_ref().and_then(MergeBase::manifest),
            our_lock: lock_at(vcs, dir, head)?,
            their_lock: lock_at(vcs, dir, target_tip)?,
            base_lock: base.as_ref().and_then(|base| base.lock().cloned()),
            unsettled: base
                .map(|base| base.unsettled().clone())
                .unwrap_or_default(),
            history: PinHistory::of(views, vcs, dir, target_tip)?.since(head),
            relocked: BTreeMap::new(),
        })
    }

    /// What each side holds of every member: the pins its lock lists and the
    /// branches its `rwv.toml` declares, `W`'s with the checkouts the landing
    /// records over them.
    fn held(&self) -> (Option<Held>, Held, Held) {
        let held = |lock: Option<&LockFile>, manifest: Option<&Manifest>| {
            let mut held = Held::default();
            for (path, entry) in lock.into_iter().flat_map(LockFile::iter_entries) {
                held.pins.insert(path.clone(), entry.version.clone());
            }
            for (path, entry) in manifest.into_iter().flat_map(Manifest::iter_entries) {
                held.declared.insert(
                    path.clone(),
                    entry.branch.local_counterpart().as_str().to_owned(),
                );
            }
            held
        };
        let mut ours = held(self.our_lock.as_ref(), Some(&self.ours));
        ours.pins.extend(self.relocked.clone());
        (
            self.base_lock
                .as_ref()
                .map(|lock| held(Some(lock), self.base.as_ref())),
            ours,
            held(self.their_lock.as_ref(), Some(&self.theirs)),
        )
    }

    /// The base's `rwv.toml` as `path`'s declared branch is judged against:
    /// none where the merge of several bases leaves that branch unsettled.
    fn base_of_branch(&self, path: &RepoPath) -> Option<&Manifest> {
        self.base
            .as_ref()
            .filter(|_| self.unsettled.settles(&member_field(path, "branch")))
    }

    fn our_pin(&self, path: &RepoPath) -> Option<CommitId> {
        self.relocked
            .get(path)
            .cloned()
            .or_else(|| pin_of(self.our_lock.as_ref(), path))
    }

    /// The checkouts the landing records over `W`'s committed pins: an
    /// `owned` or `fork` member's, where it holds commits `T`'s pin lacks,
    /// or, for a member `T` does not list, commits beyond every pin `W` moved
    /// it off by name to reach the one it commits. Any other checkout brings
    /// nothing, and a `dependency` or `reference` member's pin moves only by
    /// name.
    fn relocks(
        &self,
        views: &crate::views::Views,
        ahead: &[CheckoutAhead],
        source_root: &Path,
        records: &Path,
        feature: &Range,
    ) -> anyhow::Result<Vec<Relock>> {
        let mut relocks = Vec::new();
        for ahead in ahead {
            let Some(entry) = self
                .ours
                .get_entry(&ahead.repo)
                .filter(|entry| matches!(entry.role, Role::Owned | Role::Fork))
            else {
                continue;
            };
            let settled = match self.their_pin(&ahead.repo) {
                Some(theirs) => vec![theirs],
                None if self.theirs.get_entry(&ahead.repo).is_some() => Vec::new(),
                None => crate::repin::moved_off(
                    project_vcs().as_ref(),
                    views,
                    records,
                    feature,
                    &ahead.repo,
                    &ahead.pin,
                )?,
            };
            let vcs = vcs_for(entry.vcs_type);
            let dir = source_root.join(ahead.repo.as_path());
            let reached = |pin: &CommitId| {
                views
                    .store_handle(&*vcs, &dir)
                    .and_then(|store| store.history().is_ancestor(&ahead.checkout, pin))
                    .unwrap_or(false)
            };
            if settled.iter().any(reached) {
                continue;
            }
            relocks.push(Relock {
                repo: ahead.repo.clone(),
                was: ahead.pin.clone(),
                now: ahead.checkout.clone(),
                commits: views
                    .store_handle(&*vcs, &dir)
                    .and_then(|store| {
                        store
                            .history()
                            .commits(&Range::beyond(&ahead.checkout, &ahead.pin))
                    })
                    .map(|commits| commits.len())
                    .ok(),
            });
        }
        Ok(relocks)
    }

    fn their_pin(&self, path: &RepoPath) -> Option<CommitId> {
        pin_of(self.their_lock.as_ref(), path)
    }

    fn base_pin(&self, path: &RepoPath) -> Option<CommitId> {
        pin_of(self.base_lock.as_ref(), path)
    }

    /// The branch the landed entry declares for `path`: `W`'s where `W`
    /// changed it since the merge base, or where that base cannot be read,
    /// else `T`'s.
    fn merged_declared(&self, path: &RepoPath) -> Option<String> {
        let declared = |m: &Manifest| {
            m.get_entry(path)
                .map(|e| e.branch.local_counterpart().as_str().to_owned())
        };
        let ours = declared(&self.ours);
        let unchanged_here = self
            .base_of_branch(path)
            .is_some_and(|base| declared(base) == ours);
        if unchanged_here {
            declared(&self.theirs).or(ours)
        } else {
            ours.or_else(|| declared(&self.theirs))
        }
    }

    /// What the lock merge makes of `path`'s pin: the pin it lands at, and
    /// what it could not settle by itself.
    fn merged_pin(
        &self,
        path: &RepoPath,
        reach: &dyn crate::lock_merge::Reach,
    ) -> Option<(CommitId, Option<crate::lock_merge::PinFinding>)> {
        let held = |pin: Option<CommitId>, manifest: Option<&Manifest>| {
            let mut held = Held::default();
            if let Some(pin) = pin {
                held.pins.insert(path.clone(), pin);
            }
            if let Some(entry) = manifest.and_then(|m| m.get_entry(path)) {
                held.declared.insert(
                    path.clone(),
                    entry.branch.local_counterpart().as_str().to_owned(),
                );
            }
            held
        };
        let first = held(self.our_pin(path), Some(&self.ours));
        let second = held(self.their_pin(path), Some(&self.theirs));
        let base = self
            .base_lock
            .as_ref()
            .map(|_| held(self.base_pin(path), self.base.as_ref()));
        let merged_declared: BTreeMap<RepoPath, String> = self
            .merged_declared(path)
            .map(|branch| (path.clone(), branch))
            .into_iter()
            .collect();
        let merged = crate::lock_merge::merge_pins(
            &crate::lock_merge::PinMerge {
                base: base.as_ref(),
                first: &first,
                second: &second,
                merged_declared: &merged_declared,
                member_merges: &BTreeMap::new(),
            },
            reach,
        );
        let pin = merged.pins.get(path)?.clone();
        Some((pin, merged.findings.into_iter().next()))
    }
}

/// Whether one commit of a member contains another, in one checkout of it.
struct CheckoutReach<'a> {
    vcs: &'a dyn Vcs,
    views: &'a crate::views::Views,
    dir: &'a Path,
}

impl crate::lock_merge::Reach for CheckoutReach<'_> {
    fn reaches(&self, _: &RepoPath, ancestor: &CommitId, of: &CommitId) -> Option<bool> {
        self.views
            .store_handle(self.vcs, self.dir)
            .and_then(|store| store.history().is_ancestor(ancestor, of))
            .ok()
    }
}

/// Whether `onto` is known to hold every pin of `pins`: a pin the reading
/// cannot place counts as not held.
fn holds_both(
    reach: &dyn crate::lock_merge::Reach,
    path: &RepoPath,
    onto: &CommitId,
    pins: [Option<&CommitId>; 2],
) -> bool {
    pins.iter()
        .all(|pin| pin.is_some_and(|pin| reach.reaches(path, pin, onto) == Some(true)))
}

fn pin_of(lock: Option<&LockFile>, path: &RepoPath) -> Option<CommitId> {
    lock.and_then(|lock| lock.get_entry(path))
        .map(|e| e.version.clone())
}

/// The line for a target whose `rwv.toml` at the tip the landing reads does
/// not parse.
pub(crate) fn unparseable_target(
    views: &crate::views::Views,
    landing: &Landing,
    vcs: &dyn Vcs,
    dir: &Path,
    label: &impl fmt::Display,
) -> anyhow::Result<Judged> {
    Ok(State::UnparseableProjectAt
        .of(label)
        .project_repo()
        .subject(format!(
            "'{}' at {}",
            landing.target,
            landing.target_tip.short()
        ))
        .listing(
            manifest_error_at(vcs, dir, &landing.target_tip)
                .into_iter()
                .collect::<Vec<_>>(),
        )
        .bind("<b>", &landing.target)
        .fixed_on_branch(&landing.target)
        .where_checked_out(
            vcs,
            views,
            dir,
            &landing.target.to_string(),
            &landing.project,
        )?
        .checkout(dir)
        .judge(vcs))
}

fn manifest_error_at(vcs: &dyn Vcs, dir: &Path, commit: &CommitId) -> Option<String> {
    let text = crate::vcs::text_at(vcs, dir, commit, Manifest::FILE_NAME)?;
    Manifest::at_commit(&text, dir, commit)
        .err()
        .map(|e| format!("{e:#}"))
}

/// The `rwv.toml` `commit` declares, read through the migration of what an
/// earlier release wrote, so a merge base naming the old keys is a base the
/// two sides are judged against, and the rewrite alone is no change of either.
pub(crate) fn manifest_at(vcs: &dyn Vcs, dir: &Path, commit: &CommitId) -> Option<Manifest> {
    Manifest::reads_at_commit(&crate::vcs::text_at(vcs, dir, commit, Manifest::FILE_NAME)?)
}

pub(crate) fn lock_at(
    vcs: &dyn Vcs,
    dir: &Path,
    commit: &CommitId,
) -> anyhow::Result<Option<LockFile>> {
    crate::lock::lock_held(
        crate::vcs::text_at(vcs, dir, commit, LockFile::FILE_NAME).as_deref(),
        dir,
        crate::lock::LockSite::Commit(commit),
    )
}

fn summaries(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    range: &Range,
) -> Result<Vec<CommitSummary>, VcsError> {
    Ok(views
        .store_handle(vcs, dir)?
        .history()
        .commits(range)?
        .into_iter()
        .map(CommitSummary::from)
        .collect())
}

fn holds_pin(vcs: &dyn Vcs, views: &crate::views::Views, dir: &Path, pin: &str) -> bool {
    views
        .handle(vcs, dir)
        .and_then(|checkout| checkout.resolve(&crate::vcs::Spelled::in_lock(pin)))
        .is_ok_and(|found| found.is_some())
}

fn refuse_unconverted(
    views: &crate::views::Views,
    vcs: &dyn Vcs,
    dir: &Path,
    repo: &impl std::fmt::Display,
    brought: &Range,
) -> anyhow::Result<()> {
    let store = views.store_handle(vcs, dir)?;
    store
        .refuse_unlandable(brought)
        .map_err(|e| crate::untokened!(Owed, "{repo}: {e:#}"))
}

/// Judge every refusal the landing owes beyond what [`resolve`] judged, and
/// plan each `owned` or `fork` member's receiving branch. Nothing moves.
pub fn judge(
    views: &crate::views::Views,
    landing: &Landing,
    one_run: Option<History>,
    source_root: &Path,
    source: &Source<'_>,
    report: &mut Report,
) -> anyhow::Result<Plan> {
    let vcs = project_vcs();
    let vcs = vcs.as_ref();
    let dir = project_dir(source_root, &landing.project);
    let label = project_rel_path(&landing.project);
    let head = views.head(vcs, &dir)?.id().clone();
    let Some(theirs) = manifest_at(vcs, &dir, &landing.target_tip) else {
        report.add(unparseable_target(views, landing, vcs, &dir, &label)?);
        return Ok(Plan::default());
    };
    let mut sides = Sides::read(
        vcs,
        views,
        &dir,
        Manifest::from_path(&dir.join(Manifest::FILE_NAME))?,
        &head,
        &landing.target_tip,
        theirs,
    )?;
    let mut one_run_takes = OneRunTakes::read(views, landing, vcs, &dir)?;
    if let Some(took_in) = rewritten_since_taken_in(
        views,
        landing,
        vcs,
        &dir,
        &RepoKey::Project,
        &head,
        &landing.target_tip,
    )? {
        report.add(
            State::PinOffLineage
                .of(&label)
                .project_repo()
                .checkout(&dir)
                .bind("<T>", &landing.target)
                .subject(took_in_off(
                    &took_in,
                    landing.target.as_str(),
                    &landing.target_tip,
                ))
                .bind_list("<syncing>", one_run_takes.syncing(landing))
                .by_verb("land")
                .last(&[Form::C22, Form::C11SetBranch])
                .judge(vcs),
        );
    } else {
        one_run_takes.judge(
            views,
            landing,
            &Repo {
                key: &RepoKey::Project,
                dir: &dir,
                vcs,
                head: &head,
                onto: &landing.target_tip,
            },
            || State::PinTakenForOneRun.of(&label).project_repo(),
            || State::PinOffLineage.of(&label).project_repo(),
            report,
        )?;
    }
    let relocks = sides.relocks(
        views,
        source.ahead,
        source_root,
        &dir,
        &Range::beyond(&head, &landing.target_tip),
    )?;
    for relock in &relocks {
        sides
            .relocked
            .insert(relock.repo.clone(), relock.now.clone());
    }
    let (base_held, our_held, their_held) = sides.held();
    let to_merge = PinsToMerge {
        root: source_root,
        manifest: &sides.ours,
        base: base_held,
        ours: our_held,
        theirs: their_held,
        other: landing.target.as_str(),
        verb: "land",
    };
    let (landed_changes, inapplicable) =
        judge_entry_changes(views, landing, &sides, source_root, source.typed, report)?;
    let off_alignment = judge_source_members(views, source_root, &landing.project, report)?;
    let target_aligner = landing
        .target_workspace
        .as_deref()
        .map(|workspace| {
            crate::alignment::Aligner::open(
                views,
                workspace,
                &landing.project,
                crate::alignment::Accounting::default(),
            )
        })
        .transpose()?;
    let as_mode = landing.target_mode;
    let mut plan = Plan {
        landed_changes,
        relocked: sides.relocked.clone(),
        relocks,
        ..Plan::default()
    };
    let syncing = one_run_takes.syncing(landing);
    let project_scoped = |state: State| {
        state
            .of(&label)
            .project_repo()
            .checkout(&dir)
            .bind_path("<records>", &dir)
            .bind("<T>", &landing.target)
            .bind_list("<syncing>", syncing.clone())
            .by_verb("land")
    };
    refuse_unconverted(
        views,
        vcs,
        &dir,
        &label,
        &Range::beyond(&head, &landing.target_tip),
    )?;
    let composing = Composing {
        recorded: sides.theirs.history,
        one_run,
        dir: &dir,
        vcs,
        head: &head,
        onto: &landing.target_tip,
    };
    if let Composed::By(how, merged) = composing.judge(views, project_scoped, false, report)? {
        if how == Integration::Merge {
            plan.merged.insert(RepoKey::Project);
        } else {
            plan.rewritten.push((RepoKey::Project, head.clone()));
        }
        if let Some(merge) = merged {
            plan.merged_ranges.push((RepoKey::Project, merge));
        }
    }
    let mut without_checkout = Vec::new();
    for (path, entry) in sides.ours.iter_entries() {
        let mdir = source_root.join(path.as_path());
        let mvcs = vcs_for(entry.vcs_type);
        if !mdir.exists() {
            let unlanded = unlanded_without_checkout(views, landing, &sides, path, entry, as_mode)?;
            without_checkout.extend(unlanded.map(|commit| (path, commit)));
            continue;
        }
        if !views.handle(&*mvcs, &mdir).is_ok() || off_alignment.contains(path) {
            continue;
        }
        let member = Member {
            path,
            entry,
            dir: &mdir,
            vcs: mvcs.as_ref(),
        };
        if sides.theirs.get_entry(path).is_none() {
            to_merge.judge_member(
                views,
                path,
                entry,
                &|_, entry, why| {
                    why == Why::Removed && !matches!(entry.role, Role::Owned | Role::Fork)
                },
                None,
                report,
            );
        }
        if sides.theirs.get_entry(path).is_none()
            && plan_added_member(views, landing, &sides, &member, as_mode, &mut plan)?
        {
            continue;
        }
        if !matches!(entry.role, Role::Owned | Role::Fork) {
            judge_carried_pin(
                views, landing, &sides, &to_merge, &member, &mut plan, report,
            )?;
            continue;
        }
        let judging = Judging {
            landing,
            sides: &sides,
            to_merge: &to_merge,
            target_aligner: target_aligner.as_ref(),
            as_mode,
            one_run,
        };
        judge_member(
            views,
            &judging,
            &member,
            &mut one_run_takes,
            &mut plan,
            report,
        )?;
    }
    if one_run_takes.into_its_target {
        plan.as_own = std::mem::take(&mut one_run_takes.as_own);
    }
    one_run_takes.refuse(views, landing, vcs, &dir, source.typed, report)?;
    plan_realigned(views, &sides, source_root, &mut plan)?;
    {
        let repos = crate::stack::Repos {
            root: source_root,
            primary: &landing.primary,
            project: &landing.project,
            manifest: &sides.ours,
        };
        let stack = crate::stack::walk(views, &repos, &landing.feature, &plan.rewritten, &[])?;
        crate::stack::judge(
            views,
            &stack,
            &repos,
            landing.target.as_str(),
            false,
            "land",
            None,
            report,
        )?;
    }
    if let Some(refused) = inapplicable {
        return Err(refused);
    }
    refuse_without_checkout(landing, &without_checkout)?;
    Ok(plan)
}

/// The commit `W` holds of `path`, a member it has no checkout of, that the
/// landing would leave out of the member's receiving branch: the pin `W`
/// moved, else the tip of `W`'s branch of an `owned` or `fork` member. Read in
/// the primary's clone, which holds both; where that is gone too, a pin `W`
/// moved cannot be told to be landed, and counts.
fn unlanded_without_checkout(
    views: &crate::views::Views,
    landing: &Landing,
    sides: &Sides,
    path: &RepoPath,
    entry: &RepoEntry,
    as_mode: Mode,
) -> anyhow::Result<Option<CommitId>> {
    use crate::push_branch::NewerOfBranchAndUpstream as Newer;
    let vcs = vcs_for(entry.vcs_type);
    let vcs = vcs.as_ref();
    let clone = landing.primary.join(path.as_path());
    let has_clone = views.handle(vcs, &clone).is_ok();
    let moves_branches = matches!(entry.role, Role::Owned | Role::Fork);

    let mut settled: Vec<CommitId> = [sides.their_pin(path), sides.base_pin(path)]
        .into_iter()
        .flatten()
        .collect();
    let mut held: Vec<CommitId> = sides.our_pin(path).into_iter().collect();
    if has_clone {
        let receiving = match moves_branches {
            true => crate::feature_sync::receiving_branch(
                path,
                landing.target.as_str(),
                Some(as_mode),
                &sides.ours,
                Some(&sides.theirs),
                sides.base_of_branch(path),
            ),
            false => sides.merged_declared(path).map(RawRefName::new),
        };
        if let Some(receiving) = receiving {
            let home = home_remote(views, entry, vcs, &clone);
            match crate::push_branch::newer_of_branch_and_upstream(
                vcs,
                views,
                &clone,
                &receiving,
                home.as_ref(),
            )? {
                Newer::Tip(tip) => settled.push(tip.id().clone()),
                Newer::Nowhere => {}
                Newer::Diverged {
                    local,
                    upstream_tip,
                    ..
                } => settled.extend([local.id().clone(), upstream_tip.id().clone()]),
            }
        }
        if moves_branches {
            let branch = RawRefName::new(landing.feature.as_str());
            let tip = views.store(vcs, &clone)?.resolved_tip(&branch);
            held.extend(tip.map(|tip| tip.id().clone()));
        }
    }
    let reached = |commit: &CommitId| {
        settled.contains(commit)
            || has_clone
                && settled.iter().any(|by| {
                    views
                        .store_handle(vcs, &clone)
                        .and_then(|store| store.history().is_ancestor(commit, by))
                        .unwrap_or(false)
                })
    };
    Ok(held.into_iter().find(|commit| !reached(commit)))
}

fn refuse_without_checkout(
    landing: &Landing,
    members: &[(&RepoPath, CommitId)],
) -> anyhow::Result<()> {
    if members.is_empty() {
        return Ok(());
    }
    let lines: Vec<String> = members
        .iter()
        .map(|(path, commit)| {
            format!(
                "{path}: it has no checkout in {}, and '{}' holds {} of it, which has not \
                 landed in '{}'",
                landing.source.display(),
                landing.feature,
                commit.short(),
                landing.target
            )
        })
        .collect();
    crate::refuse!(
        RefusalKind::WorkweaveDrift,
        "{}\n`{}` brings missing checkouts back; then land again",
        lines.join("\n"),
        crate::workspace::rwv_line(&landing.source, "update"),
    )
}

/// Each member the landing leaves on its branch whose pin `W` changed since
/// the merge base to one `T` does not hold: the pin `T` takes, and for an
/// `owned` or `fork` member the commits it holds beyond `T`'s pin.
fn plan_realigned(
    views: &crate::views::Views,
    sides: &Sides,
    source_root: &Path,
    plan: &mut Plan,
) -> anyhow::Result<()> {
    for (path, entry) in sides.ours.iter_entries() {
        if plan.receiving.contains_key(path) || sides.theirs.get_entry(path).is_none() {
            continue;
        }
        let Some(mine) = sides.our_pin(path) else {
            continue;
        };
        let theirs = pin_of(sides.their_lock.as_ref(), path);
        let base = pin_of(sides.base_lock.as_ref(), path);
        if base.as_ref() == Some(&mine) || theirs.as_ref() == Some(&mine) {
            continue;
        }
        let dir = source_root.join(path.as_path());
        let vcs = vcs_for(entry.vcs_type);
        if let Some(theirs) = theirs.as_ref().filter(|t| Some(*t) != base.as_ref()) {
            if views
                .store_handle(&*vcs, &dir)
                .and_then(|store| store.history().is_ancestor(&mine, theirs))
                .unwrap_or(false)
            {
                continue;
            }
        }
        plan.realigned.insert(path.clone());
        if let (Some(theirs), Role::Owned | Role::Fork) = (theirs, entry.role) {
            let reachable = holds_pin(vcs.as_ref(), views, &dir, theirs.as_str());
            if reachable
                && views
                    .store_handle(&*vcs, &dir)?
                    .history()
                    .is_ancestor(&theirs, &mine)?
            {
                let commits = summaries(vcs.as_ref(), views, &dir, &Range::beyond(&mine, &theirs))?;
                if !commits.is_empty() {
                    plan.beyond_pin.insert(path.clone(), commits);
                }
            }
        }
    }
    Ok(())
}

struct Member<'a> {
    path: &'a RepoPath,
    entry: &'a RepoEntry,
    dir: &'a Path,
    vcs: &'a dyn Vcs,
}

/// One field of a repo's entry the landing would change, as `T` holds it and
/// as `W` does.
#[derive(Debug, Clone)]
struct FieldChange {
    name: &'static str,
    theirs: String,
    ours: String,
}

impl FieldChange {
    fn line(&self) -> String {
        format!("{}: {} → {}", self.name, self.theirs, self.ours)
    }
}

/// What the landing would change in `T` for one repo: fields of its entry,
/// or, where `W` removed it, the whole entry `T` holds.
struct Changed {
    repo: RepoOperand,
    fields: Vec<FieldChange>,
    removed: Option<RepoEntry>,
}

impl Changed {
    fn lines(&self) -> Vec<String> {
        match &self.removed {
            Some(_) => vec!["removed".to_owned()],
            None => self.fields.iter().map(FieldChange::line).collect(),
        }
    }

    fn landed(&self) -> Vec<crate::op_state::LandingReport> {
        use crate::op_state::LandingReport;
        let repo = match &self.repo {
            RepoOperand::Project(_) => RepoKey::Project,
            RepoOperand::Member(path) => RepoKey::Member(path.clone()),
        };
        if self.removed.is_some() {
            return vec![LandingReport::EntryRemoved { repo }];
        }
        self.fields
            .iter()
            .map(|f| LandingReport::EntryChanged {
                repo: repo.clone(),
                field: f.name.to_owned(),
                was: f.theirs.clone(),
                now: f.ours.clone(),
            })
            .collect()
    }
}

/// How a `target` member changes refusal offers its way on: before the
/// landing starts, or while it is stopped and resumed by `--continue`.
#[derive(Clone, Copy)]
enum Route<'a> {
    Fresh {
        feature: &'a BranchName,
        candidates: &'a [String],
        consent: &'a [String],
        /// The landing's `rwv land` as typed.
        typed: &'a [String],
    },
    /// `resume`: the stopped landing's continue, spelled for its workspace.
    Resumed { resume: &'a str },
}

/// Each field of `ours` that differs from `theirs`.
fn changed_fields(theirs: &RepoEntry, ours: &RepoEntry) -> Vec<FieldChange> {
    let mut out = Vec::new();
    let mut field = |name: &'static str, theirs: String, ours: String| {
        if theirs != ours {
            out.push(FieldChange { name, theirs, ours });
        }
    };
    field(
        "type",
        format!("{:?}", theirs.vcs_type).to_lowercase(),
        format!("{:?}", ours.vcs_type).to_lowercase(),
    );
    field("url", theirs.url.to_string(), ours.url.to_string());
    field("role", theirs.role.to_string(), ours.role.to_string());
    field(
        "branch",
        theirs.branch.local_counterpart().as_str().to_owned(),
        ours.branch.local_counterpart().as_str().to_owned(),
    );
    field(
        "history",
        crate::set_history::spelled(theirs.history),
        crate::set_history::spelled(ours.history),
    );
    field(
        "recurse-submodules",
        bool::from(theirs.recurse_submodules).to_string(),
        bool::from(ours.recurse_submodules).to_string(),
    );
    out
}

/// The pin of a member the landing does not compose, as the lock merge lands
/// it, where that moves `T`'s pin to a commit that does not contain it. Pins
/// the merge cannot settle are not judged here: they refuse as unmerged.
fn backward_pin(
    views: &crate::views::Views,
    into: Option<(&str, Mode)>,
    sides: &Sides,
    path: &RepoPath,
    ours: &RepoEntry,
    source_root: &Path,
) -> Option<FieldChange> {
    let theirs = sides.their_pin(path)?;
    let mvcs = vcs_for(ours.vcs_type);
    let dir = source_root.join(path.as_path());
    if matches!(ours.role, Role::Owned | Role::Fork)
        && into.and_then(|into| composed(into, sides, path, ours, mvcs.as_ref(), views, &dir))
            != Some(false)
    {
        return None;
    }
    let reach = CheckoutReach {
        vcs: mvcs.as_ref(),
        views,
        dir: &dir,
    };
    let (landed, finding) = sides.merged_pin(path, &reach)?;
    if landed == theirs
        || matches!(
            finding,
            Some(crate::lock_merge::PinFinding::Unmerged { .. })
        )
    {
        return None;
    }
    let reaches = crate::lock_merge::Reach::reaches(&reach, path, &theirs, &landed);
    (reaches != Some(true)).then(|| FieldChange {
        name: "pin",
        theirs: theirs.short().to_owned(),
        ours: landed.short().to_owned(),
    })
}

/// Whether the landing composes an `owned` or `fork` member, or moves it
/// onto a branch it declares anew: its checkout holds work its receiving
/// branch lacks, or the receiving branch is not `T`'s. `None` where that
/// cannot be read.
fn composed(
    (target, mode): (&str, Mode),
    sides: &Sides,
    path: &RepoPath,
    ours: &RepoEntry,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
) -> Option<bool> {
    let theirs = sides.theirs.get_entry(path)?;
    if theirs.branch.local_counterpart() != ours.branch.local_counterpart() {
        return Some(true);
    }
    let receiving = crate::feature_sync::receiving_branch(
        path,
        target,
        Some(mode),
        &sides.ours,
        Some(&sides.theirs),
        sides.base_of_branch(path),
    )?;
    let crate::push_branch::NewerOfBranchAndUpstream::Tip(tip) =
        crate::push_branch::newer_of_branch_and_upstream(
            vcs,
            views,
            dir,
            &receiving,
            home_remote(views, ours, vcs, dir).as_ref(),
        )
        .ok()?
    else {
        return None;
    };
    let head = views.head(vcs, dir).ok()?;
    views
        .store_handle(vcs, dir)
        .and_then(|store| store.history().is_ancestor(head.id(), tip.id()))
        .ok()
        .map(|lands| !lands)
}

/// The changes the landing would make to `T`'s member entries and top-level
/// `history`: each field `W` changed since the merge base to a value `T` does
/// not hold, each member `W` removed, and each backward pin of a member the
/// landing does not compose, judged where `into` names the branch it lands
/// into and its mode. Where the merge base's `rwv.toml` cannot be read, every
/// difference counts as `W`'s, as does every difference in an entry the merge
/// of several bases leaves unsettled.
fn entry_changes(
    views: &crate::views::Views,
    project: &ProjectName,
    sides: &Sides,
    source_root: &Path,
    into: Option<(&str, Mode)>,
) -> Vec<Changed> {
    let mut changes: Vec<Changed> = Vec::new();
    let settled =
        |path: &RepoPath, field: &str| sides.unsettled.settles(&member_field(path, field));
    for (path, theirs) in sides.theirs.iter_entries() {
        let was = sides.base.as_ref().and_then(|b| b.get_entry(path));
        match sides.ours.get_entry(path) {
            Some(ours) => {
                let changed_here: Option<BTreeSet<&'static str>> =
                    was.map(|was| changed_fields(was, ours).iter().map(|f| f.name).collect());
                let mut fields: Vec<FieldChange> = changed_fields(theirs, ours)
                    .into_iter()
                    .filter(|f| {
                        !settled(path, f.name)
                            || changed_here.as_ref().is_none_or(|set| set.contains(f.name))
                    })
                    .collect();
                fields.extend(backward_pin(views, into, sides, path, ours, source_root));
                if !fields.is_empty() {
                    changes.push(Changed {
                        repo: RepoOperand::Member(path.clone()),
                        fields,
                        removed: None,
                    });
                }
            }
            None if sides.base.is_none()
                || was.is_some()
                || !sides.unsettled.settles(&member_entry(path)) =>
            {
                changes.push(Changed {
                    repo: RepoOperand::Member(path.clone()),
                    fields: Vec::new(),
                    removed: Some(theirs.clone()),
                })
            }
            None => {}
        }
    }
    let changed_here = !sides.unsettled.settles(&["history"])
        || sides
            .base
            .as_ref()
            .is_none_or(|base| base.history != sides.ours.history);
    if changed_here && sides.ours.history != sides.theirs.history {
        changes.push(Changed {
            repo: RepoOperand::Project(project.clone()),
            fields: vec![FieldChange {
                name: "history",
                theirs: crate::set_history::spelled(sides.theirs.history),
                ours: crate::set_history::spelled(sides.ours.history),
            }],
            removed: None,
        });
    }
    changes
}

/// The keys of `path`'s entry in `rwv.toml`.
fn member_entry(path: &RepoPath) -> [&str; 2] {
    ["repositories", path.as_str()]
}

/// The keys of `field` of `path`'s entry in `rwv.toml`.
fn member_field<'a>(path: &'a RepoPath, field: &'a str) -> [&'a str; 3] {
    ["repositories", path.as_str(), field]
}

/// The refusal of the names `--allow-member-change` gives that match none
/// of `changes`, where there are any.
fn inapplicable(named: &[RepoOperand], changes: &[Changed], target: &str) -> Option<anyhow::Error> {
    let unmatched: Vec<String> = named
        .iter()
        .filter(|named| !changes.iter().any(|c| &c.repo == *named))
        .map(ToString::to_string)
        .collect();
    (!unmatched.is_empty()).then(|| {
        crate::refusal::refusal(
            RefusalKind::InapplicableFlag,
            format!(
                "`--allow-member-change {}` names no change this landing makes to {target}'s \
                 entries",
                unmatched.join("`, `--allow-member-change ")
            ),
        )
    })
}

/// Judge [`entry_changes`] against the consent: a change
/// `--allow-member-change` names lands and every other one refuses. Returns
/// the changes that land and, where a name matches no change, its refusal,
/// for the caller to report once everything else is judged.
fn judge_entry_changes(
    views: &crate::views::Views,
    landing: &Landing,
    sides: &Sides,
    source_root: &Path,
    typed: &[String],
    report: &mut Report,
) -> anyhow::Result<(Vec<crate::op_state::LandingReport>, Option<anyhow::Error>)> {
    let vcs = project_vcs();
    let vcs = vcs.as_ref();
    let dir = project_dir(source_root, &landing.project);
    let label = project_rel_path(&landing.project);
    let changes = entry_changes(
        views,
        &landing.project,
        sides,
        source_root,
        Some((landing.target.as_str(), landing.target_mode)),
    );
    let refused = inapplicable(
        &landing.allow_member_change,
        &changes,
        landing.target.as_str(),
    );
    let (named, unnamed): (Vec<&Changed>, Vec<&Changed>) = changes
        .iter()
        .partition(|c| landing.allow_member_change.contains(&c.repo));
    if !unnamed.is_empty() {
        let consent: Vec<String> = changes.iter().map(|c| c.repo.to_string()).collect();
        let candidates =
            rebind_candidates(landing, sides, &unnamed, &dir, source_root, vcs, views)?;
        let route = Route::Fresh {
            feature: &landing.feature,
            candidates: &candidates,
            consent: &consent,
            typed,
        };
        for change in unnamed {
            report.add(judge_change(
                landing.target.as_str(),
                route,
                change,
                &label,
                &dir,
                vcs,
            ));
        }
    }
    Ok((named.iter().flat_map(|c| c.landed()).collect(), refused))
}

/// A landing stopped mid-operation and resumed by `--continue`, as its op
/// record holds it.
pub struct Resumed<'a> {
    pub project: &'a ProjectName,
    pub target: &'a str,
    pub target_tip: &'a CommitId,
    /// The consent the op recorded at its start.
    pub recorded: &'a [RepoOperand],
    /// The consent this `--continue` adds.
    pub added: &'a [RepoOperand],
    pub verb: crate::op_state::OpVerb,
}

/// Judge the source's `rwv.toml` as the stop's resolution left it against
/// `T`'s tip, under the consent recorded and added: the same changes and the
/// same refusal as at the landing's start. Pins are left to the relock, which
/// merges them from the tips the op recorded.
pub fn rejudge_resolved(
    views: &crate::views::Views,
    resumed: &Resumed<'_>,
    source_root: &Path,
) -> anyhow::Result<Rejudged> {
    let vcs = project_vcs();
    let vcs = vcs.as_ref();
    let dir = project_dir(source_root, resumed.project);
    let label = project_rel_path(resumed.project);
    let resume = crate::op_state::resume_command_at(resumed.verb, source_root);
    if !views
        .checkout(vcs, &dir)
        .map(|view| view.unresolved_paths())?
        .is_empty()
    {
        return Ok(Rejudged::Unresolved);
    }
    let head = views.head(vcs, &dir)?.id().clone();
    let Some(theirs) = manifest_at(vcs, &dir, resumed.target_tip) else {
        return Err(State::UnparseableProjectAt
            .of(&label)
            .project_repo()
            .subject(format!(
                "'{}' at {}",
                resumed.target,
                resumed.target_tip.short()
            ))
            .bind("<b>", resumed.target)
            .fixed_on_branch(resumed.target)
            .where_checked_out(vcs, views, &dir, resumed.target, resumed.project)?
            .checkout(&dir)
            .judge(vcs)
            .refused());
    };
    let base = MergeBase::of_manifest(vcs, views, &dir, &head, resumed.target_tip)?;
    let staged = views
        .handle(vcs, &dir)?
        .next_commit_version(Manifest::FILE_NAME)?;
    if staged.is_some()
        && staged == crate::project_merge::manifest_text_at(vcs, views, &dir, &head)
        && crate::project_merge::replayed_tip_differs(vcs, views, &dir, source_root)?.is_some()
    {
        return Ok(Rejudged::Deferred);
    }
    let ours = match staged {
        Some(staged) => match Manifest::in_checkout(&staged, &dir) {
            Ok(ours) => ours,
            Err(error)
                if crate::take_in::stopped_in(
                    &*views.checkout(vcs, &dir)?,
                    crate::vcs::StoppedKind::Merge,
                ) =>
            {
                return Err(crate::project_merge::unparseable_result(
                    vcs,
                    &label,
                    &dir,
                    (
                        &crate::op_state::resume_command(resumed.verb),
                        crate::project_merge::Produced::Merge,
                    ),
                    &error,
                ));
            }
            Err(_) => return Ok(Rejudged::Deferred),
        },
        None => return Ok(Rejudged::Deferred),
    };
    let sides = Sides {
        ours,
        theirs,
        base: base.as_ref().and_then(MergeBase::manifest),
        our_lock: None,
        their_lock: None,
        base_lock: None,
        unsettled: base
            .map(|base| base.unsettled().clone())
            .unwrap_or_default(),
        history: PinHistory::of(views, vcs, &dir, resumed.target_tip)?.since(&head),
        relocked: BTreeMap::new(),
    };
    let changes = entry_changes(views, resumed.project, &sides, source_root, None);
    if let Some(refused) = inapplicable(resumed.added, &changes, resumed.target) {
        return Err(refused);
    }
    let consented =
        |c: &&Changed| resumed.recorded.contains(&c.repo) || resumed.added.contains(&c.repo);
    let mut report = Report::default();
    for change in changes.iter().filter(|c| !consented(c)) {
        report.add(judge_change(
            resumed.target,
            Route::Resumed { resume: &resume },
            change,
            &label,
            &dir,
            vcs,
        ));
    }
    if !report.is_empty() {
        return Ok(Rejudged::Refused(report));
    }
    Ok(Rejudged::Lands(
        changes
            .iter()
            .filter(consented)
            .flat_map(|c| c.landed())
            .collect(),
    ))
}

/// What [`rejudge_resolved`] found.
pub enum Rejudged {
    /// The project repo still holds an unresolved conflict, which the resume
    /// itself stops on.
    Unresolved,
    /// No `rwv.toml` is recorded, or outside a merge the one recorded does
    /// not parse: the replay's own stop answers it, and the operation's
    /// result is judged once it is read.
    Deferred,
    /// Every change is consented to: those that land.
    Lands(Vec<crate::op_state::LandingReport>),
    /// A change no consent covers, judged.
    Refused(Report),
}

/// The live weave branches whose entries match `W`'s for every unnamed
/// change, and whose pin of a member it re-pins `W`'s pin contains, nearest
/// first: each a target `W` could land into unchanged.
fn rebind_candidates(
    landing: &Landing,
    sides: &Sides,
    unnamed: &[&Changed],
    dir: &Path,
    source_root: &Path,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
) -> anyhow::Result<Vec<String>> {
    let store = Store::open(vcs, views, dir)?;
    let view = store.view()?;
    let mut matching = Vec::new();
    for name in crate::branch::target_candidates(vcs, views, dir, &view, &landing.feature)? {
        if name == landing.target.as_str() {
            continue;
        }
        let Ok(Some(at)) = views
            .store(vcs, dir)
            .map(|view| view.resolved_tip(&RawRefName::new(name.clone())))
        else {
            continue;
        };
        let Some(theirs) = manifest_at(vcs, dir, at.id()) else {
            continue;
        };
        let their_lock = lock_at(vcs, dir, at.id())?;
        let pin_lands_forward = |path: &RepoPath, ours: &RepoEntry| {
            let (Some(there), Some(mine)) =
                (pin_of(their_lock.as_ref(), path), sides.our_pin(path))
            else {
                return true;
            };
            there == mine
                || vcs_for(ours.vcs_type)
                    .open_store(&source_root.join(path.as_path()))
                    .and_then(|store| store.history().is_ancestor(&there, &mine))
                    .unwrap_or(false)
        };
        let matches = unnamed.iter().all(|change| match &change.repo {
            RepoOperand::Project(_) => theirs.history == sides.ours.history,
            RepoOperand::Member(path) => {
                match (theirs.get_entry(path), sides.ours.get_entry(path)) {
                    (Some(there), Some(ours)) => {
                        changed_fields(there, ours).is_empty()
                            && (!change.fields.iter().any(|f| f.name == "pin")
                                || pin_lands_forward(path, ours))
                    }
                    (None, None) => true,
                    _ => false,
                }
            }
        });
        if matches {
            matching.push(name);
        }
    }
    Ok(matching)
}

/// The `target` member changes line for one repo: each changed field with
/// `T`'s value and `W`'s. Before the landing starts, then the rebind onto a
/// branch whose entries match `W`'s, the setter that keeps `T`'s value here,
/// and the consent that lands it; while it is stopped, the consent given to
/// `--continue`, and the abort that lets a fresh landing judge again.
fn judge_change(
    target: &str,
    route: Route<'_>,
    change: &Changed,
    label: &str,
    dir: &Path,
    vcs: &dyn Vcs,
) -> Judged {
    let (repo, subject) = match &change.repo {
        RepoOperand::Project(_) => (label.to_owned(), format!("{target}'s top-level history")),
        RepoOperand::Member(path) => (path.to_string(), format!("{target}'s entry")),
    };
    let mut lines = change.lines();
    let judging = State::TargetMemberChanges
        .of(&repo)
        .subject(subject)
        .bind("<m>", &change.repo)
        .checkout(dir)
        .by_verb("land");
    let (feature, candidates, consent, typed) = match route {
        Route::Fresh {
            feature,
            candidates,
            consent,
            typed,
        } => (feature, candidates, consent, typed),
        Route::Resumed { resume } => {
            return judging
                .bind_list("<resume>", resume.split_whitespace())
                .listing(lines)
                .only_forms(&[Form::C31Continue, Form::LostRace])
                .judge(vcs);
        }
    };
    let mut forms: Vec<Form> = Vec::new();
    let mut judging = judging
        .bind("<W>", feature)
        .bind_each("<changed>", consent)
        .bind_list("<landing>", without_consent(typed));
    if let Some(first) = candidates.first() {
        lines.push(format!(
            "--target candidates whose entries match: {}",
            candidates.join(", ")
        ));
        judging = judging.bind("<T>", first);
        forms.push(Form::C12Feature);
    }
    if let Some(entry) = &change.removed {
        judging = judging.bind("<url>", &entry.url).bind("<role>", entry.role);
        forms.push(Form::C11MemberAdd);
    }
    for field in &change.fields {
        let top = matches!(change.repo, RepoOperand::Project(_));
        let (form, key) = match (field.name, top, field.theirs.as_str()) {
            ("history", true, "unset") => (Form::C11UnsetTopHistory, "<h>"),
            ("history", true, _) => (Form::C11SetTopHistory, "<h>"),
            ("history", false, "unset") => (Form::C11UnsetHistory, "<h>"),
            ("history", false, _) => (Form::C11SetHistory, "<h>"),
            ("branch", _, _) => (Form::C11SetBranch, "<b>"),
            ("url", _, _) => (Form::C11SetUrl, "<url>"),
            ("role", _, _) => (Form::C11SetRole, "<role>"),
            ("recurse-submodules", _, _) => (Form::C11SetRecurseSubmodules, "<bool>"),
            ("pin", _, _) => (Form::C25, "<rev>"),
            _ => continue,
        };
        judging = judging.bind(key, &field.theirs);
        if matches!(form, Form::C11UnsetHistory | Form::C11UnsetTopHistory) {
            judging = judging.last(&[form]);
        }
        forms.push(form);
    }
    forms.push(Form::C31);
    judging.listing(lines).only_forms(&forms).judge(vcs)
}

/// `typed`, an `rwv land`, without the `--allow-member-change` it gave.
fn without_consent(typed: &[String]) -> Vec<&str> {
    let mut words = Vec::new();
    let mut each = typed.iter();
    while let Some(word) = each.next() {
        if word == "--allow-member-change" {
            each.next();
        } else {
            words.push(word.as_str());
        }
    }
    words
}

/// A member only `W` lists enters at `W`'s pin; where its receiving branch
/// exists nowhere, the landing creates it there. False for a member `W` added
/// since the merge base whose receiving branch exists: it is judged as one `T`
/// lists is, that branch reaching its pin or composed onto.
fn plan_added_member(
    views: &crate::views::Views,
    landing: &Landing,
    sides: &Sides,
    member: &Member<'_>,
    as_mode: Mode,
    plan: &mut Plan,
) -> anyhow::Result<bool> {
    let Member {
        path,
        entry,
        dir,
        vcs,
        ..
    } = *member;
    let Some(receiving) = crate::feature_sync::receiving_branch(
        path,
        landing.target.as_str(),
        Some(as_mode),
        &sides.ours,
        Some(&sides.theirs),
        sides.base_of_branch(path),
    ) else {
        return Ok(true);
    };
    let Some(pin) = sides.our_pin(path) else {
        return Ok(true);
    };
    let home = home_remote(views, entry, vcs, dir);
    if matches!(
        crate::push_branch::newer_of_branch_and_upstream(
            vcs,
            views,
            dir,
            &receiving,
            home.as_ref()
        )?,
        crate::push_branch::NewerOfBranchAndUpstream::Nowhere
    ) {
        let entering = views.store(vcs, dir)?.unpushed(&pin);
        refuse_unconverted(views, vcs, dir, path, &entering)?;
        plan.receiving.insert(
            path.clone(),
            Receiving {
                branch: receiving,
                tip: pin,
                moves: Moves::Enters,
                pinned: None,
            },
        );
        return Ok(true);
    }
    Ok(sides
        .base
        .as_ref()
        .is_some_and(|base| base.get_entry(path).is_some()))
}

fn home_remote(
    views: &crate::views::Views,
    entry: &RepoEntry,
    vcs: &dyn Vcs,
    dir: &Path,
) -> Option<crate::vcs::RemoteHandle> {
    crate::url_remote::present(vcs, views, dir, &entry.url)
        .ok()
        .flatten()
}

/// A `dependency` or `reference` member is never moved: the lock merge
/// takes `W`'s pin where `W` changed it since the merge base, which its
/// receiving branch must reach; both changed under one declared branch, the
/// pin containing the other; the two sides declaring it differently, the pin
/// of the side whose branch the merge keeps, listing what the other side's
/// pin added that the kept branch lacks.
fn judge_carried_pin(
    views: &crate::views::Views,
    landing: &Landing,
    sides: &Sides,
    to_merge: &PinsToMerge<'_>,
    member: &Member<'_>,
    plan: &mut Plan,
    report: &mut Report,
) -> anyhow::Result<()> {
    use crate::lock_merge::{Parent, PinFinding};
    let Member {
        path,
        entry,
        dir,
        vcs,
        ..
    } = *member;
    let Some(Merged {
        mine,
        landed,
        finding,
    }) = judge_unmerged_pin(views, sides, to_merge, member, None, report)?
    else {
        return Ok(());
    };
    let Some(receiving) = sides.merged_declared(path).map(RawRefName::new) else {
        return Ok(());
    };
    use crate::push_branch::NewerOfBranchAndUpstream as Newer;
    let tip = match crate::push_branch::newer_of_branch_and_upstream(
        vcs,
        views,
        dir,
        &receiving,
        home_remote(views, entry, vcs, dir).as_ref(),
    )? {
        Newer::Tip(tip) => tip.id().clone(),
        Newer::Nowhere => {
            if landed == mine {
                report.add(
                    State::PinNotOnDeclaredBranch
                        .of(path)
                        .member()
                        .checkout(dir)
                        .bind("<m>", path)
                        .bind("<b>", &receiving)
                        .bind("<T>", &landing.target)
                        .subject(format!(
                            "this feature pins {}, and '{receiving}' exists nowhere",
                            mine.short()
                        ))
                        .only_forms(&[Form::C19])
                        .by_verb("land")
                        .judge(vcs),
                );
            }
            return Ok(());
        }
        Newer::Diverged {
            local,
            upstream_tip,
            ..
        } => {
            let (ahead, behind) = views
                .store_handle(vcs, dir)
                .and_then(|store| store.history().ahead_behind(upstream_tip.id(), local.id()))
                .unwrap_or((0, 0));
            report.add(
                State::PushBranchDiverged
                    .of(path)
                    .member()
                    .checkout(dir)
                    .bind("<m>", path)
                    .bind("<repo>", path)
                    .subject(format!(
                        "'{receiving}', which its pin is judged against, and its upstream have \
                         diverged ({ahead} ahead, {behind} behind)"
                    ))
                    .by_verb("land")
                    .judge(vcs),
            );
            return Ok(());
        }
    };
    if let Some(PinFinding::DeclaredDiffer {
        kept,
        other_pin,
        base_pin,
        ..
    }) = &finding
    {
        let mut excluding = vec![tip.clone()];
        excluding.extend(base_pin.iter().cloned());
        let commits = summaries(
            vcs,
            views,
            dir,
            &Range {
                to: vec![other_pin.clone()],
                excluding,
                ..Range::default()
            },
        )?;
        if !commits.is_empty() {
            let declared = |m: &Manifest| {
                m.get_entry(path)
                    .map(|e| e.branch.local_counterpart().as_str().to_owned())
                    .unwrap_or_default()
            };
            let (was, feature_pin) = match kept {
                Parent::First => (declared(&sides.theirs), false),
                Parent::Second => (declared(&sides.ours), true),
            };
            plan.left_behind.push(LeftBehind {
                repo: RepoKey::Member(path.clone()),
                vcs_type: entry.vcs_type,
                was,
                now: receiving.as_str().to_owned(),
                feature_pin,
                commits,
                checkout: landing.aligns().map(|ws| ws.join(path.as_path())),
            });
        }
    }
    if landed == mine
        && !views
            .store_handle(vcs, dir)?
            .history()
            .is_ancestor(&mine, &tip)?
    {
        report.add(
            State::PinNotOnDeclaredBranch
                .of(path)
                .member()
                .checkout(dir)
                .bind("<m>", path)
                .bind("<b>", &receiving)
                .bind("<T>", &landing.target)
                .bind("<rev>", &tip)
                .subject(format!(
                    "this feature pins {}, which '{receiving}' ({}) does not reach",
                    mine.short(),
                    tip.short()
                ))
                .only_forms(&[Form::C19, Form::C25])
                .by_verb("land")
                .judge(vcs),
        );
    }
    Ok(())
}

/// A pin the feature changed, as the lock merge lands it.
struct Merged {
    mine: CommitId,
    landed: CommitId,
    finding: Option<crate::lock_merge::PinFinding>,
}

/// The lock merge of a member's pin the landing does not compose, where the
/// feature changed it: pins both sides changed under one declared branch,
/// neither containing the other, refuse, offering a pin at `onto` where it
/// holds both, else at `T`'s. `None` where the feature left the pin, or it
/// refused.
fn judge_unmerged_pin(
    views: &crate::views::Views,
    sides: &Sides,
    to_merge: &PinsToMerge<'_>,
    member: &Member<'_>,
    onto: Option<&CommitId>,
    report: &mut Report,
) -> anyhow::Result<Option<Merged>> {
    let Member {
        path,
        entry,
        dir,
        vcs,
    } = *member;
    let Some(mine) = sides.our_pin(path) else {
        return Ok(None);
    };
    if sides.base_pin(path).as_ref() == Some(&mine) {
        return Ok(None);
    }
    let reach = CheckoutReach { vcs, views, dir };
    let offered = onto.filter(|onto| {
        let theirs = sides.their_pin(path);
        holds_both(&reach, path, onto, [Some(&mine), theirs.as_ref()])
    });
    if to_merge.judge_member(
        views,
        path,
        entry,
        &|_, _, why| matches!(why, Why::TakenBack | Why::Apart | Why::Unseen),
        offered,
        report,
    ) {
        return Ok(None);
    }
    let reach = CheckoutReach { vcs, views, dir };
    let Some((landed, finding)) = sides.merged_pin(path, &reach) else {
        return Ok(None);
    };
    Ok(Some(Merged {
        mine,
        landed,
        finding,
    }))
}

/// What every member of one landing is judged against.
struct Judging<'a> {
    landing: &'a Landing,
    sides: &'a Sides,
    to_merge: &'a PinsToMerge<'a>,
    target_aligner: Option<&'a crate::alignment::Aligner>,
    as_mode: Mode,
    one_run: Option<History>,
}

/// Judge one `owned` or `fork` member and plan it: its receiving branch
/// (created where it exists nowhere), whether it follows that branch or is
/// composed onto it, the lineage rule when it moves, whether `U` reaches
/// `T`'s pin, and where `U` moves. A member `T` does not list is judged at
/// `W`'s pin: where its checkout is beyond that, `U` fast-forwards to the pin
/// or the landing refuses.
fn judge_member(
    views: &crate::views::Views,
    judging: &Judging<'_>,
    member: &Member<'_>,
    one_run_takes: &mut OneRunTakes,
    plan: &mut Plan,
    report: &mut Report,
) -> anyhow::Result<()> {
    let Judging {
        landing,
        sides,
        to_merge,
        target_aligner,
        as_mode,
        one_run,
    } = *judging;
    let Member {
        path,
        entry,
        dir,
        vcs,
    } = *member;
    if views.on(vcs, dir)?.attached().is_none() {
        return Ok(());
    }
    let their_entry = sides.theirs.get_entry(path);
    let Some(receiving) = crate::feature_sync::receiving_branch(
        path,
        landing.target.as_str(),
        Some(as_mode),
        &sides.ours,
        Some(&sides.theirs),
        sides.base_of_branch(path),
    ) else {
        return Ok(());
    };
    let declared_was = their_entry
        .filter(|_| as_mode == Mode::Declared)
        .map(|e| e.branch.local_counterpart().as_str().to_owned())
        .filter(|was| was != receiving.as_str());
    let declared_changed = declared_was.is_some();
    let checkout = views.head(vcs, dir)?.id().clone();
    let pinned = match their_entry {
        Some(_) => None,
        None => sides
            .our_pin(path)
            .filter(|pin| *pin != checkout && holds_pin(vcs, views, dir, pin.as_str())),
    };
    let head = pinned.clone().unwrap_or(checkout);
    let pin = pin_of(sides.their_lock.as_ref(), path);
    let store = views.store_handle(vcs, dir)?;
    let history = store.history();
    let lands_on = |tip: &CommitId| history.is_ancestor(&head, tip);
    use crate::push_branch::NewerOfBranchAndUpstream as Newer;
    let (tip, created) = match crate::push_branch::newer_of_branch_and_upstream(
        vcs,
        views,
        dir,
        &receiving,
        home_remote(views, entry, vcs, dir).as_ref(),
    )? {
        Newer::Tip(tip) => (tip.id().clone(), false),
        Newer::Nowhere => match pin.clone().or_else(|| sides.our_pin(path)) {
            Some(at) if holds_pin(vcs, views, dir, at.as_str()) => (at, true),
            _ => return Ok(()),
        },
        Newer::Diverged {
            local,
            upstream_tip,
            ..
        } => {
            if !declared_changed && lands_on(local.id())? && lands_on(upstream_tip.id())? {
                return Ok(());
            }
            let (ahead, behind) = views
                .store_handle(vcs, dir)
                .and_then(|store| store.history().ahead_behind(upstream_tip.id(), local.id()))
                .unwrap_or((0, 0));
            report.add(
                State::PushBranchDiverged
                    .of(path)
                    .member()
                    .checkout(dir)
                    .bind("<m>", path)
                    .bind("<repo>", path)
                    .subject(format!(
                        "'{receiving}', where it lands, and its upstream have diverged ({ahead} \
                         ahead, {behind} behind)"
                    ))
                    .by_verb("land")
                    .only_forms(&[Form::C2UpdateRemote])
                    .judge(vcs),
            );
            return Ok(());
        }
    };
    if let Some(was) = declared_was {
        if let Some(pin) = &pin {
            let commits = summaries(vcs, views, dir, &Range::beyond(pin, &tip))?;
            if !commits.is_empty() {
                plan.left_behind.push(LeftBehind {
                    repo: RepoKey::Member(path.clone()),
                    vcs_type: entry.vcs_type,
                    was,
                    now: receiving.as_str().to_owned(),
                    feature_pin: false,
                    commits,
                    checkout: landing.aligns().map(|ws| ws.join(path.as_path())),
                });
            }
        }
    }
    let new_work = if declared_changed {
        crate::lineage::new_work(
            vcs,
            views,
            dir,
            &head,
            Some(&tip),
            &one_run_takes
                .pins_beside(views, sides, member, &head, &tip)?
                .of_member(path),
        )?
    } else {
        Vec::new()
    };
    let follows = declared_changed && new_work.is_empty();
    let lands = lands_on(&tip)?;
    if lands && !declared_changed && !created {
        judge_unmerged_pin(views, sides, to_merge, member, Some(&tip), report)?;
        return Ok(());
    }
    let moved = !follows && !lands;
    let reachable_pin = pin
        .as_ref()
        .filter(|pin| holds_pin(vcs, views, dir, pin.as_str()));
    if let (Some(pin), false, true) = (reachable_pin, declared_changed, moved) {
        if history.is_ancestor(pin, &tip)? {
            plan.beyond_pin.insert(
                path.clone(),
                summaries(vcs, views, dir, &Range::beyond(&tip, pin))?,
            );
        } else {
            report.add(
                State::PinNotOnDeclaredBranch
                    .of(path)
                    .member()
                    .checkout(dir)
                    .bind("<m>", path)
                    .bind("<b>", &receiving)
                    .bind("<T>", &landing.target)
                    .subject(format!(
                        "'{}' pins {} for it, which '{receiving}' ({}) does not reach",
                        landing.target,
                        pin.short(),
                        tip.short()
                    ))
                    .by_verb("land")
                    .judge(vcs),
            );
        }
    }
    if moved {
        let judged = report.lines().len();
        judge_moved(
            views,
            landing,
            sides,
            member,
            &receiving,
            &head,
            &tip,
            one_run_takes,
            plan,
            report,
        )?;
        let asked = refuse_unconverted(views, vcs, dir, path, &Range::beyond(&head, &tip));
        let is_off_lineage = report.lines().len() > judged;
        if is_off_lineage && asked.is_err() {
            return Ok(());
        }
        asked?;
        let syncing = one_run_takes.syncing(landing);
        let scoped = |state: State| {
            state
                .of(path)
                .member()
                .checkout(dir)
                .bind("<m>", path)
                .bind(
                    "<records>",
                    project_dir(&landing.source, &landing.project).display(),
                )
                .bind("<T>", &landing.target)
                .bind_list("<syncing>", syncing.clone())
                .by_verb("land")
        };
        let composing = Composing {
            recorded: sides.theirs.history_for(path),
            one_run,
            dir,
            vcs,
            head: &head,
            onto: &tip,
        };
        if pinned.is_some() && !composing.fast_forwards(views)? {
            report.add(
                scoped(State::PinNotOnDeclaredBranch)
                    .subject(format!(
                        "this feature pins {}, behind its checkout, and '{receiving}' ({}) does \
                         not fast-forward to it",
                        head.short(),
                        tip.short()
                    ))
                    .only_forms(&[Form::C25, Form::C11SetBranchOther])
                    .judge(vcs),
            );
            return Ok(());
        }
        if let Composed::By(how, merged) = composing.judge(views, scoped, true, report)? {
            if how == Integration::Merge {
                plan.merged.insert(RepoKey::Member(path.clone()));
            } else {
                plan.rewritten
                    .push((RepoKey::Member(path.clone()), head.clone()));
            }
            if let Some(merge) = merged {
                plan.merged_ranges
                    .push((RepoKey::Member(path.clone()), merge));
            }
        }
    }
    if follows && head != tip {
        plan.rewritten
            .push((RepoKey::Member(path.clone()), head.clone()));
    }
    let moves = if follows {
        Moves::Follows { create: created }
    } else if created {
        Moves::AsRef { create: true }
    } else if declared_changed {
        match judge_unheld_receiving(views, landing, member, &receiving, report)? {
            Some(moves) => moves,
            None => return Ok(()),
        }
    } else {
        judge_receiving_checkout(
            views,
            landing,
            member,
            &receiving,
            target_aligner,
            their_entry.is_some(),
            report,
        )?
    };
    plan.receiving.insert(
        path.clone(),
        Receiving {
            branch: receiving,
            tip,
            moves,
            pinned,
        },
    );
    Ok(())
}

/// The lineage rule for a member the landing moves. The branch its work is
/// rebased off is the feature's own, which the Names rule has already refused
/// wherever a live weave branch declares it, so no protection is judged here.
#[allow(clippy::too_many_arguments)]
fn judge_moved(
    views: &crate::views::Views,
    landing: &Landing,
    sides: &Sides,
    member: &Member<'_>,
    receiving: &RawRefName,
    head: &CommitId,
    tip: &CommitId,
    one_run_takes: &mut OneRunTakes,
    plan: &mut Plan,
    report: &mut Report,
) -> anyhow::Result<()> {
    let Member { path, dir, vcs, .. } = *member;
    if let Some(took_in) = rewritten_since_taken_in(
        views,
        landing,
        vcs,
        dir,
        &RepoKey::Member(path.clone()),
        head,
        tip,
    )? {
        report.add(
            State::PinOffLineage
                .of(path)
                .member()
                .checkout(dir)
                .bind("<m>", path)
                .bind("<b>", receiving)
                .bind("<T>", &landing.target)
                .subject(took_in_off(&took_in, receiving.as_str(), tip))
                .bind_list("<syncing>", one_run_takes.syncing(landing))
                .by_verb("land")
                .last(&[Form::C22, Form::C11SetBranch])
                .judge(vcs),
        );
        return Ok(());
    }
    if one_run_takes.judge(
        views,
        landing,
        &Repo {
            key: &RepoKey::Member(path.clone()),
            dir,
            vcs,
            head,
            onto: tip,
        },
        || State::PinTakenForOneRun.of(path).member(),
        || State::PinOffLineage.of(path).member(),
        report,
    )? {
        return Ok(());
    }
    let history = one_run_takes.pins_beside(views, sides, member, head, tip)?;
    let judged = crate::lineage::judge_by_history(
        crate::vcs::project_vcs().as_ref(),
        &history,
        path,
        vcs,
        views,
        dir,
        head,
        tip,
    )?;
    match judged {
        Verdict::Passes { absent, .. } => {
            plan.absent_pins.extend(absent.into_iter().map(|absent| {
                crate::op_state::LandingReport::HistoryPinAbsent {
                    repo: RepoKey::Member(path.clone()),
                    lock: absent.lock,
                    pin: absent.pin,
                }
            }));
        }
        Verdict::Off { base } => {
            let mut judging = State::PinOffLineage
                .of(path)
                .member()
                .checkout(dir)
                .bind("<m>", path)
                .bind("<b>", receiving)
                .bind("<T>", &landing.target)
                .subject(format!(
                    "its base {} is not on '{receiving}' ({})",
                    base.short(),
                    tip.short()
                ))
                .bind_list("<syncing>", one_run_takes.syncing(landing))
                .by_verb("land");
            if let Some(fact) = crate::feature_sync::patch_fact(vcs, views, dir, head, tip) {
                judging = judging.fact(fact);
            }
            report.add(judging.judge(vcs));
        }
    }
    Ok(())
}

/// Whether the landing goes into the branch the source's record lands it into.
fn into_its_target(
    views: &crate::views::Views,
    landing: &Landing,
    project_vcs: &dyn Vcs,
    project_dir: &Path,
) -> anyhow::Result<bool> {
    let recorded = crate::alignment::recorded_target(
        project_vcs,
        views,
        project_dir,
        landing.feature.as_str(),
    )?;
    Ok(recorded.as_deref() == Some(landing.target.as_str()))
}

/// The commit the source's workspace recorded `repo` taking in from its
/// recorded target, when this landing goes there, where the receiving tip
/// `tip` no longer holds it and `head` holds
/// something `tip` lacks: the target was rewritten since, and what the source
/// holds below that commit is old copies of commits now landed anew.
fn rewritten_since_taken_in(
    views: &crate::views::Views,
    landing: &Landing,
    vcs: &dyn Vcs,
    dir: &Path,
    repo: &RepoKey,
    head: &CommitId,
    tip: &CommitId,
) -> anyhow::Result<Option<CommitId>> {
    let project_dir = project_dir(&landing.source, &landing.project);
    if !into_its_target(views, landing, project_vcs().as_ref(), &project_dir)? {
        return Ok(None);
    }
    let Some(took_in) = crate::alignment::took_in(
        project_vcs().as_ref(),
        views,
        &project_dir,
        landing.feature.as_str(),
    )?
    .remove(&crate::alignment::took_in_key(repo, &landing.project)) else {
        return Ok(None);
    };
    let store = views.store_handle(vcs, dir)?;
    let history = store.history();
    if history.is_ancestor(head, tip)? || history.is_ancestor(&took_in, tip)? {
        return Ok(None);
    }
    Ok(Some(took_in))
}

/// One repo's work at `head`, which the landing would move onto `onto`.
struct Repo<'a> {
    key: &'a RepoKey,
    dir: &'a Path,
    vcs: &'a dyn Vcs,
    head: &'a CommitId,
    onto: &'a CommitId,
}

/// The `rwv sync` that takes in `target`, the branch a landing goes into,
/// which is the one the source's record lands it into or is named for one run.
pub(crate) fn syncing(target: &str, into_its_target: bool) -> Vec<String> {
    let mut words = vec!["rwv".to_owned(), "sync".to_owned()];
    if !into_its_target {
        words.extend(["--target".to_owned(), target.to_owned()]);
    }
    words
}

/// The source's takes of other branches for one run, as the landing judges
/// each repo by them.
#[derive(Default)]
struct OneRunTakes {
    reading: Option<crate::one_run_take::Reading>,
    refusing: crate::one_run_take::Refusing,
    as_own: BTreeSet<String>,
    /// Whether the landing goes into the branch the source's record lands it
    /// into.
    into_its_target: bool,
}

impl OneRunTakes {
    fn read(
        views: &crate::views::Views,
        landing: &Landing,
        project_vcs: &dyn Vcs,
        dir: &Path,
    ) -> anyhow::Result<Self> {
        let takes =
            crate::one_run_take::held_by(project_vcs, views, dir, landing.feature.as_str())?;
        let stated = landing
            .one_run
            .as_ref()
            .map(|recorded| recorded.stated.clone())
            .unwrap_or_default();
        Ok(Self {
            reading: crate::one_run_take::Reading::of(
                &takes,
                &stated,
                project_vcs,
                views,
                dir,
                &landing.target_tip,
            )?,
            into_its_target: into_its_target(views, landing, project_vcs, dir)?,
            ..Self::default()
        })
    }

    fn syncing(&self, landing: &Landing) -> Vec<String> {
        syncing(landing.target.as_str(), self.into_its_target)
    }

    /// The pins of the target's history that bound `member`'s work, at `head`,
    /// beside the receiving tip `onto`.
    fn pins_beside<'s>(
        &self,
        views: &crate::views::Views,
        sides: &'s Sides,
        member: &Member<'_>,
        head: &CommitId,
        onto: &CommitId,
    ) -> anyhow::Result<std::borrow::Cow<'s, PinHistory>> {
        let Member { path, dir, vcs, .. } = *member;
        let own = match &self.reading {
            Some(reading) => reading.own_beside(path.as_str(), vcs, views, dir, head, onto)?,
            None => BTreeSet::new(),
        };
        Ok(sides.history.less(path, &own))
    }

    /// Whether they refuse `repo`. A take of a branch whose landing the target
    /// holds bounds the work's own commits, which only a sync carries, and is
    /// reported here; one of a branch whose landing it does not hold is work
    /// the target lacks, reported by [`OneRunTakes::refuse`].
    fn judge(
        &mut self,
        views: &crate::views::Views,
        landing: &Landing,
        repo: &Repo<'_>,
        taken: impl Fn() -> crate::diagnosis::Judging,
        off_lineage: impl Fn() -> crate::diagnosis::Judging,
        report: &mut Report,
    ) -> anyhow::Result<bool> {
        let Some(reading) = &self.reading else {
            return Ok(false);
        };
        let key = crate::alignment::took_in_key(repo.key, &landing.project);
        let label = RepoOperand::of(repo.key, &landing.project);
        self.as_own.extend(reading.moves_as_own(
            &key,
            repo.vcs,
            views,
            repo.dir,
            repo.head,
            (repo.onto, None),
        )?);
        match reading.standing(&key, repo.vcs, views, repo.dir, repo.head, repo.onto)? {
            crate::one_run_take::Standing::Clear => Ok(false),
            crate::one_run_take::Standing::Landed { base, shared } => {
                report.add(
                    off_lineage()
                        .checkout(repo.dir)
                        .bind("<m>", &label)
                        .bind("<T>", &landing.target)
                        .subject(format!(
                            "what it {shared} for one run, up to {}, is not on '{}' ({}): that \
                             landed there rewritten, and `rwv sync` carries only its own commits \
                             onto it",
                            base.short(),
                            landing.target,
                            repo.onto.short()
                        ))
                        .bind_list("<syncing>", self.syncing(landing))
                        .by_verb("land")
                        .last(&[Form::C22, Form::C11SetBranch])
                        .judge(repo.vcs),
                );
                Ok(true)
            }
            crate::one_run_take::Standing::Unlanded(unlanded) => {
                self.refusing
                    .add(|| taken().checkout(repo.dir).bind("<m>", &label), unlanded);
                Ok(true)
            }
        }
    }

    /// Report each repo refused over a take whose branch has not landed.
    fn refuse(
        self,
        views: &crate::views::Views,
        landing: &Landing,
        project_vcs: &dyn Vcs,
        dir: &Path,
        typed: &[String],
        report: &mut Report,
    ) -> anyhow::Result<()> {
        let stated = landing.one_run.iter().map(|recorded| &recorded.stated);
        let syncing = self.syncing(landing);
        self.refusing.judge(
            project_vcs,
            views,
            &crate::one_run_take::Run {
                verb: "land",
                project: &landing.project,
                project_dir: dir,
                onto: landing.target.as_str(),
                syncing: syncing
                    .into_iter()
                    .chain(stated.flat_map(crate::one_run_take::Stated::words))
                    .collect(),
                landing: Some(typed),
            },
            report,
        )
    }
}

fn took_in_off(took_in: &CommitId, receiving: &str, tip: &CommitId) -> String {
    format!(
        "what it took in, {}, is not on '{receiving}' ({}), which was rewritten since",
        took_in.short(),
        tip.short()
    )
}

/// One repo the landing composes: what the target records for it, the one-run
/// `--history`, and the source's tip against the receiving tip.
struct Composing<'a> {
    recorded: Option<History>,
    one_run: Option<History>,
    dir: &'a Path,
    vcs: &'a dyn Vcs,
    head: &'a CommitId,
    onto: &'a CommitId,
}

/// How a repo lands: by a fast-forward of its receiving branch, which reads no
/// setting where the source is behind the receiving tip (nothing lands) or
/// the receiving tip sits on the source's first-parent chain,
/// or composed first, with the merge its range holds where that makes a
/// rebasing setting merge. A source that holds the receiving tip only through
/// a merge's second parent lands by a merge commit under every setting, so
/// the receiving branch keeps its own first parents.
enum Composed {
    FastForward,
    By(Integration, Option<CommitId>),
}

impl Composing<'_> {
    fn fast_forwards(&self, views: &crate::views::Views) -> Result<bool, VcsError> {
        let store = views.store_handle(self.vcs, self.dir)?;
        let history = store.history();
        Ok(history.is_ancestor(self.head, self.onto)?
            || history.is_ancestor(self.onto, self.head)?
                && history
                    .commits(&Range {
                        to: vec![self.head.clone()],
                        first_parent: true,
                        ..Range::default()
                    })?
                    .iter()
                    .any(|c| c.id == *self.onto))
    }

    /// Judge how the repo lands by the history setting, adding its refusal
    /// where the setting is unset, contradicted, or `ff-only` and the landing
    /// is no fast-forward.
    fn judge(
        &self,
        views: &crate::views::Views,
        scoped: impl Fn(State) -> crate::diagnosis::Judging,
        member: bool,
        report: &mut Report,
    ) -> anyhow::Result<Composed> {
        let Composing {
            recorded,
            one_run,
            dir,
            vcs,
            head,
            onto,
        } = *self;
        if let Some(judged) =
            crate::set_history::contradicted(recorded, one_run, member, &scoped, vcs, views)
        {
            report.add(judged);
            return Ok(Composed::FastForward);
        }
        if self.fast_forwards(views)? {
            return Ok(Composed::FastForward);
        }
        let contained = views
            .store_handle(vcs, dir)?
            .history()
            .is_ancestor(onto, head)?;
        let history =
            match crate::set_history::governing(recorded, one_run, member, &scoped, vcs, views) {
                Ok(history) => history,
                Err(unsettled) => {
                    unsettled.into_report(report)?;
                    return Ok(Composed::FastForward);
                }
            };
        if contained {
            return Ok(match history {
                History::Merge => Composed::By(Integration::Merge, None),
                History::Linear | History::FfOnly => Composed::By(
                    Integration::Merge,
                    crate::set_history::merge_in_range(vcs, views, dir, head, onto)?,
                ),
            });
        }
        if history == History::FfOnly {
            report.add(
                scoped(State::HistoryNotFastForward)
                    .subject(format!(
                        "the target records ff-only, and its tip {} is not an ancestor of this \
                         branch's {}",
                        onto.short(),
                        head.short()
                    ))
                    .judge(vcs),
            );
            return Ok(Composed::FastForward);
        }
        let in_range = crate::set_history::merge_in_range(vcs, views, dir, head, onto)?;
        let (how, merged) = crate::set_history::integration(history, in_range);
        Ok(Composed::By(how, merged))
    }
}

/// A receiving branch the landing's declared-branch change names moves as a
/// ref, so no checkout may hold it: one that does refuses. Whether it moves.
fn judge_unheld_receiving(
    views: &crate::views::Views,
    landing: &Landing,
    member: &Member<'_>,
    receiving: &RawRefName,
    report: &mut Report,
) -> anyhow::Result<Option<Moves>> {
    let Member { dir, vcs, .. } = *member;
    let holding = views.store(vcs, dir).map(|view| view.holders(receiving))?;
    if holding.is_empty() {
        return Ok(Some(Moves::AsRef { create: false }));
    }
    judge_in_place(views, landing, member, &holding, report)
}

/// `U` checked out outside both of the landing's workspaces fast-forwards in
/// place, in that checkout, where it is a member checkout of the primary or
/// of a recorded workweave, whichever project that workspace presents, and
/// is clean. A checkout of `U` anywhere else refuses.
fn judge_in_place(
    views: &crate::views::Views,
    landing: &Landing,
    member: &Member<'_>,
    holding: &[PathBuf],
    report: &mut Report,
) -> anyhow::Result<Option<Moves>> {
    let Member { path, dir, vcs, .. } = *member;
    if let [checkout] = holding {
        if let Some(workspace) = in_place_workspace(landing, path, checkout)? {
            return Ok(Some(Moves::InPlace { workspace }));
        }
    }
    let recorded = crate::sync::recorded_workweaves_sharing(
        &landing.primary,
        &landing.source,
        &landing.project,
    )?;
    for checkout in holding {
        report.add(crate::sync::judge_checkout(
            vcs, views, path, checkout, dir, &recorded, None,
        ));
    }
    Ok(None)
}

/// The workspace whose checkout of `path` is `checkout`: the primary or a
/// recorded workweave, neither the source nor `T`'s.
fn in_place_workspace(
    landing: &Landing,
    path: &RepoPath,
    checkout: &Path,
) -> anyhow::Result<Option<PathBuf>> {
    let at = crate::path_spelling::CanonicalPath::of(checkout);
    let is = |ws: &Path| crate::path_spelling::CanonicalPath::of(&ws.join(path.as_path())) == at;
    if is(&landing.source) || landing.target_workspace.as_deref().is_some_and(is) {
        return Ok(None);
    }
    if is(&landing.primary) {
        return Ok(Some(landing.primary.clone()));
    }
    Ok(crate::sync::recorded_workweaves_sharing(
        &landing.primary,
        &landing.source,
        &landing.project,
    )?
    .into_iter()
    .map(|(_, root)| root.as_path().to_path_buf())
    .find(|root| is(root)))
}

/// `U` fast-forwards where `T`'s workspace has it checked out: that member
/// must sit on `U` there, unless the project that workspace presents, not
/// `T`'s, shares the member: that checkout is the other project's, and `U`
/// moves as a ref, or in place where a checkout holds it. Checked out in a third workspace, it fast-forwards
/// in place there. Where `T`'s upstream declares `U` in place of the branch the
/// member sits on there, aligned for `T`'s own entries, `U` is checked out
/// nowhere and moves as a ref, and aligning `T`'s workspace takes it. A
/// member `T` does not list has no alignment of `T`'s there to judge: off
/// `U`, `U` moves as a ref the same way.
fn judge_receiving_checkout(
    views: &crate::views::Views,
    landing: &Landing,
    member: &Member<'_>,
    receiving: &RawRefName,
    target_aligner: Option<&crate::alignment::Aligner>,
    listed: bool,
    report: &mut Report,
) -> anyhow::Result<Moves> {
    let Member {
        path, entry, vcs, ..
    } = *member;
    let (Some(target_workspace), Some(target_aligner)) =
        (landing.target_workspace.as_deref(), target_aligner)
    else {
        return Ok(
            judge_unheld_receiving(views, landing, member, receiving, report)?
                .unwrap_or(Moves::InCheckout),
        );
    };
    let there = target_workspace.join(path.as_path());
    if !views.handle(vcs, &there).is_ok() {
        return Ok(Moves::InCheckout);
    }
    let sits_on = match views.on(vcs, &there)?.attached() {
        Some(on) if on.as_str() == receiving.as_str() => {
            return Ok(Moves::InCheckout);
        }
        Some(on) => Some(on.to_string()),
        None => None,
    };
    if crate::shared_members::held_by_presented(views, target_workspace, &landing.project)
        .contains(path)
    {
        return Ok(
            judge_unheld_receiving(views, landing, member, receiving, report)?
                .unwrap_or(Moves::InCheckout),
        );
    }
    let own = crate::path_spelling::CanonicalPath::of(&there);
    let elsewhere: Vec<PathBuf> = views
        .store(vcs, &there)
        .map(|view| view.holders(receiving))?
        .into_iter()
        .filter(|c| crate::path_spelling::CanonicalPath::of(c) != own)
        .collect();
    if !elsewhere.is_empty() {
        return Ok(judge_in_place(views, landing, member, &elsewhere, report)?
            .unwrap_or(Moves::InCheckout));
    }
    if !listed {
        return Ok(Moves::AsRef { create: false });
    }
    let checked = crate::alignment::Member {
        path,
        entry,
        dir: &there,
        vcs,
    };
    let target_project = project_dir(target_workspace, &landing.project);
    let lock = crate::lock::lock_held(
        LockFile::path_in(&target_project)
            .read_to_string()
            .ok()
            .as_deref(),
        &target_project,
        crate::lock::LockSite::Checkout,
    )?;
    let planned = target_aligner.plan(views, &checked, lock.as_ref())?;
    match target_aligner.refusal_in(views, &checked, &planned, path, Some(target_workspace))? {
        Some(off) => report.add(off),
        None if sits_on.is_some()
            && Manifest::from_path(&target_project.join(Manifest::FILE_NAME))
                .ok()
                .and_then(|m| m.get_entry(path).cloned())
                .map(|declared| declared.branch.local_counterpart().as_str().to_owned())
                == sits_on =>
        {
            return Ok(Moves::AsRef { create: false });
        }
        None => report.add(
            State::AlignmentUnaligned
                .of(path)
                .member()
                .checkout(&there)
                .subject(format!(
                    "not on '{receiving}', which this lands into, in {}'s workspace",
                    landing.target
                ))
                .elsewhere(target_workspace)
                .by_verb("land")
                .judge(vcs),
        ),
    }
    Ok(Moves::InCheckout)
}

/// What an abort's restore leaves of the branches around a branch it
/// deletes: the checkouts it moves, the branches it moves as refs, and the
/// tips it moves both to.
#[derive(Default)]
pub(crate) struct RestoredTips {
    pub(crate) checkouts: Vec<PathBuf>,
    pub(crate) branches: Vec<RawRefName>,
    pub(crate) to: Vec<CommitId>,
}

/// Whether an undo of created branches deletes them, or judges whether it
/// would, with the branches standing as the restore leaves them.
#[derive(Clone, Copy)]
pub(crate) enum Undo<'a> {
    Judge(&'a RestoredTips),
    Delete,
}

/// Delete each branch in `created` that sits where it was created, abort's
/// restore having put back one the op moved, and that another branch reaches,
/// newest first; or judge each as `how` says, a branch the restore puts back
/// judged as it will stand. `dir_of` names a checkout of the member's store,
/// and the checkouts in `freed`, which the caller switches off first, do not
/// hold a branch. Returns those left, each with why.
pub(crate) fn undo_created(
    views: &crate::views::Views,
    dir_of: impl Fn(&RepoPath) -> Option<(PathBuf, Box<dyn Vcs>)>,
    created: &[CreatedRef],
    freed: &[PathBuf],
    how: Undo<'_>,
) -> Vec<(RepoKey, String, String)> {
    let mut left = Vec::new();
    for made in created.iter().rev() {
        let RepoKey::Member(path) = &made.repo else {
            continue;
        };
        let branch = RawRefName::new(made.branch.clone());
        let undone = match dir_of(path) {
            Some((dir, vcs)) => undo_one(vcs.as_ref(), views, &dir, &branch, &made.at, freed, how),
            None => Err("no checkout of its repo is left to reach it from".to_owned()),
        };
        if let Err(why) = undone {
            left.push((made.repo.clone(), made.branch.clone(), why));
        }
    }
    left
}

fn undo_one(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    branch: &RawRefName,
    at: &CommitId,
    freed: &[PathBuf],
    how: Undo<'_>,
) -> Result<(), String> {
    let tip = views
        .store(vcs, dir)
        .map(|view| view.resolved_tip(branch))
        .map_err(|e| format!("{e:#}"))?;
    let held: Vec<PathBuf> = views
        .store(vcs, dir)
        .map(|view| view.holders(branch))
        .map_err(|e| format!("{e:#}"))?
        .into_iter()
        .filter(|held| {
            let held = crate::path_spelling::CanonicalPath::of(held);
            !freed
                .iter()
                .any(|freed| crate::path_spelling::CanonicalPath::of(freed) == held)
        })
        .collect();
    match tip {
        None => return Ok(()),
        Some(_) if !held.is_empty() => {
            return Err(format!(
                "it is checked out at {}",
                held.iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        }
        Some(tip)
            if tip.id() != at
                && matches!(how, Undo::Judge(restored) if restored.branches.contains(branch)) => {}
        Some(tip) if tip.id() != at => {
            return Err(format!(
                "it moved to {} since the op created it at {}",
                tip.id().short(),
                at.short()
            ))
        }
        Some(_) => {}
    }
    if let Undo::Judge(restored) = how {
        return reached_once_restored(vcs, views, dir, branch, at, restored);
    }
    let others: Vec<ResolvedRevisionId> = views
        .store(vcs, dir)
        .map(|view| view.branch_tips())
        .map_err(|e| format!("{e:#}"))?
        .into_iter()
        .filter(|other| other.label != branch.as_str())
        .map(|other| other.tip)
        .collect();
    let proof = DestroyProof::landed(vcs, dir, Site::Local, branch, &others)
        .map_err(|e: VcsError| format!("{e:#}"))?
        .ok_or_else(|| "no other branch reaches it".to_owned())?;
    crate::vcs::destroy(vcs, proof)
        .map(drop)
        .map_err(|e| format!("{e:#}"))
}

fn reached_once_restored(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    branch: &RawRefName,
    at: &CommitId,
    restored: &RestoredTips,
) -> Result<(), String> {
    let moved = |other: &RawRefName| {
        restored.branches.contains(other)
            || views
                .store(vcs, dir)
                .map(|view| view.holders(other))
                .is_ok_and(|held| {
                    held.iter().any(|held| {
                        let held = crate::path_spelling::CanonicalPath::of(held);
                        restored
                            .checkouts
                            .iter()
                            .any(|dir| crate::path_spelling::CanonicalPath::of(dir) == held)
                    })
                })
    };
    let others: Vec<CommitId> = views
        .store(vcs, dir)
        .map(|view| view.branch_tips())
        .map_err(|e| format!("{e:#}"))?
        .into_iter()
        .filter(|other| other.label != branch.as_str())
        .filter(|other| !moved(&RawRefName::new(other.label.clone())))
        .map(|other| other.tip.id().clone())
        .chain(restored.to.iter().cloned())
        .collect();
    let reached = views
        .store_handle(vcs, dir)
        .and_then(|store| {
            let held: Vec<CommitId> = store.history().held(&others)?.into_iter().collect();
            store.history().contained(std::slice::from_ref(at), &held)
        })
        .is_ok_and(|contained| !contained.is_empty());
    if reached {
        Ok(())
    } else {
        Err("no other branch reaches it once abort has put back what it moves".to_owned())
    }
}

/// What taking `branch` from `before` in to its upstream's `upstream` brings:
/// the upstream's commits, each pin its lock changed (backward where the new
/// one does not descend from the old, read in the clones under `primary`),
/// and each member entry its `rwv.toml` changed.
pub(crate) fn upstream_taken_in(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    primary: &Path,
    branch: &str,
    before: &CommitId,
    upstream: &CommitId,
) -> anyhow::Result<crate::op_state::LandingReport> {
    use crate::op_state::{EntryTakenIn, PinTakenIn};
    use crate::pull::EntryChange;
    let commits = summaries(vcs, views, dir, &Range::beyond(upstream, before))?;
    let (was_lock, now_lock) = (lock_at(vcs, dir, before)?, lock_at(vcs, dir, upstream)?);
    let version = |lock: &Option<LockFile>, path: &RepoPath| {
        lock.as_ref()
            .and_then(|l| l.get_entry(path))
            .map(|e| e.version.as_str().to_owned())
    };
    let (was_manifest, now_manifest) = (
        manifest_at(vcs, dir, before),
        manifest_at(vcs, dir, upstream),
    );
    let entry = |manifest: &Option<Manifest>, path: &RepoPath| {
        manifest.as_ref().and_then(|m| m.get_entry(path)).cloned()
    };
    let paths: std::collections::BTreeSet<RepoPath> = [&was_lock, &now_lock]
        .into_iter()
        .flatten()
        .flat_map(|l| l.iter_repo_paths().cloned().collect::<Vec<_>>())
        .chain(
            [&was_manifest, &now_manifest]
                .into_iter()
                .flatten()
                .flat_map(|m| m.iter_repo_paths().cloned().collect::<Vec<_>>()),
        )
        .collect();
    let mut pins = Vec::new();
    let mut entries = Vec::new();
    for path in paths {
        let (was, now) = (version(&was_lock, &path), version(&now_lock, &path));
        if was != now {
            let backward = match (&was, &now, entry(&now_manifest, &path)) {
                (Some(was), Some(now), Some(e)) => {
                    let mvcs = vcs_for(e.vcs_type);
                    let mdir = primary.join(path.as_path());
                    let resolve = |pin: &str| {
                        views.handle(&*mvcs, &mdir).and_then(|checkout| {
                            checkout.resolve(&crate::vcs::Spelled::in_lock(pin))
                        })
                    };
                    match (resolve(was), resolve(now)) {
                        (Ok(Some(was)), Ok(Some(now))) => !views
                            .store_handle(&*mvcs, &mdir)?
                            .history()
                            .is_ancestor(&was, &now)?,
                        _ => false,
                    }
                }
                _ => false,
            };
            pins.push(PinTakenIn {
                repo: RepoKey::Member(path.clone()),
                was,
                now,
                backward,
            });
        }
        let (change, fields) = match (entry(&was_manifest, &path), entry(&now_manifest, &path)) {
            (None, Some(_)) => (EntryChange::Added, Vec::new()),
            (Some(_), None) => (EntryChange::Removed, Vec::new()),
            (Some(was), Some(now)) => {
                let fields = crate::pull::differing_fields(&was, &now);
                if fields.is_empty() {
                    continue;
                }
                (EntryChange::Changed, fields)
            }
            (None, None) => continue,
        };
        entries.push(EntryTakenIn {
            repo: RepoKey::Member(path),
            change,
            fields,
        });
    }
    Ok(crate::op_state::LandingReport::TakenIn {
        branch: branch.to_owned(),
        from: before.clone(),
        to: upstream.clone(),
        commits,
        pins,
        entries,
    })
}

#[cfg(test)]
mod entry_changes_tests;

#[cfg(test)]
mod undo_created_tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = crate::git::git_command_in_test()
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn a_created_branch_no_branch_reaches_once_restored_is_judged_before_anything_moves() {
        let views = &crate::views::Views::new();
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["config", "user.email", "t@t"]);
        git(dir, &["config", "user.name", "T"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "base"]);
        let base = CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap();
        git(dir, &["switch", "-q", "-c", "feature"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "op"]);
        let made = CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap();
        git(dir, &["branch", "made"]);
        git(dir, &["switch", "-q", "main"]);
        let path = RepoPath::new("m").unwrap();
        let created = [CreatedRef {
            repo: RepoKey::Member(path.clone()),
            branch: "made".to_owned(),
            at: made,
        }];
        let judge = |restored: &RestoredTips| {
            undo_created(
                views,
                |_| Some((dir.to_path_buf(), crate::git::git_vcs())),
                &created,
                &[],
                Undo::Judge(restored),
            )
        };
        assert!(judge(&RestoredTips::default()).is_empty());
        let left = judge(&RestoredTips {
            checkouts: Vec::new(),
            branches: vec![RawRefName::new("feature".to_owned())],
            to: vec![base],
        });
        assert_eq!(left.len(), 1, "{left:?}");
        assert!(left[0].2.contains("no other branch reaches it"), "{left:?}");
        assert_eq!(git(dir, &["rev-parse", "made"]), created[0].at.as_str());
    }
}

#[cfg(test)]
mod holds_both_tests {
    use super::*;
    use crate::lock_merge::Reach;

    struct Knows(Option<bool>);

    impl Reach for Knows {
        fn reaches(&self, _: &RepoPath, _: &CommitId, _: &CommitId) -> Option<bool> {
            self.0
        }
    }

    fn commit(n: u8) -> CommitId {
        CommitId::parse(&format!("{n:02x}").repeat(20)).unwrap()
    }

    fn held(knows: Option<bool>) -> bool {
        let (a, b, onto) = (commit(1), commit(2), commit(3));
        holds_both(
            &Knows(knows),
            &RepoPath::new("github/a/a").unwrap(),
            &onto,
            [Some(&a), Some(&b)],
        )
    }

    #[test]
    fn a_tip_is_offered_only_where_both_pins_are_known_to_reach_it() {
        assert!(held(Some(true)));
        assert!(!held(Some(false)));
        assert!(!held(None));
    }

    #[test]
    fn a_missing_pin_is_not_held() {
        let a = commit(1);
        assert!(!holds_both(
            &Knows(Some(true)),
            &RepoPath::new("github/a/a").unwrap(),
            &commit(3),
            [Some(&a), None],
        ));
    }
}

#[cfg(test)]
mod several_bases_tests {
    use super::*;
    use std::process::Stdio;

    const ROLES: [&str; 4] = ["owned", "fork", "dependency", "reference"];
    const BRANCHES: [&str; 3] = ["main", "dev", "rel"];
    const HISTORIES: [Option<&str>; 3] = [None, Some("linear"), Some("merge")];
    const MEMBERS: usize = 3;

    #[derive(Clone, PartialEq)]
    struct Entries {
        history: usize,
        members: [Option<(usize, usize)>; MEMBERS],
    }

    impl Entries {
        fn text(&self) -> String {
            let mut text = String::new();
            if let Some(history) = HISTORIES[self.history] {
                text.push_str(&format!("history = \"{history}\"\n"));
            }
            for (n, member) in self.members.iter().enumerate() {
                if let Some((role, branch)) = member {
                    text.push_str(&format!(
                        "\n[repositories.\"local/m{n}\"]\ntype = \"git\"\nurl = \
                         \"https://example.com/m{n}.git\"\nbranch = \"{}\"\nrole = \"{}\"\n",
                        BRANCHES[*branch], ROLES[*role]
                    ));
                }
            }
            text
        }
    }

    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    struct Repo {
        dir: tempfile::TempDir,
        made: usize,
    }

    impl Repo {
        fn new() -> Self {
            let dir = crate::tempdir().unwrap();
            let repo = Self { dir, made: 0 };
            repo.git(&["init", "-q", "-b", "main"], None);
            repo
        }

        fn path(&self) -> &Path {
            self.dir.path()
        }

        fn git(&self, args: &[&str], input: Option<&str>) -> String {
            let mut child = crate::git::git_command_in_test()
                .args(["-c", "user.name=T", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(self.path())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("run git");
            if let Some(input) = input {
                use std::io::Write;
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(input.as_bytes())
                    .unwrap();
            }
            drop(child.stdin.take());
            let out = child.wait_with_output().unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        }

        fn commit(
            &mut self,
            parents: &[(&CommitId, &Entries)],
            entries: &Entries,
        ) -> (CommitId, Entries) {
            let blob = self.git(&["hash-object", "-w", "--stdin"], Some(&entries.text()));
            let tree = self.git(
                &["mktree"],
                Some(&format!("100644 blob {blob}\t{}\n", Manifest::FILE_NAME)),
            );
            self.made += 1;
            let message = format!("c{}", self.made);
            let mut args = vec!["commit-tree".to_owned(), tree];
            for (parent, _) in parents {
                args.push("-p".to_owned());
                args.push(parent.as_str().to_owned());
            }
            args.extend(["-m".to_owned(), message]);
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let id = CommitId::parse(&self.git(&args, None)).unwrap();
            (id, entries.clone())
        }

        fn edited(
            &mut self,
            rng: &mut Rng,
            from: &(CommitId, Entries),
            edits: usize,
        ) -> (CommitId, Entries) {
            let mut at = from.clone();
            for _ in 0..edits {
                let mut entries = at.1.clone();
                let n = rng.below(MEMBERS);
                match rng.below(5) {
                    0 => entries.history = rng.below(HISTORIES.len()),
                    1 if n == MEMBERS - 1 => {
                        entries.members[n] = match entries.members[n] {
                            Some(_) => None,
                            None => Some((rng.below(ROLES.len()), rng.below(BRANCHES.len()))),
                        }
                    }
                    2 => {
                        if let Some((_, branch)) = &mut entries.members[n] {
                            *branch = rng.below(BRANCHES.len());
                        }
                    }
                    _ => {
                        if let Some((role, _)) = &mut entries.members[n] {
                            *role = rng.below(ROLES.len());
                        }
                    }
                }
                at = self.commit(&[(&at.0, &at.1)], &entries);
            }
            at
        }

        fn merged(
            &mut self,
            rng: &mut Rng,
            parents: &[&(CommitId, Entries)],
        ) -> (CommitId, Entries) {
            let pick = |rng: &mut Rng| &parents[rng.below(parents.len())].1;
            let mut entries = pick(rng).clone();
            entries.history = pick(rng).history;
            for n in 0..MEMBERS {
                entries.members[n] = pick(rng).members[n].map(|_| {
                    let holding: Vec<(usize, usize)> =
                        parents.iter().filter_map(|p| p.1.members[n]).collect();
                    (
                        holding[rng.below(holding.len())].0,
                        holding[rng.below(holding.len())].1,
                    )
                });
            }
            let parents: Vec<(&CommitId, &Entries)> =
                parents.iter().map(|p| (&p.0, &p.1)).collect();
            self.commit(&parents, &entries)
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Shape {
        OneBase,
        TwoBases,
        ThreeBases,
        TwoBasesOverTwo,
    }

    /// A feature `W` and its target `T` of `shape`, and how many merge bases
    /// they have.
    fn history(
        repo: &mut Repo,
        rng: &mut Rng,
        shape: Shape,
    ) -> ((CommitId, Entries), (CommitId, Entries), usize) {
        let start = Entries {
            history: rng.below(HISTORIES.len()),
            members: std::array::from_fn(|_| {
                Some((rng.below(ROLES.len()), rng.below(BRANCHES.len())))
            }),
        };
        let root = repo.commit(&[], &start);
        let line = |repo: &mut Repo, rng: &mut Rng, from: &(CommitId, Entries)| {
            let edits = 1 + rng.below(2);
            repo.edited(rng, from, edits)
        };
        let (ours, theirs, bases) = match shape {
            Shape::OneBase => (line(repo, rng, &root), line(repo, rng, &root), 1),
            Shape::TwoBases | Shape::TwoBasesOverTwo => {
                let (a, b) = match shape {
                    Shape::TwoBases => (line(repo, rng, &root), line(repo, rng, &root)),
                    _ => {
                        let (a0, b0) = (line(repo, rng, &root), line(repo, rng, &root));
                        let a = repo.merged(rng, &[&a0, &b0]);
                        let b = repo.merged(rng, &[&b0, &a0]);
                        (line(repo, rng, &a), line(repo, rng, &b))
                    }
                };
                (repo.merged(rng, &[&a, &b]), repo.merged(rng, &[&b, &a]), 2)
            }
            Shape::ThreeBases => {
                let (a, b, c) = (
                    line(repo, rng, &root),
                    line(repo, rng, &root),
                    line(repo, rng, &root),
                );
                (
                    repo.merged(rng, &[&a, &b, &c]),
                    repo.merged(rng, &[&c, &a, &b]),
                    3,
                )
            }
        };
        let (edits_ours, edits_theirs) = (rng.below(3), rng.below(3));
        (
            repo.edited(rng, &ours, edits_ours),
            repo.edited(rng, &theirs, edits_theirs),
            bases,
        )
    }

    fn named(changes: &[Changed]) -> BTreeSet<String> {
        changes
            .iter()
            .flat_map(|change| {
                let repo = change.repo.to_string();
                let mut names: Vec<String> = change
                    .fields
                    .iter()
                    .map(|field| format!("{repo} {}", field.name))
                    .collect();
                if change.removed.is_some() {
                    names.push(format!("{repo} removed"));
                }
                names
            })
            .collect()
    }

    /// What `landed` changes of `theirs`, named as [`named`] names them.
    fn landed_changes(
        project: &ProjectName,
        theirs: &Manifest,
        landed: &Manifest,
    ) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for (path, entry) in theirs.iter_entries() {
            match landed.get_entry(path) {
                Some(now) => names.extend(
                    changed_fields(entry, now)
                        .iter()
                        .map(|field| format!("{path} {}", field.name)),
                ),
                None => {
                    names.insert(format!("{path} removed"));
                }
            }
        }
        if landed.history != theirs.history {
            names.insert(format!("{} history", RepoOperand::Project(project.clone())));
        }
        names
    }

    fn manifest(entries: &Entries) -> Manifest {
        Manifest::from_toml_str(&entries.text()).unwrap()
    }

    /// Histories of each shape whose `rwv.toml` the VCS merges with no
    /// conflict: the entries the landing asks about are exactly those the
    /// VCS's merge changes on the target, and the text merge agrees with the
    /// merge of the values. The judgment against the first merge base alone
    /// misses some, so the histories reach the case.
    #[test]
    fn a_landing_asks_about_exactly_what_it_changes_with_one_two_or_three_merge_bases() {
        let views = &crate::views::Views::new();
        let vcs = crate::git::git_vcs();
        let vcs = vcs.as_ref();
        let project = ProjectName::new("p").unwrap();
        let mut repo = Repo::new();
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let mut tally: BTreeMap<String, [usize; 3]> = BTreeMap::new();
        for shape in [
            Shape::OneBase,
            Shape::TwoBases,
            Shape::ThreeBases,
            Shape::TwoBasesOverTwo,
        ] {
            for _ in 0..24 {
                let (w, t, bases) = history(&mut repo, &mut rng, shape);
                let dir = repo.path().to_path_buf();
                let store = views.store_handle(vcs, &dir).unwrap();
                let found = store.history().merge_bases(&w.0, &t.0).unwrap();
                assert_eq!(found.len(), bases, "{shape:?}");
                let merge = store
                    .history()
                    .merge(
                        &t.0,
                        &w.0,
                        &crate::vcs::DerivedContentPolicy::keep_incoming(w.0.clone()),
                    )
                    .unwrap();
                let counts = tally.entry(format!("{shape:?}")).or_default();
                if !merge.conflicts.is_empty() {
                    continue;
                }
                counts[0] += 1;
                let text = store
                    .history()
                    .text(&merge.tree, Manifest::FILE_NAME)
                    .unwrap()
                    .unwrap();
                let landed = Manifest::from_toml_str(&text).unwrap();
                let (ours, theirs) = (manifest(&w.1), manifest(&t.1));
                let changed = landed_changes(&project, &theirs, &landed);
                let sides = Sides::read(vcs, views, &dir, ours.clone(), &w.0, &t.0, theirs.clone())
                    .unwrap();
                let asked = named(&entry_changes(views, &project, &sides, &dir, None));
                assert_eq!(
                    asked,
                    changed,
                    "{shape:?}\n--- W\n{}\n--- T\n{}\n--- landed\n{text}",
                    w.1.text(),
                    t.1.text()
                );
                let checked =
                    crate::manifest_conflict::sides_to_check(vcs, views, &dir, &t.0, &w.0).unwrap();
                assert!(checked.base.is_some());
                assert!(
                    !crate::manifest_conflict::text_merge_differs(&checked, &text).unwrap(),
                    "{shape:?}\n--- W\n{}\n--- T\n{}\n--- landed\n{text}",
                    w.1.text(),
                    t.1.text()
                );
                if !changed.is_empty() {
                    counts[1] += 1;
                }
                let first_only = Sides {
                    base: manifest_at(vcs, &dir, &found[0]),
                    unsettled: Unsettled::default(),
                    ..Sides::read(vcs, views, &dir, ours, &w.0, &t.0, theirs).unwrap()
                };
                if named(&entry_changes(views, &project, &first_only, &dir, None)) != changed {
                    counts[2] += 1;
                }
            }
        }
        eprintln!("clean merges, changing the target, misjudged by the first base: {tally:?}");
        for (shape, [clean, changing, misjudged]) in &tally {
            assert!(*clean >= 5 && *changing >= 3, "{shape}: {tally:?}");
            if shape != "OneBase" {
                assert!(*misjudged >= 1, "{shape}: {tally:?}");
            } else {
                assert_eq!(*misjudged, 0, "{tally:?}");
            }
        }
    }

    /// The two bases set `m0`'s role apart, so the VCS's merge of the two
    /// tips stops on it: a resolution keeping `W`'s role is asked about,
    /// though one base holds it, and one keeping `T`'s is not.
    #[test]
    fn a_resolution_of_an_entry_the_bases_leave_unsettled_is_asked_about() {
        let views = &crate::views::Views::new();
        let vcs = crate::git::git_vcs();
        let vcs = vcs.as_ref();
        let project = ProjectName::new("p").unwrap();
        let mut repo = Repo::new();
        let start = Entries {
            history: 0,
            members: [Some((0, 0)), Some((0, 0)), None],
        };
        let with_role = |role: usize| Entries {
            members: [Some((role, 0)), Some((0, 0)), None],
            ..start.clone()
        };
        let root = repo.commit(&[], &start);
        let a = repo.commit(&[(&root.0, &root.1)], &with_role(1));
        let b = repo.commit(&[(&root.0, &root.1)], &with_role(2));
        let w = repo.commit(&[(&a.0, &a.1), (&b.0, &b.1)], &with_role(1));
        let t = repo.commit(&[(&b.0, &b.1), (&a.0, &a.1)], &with_role(2));
        let dir = repo.path().to_path_buf();
        let base = crate::merge_base::MergeBase::of(vcs, views, &dir, &w.0, &t.0)
            .unwrap()
            .unwrap();
        assert!(!base
            .unsettled()
            .settles(&["repositories", "local/m0", "role"]));
        assert!(base
            .unsettled()
            .settles(&["repositories", "local/m1", "role"]));
        let merge = views
            .store_handle(vcs, &dir)
            .unwrap()
            .history()
            .merge(
                &t.0,
                &w.0,
                &crate::vcs::DerivedContentPolicy::keep_incoming(w.0.clone()),
            )
            .unwrap();
        assert_eq!(merge.conflicts, vec![Manifest::FILE_NAME.to_owned()]);
        let asked = |resolved: &Entries| {
            let sides = Sides::read(
                vcs,
                views,
                &dir,
                manifest(resolved),
                &w.0,
                &t.0,
                manifest(&t.1),
            )
            .unwrap();
            named(&entry_changes(views, &project, &sides, &dir, None))
        };
        assert_eq!(
            asked(&with_role(1)),
            BTreeSet::from(["local/m0 role".to_owned()])
        );
        assert!(asked(&with_role(2)).is_empty());
    }
}
