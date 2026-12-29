//! `rwv update --remote` — advance each manifest repo to its branch HEAD and
//! record the advanced tips in `rwv.lock`.
//!
//! Semantically analogous to `cargo update` or `npm update`: this is the
//! form that mutates the lock by pulling fresh tips from the network.
//! `rwv update` aligns clones to the lock; `rwv lock` records local tips;
//! `rwv update --remote` advances and records. A member with no pin takes
//! its tip as its first pin; a tip that would move a pin backward is refused
//! before any member moves.

use crate::lock;
use crate::manifest::RepoKey;
use crate::manifest::{Project, ProjectName, RepoEntry, RepoPath};
use crate::merge_upstream::{Flags, Op};
use crate::op_state::{OpVerb, TakeInRecord};
use crate::parallel::{run_in_parallel, OutputMode, Reporter};
use crate::placement::PlacementOutput;
use crate::project_merge::{conflict_stop, merge_member, MemberStop, Order};
use crate::selector::RepoFilter;
use crate::uncommitted::{Counting, JudgedCheckout};
use crate::vcs::{
    vcs_for, LocalRefName, On, RawRefName, Relation, ResolvedRevisionId, Spelled, Vcs, VcsError,
};
use crate::workspace::{
    member_checkout_dir, Checkout, MemberCheckout, Resolution, WorkspaceContext,
};
use anyhow::Context;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Schema URL for `rwv update --remote --json` output. Pins to the committed
/// artifact under `docs/reference/schemas/update-remote.json`.
pub const UPDATE_REMOTE_SCHEMA_URL: &str = crate::schema_url::schema_url!("update-remote");

/// Per-repo outcome kind for `rwv update --remote --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateKind {
    /// Repo was advanced to a new SHA (old_sha != new_sha).
    Updated,
    /// Repo was already at the branch HEAD (old_sha == new_sha).
    UpToDate,
    /// Not advanced; see `error` for the message. Where every one of these was
    /// left over an edit in its way, the lock is written and the run exits 3.
    Failed,
}

/// Per-repo record in `rwv update --remote --json` output.
///
/// `old_sha` is the tip before the fetch; `new_sha` is the tip after
/// checkout (the new branch HEAD). Both are `null` when the SHA could not
/// be read (e.g. the repo was missing from disk before the advance). For
/// `kind = failed`, `new_sha` is always `null`; `error` carries the
/// human-readable failure message.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct RepoUpdateRecord {
    /// Manifest-relative path.
    pub path: String,
    /// Fully resolved absolute path.
    pub absolute_path: crate::path_spelling::WirePath,
    /// Branch name from the manifest `branch` field.
    pub branch: String,
    /// Outcome discriminant.
    pub kind: UpdateKind,
    /// Tip SHA before the advance (`null` if unreadable).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_sha: Option<String>,
    /// Tip SHA after the advance (`null` when `kind = failed`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_sha: Option<String>,
    /// Human-readable error message, only present when `kind = failed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Top-level envelope for `rwv update --remote --json`.
/// `{ "$schema": "<url>", "repos": [<RepoUpdateRecord>, ...] }`
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct UpdateRemoteJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    pub repos: Vec<RepoUpdateRecord>,
    /// How the files of each checkout the advance moved were placed. Empty,
    /// not absent, when it moved none.
    pub placements: Vec<PlacementOutput>,
    /// Resolved workspace coordinates (weave root, optional workweave
    /// identity, project). Absent when no project is resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
    /// The materialization side effects this update skipped, each naming the
    /// command that performs it. Empty, not absent, when it skipped none.
    #[serde(default)]
    pub skipped: Vec<crate::skipped::SkippedEffect>,
    /// The pins left as they were, for a person set them or nobody can say.
    /// Empty, not absent, when every member was recorded.
    #[serde(default)]
    pub left_pins: Vec<LeftPinOutput>,
}

/// One pin an update left as it was.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct LeftPinOutput {
    pub path: String,
    /// The commit it stays at.
    pub pin: String,
    /// Why nobody can say whether a person set it. Absent where one did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unknown: Option<String>,
}

impl LeftPinOutput {
    fn of(left: &lock::PinLeft) -> Self {
        Self {
            path: left.member.to_string(),
            pin: left.pin.to_string(),
            unknown: left.unknown.clone(),
        }
    }
}

/// Run `rwv update --remote` for the current workspace context.
///
/// For each repo in the active project's manifest:
/// 1. `git fetch` the remote.
/// 2. Resolve the branch (`branch` in the manifest) on the remote — this
///    is the canonical "HEAD of the upstream branch" value.
/// 3. Checkout that revision in the local clone.
///
/// After all repos are advanced, record the tips of the members the filter
/// selects in `rwv.lock`, every other pin as it was. A member's uncommitted
/// changes stay as they are and out of the lock.
///
/// The enabled integrations then re-author their managed/generated content
/// against the advanced tree, so it can be committed alongside the lock. This
/// step is skipped when `filter` is non-empty — see the guard at the call
/// site.
///
/// When `commit` is set, the lock and the content authored against the
/// tips it records are staged and committed together in the project repo —
/// the derived change is never separated from the change that caused it.
/// When `project_override` is `Some`, that project is updated instead of
/// the active one (one-shot; does not change `.rwv-active`).
/// Under `--json`, one envelope reaches stdout, its records sorted by repo path.
///
/// `jobs` is the resolved worker count (post-[`crate::parallel::resolve_jobs`]).
/// `jobs == 1` runs serially with no prefix; `jobs > 1` runs the per-repo
/// loop on a bounded worker pool, prefixing stdout/stderr lines with the
/// repo path. The lock write happens serially after all workers join.
#[allow(clippy::too_many_arguments)]
pub fn run_update_remote(
    ctx: &WorkspaceContext,
    commit: Option<lock::CommitMessage>,
    output: OutputMode,
    selection: &Selection,
    jobs: usize,
    opts: crate::activate::ActivateOptions,
    take: Take,
) -> anyhow::Result<()> {
    let views = &crate::views::Views::new();
    let resumed = match &take {
        Take::Continue => Some(Op::resume(ctx, OpVerb::UpdateRemote)?),
        Take::Fresh(..) => None,
    };
    if let Some((op, _, _)) = &resumed {
        views.enter_operation(op.id.clone());
    }
    let record_selection;
    let (commit, selection, opts, state) = match (take, resumed) {
        (Take::Fresh(flags, wire), None) => (
            commit,
            selection,
            opts,
            State {
                flags,
                wire,
                committing: None,
                resumed: None,
            },
        ),
        (_, Some((op, _, record))) => {
            record_selection = Selection::parse(&record.roles, &record.repos)?;
            (
                record
                    .commit
                    .then(|| lock::CommitMessage::from_flag(record.message.clone())),
                &record_selection,
                crate::activate::ActivateOptions {
                    no_materialize: record.no_materialize,
                    ..Default::default()
                },
                State {
                    flags: Flags::default().recorded(&record),
                    wire: Wire::default(),
                    committing: None,
                    resumed: Some((op, record)),
                },
            )
        }
        (Take::Continue, None) => unreachable!("a continue resumes an op"),
    };
    let state = State {
        committing: commit.as_ref().map(|message| match message {
            lock::CommitMessage::Generated => None,
            lock::CommitMessage::Given(text) => Some(text.clone()),
        }),
        ..state
    };

    let (project_name, workweave_dir) = match &ctx.checkout {
        Checkout::Primary { .. } => {
            let name = ctx.require_active_project_on_disk()?.clone();
            (name, None)
        }
        Checkout::Workweave { dir, project, .. } => {
            (project.clone(), Some(dir.as_path().to_path_buf()))
        }
    };

    update_for_project(
        views,
        ctx,
        &project_name,
        workweave_dir.as_deref(),
        commit,
        output,
        selection,
        jobs,
        opts,
        &state,
    )
}

/// What `update --remote` was asked to do for a diverged branch.
pub enum Take {
    Fresh(Flags, Wire),
    Continue,
}

/// The selection and the options a resumed op re-applies, spelled as given.
#[derive(Debug, Clone, Default)]
pub struct Wire {
    pub roles: Vec<String>,
    pub repos: Vec<String>,
    pub no_materialize: bool,
}

struct State {
    flags: Flags,
    wire: Wire,
    committing: Option<Option<String>>,
    resumed: Option<(Op, TakeInRecord)>,
}

/// Outcome of advancing a single repo.
///
/// `Ok((new_sha, files))` means fetch + resolve + checkout ran cleanly, the
/// repo is now at `new_sha`, and `files` says how the files it rewrote were
/// placed. `Err(msg)` means one of those steps failed and `msg` is the
/// human-readable failure to surface in the aggregated summary.
type RepoOutcome = Result<(String, Option<crate::share::FilePlacement>), String>;

/// The tip fetched for a member's branch; `None` where the branch has no
/// upstream to take in from.
type Fetched = Result<Option<ResolvedRevisionId>, String>;

/// Extended work item: repo path + manifest entry + old tip SHA captured
/// before the advance loop runs.
/// One branch of a member other than the one this workspace expects, named
/// `<m>:<branch>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchOperand {
    pub repo: RepoPath,
    pub branch: RawRefName,
}

impl std::fmt::Display for BranchOperand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.repo, self.branch)
    }
}

/// What `--role` and `--repo` select: the members fetched and recorded, and
/// the branches named `<m>:<branch>`. A member named only that way has its
/// expected branch left alone.
pub struct Selection {
    pub filter: RepoFilter,
    bare: RepoFilter,
    pub branches: Vec<BranchOperand>,
}

impl Selection {
    pub fn parse(roles: &[String], repos: &[String]) -> anyhow::Result<Self> {
        let mut bare: Vec<String> = Vec::new();
        let mut branches: Vec<BranchOperand> = Vec::new();
        for raw in repos {
            let pattern = raw
                .strip_prefix("glob:")
                .or_else(|| raw.strip_prefix("re:"));
            if let Some(pattern) = pattern {
                if pattern.contains(':') {
                    crate::refuse!(
                        crate::refusal::RefusalKind::InapplicableFlag,
                        "`--repo {raw}`: a `glob:` or `re:` pattern selects repos, never one \
                         branch of a repo, and no repo path holds `:`; name the member by its \
                         path, `--repo <m>:<branch>`"
                    );
                }
                bare.push(raw.clone());
                continue;
            }
            let Some((_, branch)) = raw.split_once(':') else {
                bare.push(raw.clone());
                continue;
            };
            let named = raw
                .parse::<crate::manifest::ResetOperand>()
                .ok()
                .and_then(|named| match named.repo {
                    crate::manifest::RepoOperand::Member(path) => Some(path),
                    crate::manifest::RepoOperand::Project(_) => None,
                });
            let Some(path) = named else {
                crate::refuse!(
                    crate::refusal::RefusalKind::InapplicableFlag,
                    "`--repo {raw}` names no member's branch: `<m>:<branch>` takes a member's \
                     workspace-relative path"
                );
            };
            branches.push(BranchOperand {
                repo: path,
                branch: RawRefName::new(branch.to_owned()),
            });
        }
        let mut selecting = bare.clone();
        selecting.extend(branches.iter().map(|named| named.repo.as_str().to_owned()));
        Ok(Self {
            filter: RepoFilter::parse(roles, &selecting)?,
            bare: RepoFilter::parse(roles, &bare)?,
            branches,
        })
    }

    /// The member is selected only through a `<m>:<branch>` operand.
    fn branch_only(&self, path: &RepoPath, role: crate::manifest::Role) -> bool {
        self.branches.iter().any(|named| named.repo == *path)
            && (self.bare.is_empty() || !self.bare.matches(path, role))
    }
}

struct WorkItem {
    repo_path: RepoPath,
    entry: RepoEntry,
    checkout: MemberCheckout,
    /// HEAD before the advance (`None` if unreadable — e.g. repo missing or
    /// git error).
    old: Option<ResolvedRevisionId>,
    /// The backend resolved from this entry's `vcs_type`, resolved once here
    /// and borrowed by the worker rather than re-resolved per repo.
    vcs: Box<dyn Vcs>,
    /// The branch the member sits on in this workspace: in a feature, an
    /// `owned` or `fork` member's feature branch, else its declared branch.
    expected: LocalRefName,
    /// `expected` is a feature's own branch, advanced from its own upstream.
    feature: bool,
    /// The member's url remote, and the one still to add before the fetch;
    /// `None` where the checkout is missing or the url resolves to no remote.
    planned: Option<crate::url_remote::Planned>,
}

impl WorkItem {
    fn member(&self) -> crate::alignment::Member<'_> {
        crate::alignment::Member {
            path: &self.repo_path,
            entry: &self.entry,
            dir: self.checkout.path(),
            vcs: self.vcs.as_ref(),
        }
    }
}

/// Brings along the files a member's branch left behind where it was moved
/// from outside, and refuses over those that were edited too. Every member is
/// asked before one moves.
fn settle_member_drift(
    views: &crate::views::Views,
    aligner: &crate::alignment::Aligner,
    items: &[WorkItem],
) -> anyhow::Result<()> {
    let mut report = crate::diagnosis::Report::default();
    for item in items {
        let dir = item.checkout.path();
        let vcs = item.vcs.as_ref();
        if item.old.is_none()
            || views.files_stand_at_head(vcs, dir)
            || aligner.stand_in(views, &item.member()).is_some()
        {
            continue;
        }
        let held = JudgedCheckout::here(&item.repo_path, dir).held_by_drift(vcs, views)?;
        report.extend(held.map(|held| held.member().judge(vcs)));
    }
    report.into_result()
}

enum Taking {
    To(ResolvedRevisionId),
    Merge,
}

/// How the checkout of `item` will take in `tip`; `None` where its files stay
/// or the run refuses it for another reason.
fn taking(
    views: &crate::views::Views,
    item: &WorkItem,
    tip: &ResolvedRevisionId,
    flags: &Flags,
) -> Result<Option<Taking>, VcsError> {
    let (dir, vcs) = (item.checkout.path(), item.vcs.as_ref());
    let head = views.head(vcs, dir)?;
    let store = views.store_handle(vcs, dir)?;
    let history = store.history();
    let reset = flags.resets(&crate::manifest::RepoOperand::Member(
        item.repo_path.clone(),
    ));
    let detached = matches!(views.on(vcs, dir)?, On::Detached { .. });
    let to = match site_of(views, item) {
        Some((Site::Checkout(_), local)) => match history.relation(local.id(), tip.id())? {
            Relation::Same => return Ok(None),
            _ if reset => tip.clone(),
            Relation::Behind(_) => tip.clone(),
            relation if relation.is_diverged() && flags.merge_upstream => {
                return Ok(Some(Taking::Merge));
            }
            _ => return Ok(None),
        },
        _ if !detached || reset => return Ok(None),
        Some((Site::Refs(_), local)) => match history.relation(local.id(), tip.id())? {
            Relation::Ahead(_) if history.is_ancestor(head.id(), local.id())? => local,
            Relation::Same | Relation::Behind(_) => tip.clone(),
            _ => return Ok(None),
        },
        None => tip.clone(),
    };
    Ok((to != head).then_some(Taking::To(to)))
}

/// The members left where they stand, for something a person made is in the way
/// of what they would take in, each with what is said of it. Every member is
/// asked before one moves; one with an operation stopped in it is not judged
/// here.
fn held_members(
    views: &crate::views::Views,
    aligner: &crate::alignment::Aligner,
    items: &[WorkItem],
    fetched: &[Fetched],
    selection: &Selection,
    state: &State,
) -> anyhow::Result<BTreeMap<usize, String>> {
    let mut left = BTreeMap::new();
    for (idx, (item, tip)) in items.iter().zip(fetched).enumerate() {
        let Ok(Some(tip)) = tip else { continue };
        let (dir, vcs) = (item.checkout.path(), item.vcs.as_ref());
        if item.old.is_none()
            || selection.branch_only(&item.repo_path, item.entry.role)
            || aligner.stand_in(views, &item.member()).is_some()
        {
            continue;
        }
        let at = JudgedCheckout::here(&item.repo_path, dir);
        let of_this_member = || item.repo_path.to_string();
        let taking = taking(views, item, tip, &state.flags).with_context(of_this_member)?;
        let held = match taking {
            None => continue,
            Some(_) if views.checkout(vcs, dir)?.mid_operation().is_some() => continue,
            Some(Taking::To(to)) => {
                let on_the_way = at.held_on_the_way(vcs, views, to.id(), None, &[]);
                on_the_way.with_context(of_this_member)?.0
            }
            Some(Taking::Merge) => at.held_by_edits(vcs, views, Counting::Tracked)?,
        };
        let Some(held) = held else { continue };
        let mut report = crate::diagnosis::Report::default();
        report.add(held.member().judge(vcs));
        let why = report.render_completed("update --remote");
        let what = "left where it stands, its pin as it was, for what is in its way";
        left.insert(
            idx,
            format!(
                "rwv update --remote: {}: {what}\n{}",
                item.repo_path,
                why.trim_end()
            ),
        );
    }
    Ok(left)
}

/// Internal: do the update for a specific project under `ctx.active_path()`.
#[allow(clippy::too_many_arguments)]
fn update_for_project(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    project_name: &ProjectName,
    workweave_dir: Option<&Path>,
    commit: Option<lock::CommitMessage>,
    output: OutputMode,
    selection: &Selection,
    jobs: usize,
    opts: crate::activate::ActivateOptions,
    state: &State,
) -> anyhow::Result<()> {
    let filter = &selection.filter;
    let active_root = ctx.active_path();
    let primary_root = ctx.primary_path();
    let project_dir = crate::workspace::project_dir(active_root, project_name);
    crate::uncommitted::settle_project_drift(views, project_name, &project_dir)?;
    crate::lock::read_old_lock(&project_dir)?;
    let project = Project::from_dir(&project_dir, project_name.clone())
        .with_context(|| format!("failed to load project '{}'", project_name))?;
    crate::branch::require_recorded(views, ctx)?;
    if let Some((op, _)) = &state.resumed {
        crate::sync::hold_on_member_drift(
            views,
            active_root,
            project_name,
            &crate::op_state::SavepointKey::Op(op.id.clone()),
            OpVerb::UpdateRemote,
        )?;
    }
    if matches!(ctx.checkout, Checkout::Primary { .. }) {
        crate::shared_members::refuse_moving(views, primary_root, project_name, &|path, role| {
            filter.matches(path, role)
        })?;
    }
    let aligner = crate::alignment::Aligner::open(
        views,
        active_root,
        project_name,
        crate::alignment::Accounting::default(),
    )?;
    lock::refuse_detached(views, &aligner, project_name)?;

    // Snapshot the repo list into a Vec so the parallel loop can index by
    // position. The BTreeMap iteration is deterministic, so the resulting
    // Vec mirrors the previous serial loop's order exactly.
    //
    // Apply the `--role` / `--repo` filter so only selected repos are
    // advanced and recorded. Empty filter is a no-op (every repo passes).
    //
    // Capture the old SHA before the advance so JSON output can report
    // the before/after delta. Missing-repo clones produce `old_sha = None`.
    let work_items: Vec<WorkItem> = project
        .manifest
        .iter_entries()
        .filter(|(rp, entry)| filter.matches(rp, entry.role))
        .map(|(rp, entry)| {
            let checkout = member_checkout_dir(rp, primary_root, workweave_dir);
            let vcs = vcs_for(entry.vcs_type);
            let old = state
                .resumed
                .as_ref()
                .and_then(|(op, _)| {
                    views.store(&*vcs, checkout.path()).ok().and_then(|view| {
                        view.saved_tip(&crate::op_state::SavepointKey::Op(op.id.clone()))
                    })
                })
                .or_else(|| views.head(&*vcs, checkout.path()).ok());
            let (expected, declared) = aligner.wanted(entry.role, entry);
            WorkItem {
                repo_path: rp.clone(),
                entry: entry.clone(),
                checkout,
                old,
                vcs,
                planned: None,
                expected: LocalRefName::of_branch(&expected),
                feature: !declared,
            }
        })
        .collect();
    let work_items = plan_url_remotes(views, work_items)?;

    let parallel = jobs > 1;
    // Under JSON mode we suppress text-mode prefix output so stdout only
    // carries structured data. Text mode uses the Reporter prefix as usual.
    let use_reporter = output == OutputMode::Text;
    let write_lock: Mutex<()> = Mutex::new(());

    let reporter_for = |item: &WorkItem| {
        if parallel && use_reporter {
            Reporter::parallel(item.repo_path.as_str().to_string(), &write_lock)
        } else {
            Reporter::serial()
        }
    };
    let fetched: Vec<Fetched> = match &state.resumed {
        Some((_, record)) => work_items
            .iter()
            .map(|item| {
                match record
                    .upstream_tips
                    .get(&RepoKey::Member(item.repo_path.clone()))
                {
                    Some(tip) => Ok(Some(ResolvedRevisionId::from(tip.clone()))),
                    None if item.feature => Ok(None),
                    None => Err(format!(
                        "{}: the op recorded no upstream tip",
                        item.repo_path
                    )),
                }
            })
            .collect(),
        None => run_in_parallel(&work_items, jobs, |_idx, item| {
            fetch_and_resolve(views, item, &reporter_for(item), use_reporter)
        }),
    };
    refuse_backwards(
        views,
        &work_items,
        &fetched,
        state,
        &project,
        &crate::alignment::Aligner::open(
            views,
            active_root,
            project_name,
            crate::alignment::Accounting::scan_sharing(
                views,
                primary_root,
                active_root,
                project_name,
            )?,
        )?,
        workweave_dir.is_some(),
    )?;
    if state.resumed.is_none() {
        settle_member_drift(views, &aligner, &work_items)?;
    }
    let held = held_members(views, &aligner, &work_items, &fetched, selection, state)?;
    let settled = settle_diverged(
        views,
        ctx,
        project_name,
        &work_items,
        &fetched,
        &held,
        selection,
        state,
    )?;
    let mut moved_as_refs = BTreeMap::new();
    for (&idx, before) in &settled.as_refs {
        let item = &work_items[idx];
        let tip = views
            .store(&*item.vcs, item.checkout.path())
            .ok()
            .and_then(|view| view.resolved_tip(&RawRefName::new(item.expected.as_str())))
            .with_context(|| format!("{}: '{}' is gone", item.repo_path, item.expected))?;
        moved_as_refs.insert(item.repo_path.clone(), (before.clone(), tip));
    }

    if commit.is_some() && state.resumed.is_none() {
        let moves = !moved_as_refs.is_empty()
            || work_items.iter().zip(&fetched).enumerate().any(|(idx, (item, fetched))| {
                !held.contains_key(&idx)
                    && !selection.branch_only(&item.repo_path, item.entry.role)
                    && matches!(fetched, Ok(Some(resolved)) if Some(resolved) != item.old.as_ref())
            });
        if moves {
            let vcs = crate::vcs::project_vcs();
            crate::commit_identity::require(
                "update --remote",
                [(vcs.as_ref(), project_dir.as_path())],
            )?;
        }
    }

    let advance_item = |idx: usize, item: &WorkItem| -> RepoOutcome {
        if let Some((before, tip)) = moved_as_refs.get(&item.repo_path) {
            return follow_detached(views, item, before.as_ref(), tip);
        }
        if selection.branch_only(&item.repo_path, item.entry.role) {
            let head = views
                .named_head(&*item.vcs, item.checkout.path())
                .map(|head| head.id().as_str().to_owned())
                .map_err(|e| format!("{}: {e:#}", item.repo_path))?;
            return Ok((head, None));
        }
        let resolved = match &fetched[idx] {
            Ok(Some(resolved)) => resolved,
            Ok(None) => {
                return views
                    .named_head(&*item.vcs, item.checkout.path())
                    .map(|head| (head.id().as_str().to_owned(), None))
                    .map_err(|e| format!("{}: {e:#}", item.repo_path));
            }
            Err(message) => return Err(message.clone()),
        };
        advance_one(views, item, resolved).and_then(|new_sha| {
            crate::settle::settle_moved(
                item.vcs.as_ref(),
                views,
                item.checkout.path(),
                item.entry.role,
                crate::settle::Moved::from_revision(item.old.as_ref()),
            )
            .map(|settled| (new_sha, settled.files))
            .map_err(|e| format!("{}: {e:#}", item.repo_path))
        })
    };
    let outcomes: Vec<Option<RepoOutcome>> = run_in_parallel(&work_items, jobs, |idx, item| {
        (!held.contains_key(&idx)).then(|| advance_item(idx, item))
    });

    // Aggregate errors in input order — matches the existing serial shape.
    let mut errors: Vec<String> = Vec::new();
    let mut advanced: Vec<RepoPath> = Vec::new();

    // Build JSON records if requested. We zip work_items with outcomes by
    // position (run_in_parallel preserves input order in its output).
    let mut json_records: Vec<RepoUpdateRecord> = Vec::new();
    let mut placements: Vec<PlacementOutput> = Vec::new();

    for (idx, (item, outcome)) in work_items.iter().zip(outcomes).enumerate() {
        let branch = item.entry.branch.to_string();
        let abs_str = crate::path_spelling::WirePath::of(item.checkout.path());

        let old_sha = item.old.as_ref().map(|r| r.id().as_str().to_owned());
        let mut placed = None;
        let record = match outcome {
            None => RepoUpdateRecord {
                path: item.repo_path.to_string(),
                absolute_path: abs_str,
                branch,
                kind: UpdateKind::Failed,
                old_sha,
                new_sha: None,
                error: held.get(&idx).cloned(),
            },
            Some(Ok((new_sha, files))) => {
                placed = files;
                // "advanced N repo(s)" counts SHA deltas, not non-`Err`
                // outcomes: a repo that was already at the target was
                // visited successfully but advanced nothing.
                let kind = if old_sha.as_deref() == Some(new_sha.as_str()) {
                    UpdateKind::UpToDate
                } else {
                    advanced.push(item.repo_path.clone());
                    UpdateKind::Updated
                };
                RepoUpdateRecord {
                    path: item.repo_path.to_string(),
                    absolute_path: abs_str,
                    branch,
                    kind,
                    old_sha,
                    new_sha: Some(new_sha),
                    error: None,
                }
            }
            Some(Err(msg)) => {
                errors.push(msg.clone());
                RepoUpdateRecord {
                    path: item.repo_path.to_string(),
                    absolute_path: abs_str,
                    branch,
                    kind: UpdateKind::Failed,
                    old_sha,
                    new_sha: None,
                    error: Some(msg),
                }
            }
        };

        if let (OutputMode::Text, Some(files)) = (output, placed) {
            outln!("  {}: files {files}", record.path);
        }
        let placement =
            placed.map(|files| PlacementOutput::new(&item.repo_path, item.checkout.path(), files));

        if output.is_json() {
            json_records.push(record);
            placements.extend(placement);
        }
    }

    if output == OutputMode::Text {
        held.values().for_each(|left| outln!("{left}"));
    }

    if !errors.is_empty() && output == OutputMode::Text {
        eprintln!(
            "rwv update --remote: {} repo(s) failed to update:",
            errors.len()
        );
        for msg in &errors {
            eprintln!("  - {msg}");
        }
        crate::refuse!(
            crate::refusal::RefusalKind::PartialRunAborted,
            "update aborted with {} failure(s); lock not written",
            errors.len()
        );
    }

    if output == OutputMode::Text {
        outln!("rwv update --remote: advanced {} repo(s)", advanced.len());
    }

    // Under JSON mode with failures: emit output first, then bail.
    // Under text mode with failures: already bailed above.
    // Under JSON mode without failures: fall through to lock write.
    if output.is_json() && !errors.is_empty() {
        let envelope = UpdateRemoteJsonOutput {
            schema_url: UPDATE_REMOTE_SCHEMA_URL.to_string(),
            repos: json_records,
            placements,
            resolution: Some(ctx.resolution()),
            skipped: Vec::new(),
            left_pins: Vec::new(),
        };
        let out =
            serde_json::to_string_pretty(&envelope).context("failed to serialize update output")?;
        outln!("{out}");
        crate::refuse!(
            crate::refusal::RefusalKind::PartialRunAborted,
            "update aborted with {} failure(s); lock not written",
            errors.len()
        );
    }

    let advanced = crate::member_selection::MemberSelection::only(&advanced);
    crate::update::follow_member_submodules(
        views,
        active_root,
        &project_dir,
        &advanced,
        "update --remote",
    )?;

    // Record the advanced members' tips. This happens after the worker pool
    // has joined: the lock is shared project-wide state, and concurrent writes
    // would race. The `--role` / `--repo` filter selects the members recorded
    // as well as the ones advanced; every other pin stays as it was.
    if let Some(op) = &settled.op {
        crate::op_state::set_phase(&op.workspace, crate::op_state::OpPhase::Relock)?;
    }
    let stay: BTreeSet<RepoPath> = held
        .keys()
        .map(|&idx| work_items[idx].repo_path.clone())
        .collect();
    let relocked = lock::relock(
        views,
        ctx,
        &lock::Relocking {
            verb: "update --remote",
            acting: filter,
            dirty: true,
            first_pins: lock::FirstPins::Taken,
            unaligned: lock::Unaligned::Placed,
            whole: lock::WholeFile {
                skipping: Some(&stay),
                ..Default::default()
            },
            by_name: Some(&settled.named),
            moved_as_refs: Some(
                &moved_as_refs
                    .iter()
                    .map(|(path, (_, tip))| (path.clone(), tip.clone()))
                    .collect(),
            ),
        },
        commit,
    )
    .context("failed to write lock after update")?;
    let by_name = |pending: lock::PendingLockCommit| {
        pending.by_name("update --remote", settled.named.iter().cloned())
    };
    let pending_commit = relocked.pending.map(by_name);

    // Regeneration reads EVERY manifest member (member presence is gated on
    // `.exists()`, and content-derived fields read member working trees), so it
    // is only sound over a tree the run actually covered. An unfiltered update
    // bails above if any member is missing or failed to advance; a filtered one
    // proves nothing about the repos it skipped, so it leaves the managed files
    // alone and `rwv doctor --fix` remains the repair path.
    let activated = if filter.is_empty() {
        let activated = crate::activate::activate_intent_for(project_name, ctx, opts)
            .map_err(crate::activate::ActivationFailure::into_error)
            .context("failed to regenerate integration content after update")?;

        // Report at the moment of causation. Advancing members can raise what
        // they require above a go.work go-line (or any other
        // `Ownership::DefaultOnly` value) the operator pinned — the MOVE is
        // valid and stays, but this is where the operator is standing when the
        // breach appears, so the observation is made here as well as in
        // `rwv doctor`. Same predicate, via the same runner: no policy can
        // diverge between the two surfacings. Not a refusal and not a gate —
        // the findings go to stderr so `--json` stdout stays structured, and
        // the exit status is untouched.
        //
        // Sharing the unfiltered branch deliberately: a filtered update leaves
        // the managed files alone and proves nothing about the members it
        // skipped, so it has no post-MOVE state worth reporting on either.
        for issue in
            crate::activate::member_incompatibilities(active_root, project_name, &project.manifest)
        {
            eprintln!("{}", issue.line());
        }
        activated
    } else {
        let skipped = crate::skipped::SkippedEffect::narrowed().to_vec();
        skipped
            .iter()
            .for_each(crate::skipped::SkippedEffect::report);
        crate::activate::Activated {
            skipped,
            ..Default::default()
        }
    };

    // The regenerated content and the lock that records the tips it was
    // derived from are one change: commit them together, after authoring.
    if let Some(pending) = &pending_commit {
        lock::commit_project_lock(views, pending, filter.is_empty().then_some(&activated.made))
            .context("failed to commit lock after update")?;
    }

    if let Some(op) = &settled.op {
        op.finish(views, &settled.repos);
    }

    // Emit JSON envelope after lock write (so the lock is coherent before
    // consumers read the envelope).
    if output.is_json() {
        let envelope = UpdateRemoteJsonOutput {
            schema_url: UPDATE_REMOTE_SCHEMA_URL.to_string(),
            repos: json_records,
            placements,
            resolution: Some(ctx.resolution()),
            skipped: activated.skipped,
            left_pins: relocked.left.iter().map(LeftPinOutput::of).collect(),
        };
        let out =
            serde_json::to_string_pretty(&envelope).context("failed to serialize update output")?;
        outln!("{out}");
    }

    match held.is_empty() {
        true => lock::remainder(&relocked.left),
        false => Err(crate::exit_status::CompletedWithRemainder.into()),
    }
}

/// Find each member's url remote before anything is fetched or added: a name
/// held by another url refuses for every member that has one.
fn plan_url_remotes(
    views: &crate::views::Views,
    mut items: Vec<WorkItem>,
) -> anyhow::Result<Vec<WorkItem>> {
    let mut report = crate::diagnosis::Report::default();
    for item in &mut items {
        if !item.checkout.path().exists() {
            continue;
        }
        let Ok(info) = crate::registry::resolve_to_clone_info(&item.entry.url) else {
            continue;
        };
        match crate::url_remote::find(
            item.vcs.as_ref(),
            views,
            &item.repo_path,
            "update",
            item.checkout.path(),
            &info.url,
        )?
        .plan()
        {
            Ok(planned) => item.planned = Some(planned),
            Err(judged) => report.add(*judged),
        }
    }
    report.into_result()?;
    Ok(items)
}

/// Per-repo worker: the pruning fetch of every remote, the url remote added
/// first, then the tip of the branch on the member's url remote.
///
/// `use_reporter` suppresses progress lines under `--json` so stdout carries
/// only structured data.
///
/// All user-facing text output is routed through `reporter`, which prefixes
/// `[<repo>]` and serializes writes under `-j > 1`; under `-j 1` the
/// reporter is a no-prefix passthrough.
fn fetch_and_resolve(
    views: &crate::views::Views,
    item: &WorkItem,
    reporter: &Reporter<'_>,
    use_reporter: bool,
) -> Fetched {
    let vcs = item.vcs.as_ref();
    let repo_path = &item.repo_path;
    let entry = &item.entry;
    let planned = item.planned.as_ref();
    let repo_dir = item.checkout.path();

    if !repo_dir.exists() {
        // `rwv update` re-clones missing members of the active
        // project — the settled repair verb for dangling references. See
        // update::run_update.
        return Err(format!(
            "{}: clone missing on disk; run `rwv update` from the workspace \
             to re-materialize missing manifest members, then re-run `rwv update --remote`",
            repo_path.as_str(),
        ));
    }

    let branch = entry.branch.on_remote();
    let Some(planned) = planned else {
        return Err(format!(
            "{}: its url '{}' resolves to no remote, so there is no remote to advance \
             from; give it a url that does with `rwv member set-url {} <url>`",
            repo_path.as_str(),
            entry.url,
            repo_path.as_str(),
        ));
    };

    // A pruning fetch, so a branch deleted upstream leaves no remote copy
    // that would still resolve.
    if use_reporter {
        reporter.out(&format!(
            "rwv update --remote: fetching {}",
            repo_path.as_str()
        ));
    }
    let fetched = crate::fetch::pruning_fetch(vcs, views, repo_dir, planned.add.as_ref())
        .map_err(|e| format!("{}: fetch failed: {e:#}", repo_path.as_str()));
    views.waited_over(&[repo_dir.to_path_buf()]);
    let fetched = fetched?;
    if let Some(remote) = fetched.fetch.unconfirmed.first() {
        return Err(format!(
            "{}: fetch failed: remote {}: {}",
            repo_path.as_str(),
            remote.remote,
            remote.cause
        ));
    }
    if use_reporter {
        for line in fetched.fetch.log.lines() {
            reporter.err(line);
        }
    }

    if item.feature {
        return feature_upstream_tip(views, item)
            .map_err(|e| format!("{}: {e:#}", repo_path.as_str()));
    }

    // No fallback to the local branch: a branch the remote lacks is an error.
    let view = views.store(vcs, repo_dir).ok();
    let on_remote = view
        .as_ref()
        .and_then(|view| view.on_remote(&planned.remote, &RawRefName::new(branch.branch())));
    match on_remote {
        Some(tip) => Ok(Some(tip)),
        None => {
            let local = RawRefName::new(entry.branch.local_counterpart().as_str());
            let unpublished = view.as_ref().is_some_and(|view| {
                view.resolved_tip(&local).is_some() && view.takes_in_from(&local).is_none()
            });
            match unpublished {
                true => Ok(None),
                false => Err(format!(
                    "{repo}: branch '{branch}' does not resolve on the remote \
                     — renamed or deleted upstream, or `branch` was never a branch (it \
                     tracks a branch only; it cannot pin a tag or SHA). \
                     `rwv member set-branch {repo} <branch>` declares the branch it tracks",
                    repo = repo_path.as_str(),
                    branch = branch.branch(),
                )),
            }
        }
    }
}

/// The tip of the feature branch's own upstream as last fetched: the remote
/// branch it takes in from, or the same-named branch it is given first.
/// `None` where it has none, or takes in from a branch of another name, which
/// [`refuse_backwards`] refuses.
fn feature_upstream_tip(
    views: &crate::views::Views,
    item: &WorkItem,
) -> anyhow::Result<Option<ResolvedRevisionId>> {
    let vcs = item.vcs.as_ref();
    let dir = item.checkout.path();
    let branch = RawRefName::new(item.expected.as_str());
    let remote = match crate::alignment::find_e(vcs, views, dir, &item.entry, &branch)? {
        crate::alignment::Found::OnRemote { tip, .. } => return Ok(Some(tip)),
        crate::alignment::Found::LocalGivenUpstream { upstream, .. } => upstream.remote,
        crate::alignment::Found::Local { .. } => match views
            .store(vcs, dir)
            .map(|view| view.takes_in_from(&branch).cloned())?
        {
            Some(upstream) => upstream.remote,
            None => return Ok(None),
        },
        crate::alignment::Found::Foreign { .. } | crate::alignment::Found::Nowhere => {
            return Ok(None)
        }
    };
    Ok(views
        .store(vcs, dir)
        .map(|view| view.copies_of(&branch))?
        .into_iter()
        .find(|copy| copy.remote == remote)
        .map(|copy| copy.tip))
}

/// Refuse, before any member moves, every member whose declared branch exists
/// nowhere, every feature branch that takes in from a branch of another name,
/// every member whose branch is checked out nowhere while its checkout is on
/// another branch, which the pin would leave behind, and every member whose re-pin does not descend from the commit the lock
/// pins for it: recording it would move the pin backward, and only a verb that
/// names the member may do that. The re-pin is the branch's own tip where the
/// branch already holds the upstream's or merges it, else the upstream's tip;
/// a member `--reset-to-upstream` names is re-pinned by name.
fn refuse_backwards(
    views: &crate::views::Views,
    items: &[WorkItem],
    fetched: &[Fetched],
    state: &State,
    project: &Project,
    aligner: &crate::alignment::Aligner,
    in_workweave: bool,
) -> anyhow::Result<()> {
    let lock = project.lock.as_ref();
    let mut report = crate::diagnosis::Report::default();
    for (item, tip) in items.iter().zip(fetched) {
        let dir = item.checkout.path();
        let vcs = item.vcs.as_ref();
        if dir.exists() {
            let branch = RawRefName::new(item.expected.as_str());
            match crate::alignment::find_e(vcs, views, dir, &item.entry, &branch)? {
                crate::alignment::Found::Nowhere if !item.feature => {
                    report.add(
                        crate::alignment::declared_nowhere(&item.repo_path, dir, &branch)
                            .by_verb("update")
                            .judge(vcs),
                    );
                    continue;
                }
                crate::alignment::Found::Foreign { upstream } if item.feature => {
                    report.add(
                        crate::diagnosis::State::PushBranchForeignUpstream
                            .of(&item.repo_path)
                            .member()
                            .bind("<m>", item.repo_path.as_str())
                            .bind("<repo>", item.repo_path.as_str())
                            .subject(format!(
                                "{branch} takes in from {}/{}",
                                upstream.remote, upstream.branch
                            ))
                            .checkout(dir)
                            .bind("<b>", &branch)
                            .judge(vcs),
                    );
                    continue;
                }
                _ => {}
            }
            if let (Some((Site::Refs(_), _)), Ok(Some(_))) = (
                site_of(views, item),
                views.on(vcs, dir).map(|on| on.attached().cloned()),
            ) {
                let member = crate::alignment::Member {
                    path: &item.repo_path,
                    entry: &item.entry,
                    dir,
                    vcs,
                };
                let plan = aligner.plan(views, &member, lock)?;
                if let Some(off) = aligner.refusal(views, &member, &plan, &item.repo_path)? {
                    report.add(off);
                    continue;
                }
            }
        }
        let Ok(Some(tip)) = tip else { continue };
        if state.flags.resets(&crate::manifest::RepoOperand::Member(
            item.repo_path.clone(),
        )) {
            continue;
        }
        let (label, repin) = match site_of(views, item) {
            Some((_, local)) => match views
                .store_handle(vcs, dir)
                .and_then(|store| store.history().relation(local.id(), tip.id()))
            {
                Ok(Relation::Ahead(_)) => ("the branch's tip", local),
                Ok(relation) if relation.is_diverged() && state.flags.merge_upstream => {
                    ("the branch's tip", local)
                }
                _ => ("the upstream's tip", tip.clone()),
            },
            None => ("the upstream's tip", tip.clone()),
        };
        let subject = match crate::alignment::pin_of(vcs, views, dir, lock, &item.repo_path)? {
            crate::alignment::Pin::None => continue,
            crate::alignment::Pin::Unreachable => "the pin is in no ref here".to_owned(),
            crate::alignment::Pin::At(pin) => match views
                .store_handle(vcs, dir)
                .and_then(|store| store.history().relation(repin.id(), pin.id()))
            {
                Ok(Relation::Same | Relation::Ahead(_)) | Err(_) => continue,
                Ok(relation) => lock::backwards_subject(label, &repin, &pin, relation),
            },
        };
        let member = crate::alignment::Member {
            path: &item.repo_path,
            entry: &item.entry,
            dir,
            vcs,
        };
        let candidate = lock::with_pins(&project.manifest, lock, [(&item.repo_path, &repin)]);
        let aligns = !in_workweave || item.checkout.is_workweave_slot();
        let rev = repin.id().short().to_owned();
        let offered = crate::member_pin::pin_refusals(views, aligner, &member, &candidate, aligns)?
            .is_empty()
            .then_some(rev.as_str());
        report.add(
            lock::backwards_line(&item.repo_path, dir, subject, offered)
                .by_verb("update")
                .judge(vcs),
        );
    }
    report.into_result()
}

/// A member whose branch, checked out nowhere, is at `tip`, moved there as a
/// ref from `before` where this run moved it: a checkout detached at `before`
/// or at a commit `tip` holds follows it, detached; any other stays where it
/// is.
fn follow_detached(
    views: &crate::views::Views,
    item: &WorkItem,
    before: Option<&ResolvedRevisionId>,
    tip: &ResolvedRevisionId,
) -> RepoOutcome {
    let vcs = item.vcs.as_ref();
    let dir = item.checkout.path();
    let describe = |e: VcsError| format!("{}: {e:#}", item.repo_path);
    let follows = |at: &ResolvedRevisionId| -> Result<bool, VcsError> {
        Ok(at != tip
            && (Some(at) == before
                || vcs
                    .open_store(dir)?
                    .history()
                    .is_ancestor(at.id(), tip.id())?))
    };
    let files = match views.on(vcs, dir).map_err(describe)? {
        On::Detached { at }
            if follows(&ResolvedRevisionId::from(at.clone())).map_err(describe)? =>
        {
            let departure = crate::alignment::Departure::of_move(vcs, views, dir, tip)
                .map_err(|e| format!("{}: {e:#}", item.repo_path))?;
            views
                .bring_to(
                    vcs,
                    dir,
                    crate::vcs::BringTo::Detach {
                        at: tip.id().clone(),
                        departure,
                    },
                    None,
                )
                .map_err(describe)?;
            crate::settle::settle_moved(
                vcs,
                views,
                dir,
                item.entry.role,
                crate::settle::Moved::from_revision(item.old.as_ref()),
            )
            .map_err(|e| format!("{}: {e:#}", item.repo_path))?
            .files
        }
        _ => None,
    };
    Ok((tip.id().as_str().to_owned(), files))
}

/// Advance the checkout onto `resolved`, the tip fetched for it
/// ([`advance_checkout`]), and return the commit it is then at.
fn advance_one(
    views: &crate::views::Views,
    item: &WorkItem,
    resolved: &ResolvedRevisionId,
) -> Result<String, String> {
    let vcs = item.vcs.as_ref();
    let repo_dir = item.checkout.path();
    advance_checkout(views, item, resolved)?;

    // Capture the new SHA after checkout for JSON reporting.
    let new_sha = views
        .named_head(vcs, repo_dir)
        .ok()
        .map(|r| r.id().as_str().to_owned())
        .unwrap_or_else(|| resolved.id().as_str().to_owned());

    Ok(new_sha)
}

fn advance(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    dir: &std::path::Path,
    to: &ResolvedRevisionId,
) -> Result<(), VcsError> {
    views
        .bring_to(
            vcs,
            dir,
            crate::vcs::BringTo::Advance {
                to: to.id().clone(),
                warrant: crate::vcs::MoveWarrant::FastForward,
            },
            None,
        )
        .map(drop)
}

/// Advance one checkout onto `target`, the tip fetched for its branch.
///
/// A checkout attached to the branch it is expected on is fast-forwarded;
/// one that is not fast-forwardable refuses, naming the reconcile. A checkout
/// attached to anything else refuses, naming `rwv update`. Inside a workweave
/// a member that follows its declared branch advances the ref the checkout is
/// on when `target` is a fast-forward, and `rwv sync` is named otherwise. A
/// detached HEAD moves by a detaching bring, which refuses a checkout stopped
/// in an operation. An unborn branch refuses.
fn advance_checkout(
    views: &crate::views::Views,
    item: &WorkItem,
    target: &ResolvedRevisionId,
) -> Result<(), String> {
    let vcs = item.vcs.as_ref();
    let repo_path = &item.repo_path;
    let entry = &item.entry;
    let repo_dir = item.checkout.path();
    let in_workweave = item.checkout.is_workweave_slot() && !item.feature;
    let describe = |e: VcsError| format!("{}: {e:#}", repo_path.as_str());

    let attached = match views.on(vcs, repo_dir).map_err(describe)? {
        On::Detached { at } => {
            if at == *target.id() {
                return Ok(());
            }
            let departure = crate::alignment::Departure::of_move(vcs, views, repo_dir, target)
                .map_err(|e| format!("{}: {e:#}", repo_path.as_str()))?;
            return views
                .bring_to(
                    vcs,
                    repo_dir,
                    crate::vcs::BringTo::Detach {
                        at: target.id().clone(),
                        departure,
                    },
                    None,
                )
                .map(drop)
                .map_err(describe);
        }
        On::Branch { name, tip: None } => {
            return Err(format!(
                "{}: branch '{name}' has no commits yet — rwv update --remote has no way \
                 to advance it to {}. Make an initial commit, or check out a branch \
                 that has one, then re-run.",
                repo_path.as_str(),
                target.display_str(),
            ));
        }
        On::Branch { name, .. } => name,
    };

    let head = views.head(vcs, repo_dir).map_err(describe)?;
    let store = views.store_handle(vcs, repo_dir).map_err(describe)?;
    let history = store.history();
    let holds_target = history
        .is_ancestor(target.id(), head.id())
        .map_err(describe)?;
    let is_fast_forward = &head == target
        || history
            .is_ancestor(head.id(), target.id())
            .map_err(describe)?;

    if in_workweave {
        if holds_target {
            return Ok(());
        }
        if is_fast_forward {
            return advance(vcs, views, repo_dir, target).map_err(describe);
        }
        return Err(format!(
            "{}: advancing '{attached}' to {} is not a fast-forward — this \
             workweave's checkout has diverged from that tip.\n  \
             Run `rwv sync` to reconcile the workweave with its parent, then \
             re-run `rwv update --remote`.",
            repo_path.as_str(),
            target.display_str(),
        ));
    }

    let counterpart = &item.expected;

    if item.feature && attached.as_str() != counterpart.as_str() {
        return Err(format!(
            "{}: is on branch '{attached}', not '{counterpart}', the branch it sits on \
             in this feature — rwv update --remote moves only that branch.\n  \
             Run `rwv update` to align the member, then re-run.",
            repo_path.as_str(),
        ));
    }
    if attached.as_str() != counterpart.as_str() {
        return Err(format!(
            "{}: is on branch '{attached}', not the local counterpart \
             ('{counterpart}') of the branch the manifest declares — \
             rwv update --remote moves only that branch, so it will not relocate one it \
             cannot relate to the tracking declaration.\n  \
             Run `rwv update` to align the member, then re-run.",
            repo_path.as_str(),
        ));
    }

    if holds_target {
        return Ok(());
    }
    if is_fast_forward {
        return advance(vcs, views, repo_dir, target).map_err(describe);
    }
    Err(format!(
        "{}: advancing '{attached}' to {} is not a fast-forward — the branch \
         carries commits '{declared}' on the remote does not have.\n  \
         Reconcile '{attached}' with its tracking tip yourself (ordinary \
         `git rebase` / `git merge`) and re-run.",
        repo_path.as_str(),
        target.display_str(),
        declared = entry.branch,
    ))
}

/// What the diverged members came to.
struct Settled {
    op: Option<Op>,
    repos: Vec<(PathBuf, Box<dyn Vcs>)>,
    /// Members whose branch is checked out nowhere and holds its upstream,
    /// with the tip a move as a ref took it from in this run.
    as_refs: BTreeMap<usize, Option<ResolvedRevisionId>>,
    /// Members `--reset-to-upstream` names.
    named: BTreeSet<RepoPath>,
}

enum Site {
    Checkout(RawRefName),
    Refs(RawRefName),
}

struct Divergence {
    idx: usize,
    site: Site,
    local: ResolvedRevisionId,
    relation: Relation,
}

/// Where the branch a member's advance moves lives, with its tip: attached
/// in the checkout, or checked out nowhere.
fn site_of(views: &crate::views::Views, item: &WorkItem) -> Option<(Site, ResolvedRevisionId)> {
    let dir = item.checkout.path();
    if !dir.exists() {
        return None;
    }
    let vcs = item.vcs.as_ref();
    let any_attached = item.checkout.is_workweave_slot() && !item.feature;
    match views.on(vcs, dir).map(|on| on.attached().cloned()) {
        Ok(Some(attached)) if any_attached || attached.as_str() == item.expected.as_str() => views
            .head(vcs, dir)
            .ok()
            .map(|head| (Site::Checkout(attached), head)),
        _ => {
            let branch = RawRefName::new(item.expected.as_str());
            let view = views.store(vcs, dir).ok()?;
            let local = view.resolved_tip(&branch)?;
            view.holders(&branch)
                .is_empty()
                .then_some((Site::Refs(branch), local))
        }
    }
}

/// The members whose branch differs from its upstream tip, with the place the
/// branch lives.
fn divergences(
    views: &crate::views::Views,
    items: &[WorkItem],
    fetched: &[Fetched],
) -> Vec<Divergence> {
    let mut found = Vec::new();
    for (idx, (item, tip)) in items.iter().zip(fetched).enumerate() {
        let Ok(Some(tip)) = tip else { continue };
        let Some((site, local)) = site_of(views, item) else {
            continue;
        };
        let Ok(relation) = views
            .store_handle(item.vcs.as_ref(), item.checkout.path())
            .and_then(|store| store.history().relation(local.id(), tip.id()))
        else {
            continue;
        };
        if relation != Relation::Same {
            found.push(Divergence {
                idx,
                site,
                local,
                relation,
            });
        }
    }
    found
}

/// A member branch other than the one this workspace expects that a commit
/// of the project branch's unpushed range declares, diverged from its
/// upstream and checked out nowhere: what `push` publishes and only a merge
/// or reset as refs can settle.
struct DeclaredElsewhere {
    idx: usize,
    branch: RawRefName,
    local: ResolvedRevisionId,
    upstream: ResolvedRevisionId,
    relation: Relation,
    remote: Option<crate::vcs::RemoteHandle>,
}

/// The branches [`DeclaredElsewhere`] names, and each commit of the unpushed
/// project range with the lock it records.
#[derive(Default)]
struct Elsewhere {
    found: Vec<DeclaredElsewhere>,
    range_locks: Vec<(crate::vcs::CommitInfo, crate::manifest::LockFile)>,
}

/// Each branch `named` names, judged as `<m>:<branch>` must be: a branch of
/// a member this update acts on, not the one this workspace expects for it,
/// that a commit of the project branch's unpushed range declares, that
/// exists here and no checkout holds; the ones off their upstream found.
fn declared_elsewhere(
    views: &crate::views::Views,
    items: &[WorkItem],
    project_dir: &Path,
    named: &[BranchOperand],
) -> anyhow::Result<Elsewhere> {
    use crate::refusal::RefusalKind::InapplicableFlag;
    if named.is_empty() {
        return Ok(Elsewhere::default());
    }
    let pvcs = crate::vcs::project_vcs();
    let Some(raw) = views.on(&*pvcs, project_dir)?.attached().cloned() else {
        crate::refuse!(
            InapplicableFlag,
            "`{}` names a branch a commit of the project branch's unpushed range declares, and \
             the project repo is on no branch",
            named[0]
        );
    };
    let tip = views.head(&*pvcs, project_dir)?;
    let url_remote = views
        .store(&*pvcs, project_dir)
        .map(|view| view.project_url_remote())?;
    let declared = crate::push::declared_by_unpushed_range(
        pvcs.as_ref(),
        views,
        project_dir,
        &raw,
        &tip,
        url_remote.as_ref(),
    )?;
    let mut found = Vec::new();
    for operand in named {
        let Some((idx, item)) = items
            .iter()
            .enumerate()
            .find(|(_, item)| item.repo_path == operand.repo)
        else {
            crate::refuse!(
                InapplicableFlag,
                "`{operand}` names no member this update acts on"
            );
        };
        let dir = item.checkout.path();
        let vcs = item.vcs.as_ref();
        let branch = &operand.branch;
        if branch.as_str() == item.expected.as_str() {
            crate::refuse!(
                InapplicableFlag,
                "`{operand}` names '{branch}', the branch this workspace expects for {m}; name \
                 it `{m}`",
                m = item.repo_path
            );
        }
        let declares = !item.feature
            && matches!(
                item.entry.role,
                crate::manifest::Role::Owned | crate::manifest::Role::Fork
            )
            && declared
                .get(&item.repo_path)
                .is_some_and(|names| names.contains(branch.as_str()));
        if !declares {
            crate::refuse!(
                InapplicableFlag,
                "`{operand}`: no commit of '{raw}' its push branch lacks declares '{branch}' for \
                 {m}; `<m>:<branch>` names only such a branch, and `{m}` names the one this \
                 workspace expects",
                m = item.repo_path
            );
        }
        let seen = views.store(vcs, dir)?;
        let Some(local) = seen.resolved_tip(branch) else {
            crate::refuse!(
                InapplicableFlag,
                "`{operand}`: {m} has no branch '{branch}' here",
                m = item.repo_path
            );
        };
        if let Some(holder) = seen.holders(branch).into_iter().next() {
            crate::refuse!(
                InapplicableFlag,
                "`{operand}`: '{branch}' is checked out in {}; run `rwv update --remote` in the \
                 workspace holding it, naming `{m}`",
                holder.display(),
                m = item.repo_path
            );
        }
        let Some((upstream_ref, upstream)) =
            crate::push_branch::upstream_copy(vcs, views, dir, branch, None)?
        else {
            crate::refuse!(
                InapplicableFlag,
                "`{operand}`: '{branch}' takes in from no upstream",
            );
        };
        let relation = views
            .store_handle(vcs, dir)?
            .history()
            .relation(local.id(), upstream.id())?;
        if relation == Relation::Same {
            continue;
        }
        let remote = match upstream_ref {
            crate::branch_ref::BranchRef::Remote { remote, .. } => Some(remote),
            crate::branch_ref::BranchRef::Local(_) => None,
        };
        found.push(DeclaredElsewhere {
            idx,
            branch: branch.clone(),
            local,
            upstream,
            relation,
            remote,
        });
    }
    let range_locks = match found.is_empty() {
        true => Vec::new(),
        false => crate::push::locks_of_unpushed_range(
            pvcs.as_ref(),
            views,
            project_dir,
            &raw,
            &tip,
            url_remote.as_ref(),
        )?,
    };
    Ok(Elsewhere { found, range_locks })
}

/// `e`'s merge as refs conflicts in `paths`, and no workspace can be opened
/// with it checked out: the routes that settle it without a merge. Where the
/// tip's declared branch holds every unpushed commit of `e`'s branch, the
/// reset alone; else a recorded copy onto it, or publishing the branch under
/// another name, then the reset. Each project commit of the unpushed range
/// whose pin a reset leaves only a restore point holding is listed.
fn judge_conflicting_as_refs(
    views: &crate::views::Views,
    item: &WorkItem,
    e: &DeclaredElsewhere,
    paths: &[String],
    range_locks: &[(crate::vcs::CommitInfo, crate::manifest::LockFile)],
    project: &ProjectName,
) -> anyhow::Result<crate::diagnosis::Judged> {
    use crate::diagnosis::Form;
    let vcs = item.vcs.as_ref();
    let dir = item.checkout.path();
    let declared = RawRefName::new(item.expected.as_str());
    let unpushed = views.unpushed_on(vcs, dir, &e.branch)?;
    let seen = views.store(vcs, dir)?;
    let declared_tip = seen.resolved_tip(&declared);
    let store = views.store_handle(vcs, dir)?;
    let history = store.history();
    let mut off_declared = Vec::new();
    for commit in &unpushed {
        let held = match &declared_tip {
            Some(tip) => history.is_ancestor(&commit.id, tip.id())?,
            None => false,
        };
        if !held {
            off_declared.push(commit.clone());
        }
    }
    let copied = match &declared_tip {
        Some(tip) => {
            let ids: Vec<crate::vcs::CommitId> = off_declared
                .iter()
                .map(|commit| commit.id.clone())
                .collect();
            history.copied_into(&ids, tip.id())?
        }
        None => BTreeSet::new(),
    };
    let lacking: Vec<&crate::vcs::CommitSummary> = off_declared
        .iter()
        .filter(|commit| !copied.contains(&commit.id))
        .collect();
    let (ahead, behind) = history
        .ahead_behind(e.upstream.id(), e.local.id())
        .unwrap_or((0, 0));
    let mut listing: Vec<String> = Vec::new();
    for (project_commit, lock) in range_locks {
        let Some(pin) = lock.get_entry(&item.repo_path).and_then(|entry| {
            views
                .handle(vcs, dir)
                .ok()?
                .resolve_spelled(&Spelled::in_lock(entry.version.as_str()))
                .ok()?
        }) else {
            continue;
        };
        if !off_declared.iter().any(|commit| &commit.id == pin.id()) {
            continue;
        }
        let route = match copied.contains(pin.id()) {
            true => format!("`{declared}` holds a recorded copy of it"),
            false => "copied and reset, the tip's pin carries a recorded copy of it".to_owned(),
        };
        listing.push(format!(
            "projects/{project} {} pins {}, which after the reset only a restore point holds; {route}",
            project_commit.id.short(),
            pin.id().short()
        ));
    }
    let mut judging = crate::diagnosis::State::PushBranchDiverged
        .of(&item.repo_path)
        .member()
        .checkout(dir)
        .by_verb(crate::diagnosis::UPDATE_REMOTE)
        .bind("<m>", item.repo_path.as_str())
        .bind("<repo>", format!("{}:{}", item.repo_path, e.branch))
        .bind("<b>", &declared)
        .subject(format!(
            "{ahead} ahead, {behind} behind; '{}' is checked out nowhere and its merge as refs \
             conflicts in {}",
            e.branch,
            paths.join(", ")
        ));
    if lacking.is_empty() {
        listing.insert(
            0,
            format!(
                "`{declared}` holds each commit of '{}' its upstream lacks",
                e.branch
            ),
        );
        return Ok(judging
            .listing(listing)
            .only_forms(&[Form::C3HeldByDeclared])
            .judge(vcs));
    }
    let mut lines: Vec<String> = lacking
        .iter()
        .map(|commit| format!("{} {}", commit.id.short(), commit.subject))
        .collect();
    lines.extend(listing);
    judging = judging
        .listing(lines)
        .bind_list(
            "<ids>",
            lacking
                .iter()
                .rev()
                .map(|commit| commit.id.short().to_owned()),
        )
        .bind("<sha>", e.local.id().short());
    let mut forms = Vec::new();
    if let Some(onto) = seen.holders(&declared).into_iter().next() {
        judging = judging.bind_place("<b-checkout>", &onto);
        forms.push(Form::C15ThenReset);
    }
    if let Some(remote) = &e.remote {
        judging = judging.bind("<r>", remote);
        forms.push(Form::C27ThenReset);
    }
    Ok(judging.only_forms(&forms).judge(vcs))
}

/// Refuse, all together and before anything moves, each member that has
/// diverged and no flag takes in; then reset and merge the ones a flag names,
/// under the op record.
/// Each member branch checked out nowhere that the resumed op journaled a
/// move of, with the tip its starting state holds: a continue finds it already
/// at its upstream, so no divergence names it, yet its pin and detached
/// checkout follow it as they would have in the run the kill cut short.
fn moved_before_the_kill(
    views: &crate::views::Views,
    items: &[WorkItem],
    op: &Op,
    take_in: &TakeInRecord,
) -> Vec<(usize, Option<ResolvedRevisionId>)> {
    let key = crate::op_state::SavepointKey::Op(op.id.clone());
    take_in
        .ref_moves()
        .filter_map(|moved| {
            let RepoKey::Member(path) = &moved.repo else {
                return None;
            };
            let idx = items.iter().position(|item| item.repo_path == *path)?;
            let item = &items[idx];
            let Some((Site::Refs(branch), _)) = site_of(views, item) else {
                return None;
            };
            if branch.as_str() != moved.branch {
                return None;
            }
            let saved = views
                .store(item.vcs.as_ref(), item.checkout.path())
                .ok()?
                .ref_savepoints(&key)
                .into_iter()
                .find(|saved| saved.branch == branch)?;
            Some((idx, Some(ResolvedRevisionId::from(saved.at))))
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn settle_diverged(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    project: &ProjectName,
    items: &[WorkItem],
    fetched: &[Fetched],
    held: &BTreeMap<usize, String>,
    selection: &Selection,
    state: &State,
) -> anyhow::Result<Settled> {
    let mut settled = Settled {
        op: None,
        repos: Vec::new(),
        as_refs: BTreeMap::new(),
        named: items
            .iter()
            .enumerate()
            .filter(|(idx, _)| !held.contains_key(idx))
            .map(|(_, item)| &item.repo_path)
            .filter(|path| {
                state
                    .flags
                    .resets(&crate::manifest::RepoOperand::Member((*path).clone()))
            })
            .cloned()
            .collect(),
    };
    if let Some((op, take_in)) = &state.resumed {
        settled
            .as_refs
            .extend(moved_before_the_kill(views, items, op, take_in));
    }
    let mut found = divergences(views, items, fetched);
    found.retain(|d| {
        let item = &items[d.idx];
        !held.contains_key(&d.idx) && !selection.branch_only(&item.repo_path, item.entry.role)
    });
    let project_vcs = crate::vcs::project_vcs();
    let project_dir = crate::workspace::project_dir(ctx.active_path(), project);
    for named in &state.flags.reset_to_upstream {
        let is_member = matches!(&named.repo, crate::manifest::RepoOperand::Member(path)
            if items.iter().any(|item| item.repo_path == *path));
        if !is_member {
            crate::refuse!(
                crate::refusal::RefusalKind::InapplicableFlag,
                "`--reset-to-upstream {named}` names no member this update acts on; the project \
                 repo is reset by `{}`",
                crate::workspace::spelled_here("rwv pull --reset-to-upstream".to_owned())
            );
        }
    }
    let mut named_branches: Vec<BranchOperand> = selection.branches.clone();
    for named in &state.flags.reset_to_upstream {
        if let (crate::manifest::RepoOperand::Member(repo), Some(branch)) =
            (&named.repo, &named.branch)
        {
            let operand = BranchOperand {
                repo: repo.clone(),
                branch: RawRefName::new(branch.clone()),
            };
            if !named_branches.contains(&operand) {
                named_branches.push(operand);
            }
        }
    }
    let elsewhere = declared_elsewhere(views, items, &project_dir, &named_branches)?;
    let mut report = crate::diagnosis::Report::default();
    let mut acting: Vec<(&Divergence, bool)> = Vec::new();
    let lineage = if state.flags.merge_upstream && !found.is_empty() {
        crate::feature_sync::feature_lineage(views, ctx, project)?
    } else {
        None
    };
    let ours = crate::manifest::Manifest::from_path(
        &project_dir.join(crate::manifest::Manifest::FILE_NAME),
    )?;
    for d in &found {
        let item = &items[d.idx];
        let dir = item.checkout.path();
        let vcs = item.vcs.as_ref();
        let tip = fetched[d.idx]
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .expect("a divergence has a tip");
        let operand = crate::manifest::RepoOperand::Member(item.repo_path.clone());
        let reset = state.flags.resets(&operand);
        let merging = state.flags.merge_upstream && d.relation.is_diverged();
        if !reset && matches!((&d.site, &d.relation), (Site::Refs(_), Relation::Ahead(_))) {
            settled.as_refs.insert(d.idx, None);
        }
        if !reset && !merging {
            if d.relation.is_diverged() {
                let (ahead, behind) = views.store_handle(vcs, dir).map_or((0, 0), |store| {
                    store
                        .history()
                        .ahead_behind(tip.id(), d.local.id())
                        .unwrap_or((0, 0))
                });
                let mut judging = crate::diagnosis::State::PushBranchDiverged
                    .of(&item.repo_path)
                    .member()
                    .checkout(dir)
                    .bind("<m>", item.repo_path.as_str())
                    .bind("<repo>", item.repo_path.as_str())
                    .subject(format!("{ahead} ahead, {behind} behind"));
                if !upstream_is_push_branch(vcs, views, dir, d) {
                    judging = judging.only(&[crate::diagnosis::ChoiceId::C2]);
                }
                report.add(judging.judge(vcs));
            }
            continue;
        }
        if reset {
            let branch = match &d.site {
                Site::Checkout(attached) => attached.clone(),
                Site::Refs(branch) => branch.clone(),
            };
            let member = JudgedCheckout::here(&item.repo_path, dir);
            let held = member.held_by_operation(vcs, views)?;
            crate::merge_upstream::judge_dependents(
                project_vcs.as_ref(),
                views,
                project,
                &project_dir,
                branch.as_str(),
                &mut report,
            )?;
            crate::merge_upstream::judge_reset(
                item.repo_path.as_str(),
                Some(tip),
                held.map(|held| held.judge(vcs)),
                &mut report,
            );
        } else {
            if matches!(
                item.entry.role,
                crate::manifest::Role::Owned | crate::manifest::Role::Fork
            ) {
                if let Some(lineage) = &lineage {
                    report.extend(lineage.judge_merge_upstream(
                        &ours,
                        &item.repo_path,
                        dir,
                        vcs,
                        views,
                        d.local.id(),
                        tip.id(),
                        crate::feature_sync::MergeUpstreamBy::UpdateRemote,
                    )?);
                }
            }
            let merging_its_tip = state.resumed.is_some()
                && views.checkout(vcs, dir).is_ok_and(|seen| {
                    crate::take_in::stopped_in(&seen, crate::vcs::StoppedKind::Merge)
                });
            match &d.site {
                Site::Checkout(_) if merging_its_tip => {}
                Site::Checkout(_) => {
                    let held = JudgedCheckout::here(&item.repo_path, dir).held_by_edits(
                        vcs,
                        views,
                        Counting::Tracked,
                    )?;
                    report.extend(held.map(|held| held.judge(vcs)));
                }
                Site::Refs(_) => {
                    let paths = views
                        .store_handle(vcs, dir)?
                        .history()
                        .merge(
                            tip.id(),
                            d.local.id(),
                            &crate::vcs::DerivedContentPolicy::keep_incoming(tip.id().clone()),
                        )?
                        .conflicts;
                    if !paths.is_empty() {
                        report.note(format!(
                            "{}: '{}' is checked out nowhere and its merge conflicts in {}; a \
                             conflict needs a workspace to stop in, so run it where the branch \
                             is checked out",
                            item.repo_path,
                            item.expected,
                            paths.join(", ")
                        ));
                    }
                }
            }
        }
        acting.push((d, reset));
    }
    let mut settling: Vec<(&DeclaredElsewhere, bool)> = Vec::new();
    for e in &elsewhere.found {
        let item = &items[e.idx];
        let dir = item.checkout.path();
        let vcs = item.vcs.as_ref();
        let reset = state.flags.resets_branch(
            &crate::manifest::RepoOperand::Member(item.repo_path.clone()),
            e.branch.as_str(),
        );
        if reset {
            crate::merge_upstream::judge_reset(
                item.repo_path.as_str(),
                Some(&e.upstream),
                None,
                &mut report,
            );
        } else if !e.relation.is_diverged() {
            continue;
        } else if !state.flags.merge_upstream {
            let operand = BranchOperand {
                repo: item.repo_path.clone(),
                branch: e.branch.clone(),
            };
            let (ahead, behind) = views.store_handle(vcs, dir).map_or((0, 0), |store| {
                store
                    .history()
                    .ahead_behind(e.upstream.id(), e.local.id())
                    .unwrap_or((0, 0))
            });
            report.add(
                crate::diagnosis::State::PushBranchDiverged
                    .of(&item.repo_path)
                    .member()
                    .checkout(dir)
                    .bind("<m>", &operand)
                    .bind("<repo>", &operand)
                    .subject(format!("'{}' {ahead} ahead, {behind} behind", e.branch))
                    .only_forms(&[
                        crate::diagnosis::Form::C2UpdateRemote,
                        crate::diagnosis::Form::C3UpdateRemote,
                    ])
                    .judge(vcs),
            );
            continue;
        } else if let paths @ [_, ..] = views
            .store_handle(vcs, dir)?
            .history()
            .merge(
                e.upstream.id(),
                e.local.id(),
                &crate::vcs::DerivedContentPolicy::keep_incoming(e.upstream.id().clone()),
            )?
            .conflicts
            .as_slice()
        {
            report.add(judge_conflicting_as_refs(
                views,
                item,
                e,
                paths,
                &elsewhere.range_locks,
                project,
            )?);
        }
        settling.push((e, reset));
    }
    report.into_result()?;
    let moved: Vec<_> = acting
        .iter()
        .map(|(d, _)| {
            let item = &items[d.idx];
            (item.repo_path.clone(), item.expected.as_str().to_owned())
        })
        .chain(
            settling
                .iter()
                .map(|(e, _)| (items[e.idx].repo_path.clone(), e.branch.as_str().to_owned())),
        )
        .map(|(path, branch)| (crate::manifest::RepoKey::Member(path), branch))
        .collect();
    crate::landing_claim::refuse_moving_claimed(
        project_vcs.as_ref(),
        views,
        &project_dir,
        project,
        &moved,
        None,
    )?;
    if acting.is_empty() && settling.is_empty() && state.resumed.is_none() {
        return Ok(settled);
    }

    let mut repos: Vec<(PathBuf, Box<dyn Vcs>)> =
        vec![(project_dir.clone(), crate::vcs::project_vcs())];
    for item in items {
        if item.checkout.path().exists() {
            repos.push((
                item.checkout.path().to_path_buf(),
                vcs_for(item.entry.vcs_type),
            ));
        }
    }
    let op = match &state.resumed {
        Some((op, _)) => {
            op.refile(views, &repos)?;
            Op::adopt(op)
        }
        None => {
            let mut record = state.flags.to_record();
            record.roles = state.wire.roles.clone();
            record.repos = state.wire.repos.clone();
            record.commit = state.committing.is_some();
            record.message = state.committing.clone().flatten();
            record.no_materialize = state.wire.no_materialize;
            for (item, tip) in items.iter().zip(fetched) {
                if let Ok(Some(tip)) = tip {
                    record
                        .upstream_tips
                        .insert(RepoKey::Member(item.repo_path.clone()), tip.id().clone());
                }
            }
            Op::begin(
                views,
                ctx.active_path(),
                project,
                OpVerb::UpdateRemote,
                None,
                record,
                &repos,
            )?
        }
    };
    let workspace = ctx.active_path();
    for (d, reset) in &acting {
        if !reset {
            continue;
        }
        let item = &items[d.idx];
        let tip = fetched[d.idx]
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .expect("a divergence has a tip");
        let (branch, on) = match &d.site {
            Site::Checkout(attached) => (attached.clone(), Some(attached)),
            Site::Refs(branch) => (branch.clone(), None),
        };
        let backup = crate::merge_upstream::reset_to_upstream(
            workspace,
            RepoKey::Member(item.repo_path.clone()),
            item.vcs.as_ref(),
            views,
            item.checkout.path(),
            &branch,
            on.is_some(),
            tip,
        )?;
        eprintln!(
            "rwv update --remote: {}: reset '{branch}' to its upstream {}, keeping {} in restore point {backup}",
            item.repo_path,
            tip.id().short(),
            d.local.id().short()
        );
        if on.is_none() {
            settled.as_refs.insert(d.idx, Some(d.local.clone()));
        }
    }
    for (d, reset) in &acting {
        if *reset {
            continue;
        }
        let item = &items[d.idx];
        let tip = fetched[d.idx]
            .as_ref()
            .ok()
            .and_then(Option::as_ref)
            .expect("a divergence has a tip");
        let message = format!("Merge the upstream of {} into it", item.expected);
        let merged = merge_member(
            views,
            matches!(d.site, Site::Refs(_)),
            workspace,
            &item.repo_path,
            &item.entry,
            item.checkout.path(),
            tip.id(),
            Order::SourceFirst,
            &message,
            crate::vcs::DerivedContentPolicy::keep_incoming(tip.id().clone()),
        );
        match merged {
            Ok(joined) => {
                if joined.tip().is_some() {
                    eprintln!(
                        "rwv update --remote: {}: merged its upstream {}",
                        item.repo_path,
                        tip.id().short()
                    );
                }
                if matches!(d.site, Site::Refs(_)) {
                    settled.as_refs.insert(d.idx, Some(d.local.clone()));
                }
            }
            Err(MemberStop::Conflict(conflicted)) => {
                return Err(conflict_stop(
                    "update --remote",
                    workspace,
                    &crate::op_state::resume_command_at(OpVerb::UpdateRemote, workspace),
                    &conflicted,
                    item.vcs.as_ref(),
                    &[],
                ));
            }
            Err(MemberStop::Refused(error)) => return Err(error),
        }
    }
    for (e, reset) in &settling {
        let item = &items[e.idx];
        let dir = item.checkout.path();
        if *reset {
            let backup = crate::merge_upstream::reset_to_upstream(
                workspace,
                RepoKey::Member(item.repo_path.clone()),
                item.vcs.as_ref(),
                views,
                dir,
                &e.branch,
                false,
                &e.upstream,
            )?;
            eprintln!(
                "rwv update --remote: {}: reset '{}' to its upstream {}, keeping {} in restore point {backup}",
                item.repo_path,
                e.branch,
                e.upstream.id().short(),
                e.local.id().short()
            );
            continue;
        }
        let message = format!("Merge the upstream of {} into it", e.branch);
        let merged = crate::project_merge::merge_branch_as_refs(
            workspace,
            &item.repo_path,
            item.vcs.as_ref(),
            views,
            dir,
            &e.branch,
            e.upstream.id(),
            Order::SourceFirst,
            &message,
            crate::vcs::DerivedContentPolicy::keep_incoming(e.upstream.id().clone()),
        );
        match merged {
            Ok(_) => eprintln!(
                "rwv update --remote: {}: merged the upstream {} into '{}'",
                item.repo_path,
                e.upstream.id().short(),
                e.branch
            ),
            Err(MemberStop::Conflict(conflicted)) => {
                return Err(conflict_stop(
                    "update --remote",
                    workspace,
                    &crate::op_state::resume_command_at(OpVerb::UpdateRemote, workspace),
                    &conflicted,
                    item.vcs.as_ref(),
                    &[],
                ));
            }
            Err(MemberStop::Refused(error)) => return Err(error),
        }
    }
    settled.op = Some(op);
    settled.repos = repos;
    Ok(settled)
}

fn upstream_is_push_branch(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    d: &Divergence,
) -> bool {
    let branch = match &d.site {
        Site::Checkout(attached) => attached.clone(),
        Site::Refs(branch) => branch.clone(),
    };
    crate::push_branch::upstream_is_push_branch(vcs, views, dir, &branch, None)
}
