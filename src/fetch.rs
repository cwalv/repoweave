//! `rwv fetch` — the pruning fetch of every remote of every repo.
//!
//! It brings remote branches and tags into each repo's object store, drops
//! the remote-tracking branches a remote no longer has, and reports what
//! moved. No local branch, no checkout and no lock moves: `rwv update` and
//! `rwv pull` are the verbs that act on what it brought.

use crate::diagnosis::Judged;
use crate::fetch_claim::FetchClaim;
use crate::manifest::{Manifest, ProjectName};
use crate::member_selection::MemberSelection;
use crate::parallel::{run_in_parallel, OutputMode};
use crate::refusal::RefusalKind;
use crate::vcs::{project_vcs, vcs_for, AbsentRemote, PruningFetch, Tags, Vcs};
use crate::workspace::{project_dir, Checkout, Resolution, WorkspaceContext};
use anyhow::Context;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Schema URL embedded in `rwv fetch --json` output. Pins to the committed
/// artifact under `docs/reference/schemas/fetch.json`.
pub const FETCH_SCHEMA_URL: &str = crate::schema_url::schema_url!("fetch");

/// How a remote-tracking branch moved, as `rwv fetch --json` spells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum BranchMoveKind {
    /// The remote has the branch and the repo had no record of it.
    Created,
    /// The new tip descends from the old one.
    Advanced,
    /// The new tip does not descend from the old one. The old tip is kept as
    /// the branch's superseded tip.
    Rewritten,
    /// The remote no longer has the branch.
    Pruned,
}

/// One remote-tracking branch a fetch moved.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BranchMoveOutput {
    /// The branch, qualified by its remote (`origin/main`).
    pub branch: String,
    #[serde(rename = "move")]
    pub kind: BranchMoveKind,
    /// The tip before the fetch. Absent for a `created` branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The tip after the fetch. Absent for a `pruned` branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

impl BranchMoveOutput {
    /// Each remote copy `effect` moved, against where `before` held it; a
    /// copy whose new tip does not descend from its old one was rewritten.
    fn of(
        before: &crate::vcs::StoreView,
        effect: &crate::vcs::Effect,
        history: &dyn crate::vcs::History,
    ) -> Vec<Self> {
        let mut moved = Vec::new();
        let mut walk = vec![effect];
        while let Some(effect) = walk.pop() {
            match effect {
                crate::vcs::Effect::Many(all) => walk.extend(all.iter()),
                crate::vcs::Effect::Copies { remote, copies } => {
                    let held = before.remote(remote).map(|facts| &facts.copies);
                    for (branch, to) in copies {
                        let from = held.and_then(|copies| copies.get(branch));
                        let kind = match (from, to) {
                            (None, Some(_)) => BranchMoveKind::Created,
                            (Some(_), None) => BranchMoveKind::Pruned,
                            (Some(from), Some(to))
                                if history.is_ancestor(from, to).unwrap_or(false) =>
                            {
                                BranchMoveKind::Advanced
                            }
                            (Some(_), Some(_)) => BranchMoveKind::Rewritten,
                            (None, None) => continue,
                        };
                        moved.push(Self {
                            branch: format!("{remote}/{branch}"),
                            kind,
                            from: from.map(ToString::to_string),
                            to: to.as_ref().map(ToString::to_string),
                        });
                    }
                }
                _ => {}
            }
        }
        moved.sort_by(|a, b| a.branch.cmp(&b.branch));
        moved
    }

    fn line(&self) -> String {
        let short = |tip: &Option<String>| {
            tip.as_deref()
                .map(|t| crate::vcs::short_revision(t).to_owned())
                .unwrap_or_default()
        };
        match self.kind {
            BranchMoveKind::Created => format!("{} created at {}", self.branch, short(&self.to)),
            BranchMoveKind::Advanced => {
                format!("{} {}..{}", self.branch, short(&self.from), short(&self.to))
            }
            BranchMoveKind::Rewritten => format!(
                "{} rewritten {}..{} (the previous tip is kept as superseded)",
                self.branch,
                short(&self.from),
                short(&self.to)
            ),
            BranchMoveKind::Pruned => {
                format!("{} pruned (was {})", self.branch, short(&self.from))
            }
        }
    }
}

/// How a repo's fetch ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FetchStatus {
    /// Every remote answered.
    Fetched,
    /// A remote could not be completed, the cause named in `message`. Later
    /// verbs read the repo's remote-tracking branches as last fetched.
    Unconfirmed,
    /// The repo was not fetched, the reason named in `message`.
    Skipped,
}

/// One repo's record in `rwv fetch --json`.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct FetchedRepoOutput {
    /// The repo's path: a member's manifest path, or `projects/<name>` for the
    /// project repo.
    pub path: String,
    pub absolute_path: crate::path_spelling::WirePath,
    pub status: FetchStatus,
    /// Each remote-tracking branch that moved, by branch.
    pub moved: Vec<BranchMoveOutput>,
    /// Each tag the remote moved to another commit, and whether the fetch
    /// took it.
    pub moved_tags: Vec<TagMoveOutput>,
    /// The cause of an `unconfirmed` fetch, or the reason for a `skipped` one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Each commit some live lock pins that no remote-tracking branch of this
    /// repo reaches after the fetch (`pin` off remote), with the locks that
    /// hold it and the choices that apply in this workspace.
    pub pins_off_remote: Vec<crate::diagnosis::JudgedOutput>,
    /// The refusal token of an `unconfirmed` repo whose cause is a refusal,
    /// resolvable with `rwv explain <token>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
}

/// Top-level envelope for `rwv fetch --json`.
///
/// Shape: `{ "$schema": "<url>", "repos": [<FetchedRepoOutput>, ...] }`.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct FetchJsonOutput {
    #[serde(rename = "$schema")]
    pub schema: String,
    /// The repos sorted by path: the project repo first, then the members.
    pub repos: Vec<FetchedRepoOutput>,
    /// Resolved workspace coordinates (weave root, optional workweave
    /// identity, project). Absent when no project is resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
}

impl FetchJsonOutput {
    fn print(&self) -> anyhow::Result<()> {
        let out = serde_json::to_string_pretty(self).context("failed to serialize fetch output")?;
        outln!("{out}");
        Ok(())
    }
}

/// Fetch every remote of the repo at `dir` under the claim on its object
/// store, recording each superseded tip, and report what moved. It leaves every
/// tag as it is. `add` is the url remote the repo lacks, added first under the
/// same claim.
pub(crate) fn pruning_fetch(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    add: Option<&AbsentRemote>,
) -> anyhow::Result<Fetched> {
    fetch_adding(vcs, views, dir, add, Tags::Left)
}

fn fetch_adding(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    add: Option<&AbsentRemote>,
    tags: Tags,
) -> anyhow::Result<Fetched> {
    FetchClaim::hold(vcs, views, dir, |claim| {
        views.waited_over(&[dir.to_path_buf()]);
        if let Some(absent) = add {
            views.store_write(vcs, dir, |store, _| store.add_remote(absent))?;
        }
        fetch_under(claim, vcs, views, dir, None, tags, None)
    })
}

/// The commits the live locks of the weave enclosing `dir` pin, each with
/// the locks that hold it. A repo no weave encloses is pinned by nothing.
fn pinned_commits(
    views: &crate::views::Views,
    dir: &Path,
) -> anyhow::Result<BTreeMap<crate::vcs::CommitId, Vec<String>>> {
    let mut held: BTreeMap<crate::vcs::CommitId, Vec<String>> = BTreeMap::new();
    let Some(weave) =
        crate::workspace::enclosing_weaves(dir, crate::workspace::WeaveSearch::AbovePath).next()
    else {
        return Ok(held);
    };
    for pin in crate::pins::live_pins(views, weave)?
        .into_values()
        .flatten()
    {
        let by = held.entry(pin.commit).or_default();
        if !by.contains(&pin.held_by) {
            by.push(pin.held_by);
        }
    }
    Ok(held)
}

/// Take each tag a remote moved that no live lock pins at the commit the
/// repo holds it at; the others stay where they are.
fn settle_moved_tags(
    claim: &FetchClaim,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    moved: Vec<crate::vcs::MovedTag>,
) -> anyhow::Result<Vec<TagMoveOutput>> {
    if moved.is_empty() {
        return Ok(Vec::new());
    }
    let pinned = pinned_commits(views, dir)?;
    let mut reports = Vec::new();
    let mut taking = Vec::new();
    for tag in moved {
        let held_by = crate::vcs::CommitId::parse(&tag.from)
            .ok()
            .and_then(|from| pinned.get(&from).cloned())
            .unwrap_or_default();
        if held_by.is_empty() {
            taking.push(tag.clone());
        }
        reports.push(TagMoveOutput {
            tag: tag.tag,
            from: tag.from,
            to: Some(tag.to),
            restore_point: None,
            outcome: if held_by.is_empty() {
                TagMoveKind::Taken
            } else {
                TagMoveKind::Held
            },
            held_by,
        });
    }
    if !taking.is_empty() {
        let kept = views.store_write(vcs, dir, |store, _| store.take_tags(claim, &taking))?;
        let taken = |report: &&mut TagMoveOutput| report.outcome == TagMoveKind::Taken;
        for report in reports.iter_mut().filter(taken) {
            report.restore_point = kept.get(&report.tag).map(|kept| kept.name.to_string());
        }
    }
    Ok(reports)
}

fn fetch_under(
    claim: &FetchClaim,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    only: Option<&[crate::vcs::RemoteHandle]>,
    tags: Tags,
    pruned: Option<&crate::vcs::RawRefName>,
) -> anyhow::Result<Fetched> {
    let before = views.store(vcs, dir)?;
    let (mut fetch, effect) = views.store_write(vcs, dir, |store, _| {
        let (fetch, effect) = store.fetch(claim, only, tags, pruned)?;
        Ok(((fetch, effect.clone()), effect))
    })?;
    for gone in &fetch.branches_gone {
        eprintln!("rwv: {}: {}", dir.display(), branch_gone(gone));
    }
    let pruned = std::mem::take(&mut fetch.pruned_tags);
    let mut tags = settle_moved_tags(
        claim,
        vcs,
        views,
        dir,
        std::mem::take(&mut fetch.moved_tags),
    )?;
    tags.extend(pruned.into_iter().map(TagMoveOutput::pruned));
    let history = views.store_handle(vcs, dir)?;
    let moved = BranchMoveOutput::of(&before, &effect, history.history());
    Ok(Fetched { fetch, moved, tags })
}

fn branch_gone(gone: &crate::vcs::BranchGone) -> String {
    let short = |id: &str| crate::vcs::short_revision(id).to_owned();
    let was = short(&gone.was);
    let became = match &gone.now {
        None => format!("is gone (was {was}): the remote lacks it"),
        Some(now) => format!(
            "moved from {was} to {}: the remote has it there",
            short(now)
        ),
    };
    format!(
        "branch {} {became}, and a fetch line in this repo's git settings writes every ref",
        gone.branch
    )
}

/// A pruning fetch, each remote copy it moved, and what became of each tag
/// its remote moved.
pub(crate) struct Fetched {
    pub(crate) fetch: PruningFetch,
    moved: Vec<BranchMoveOutput>,
    pub(crate) tags: Vec<TagMoveOutput>,
}

/// What a fetch did with a tag its remote moved or lacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TagMoveKind {
    /// No live lock pins the commit the repo held the tag at, so the tag now
    /// reads what the remote has.
    Taken,
    /// A live lock pins the commit the repo holds the tag at, so the tag
    /// stays; `rwv member pin` moves the pin.
    Held,
    /// The remote lacks the tag and the repo is configured to prune tags, so
    /// the tag is gone.
    Pruned,
}

/// One tag its remote moved to another commit or lacks, in `rwv fetch --json`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TagMoveOutput {
    pub tag: String,
    /// The commit the repo held the tag at; for a `pruned` tag, what the tag
    /// named: a commit, or the tag object itself.
    pub from: String,
    /// The commit the remote has the tag at. Absent for a `pruned` tag.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(rename = "move")]
    pub outcome: TagMoveKind,
    /// The live locks that pin `from`, for a `held` tag.
    pub held_by: Vec<String>,
    /// The restore point that keeps the commit a `pruned` or `taken` tag was at,
    /// where no other ref held it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restore_point: Option<String>,
}

impl TagMoveOutput {
    fn pruned(tag: crate::vcs::PrunedTag) -> Self {
        Self {
            tag: tag.tag,
            from: tag.was,
            to: None,
            outcome: TagMoveKind::Pruned,
            held_by: Vec::new(),
            restore_point: tag.kept.map(|kept| kept.name.to_string()),
        }
    }

    pub(crate) fn line(&self, repo: &str) -> String {
        let short = |id: &str| crate::vcs::short_revision(id).to_owned();
        let to = short(self.to.as_deref().unwrap_or_default());
        let kept = self.restore_point.iter();
        let kept: String = kept
            .map(|name| format!(", kept as restore point {name}"))
            .collect();
        match self.outcome {
            TagMoveKind::Pruned => {
                format!("tag {} pruned (was {}{kept})", self.tag, short(&self.from))
            }
            TagMoveKind::Taken => format!(
                "tag {} moved upstream, taken {}..{to}{}",
                self.tag,
                short(&self.from),
                kept.replacen(", ", ", the old commit ", 1)
            ),
            TagMoveKind::Held => format!(
                "tag {} moved upstream {}..{} and is not taken: {} pins {}; `rwv member pin \
                 {repo} <rev>` moves the pin",
                self.tag,
                short(&self.from),
                to,
                self.held_by.join(", "),
                short(&self.from),
            ),
        }
    }
}

/// A pruning fetch of only the remotes `remotes` names.
pub(crate) fn pruning_fetch_of(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    remotes: &[crate::vcs::RemoteHandle],
) -> anyhow::Result<Fetched> {
    FetchClaim::hold(vcs, views, dir, |claim| {
        views.waited_over(&[dir.to_path_buf()]);
        fetch_under(claim, vcs, views, dir, Some(remotes), Tags::Left, None)
    })
}

/// A fetch from `remotes` that prunes the copies of `branch` alone.
pub(crate) fn fetch_before_deleting(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    remotes: &[crate::vcs::RemoteHandle],
    branch: &crate::vcs::RawRefName,
) -> anyhow::Result<Fetched> {
    FetchClaim::hold(vcs, views, dir, |claim| {
        views.waited_over(&[dir.to_path_buf()]);
        let remotes = Some(remotes);
        fetch_under(claim, vcs, views, dir, remotes, Tags::Left, Some(branch))
    })
}

struct Target {
    path: String,
    member: Option<crate::manifest::RepoPath>,
    dir: PathBuf,
    vcs: Box<dyn Vcs>,
    /// The url the member declares: its url remote is added before the fetch
    /// when the clone lacks it. The project repo has none.
    url: Option<crate::registry::CloneUrl>,
}

/// The repos `rwv fetch` covers in `ctx`'s project: the project repo, unless a
/// selector narrows the fetch to members, then each selected member.
fn targets(
    ctx: &WorkspaceContext,
    project: &ProjectName,
    selection: &MemberSelection,
) -> anyhow::Result<Vec<Target>> {
    let manifest_path = project_dir(ctx.active_path(), project).join(Manifest::FILE_NAME);
    let manifest = Manifest::from_path(&manifest_path)
        .with_context(|| format!("failed to read manifest from {}", manifest_path.display()))?;
    let mut targets = Vec::new();
    if selection.names_every_member() {
        targets.push(Target {
            path: crate::workspace::project_rel_path(project).to_string(),
            member: None,
            dir: project_dir(ctx.primary_path(), project),
            vcs: project_vcs(),
            url: None,
        });
    }
    targets.extend(
        manifest
            .iter_entries()
            .filter(|(path, entry)| selection.covers(path, entry.role))
            .map(|(path, entry)| Target {
                path: path.to_string(),
                member: Some(path.clone()),
                dir: ctx.primary_path().join(path.as_path()),
                vcs: vcs_for(entry.vcs_type),
                url: crate::registry::resolve_to_clone_info(&entry.url)
                    .ok()
                    .map(|info| info.url),
            }),
    );
    Ok(targets)
}

/// The url remote each member target lacks, `None` for the targets that have
/// theirs; a name held by another url refuses, for every target that has one,
/// before any remote is added or fetched.
fn url_remotes_to_add(
    views: &crate::views::Views,
    targets: &[Target],
) -> anyhow::Result<Vec<Option<AbsentRemote>>> {
    let mut report = crate::diagnosis::Report::default();
    let mut adds = Vec::with_capacity(targets.len());
    for target in targets {
        let planned = match (&target.url, target.dir.exists()) {
            (Some(url), true) => crate::url_remote::find(
                target.vcs.as_ref(),
                views,
                &target.path,
                "fetch",
                &target.dir,
                url,
            )?
            .plan(),
            _ => {
                adds.push(None);
                continue;
            }
        };
        match planned {
            Ok(planned) => adds.push(planned.add),
            Err(judged) => {
                report.add(*judged);
                adds.push(None);
            }
        }
    }
    report.into_result()?;
    Ok(adds)
}

fn project_of(ctx: &WorkspaceContext) -> anyhow::Result<ProjectName> {
    match &ctx.checkout {
        Checkout::Primary { .. } => Ok(ctx.require_active_project_on_disk()?.clone()),
        Checkout::Workweave { project, .. } => Ok(project.clone()),
    }
}

/// Run `rwv fetch` for the project `ctx` resolved: the pruning fetch of the
/// project repo and each selected member, `jobs` at a time.
///
/// The canonical clone is fetched whether the verb runs in the primary or in
/// a workweave, whose worktrees draw from it. Nothing is checked out or
/// moved, so every checkout, branch and the lock read the same afterwards.
pub fn run_fetch(
    ctx: &WorkspaceContext,
    selection: &MemberSelection,
    jobs: usize,
    output: OutputMode,
) -> anyhow::Result<()> {
    let views = &crate::views::Views::new();
    let fetched = fetch_repos(views, ctx, selection, jobs, output, Tags::Taken)?;
    let total = fetched.records.len();
    let unconfirmed = fetched.unconfirmed;
    if output.is_json() {
        FetchJsonOutput {
            schema: FETCH_SCHEMA_URL.to_owned(),
            repos: fetched.records,
            resolution: Some(ctx.resolution()),
        }
        .print()?;
    } else {
        outln!(
            "rwv fetch: done ({} repo(s) fetched)",
            fetched
                .records
                .iter()
                .filter(|r| r.status == FetchStatus::Fetched)
                .count()
        );
    }
    if unconfirmed > 0 {
        crate::refuse!(
            RefusalKind::PartialRunAborted,
            "fetch could not complete {unconfirmed} repo(s) out of {total}; they read as last \
             fetched"
        );
    }
    Ok(())
}

/// What [`fetch_repos`] fetched.
#[derive(Default)]
pub(crate) struct FetchedRepos {
    pub(crate) records: Vec<FetchedRepoOutput>,
    pub(crate) unconfirmed: usize,
}

/// The pruning fetch of the repos `selection` covers, each record printed as
/// it is reported under text output.
pub(crate) fn fetch_repos(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    selection: &MemberSelection,
    jobs: usize,
    output: OutputMode,
    tags: Tags,
) -> anyhow::Result<FetchedRepos> {
    let project = project_of(ctx)?;
    let targets = targets(ctx, &project, selection)?;
    let adds = url_remotes_to_add(views, &targets)?;

    let results: Vec<anyhow::Result<Option<Fetched>>> =
        run_in_parallel(&targets, jobs, |idx, target| {
            if !target.dir.exists() {
                return Ok(None);
            }
            let add = adds[idx].as_ref();
            fetch_adding(target.vcs.as_ref(), views, &target.dir, add, tags).map(Some)
        });

    let off_remote = OffRemote::open(views, ctx, &project);
    let mut records = Vec::new();
    let mut unconfirmed = 0usize;
    for (target, result) in targets.iter().zip(results) {
        let absolute_path = crate::path_spelling::WirePath::of(&target.dir);
        let mut pins_off = Vec::new();
        let record = match result {
            Ok(None) => FetchedRepoOutput {
                path: target.path.clone(),
                absolute_path,
                status: FetchStatus::Skipped,
                moved: Vec::new(),
                moved_tags: Vec::new(),
                message: Some(
                    "not on disk; `rwv update` clones the members that are missing".to_owned(),
                ),
                refusal: None,
                pins_off_remote: Vec::new(),
            },
            Ok(Some(fetched)) => {
                let unreached = unreached_remotes(&fetched.fetch.unconfirmed);
                if unreached.is_some() {
                    unconfirmed += 1;
                } else {
                    pins_off = off_remote.pins_off(target);
                }
                FetchedRepoOutput {
                    path: target.path.clone(),
                    absolute_path,
                    status: if unreached.is_some() {
                        FetchStatus::Unconfirmed
                    } else {
                        FetchStatus::Fetched
                    },
                    moved: fetched.moved,
                    moved_tags: fetched.tags,
                    message: unreached,
                    refusal: None,
                    pins_off_remote: pins_off.iter().map(Judged::output).collect(),
                }
            }
            Err(error) => {
                unconfirmed += 1;
                FetchedRepoOutput {
                    path: target.path.clone(),
                    absolute_path,
                    status: FetchStatus::Unconfirmed,
                    moved: Vec::new(),
                    moved_tags: Vec::new(),
                    message: Some(format!("{error:#}")),
                    refusal: crate::refusal::kind_of(&error).map(RefusalKind::token),
                    pins_off_remote: Vec::new(),
                }
            }
        };
        if output == OutputMode::Text {
            print_record(&record);
            if !pins_off.is_empty() {
                let mut report = crate::diagnosis::Report::default();
                for line in pins_off {
                    report.add(line);
                }
                outln!("{}", report.render("fetch").trim_end_matches('\n'));
            }
        }
        records.push(record);
    }
    Ok(FetchedRepos {
        records,
        unconfirmed,
    })
}

/// Ask the url remote of each member of `missing` for exactly the commit its lock
/// pins, moving no ref, and say what came.
pub(crate) fn bring_pins(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    missing: &BTreeMap<crate::manifest::RepoPath, LackedPin>,
    jobs: usize,
    output: OutputMode,
) -> anyhow::Result<()> {
    if missing.is_empty() {
        return Ok(());
    }
    let only: Vec<crate::manifest::RepoPath> = missing.keys().cloned().collect();
    let targets = targets(ctx, &project_of(ctx)?, &MemberSelection::only(&only))?;
    let pin_of = |target: &Target| target.member.as_ref().and_then(|path| missing.get(path));
    let brought = run_in_parallel(&targets, jobs, |_, target| {
        let (Some(url), Some(lacked)) = (&target.url, pin_of(target)) else {
            return Ok(());
        };
        let (vcs, dir) = (target.vcs.as_ref(), &target.dir);
        let remote = crate::url_remote::ensure(vcs, views, &target.path, "pull", dir, url)?;
        let store = views.store_handle(vcs, dir)?;
        let brought = store.bring_commits(&remote, std::slice::from_ref(&lacked.pin), None);
        brought.map_err(|why| {
            let said = lacked.not_given(vcs, views, dir, &target.path, &remote, &why);
            crate::untokened!(EnvironmentPassthrough, "{said}")
        })
    });
    for (target, brought) in targets.iter().zip(brought) {
        let path = &target.path;
        match (brought, pin_of(target)) {
            (Err(e), _) => eprintln!("rwv pull: {path}: {e:#}"),
            (Ok(()), Some(lacked)) if output == OutputMode::Text => {
                outln!(
                    "rwv pull: {path}: brought {}, which the lock pins",
                    lacked.pin.short()
                );
            }
            _ => {}
        }
    }
    Ok(())
}

/// A commit the lock pins that a member's clone lacks, and the branch the member
/// declares.
pub(crate) struct LackedPin {
    pub(crate) pin: crate::vcs::CommitId,
    pub(crate) declared: crate::vcs::RawRefName,
}

impl LackedPin {
    /// What to say where `remote` did not give the pin for `why`.
    pub(crate) fn not_given(
        &self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        store: &Path,
        repo: &str,
        remote: &crate::vcs::RemoteHandle,
        why: &crate::vcs::VcsError,
    ) -> String {
        format!(
            "{remote} did not give {}, which the lock pins: {}; {}",
            self.pin.short(),
            why.cause(),
            self.repair(vcs, views, store, repo, remote)
        )
    }

    /// The command that pins `repo` where the branch it declares is on `remote`.
    pub(crate) fn repair(
        &self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        store: &Path,
        repo: &str,
        remote: &crate::vcs::RemoteHandle,
    ) -> String {
        let view = views.store(vcs, store).ok();
        let tip = view.and_then(|view| view.on_remote(remote, &self.declared));
        let rev = tip.map_or_else(|| "<rev>".to_owned(), |tip| tip.id().to_string());
        format!("`rwv member pin {repo} {rev} --commit` pins a revision it holds")
    }
}

/// What `pin off remote` is judged against: the pins every live lock holds,
/// and how the lock this workspace has checked out holds them.
struct OffRemote<'a> {
    views: &'a crate::views::Views,
    ctx: &'a WorkspaceContext,
    project: ProjectName,
    live: std::collections::BTreeMap<crate::manifest::RepoPath, Vec<crate::pins::LivePin>>,
    checked_out: Option<crate::manifest::LockFile>,
    mode: Option<crate::alignment::Mode>,
}

impl<'a> OffRemote<'a> {
    fn open(
        views: &'a crate::views::Views,
        ctx: &'a WorkspaceContext,
        project: &ProjectName,
    ) -> Self {
        let project_dir = project_dir(ctx.active_path(), project);
        let lock_path = crate::manifest::LockFile::path_in(&project_dir);
        Self {
            views,
            ctx,
            project: project.clone(),
            live: crate::pins::live_pins_sharing(
                views,
                ctx.primary_path(),
                ctx.active_path(),
                project,
            )
            .unwrap_or_default(),
            checked_out: lock_path
                .exists()
                .then(|| crate::manifest::LockFile::from_state(&lock_path).ok())
                .flatten(),
            mode: crate::alignment::Aligner::open(
                views,
                ctx.active_path(),
                project,
                crate::alignment::Accounting::default(),
            )
            .ok()
            .map(|aligner| aligner.mode),
        }
    }

    /// The pins of the member `target` is that no remote-tracking branch of
    /// its clone reaches, as last fetched.
    fn pins_off(&self, target: &Target) -> Vec<Judged> {
        let Some(member) = &target.member else {
            return Vec::new();
        };
        let Some(live) = self.live.get(member) else {
            return Vec::new();
        };
        let held = self
            .checked_out
            .as_ref()
            .and_then(|lock| lock.get_entry(member))
            .map(|entry| entry.version.clone());
        let holding = |commit: &crate::vcs::CommitId| {
            if held.as_ref() != Some(commit) {
                return crate::pins::Holding::NotHeld;
            }
            match self.mode {
                Some(crate::alignment::Mode::Feature { .. }) => crate::pins::Holding::Feature,
                Some(crate::alignment::Mode::Declared) => crate::pins::Holding::Declared,
                Some(crate::alignment::Mode::Detached) | None => crate::pins::Holding::NotHeld,
            }
        };
        match crate::pins::off_remote(
            target.vcs.as_ref(),
            self.views,
            &target.dir,
            member,
            live,
            holding,
            || crate::feature_sync::reset_offer(self.views, self.ctx, &self.project, member),
        ) {
            Ok(lines) => lines,
            Err(e) => {
                eprintln!(
                    "rwv fetch: {}: could not judge its pins: {e:#}",
                    target.path
                );
                Vec::new()
            }
        }
    }
}

fn unreached_remotes(unconfirmed: &[crate::vcs::UnconfirmedRemote]) -> Option<String> {
    if unconfirmed.is_empty() {
        return None;
    }
    Some(
        unconfirmed
            .iter()
            .map(|u| format!("remote {} could not be fetched: {}", u.remote, u.cause))
            .collect::<Vec<_>>()
            .join("; "),
    )
}

fn print_record(record: &FetchedRepoOutput) {
    match record.status {
        FetchStatus::Fetched if record.moved.is_empty() && record.moved_tags.is_empty() => {
            outln!("rwv fetch: {}: nothing moved", record.path);
        }
        FetchStatus::Fetched => {
            for moved in &record.moved {
                outln!("rwv fetch: {}: {}", record.path, moved.line());
            }
            for moved in &record.moved_tags {
                outln!("rwv fetch: {}: {}", record.path, moved.line(&record.path));
            }
        }
        FetchStatus::Skipped => {
            outln!(
                "rwv fetch: {}: skipped: {}",
                record.path,
                record.message.as_deref().unwrap_or("no reason reported")
            );
        }
        FetchStatus::Unconfirmed => {
            eprintln!(
                "rwv fetch: {}: unconfirmed: {}",
                record.path,
                record.message.as_deref().unwrap_or("no cause reported")
            );
        }
    }
}
