//! `rwv push` — publish a weave branch: its members' branches, then its
//! record, then the project branch.
//!
//! The project branch carries the lock that pins each member's commit, so it
//! is published last: collaborators who clone or update from it must never
//! find a lock naming a commit no remote holds. The record travels with the
//! branch it describes, ahead of it, so a branch rwv publishes is published
//! with its record.

use crate::alignment::{Accounting, Aligner, Member as AlignedMember, Pin, Target};
use crate::branch_ref::BranchRef;
use crate::cli::consent::{Lease, OverwriteConsent};
use crate::diagnosis::{ChoiceId, Fact, FactKind, Form, Judged, Report, State};
use crate::manifest::{
    LockFile, Manifest, ProjectName, RepoEntry, RepoOperand, RepoPath, Role, VcsType,
};
use crate::parallel::{run_in_parallel, OutputMode, Reporter};
use crate::push_branch::{NewerOfBranchAndUpstream, Standing};
use crate::records::{BranchName, Published, Record, Store};
use crate::refusal::RefusalKind;
use crate::selector::RepoFilter;
use crate::vcs::{
    project_vcs, vcs_for, BackupSource, CommitId, LocalRefName, On, PublishRef, Range, RawRefName,
    RemoteHandle, Replace, ResolvedRevisionId, Spelled, Vcs,
};
use crate::whose::change::{Change, RemoteBranchAt, RemoteDeed, RemoteTipAt, StoreAt, Words};
use crate::whose::facts::Facts;
use crate::whose::pins::WhosePins;
use crate::whose::readers::ever_ours;
use crate::whose::{self, Hold};
use crate::workspace::{project_dir, project_rel_path, WorkspaceContext};
use anyhow::Context;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Schema URL for `rwv push --json` output. Pins to the committed artifact
/// under `docs/reference/schemas/push.json`. Emitted as the top-level
/// `$schema` field of the [`PushJsonOutput`] envelope.
pub const PUSH_SCHEMA_URL: &str = crate::schema_url::schema_url!("push");

/// One per-repo outcome record in `rwv push --json` output.
///
/// Member-repo records use `kind` values `pushed`, `skipped`, and `failed`.
/// The project-repo record uses `kind` values `project-repo-pushed` and
/// `project-repo-failed`, and the record of the branch `records-published` and
/// `records-rejected`, making each distinguishable from member-repo records in
/// the same flat `outcomes` array.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PushOutcomeOutput {
    /// Member repo was pushed successfully.
    Pushed {
        path: String,
        absolute_path: crate::path_spelling::WirePath,
        /// What an `--overwrite` replaced; absent where nothing was.
        #[serde(skip_serializing_if = "Option::is_none")]
        replaced: Option<ReplacedOutput>,
        /// The tags the VCS published with the branch, as the repo is set to
        /// (git: `push.followTags`); absent where there were none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tags: Vec<String>,
    },
    /// Member repo was skipped (e.g. by a selector filter).
    Skipped {
        path: String,
        absolute_path: crate::path_spelling::WirePath,
    },
    /// Member repo push failed.
    Failed {
        path: String,
        absolute_path: crate::path_spelling::WirePath,
        /// Free-form error message from the git push attempt.
        message: String,
    },
    /// The branch's record, and the drops this machine had made, reached the
    /// remote the project branch publishes to.
    RecordsPublished {
        path: String,
        absolute_path: crate::path_spelling::WirePath,
        project: ProjectName,
        /// The entries the publish removed from the remote's records.
        dropped: Vec<String>,
    },
    /// The remote refused its records branch. For the remote's default branch
    /// recorded as `declared` the project branch was published all the same.
    RecordsRejected {
        path: String,
        absolute_path: crate::path_spelling::WirePath,
        project: ProjectName,
        /// What the remote answered. The project branch is published all the
        /// same, without its record there.
        message: String,
    },
    /// Project repo was pushed successfully (always the last record).
    ProjectRepoPushed {
        path: String,
        absolute_path: crate::path_spelling::WirePath,
        /// The project name (e.g. `"my-app"`). Distinguishes the project repo's
        /// path convention (`projects/<name>/`) from member-repo paths.
        project: ProjectName,
        /// What an `--overwrite` replaced; absent where nothing was.
        #[serde(skip_serializing_if = "Option::is_none")]
        replaced: Option<ReplacedOutput>,
        /// The tags the VCS published with the branch, as the repo is set to
        /// (git: `push.followTags`); absent where there were none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tags: Vec<String>,
    },
    /// Project repo push failed.
    ProjectRepoFailed {
        path: String,
        absolute_path: crate::path_spelling::WirePath,
        project: ProjectName,
        /// Free-form error message from the git push attempt.
        message: String,
    },
}

/// The commit a push branch was at before an `--overwrite` replaced it.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReplacedOutput {
    pub commit: CommitId,
    /// The restore point that holds it, as `rwv restore-point drop` names it;
    /// absent where the push published rwv's own rebase of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restore_point: Option<String>,
}

impl ReplacedOutput {
    fn line(&self, repo: &dyn std::fmt::Display, target: &RemoteHandle) -> String {
        let kept = match &self.restore_point {
            Some(name) => format!(", kept here as restore point {name}"),
            None => String::new(),
        };
        let was = self.commit.short();
        format!("rwv push: {repo}: replaced {was} on {target}{kept}")
    }
}

impl PushOutcomeOutput {
    /// True when this record represents a failure (either manifest or project-repo).
    pub fn is_failure(&self) -> bool {
        matches!(self, Self::Failed { .. } | Self::ProjectRepoFailed { .. })
    }
}

/// Top-level envelope for `rwv push --json`.
///
/// Shape: `{ "$schema": "<url>", "outcomes": [<PushOutcomeOutput>, ...] }`.
/// Member-repo records appear first, sorted by repo path; the branch's record
/// and the project-repo record follow, in that order. Consumers can
/// distinguish the project-repo record by checking `kind` for
/// `"project-repo-pushed"` or `"project-repo-failed"`.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct PushJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    pub outcomes: Vec<PushOutcomeOutput>,
    /// Each repo push judged before refusing, with that state's choices.
    /// Empty, not absent, when nothing was refused on a repo's state; a
    /// project repo withheld because members' pushes failed lists each of
    /// those members as `publish` `withheld`.
    pub refused: Vec<crate::diagnosis::JudgedOutput>,
    /// Each repo push judged and went past without refusing it: a branch
    /// behind its push branch, one whose upstream is gone, a merge whose
    /// unmerged pin a later lock waived, with that state's choices.
    pub reported: Vec<crate::diagnosis::JudgedOutput>,
    /// Resolved workspace coordinates (weave root, optional workweave
    /// identity, project). Absent when no project is resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<crate::workspace::Resolution>,
}

/// What `rwv push` does once its preconditions pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushMode {
    /// Print the plan and push nothing.
    DryRun,
    Publish,
}

/// What an invocation of `rwv push` asked for.
pub struct PushRequest<'a> {
    pub mode: PushMode,
    /// The `--role` and `--repo` selectors; none pushes `owned` and `fork`
    /// members, the record and the project branch.
    pub filter: &'a RepoFilter,
    /// The repos `--overwrite` names.
    pub overwrite: &'a OverwriteConsent,
    /// `--branch`: push this weave branch instead of the checked-out one.
    pub branch: Option<&'a str>,
    /// Workers for the member fetches and pushes; the project repo always
    /// goes last, alone.
    pub jobs: usize,
    pub output: OutputMode,
}

/// The weave branch being pushed, and what the push reads of it.
struct Pushed {
    project: ProjectName,
    project_dir: PathBuf,
    workweave_dir: Option<PathBuf>,
    branch: BranchName,
    raw: RawRefName,
    /// The commit the push judges and publishes.
    tip: ResolvedRevisionId,
    /// The project repo has it checked out here.
    checked_out: bool,
    record: Record,
    manifest: Manifest,
    lock: Option<LockFile>,
}

impl Pushed {
    fn is_feature(&self) -> bool {
        matches!(self.record, Record::Feature { .. })
    }

    /// The branch a member of `role` is expected on for this weave branch.
    fn expected(&self, role: Role, entry: &RepoEntry) -> RawRefName {
        if self.is_feature() && matches!(role, Role::Owned | Role::Fork) {
            self.raw.clone()
        } else {
            RawRefName::new(entry.branch.local_counterpart().as_str())
        }
    }
}

struct Member {
    path: RepoPath,
    entry: RepoEntry,
    dir: PathBuf,
    vcs: Box<dyn Vcs>,
    /// The push acts on this member: it selects it by default, by role or by
    /// name.
    acting: bool,
    url: Option<crate::registry::CloneUrl>,
}

/// A member branch to publish.
struct PushPlanItem {
    repo_path: RepoPath,
    branch: String,
    vcs_type: VcsType,
    publish_ref: PublishRef,
    /// Where the branch publishes: its push target.
    target: RemoteHandle,
    replace: Replace,
    /// The live pins on the member, judged where a leased overwrite replaces
    /// the push branch.
    held_pins: Vec<crate::pins::LivePin>,
}

/// Outcome of pushing a single manifest repo.
enum PushOutcome {
    Pushed(Sent),
    Failed(String),
}

/// What a publish did at the remote beside moving the branch.
struct Sent {
    replaced: Option<ReplacedOutput>,
    tags: Vec<String>,
}

impl Sent {
    fn lines<'a>(
        &'a self,
        repo: &'a str,
        target: &'a RemoteHandle,
    ) -> impl Iterator<Item = String> + 'a {
        let replaced = self.replaced.iter();
        let replaced = replaced.map(move |replaced| replaced.line(&repo, target));
        let tags = self.tags.iter();
        replaced.chain(
            tags.map(move |tag| format!("rwv push: {repo}: published tag {tag} on {target}")),
        )
    }
}

fn project_label(project: &ProjectName) -> String {
    project_rel_path(project).to_string()
}

fn print_envelope(
    outcomes: Vec<PushOutcomeOutput>,
    refusal: &anyhow::Error,
    reported: &Report,
    ctx: &WorkspaceContext,
) {
    let envelope = PushJsonOutput {
        schema_url: PUSH_SCHEMA_URL.to_string(),
        outcomes,
        refused: crate::diagnosis::refused_output(refusal),
        reported: reported.output(),
        resolution: Some(ctx.resolution()),
    };
    if let Ok(out) = serde_json::to_string_pretty(&envelope) {
        outln!("{out}");
    }
}

/// Refuse in the shape the output mode asks for, then hand the refusal back.
fn refuse_json(
    request: &PushRequest<'_>,
    ctx: &WorkspaceContext,
    outcomes: Vec<PushOutcomeOutput>,
    reported: &Report,
    refusal: anyhow::Error,
) -> anyhow::Error {
    if request.output.is_json() {
        print_envelope(outcomes, &refusal, reported, ctx);
    }
    refusal
}

/// Run `rwv push` for the current workspace context.
///
/// Pushes the weave branch checked out here (or `--branch`'s) from any
/// workspace, on a branch that has a record and a name rwv publishes. With no
/// selector it pushes the `owned` and `fork` members' branches, then the
/// branch's record and the drops this machine has made, then the project
/// branch; `--role` and `--repo` push only the repos they select, and the
/// project branch and the record only where `projects/<name>` is named.
/// A `dependency` or `reference` member is pushed only when named. Nothing
/// here writes `rwv.lock`.
///
/// Every refusal is reported before anything is published, and the project
/// branch is withheld while any pin its lock holds is not reached as the pin
/// gate requires or any member push failed. A remote that refuses the record
/// is reported, and the project branch is published without it.
pub fn run_push(ctx: &WorkspaceContext, request: PushRequest<'_>) -> anyhow::Result<()> {
    let pvcs = project_vcs();
    let views = &crate::views::Views::new();
    let pushed = resolve(ctx, &request, pvcs.as_ref(), views)?;
    let json_refusal = |reported: &Report, e: anyhow::Error| -> anyhow::Error {
        refuse_json(&request, ctx, Vec::new(), reported, e)
    };
    let nothing_reported = Report::default();

    if pushed.checked_out && request.mode == PushMode::Publish {
        let project_aligner = Aligner::open(
            views,
            ctx.active_path(),
            &pushed.project,
            Accounting::default(),
        )?;
        crate::entry_report::report(
            views,
            "push",
            ctx,
            &project_aligner,
            &pushed.project_dir,
            &pushed.manifest,
            false,
        );
        project_aligner.report_record_change(views, "push")?;
    }

    let members = members_of(ctx, &request, &pushed);
    let acting_roles = request.filter.is_empty();
    let push_project = acting_roles || request.filter.names_text(&project_label(&pushed.project));
    let published: Vec<_> = push_project
        .then_some(crate::manifest::RepoKey::Project)
        .into_iter()
        .chain(
            members
                .iter()
                .filter(|member| member.acting)
                .map(|member| crate::manifest::RepoKey::Member(member.path.clone())),
        )
        .map(|repo| (repo, pushed.branch.to_string()))
        .collect();
    crate::landing_claim::refuse_moving_claimed(
        pvcs.as_ref(),
        views,
        &pushed.project_dir,
        &pushed.project,
        &published,
        None,
    )
    .map_err(|e| json_refusal(&nothing_reported, e))?;
    validate_overwrites(views, ctx, &request, &pushed, &members, push_project)
        .map_err(|e| json_refusal(&nothing_reported, e))?;

    let project_url_remote = views
        .store(&*pvcs, &pushed.project_dir)
        .map(|view| view.project_url_remote())
        .with_context(|| format!("failed to read the remotes of {}", pushed.project))?;

    let mut fetched =
        locate_url_remotes(&members, views).map_err(|e| json_refusal(&nothing_reported, e))?;
    say_what_is_read(pvcs.as_ref(), views, &pushed, project_url_remote.as_ref())
        .map_err(|e| json_refusal(&nothing_reported, e))?;
    let first = judge(
        ctx,
        &request,
        &pushed,
        &members,
        pvcs.as_ref(),
        views,
        project_url_remote.as_ref(),
        &fetched,
        push_project,
    );
    let wanted = first.plan.contact(&members, push_project);
    let judgment = if wanted.is_empty() {
        first
    } else {
        contact(
            &request,
            &pushed,
            &members,
            pvcs.as_ref(),
            views,
            project_url_remote.as_ref(),
            &mut fetched,
            &wanted,
        )
        .map_err(|e| json_refusal(&nothing_reported, e))?;
        judge(
            ctx,
            &request,
            &pushed,
            &members,
            pvcs.as_ref(),
            views,
            project_url_remote.as_ref(),
            &fetched,
            push_project,
        )
    };
    let plan = judgment
        .settle(&request)
        .map_err(|(reported, e)| json_refusal(&reported, e))?;

    if request.mode == PushMode::DryRun {
        if plan.project.as_ref().is_some_and(|p| p.push_branch) && push_project {
            let pending = plan
                .items
                .iter()
                .map(|item| (item.repo_path.clone(), item.publish_ref.commit().clone()))
                .collect();
            gated(
                &request,
                &pushed,
                &members,
                pvcs.as_ref(),
                views,
                project_url_remote.as_ref(),
                &fetched,
                &plan.in_target,
                &pending,
            )
            .and_then(Report::into_result)
            .map_err(|e| json_refusal(&nothing_reported, e))?;
        }
        return plan.print_dry_run(&pushed, &members, pvcs.as_ref(), views, push_project);
    }

    publish(
        ctx,
        &request,
        &pushed,
        &members,
        pvcs.as_ref(),
        views,
        project_url_remote.as_ref(),
        &fetched,
        plan,
        push_project,
    )
}

/// The weave branch to push, with the record and the manifest and lock it
/// is judged against; refuses a detached workspace, a name rwv does not
/// publish, a branch with no record or one that reads as no one value.
fn resolve(
    ctx: &WorkspaceContext,
    request: &PushRequest<'_>,
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
) -> anyhow::Result<Pushed> {
    let (project, workweave_dir) = crate::lock::scope(ctx)?;
    let dir = project_dir(ctx.active_path(), &project);
    let attachment = views
        .on(pvcs, &dir)
        .with_context(|| format!("failed to read current branch for {project}"))?;
    let current = match &attachment {
        On::Branch {
            name: attached,
            tip: Some(_),
        } => attached.to_string(),
        On::Branch {
            name: unborn,
            tip: None,
        } => crate::refuse!(
            RefusalKind::HeadNotOnBranch,
            "rwv push: project repo at projects/{project}/ is on branch '{unborn}' with no \
             commits yet; make an initial commit before pushing"
        ),
        On::Detached { .. } => {
            let aligner = Aligner::open(views, ctx.active_path(), &project, Accounting::default())?;
            crate::lock::refuse_detached(views, &aligner, &project)?;
            crate::refuse!(
                RefusalKind::HeadNotOnBranch,
                "rwv push: project repo at projects/{project}/ stands on no branch; \
                 check out the branch to publish first"
            );
        }
    };
    let (text, checked_out) = match request.branch {
        Some(named) if named != current => (named.to_owned(), false),
        _ => (current, true),
    };
    let branch = crate::branch::named(pvcs, &project, &dir, &text)?;
    if crate::naming::workweave_name_in(&project, branch.as_str()).is_some() {
        return Err(State::NameMinted
            .of(project_label(&project))
            .project_repo()
            .subject(&branch)
            .checkout(&dir)
            .judge(pvcs)
            .refused());
    }
    let raw = RawRefName::new(branch.as_str());
    let tip = views
        .store(pvcs, &dir)
        .map(|view| view.resolved_tip(&raw))?;
    if tip.is_none() && !checked_out {
        return Err(State::NameNoSuchBranch
            .of(project_label(&project))
            .project_repo()
            .subject(&branch)
            .judge(pvcs)
            .refused());
    }
    let record = match request.mode {
        PushMode::Publish => crate::branch::recorded_value(pvcs, views, &project, &dir, &branch)?,
        PushMode::DryRun => {
            crate::branch::recorded_value_unwritten(pvcs, views, &project, &dir, &branch)?
        }
    };
    let tip = tip.expect("an attached branch with commits has a tip");
    if checked_out {
        refuse_uncommitted_project_state(pvcs, views, &dir, &project, request.output)
            .map_err(|e| refuse_json(request, ctx, Vec::new(), &Report::default(), e))?;
    }
    let (manifest, lock) = {
        let (manifest, lock) = crate::switch::committed_files(pvcs, views, &dir, &tip)?;
        let manifest = match manifest {
            Ok(manifest) => manifest,
            Err(e) if checked_out => {
                return Err(e.context(format!("failed to load rwv.toml at {branch}")))
            }
            Err(e) => {
                return Err(State::UnparseableProjectAt
                    .of(project_label(&project))
                    .project_repo()
                    .subject(&branch)
                    .listing([format!("{e:#}")])
                    .bind("<b>", &branch)
                    .fixed_on_branch(&branch)
                    .by_verb("push")
                    .judge(pvcs)
                    .refused())
            }
        };
        (manifest, lock)
    };
    crate::names::require_feature_names(
        views,
        ctx.active_path(),
        &crate::names::NameScan::of(views, ctx.primary_path(), ctx.active_path(), &project)?,
        &branch,
        &record,
        &manifest,
        Some("push"),
    )?;
    Ok(Pushed {
        project,
        project_dir: dir,
        workweave_dir,
        branch,
        raw,
        tip,
        checked_out,
        record,
        manifest,
        lock,
    })
}

fn members_of(ctx: &WorkspaceContext, request: &PushRequest<'_>, pushed: &Pushed) -> Vec<Member> {
    pushed
        .manifest
        .iter_entries()
        .map(|(path, entry)| {
            let dir = crate::workspace::member_checkout_dir(
                path,
                ctx.primary_path(),
                pushed.workweave_dir.as_deref(),
            )
            .path()
            .to_path_buf();
            let acting = if request.filter.is_empty() {
                matches!(entry.role, Role::Owned | Role::Fork)
            } else {
                request.filter.matches(path, entry.role)
            };
            Member {
                path: path.clone(),
                entry: entry.clone(),
                dir,
                vcs: vcs_for(entry.vcs_type),
                acting,
                url: crate::registry::resolve_to_clone_info(&entry.url)
                    .ok()
                    .map(|info| info.url),
            }
        })
        .collect()
}

/// `--overwrite` names repos this push acts on, and none of them is a branch
/// something declares.
fn validate_overwrites(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    request: &PushRequest<'_>,
    pushed: &Pushed,
    members: &[Member],
    push_project: bool,
) -> anyhow::Result<()> {
    let mut accounting = None;
    for operand in request.overwrite.named() {
        match operand {
            RepoOperand::Project(name) => {
                if *name != pushed.project || !push_project {
                    crate::refuse!(
                        RefusalKind::InapplicableFlag,
                        "rwv push: `--overwrite {operand}` names a repo this push does not \
                         publish; `projects/{}` is published when no selector narrows the push \
                         or `--repo projects/{}` names it",
                        pushed.project,
                        pushed.project
                    );
                }
                if pushed.record == Record::Declared {
                    return Err(State::ProtectedDeclaredMode
                        .of(project_label(&pushed.project))
                        .project_repo()
                        .subject(&pushed.branch)
                        .by_verb("push")
                        .judge(project_vcs().as_ref())
                        .refused());
                }
            }
            RepoOperand::Member(path) => {
                let Some(member) = members.iter().find(|m| &m.path == path && m.acting) else {
                    crate::refuse!(
                        RefusalKind::InapplicableFlag,
                        "rwv push: `--overwrite {operand}` names no member this push publishes; \
                         a `dependency` or `reference` member is published only when `--repo` \
                         or `--role` names it"
                    );
                };
                let expected = pushed.expected(member.entry.role, &member.entry);
                if accounting.is_none() {
                    accounting = Some(Accounting::scan_sharing(
                        views,
                        ctx.primary_path(),
                        ctx.active_path(),
                        &pushed.project,
                    )?);
                }
                let accounting = accounting.as_ref().expect("scanned just above");
                let declarers = accounting.declarers(&member.path, expected.as_str());
                if !declarers.is_empty() {
                    return Err(State::ProtectedDeclared
                        .of(&member.path)
                        .member()
                        .subject(&expected)
                        .listing(declarers)
                        .bind("<m>", &member.path)
                        .without(&[ChoiceId::C12])
                        .by_verb("push")
                        .judge(project_vcs().as_ref())
                        .refused());
                }
            }
        }
    }
    Ok(())
}

/// Each repo's url remote, the url remotes still to add, the repos whose
/// remotes were fetched, and the remotes whose fetch could not complete.
#[derive(Default, Clone)]
struct Fetched {
    url_remotes: BTreeMap<RepoPath, Option<RemoteHandle>>,
    to_add: BTreeMap<RepoPath, crate::vcs::AbsentRemote>,
    contacted: BTreeSet<String>,
    unconfirmed: BTreeMap<String, Vec<crate::vcs::UnconfirmedRemote>>,
}

impl Fetched {
    fn url_remote(&self, path: &RepoPath) -> Option<&RemoteHandle> {
        self.url_remotes.get(path).and_then(Option::as_ref)
    }
}

/// The repos whose remotes a push contacts: those it publishes to, or judges
/// a publish for, and no other.
#[derive(Default)]
struct Contact {
    project: bool,
    members: BTreeSet<RepoPath>,
}

impl Contact {
    fn is_empty(&self) -> bool {
        !self.project && self.members.is_empty()
    }
}

/// Each member's url remote as the clone holds it, or as the fetch will add
/// it; nothing is added or fetched. A name held by another url refuses.
fn locate_url_remotes(members: &[Member], views: &crate::views::Views) -> anyhow::Result<Fetched> {
    let mut report = Report::default();
    let mut fetched = Fetched::default();
    for member in members {
        let planned = match (&member.url, member.dir.exists()) {
            (Some(url), true) => {
                match crate::url_remote::find(
                    member.vcs.as_ref(),
                    views,
                    &member.path,
                    "push",
                    &member.dir,
                    url,
                )?
                .plan()
                {
                    Ok(planned) => Some(planned),
                    Err(judged) => {
                        report.add(*judged);
                        None
                    }
                }
            }
            _ => None,
        };
        let remote = match planned {
            Some(planned) => {
                if let Some(absent) = planned.add {
                    fetched.to_add.insert(member.path.clone(), absent);
                }
                Some(planned.remote)
            }
            None => crate::url_remote::present(
                member.vcs.as_ref(),
                views,
                &member.dir,
                &member.entry.url,
            )
            .ok()
            .flatten(),
        };
        fetched.url_remotes.insert(member.path.clone(), remote);
    }
    report.into_result()?;
    Ok(fetched)
}

/// The pruning fetch of the repos `wanted` names, their url remotes added
/// first. A remote the fetch could not complete, when it is one this push
/// publishes to or judges pins by, refuses the push.
#[allow(clippy::too_many_arguments)]
fn contact(
    request: &PushRequest<'_>,
    pushed: &Pushed,
    members: &[Member],
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
    project_url_remote: Option<&RemoteHandle>,
    fetched: &mut Fetched,
    wanted: &Contact,
) -> anyhow::Result<()> {
    struct Job<'a> {
        label: String,
        dir: &'a Path,
        vcs: &'a dyn Vcs,
        add: Option<&'a crate::vcs::AbsentRemote>,
    }
    let mut jobs: Vec<Job<'_>> = Vec::new();
    if wanted.project {
        jobs.push(Job {
            label: project_label(&pushed.project),
            dir: &pushed.project_dir,
            vcs: pvcs,
            add: None,
        });
    }
    let fetching: Vec<&Member> = members
        .iter()
        .filter(|member| wanted.members.contains(&member.path) && member.dir.exists())
        .collect();
    for member in &fetching {
        jobs.push(Job {
            label: member.path.to_string(),
            dir: &member.dir,
            vcs: member.vcs.as_ref(),
            add: fetched.to_add.get(&member.path),
        });
    }
    if !jobs.is_empty() {
        let labels: Vec<&str> = jobs.iter().map(|job| job.label.as_str()).collect();
        eprintln!(
            "rwv push: asking the remotes of {} what they have",
            labels.join(", ")
        );
    }
    let results = run_in_parallel(&jobs, request.jobs, |_, job| {
        crate::fetch::pruning_fetch(job.vcs, views, job.dir, job.add)
            .map_err(|e| format!("{}: fetch failed: {e:#}", job.label))
    });
    let mut unconfirmed = BTreeMap::new();
    let mut contacted = Vec::new();
    for (job, result) in jobs.iter().zip(results) {
        match result {
            Ok(done) if done.fetch.unconfirmed.is_empty() => {}
            Ok(done) => {
                unconfirmed.insert(job.label.clone(), done.fetch.unconfirmed);
            }
            Err(message) => return Err(crate::untokened!(EnvironmentPassthrough, "{message}")),
        }
        contacted.push(job.label.clone());
    }
    fetched.unconfirmed.extend(unconfirmed);
    fetched.contacted.extend(contacted);

    let mut blocked = Report::default();
    let project_target = views
        .store(pvcs, &pushed.project_dir)
        .map(|view| view.push_target(&pushed.raw, project_url_remote))?;
    let mut judged_unconfirmed = |label: &str,
                                  dir: &Path,
                                  vcs: &dyn Vcs,
                                  relevant: &[Option<&RemoteHandle>],
                                  member: bool| {
        let Some(remotes) = fetched.unconfirmed.get(label) else {
            return;
        };
        let blocking: Vec<&crate::vcs::UnconfirmedRemote> = remotes
            .iter()
            .filter(|u| relevant.iter().flatten().any(|r| r.name() == u.remote))
            .collect();
        if blocking.is_empty() {
            return;
        }
        let mut judging = State::PushBranchUnconfirmed
            .of(label)
            .checkout(dir)
            .subject(
                blocking
                    .iter()
                    .map(|u| u.remote.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            )
            .listing(
                blocking
                    .iter()
                    .map(|u| format!("{}: {}", u.remote, u.cause)),
            );
        judging = if member {
            judging.member().bind("<m>", label)
        } else {
            judging.project_repo()
        };
        blocked.add(judging.judge(vcs));
    };
    if wanted.project {
        judged_unconfirmed(
            &project_label(&pushed.project),
            &pushed.project_dir,
            pvcs,
            &[project_url_remote, project_target.as_ref()],
            false,
        );
    }
    for member in fetching {
        let expected = pushed.expected(member.entry.role, &member.entry);
        let target = views
            .store(member.vcs.as_ref(), &member.dir)
            .map(|view| view.push_target(&expected, fetched.url_remote(&member.path)))?;
        judged_unconfirmed(
            member.path.as_str(),
            &member.dir,
            member.vcs.as_ref(),
            &[fetched.url_remote(&member.path), target.as_ref()],
            true,
        );
    }
    blocked.into_result()
}

/// What the judging found to do.
struct Plan {
    items: Vec<PushPlanItem>,
    /// Members left out of this push because their role is not pushed by
    /// default, for the output.
    default_skipped: Vec<RepoPath>,
    /// Members whose branch the push left alone: even, behind, or nothing to
    /// publish.
    state_skipped: Vec<RepoPath>,
    /// A feature's members whose branch holds nothing beyond the target's pin:
    /// the target's push publishes their pin.
    in_target: BTreeSet<RepoPath>,
    project: Option<ProjectPlan>,
    reported: Report,
    /// Acting members judged from local refs to have nothing to publish.
    quiet: BTreeSet<RepoPath>,
    /// The project branch and its record have nothing to publish.
    project_quiet: bool,
    /// The judging reached its end, so `quiet` names every member it could.
    complete: bool,
}

struct ProjectPlan {
    target: RemoteHandle,
    /// The branch has something the push branch lacks.
    push_branch: bool,
    /// The remote's records lack content the push would publish.
    publish_record: bool,
    replace: Replace,
}

impl Plan {
    fn new() -> Plan {
        Plan {
            items: Vec::new(),
            default_skipped: Vec::new(),
            state_skipped: Vec::new(),
            in_target: BTreeSet::new(),
            project: None,
            reported: Report::default(),
            quiet: BTreeSet::new(),
            project_quiet: false,
            complete: false,
        }
    }

    fn skip_quietly(&mut self, path: &RepoPath) {
        self.state_skipped.push(path.clone());
        self.quiet.insert(path.clone());
    }

    /// The repos this judging, made on local refs, found something to publish
    /// or refuse in; all of them where it did not finish.
    fn contact(&self, members: &[Member], push_project: bool) -> Contact {
        Contact {
            project: push_project && (!self.complete || !self.project_quiet),
            members: members
                .iter()
                .filter(|member| member.acting && member.dir.exists())
                .filter(|member| {
                    !self.complete
                        || !self.quiet.contains(&member.path)
                        || self.items.iter().any(|item| item.repo_path == member.path)
                })
                .map(|member| member.path.clone())
                .collect(),
        }
    }

    fn print_dry_run(
        &self,
        pushed: &Pushed,
        members: &[Member],
        pvcs: &dyn Vcs,
        views: &crate::views::Views,
        push_project: bool,
    ) -> anyhow::Result<()> {
        let print_tags = |vcs: &dyn Vcs, dir: &Path, repo: &str, p: crate::vcs::Publish| {
            for tag in views.store_handle(vcs, dir)?.tags_with(&p)? {
                outln!("  {repo}: would publish tag {tag}");
            }
            anyhow::Ok(())
        };
        outln!(
            "rwv push (dry-run): the repos it would publish judged on refs as just fetched, the rest on local refs"
        );
        for item in &self.items {
            outln!(
                "  {}: would push {} -> {}",
                item.repo_path.as_str(),
                item.branch,
                item.target,
            );
            let member = members.iter().find(|m| m.path == item.repo_path);
            let member = member.expect("a planned member is a member");
            let p = crate::vcs::Publish::Tip {
                remote: item.target.clone(),
                r: item.publish_ref.clone(),
                replace: item.replace.clone(),
            };
            print_tags(member.vcs.as_ref(), &member.dir, item.repo_path.as_str(), p)?;
        }
        for path in &self.default_skipped {
            outln!(
                "  {}: skipped (not pushed by default; pass --repo or --role to include)",
                path.as_str(),
            );
        }
        if let (true, Some(project)) = (push_project, &self.project) {
            if project.publish_record {
                outln!(
                    "  projects/{}: would publish the record of {} -> {}",
                    pushed.project,
                    pushed.branch,
                    project.target,
                );
            }
            if project.push_branch {
                outln!(
                    "  projects/{}: would push {} -> {} (last)",
                    pushed.project,
                    pushed.branch,
                    project.target,
                );
                let p = crate::vcs::Publish::Tip {
                    remote: project.target.clone(),
                    r: PublishRef::judged(
                        &LocalRefName::of_branch(&pushed.raw),
                        pushed.tip.clone(),
                    ),
                    replace: project.replace.clone(),
                };
                let repo = project_label(&pushed.project);
                print_tags(pvcs, &pushed.project_dir, &repo, p)?;
            }
        }
        Ok(())
    }
}

/// What judging found: the plan, what it reported, and the refusal if any.
struct Judgment {
    plan: Plan,
    reported: Report,
    refusal: Option<anyhow::Error>,
    /// The reports are shown: a refusal on a repo's state or a finished plan.
    shows_reports: bool,
}

impl Judgment {
    fn settle(self, request: &PushRequest<'_>) -> Result<Plan, (Report, anyhow::Error)> {
        if self.shows_reports && request.output == OutputMode::Text && !self.reported.is_empty() {
            eprint!("{}", self.reported.render("push"));
        }
        match self.refusal {
            Some(refusal) => Err((self.reported, refusal)),
            None => {
                let mut plan = self.plan;
                plan.reported = self.reported;
                Ok(plan)
            }
        }
    }
}

/// Judge everything the push acts on before anything is published: the
/// project repo's name, record and standing, each acting member's alignment,
/// pin and standing, and the merges in the pushed range.
#[allow(clippy::too_many_arguments)]
fn judge(
    ctx: &WorkspaceContext,
    request: &PushRequest<'_>,
    pushed: &Pushed,
    members: &[Member],
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
    project_url_remote: Option<&RemoteHandle>,
    fetched: &Fetched,
    push_project: bool,
) -> Judgment {
    let mut refusals = Report::default();
    let mut reported = Report::default();
    let mut failures: Vec<String> = Vec::new();
    let mut plan = Plan::new();
    let elsewhere = (!pushed.checked_out).then(|| {
        let branch = pushed.branch.as_str();
        crate::diagnosis::workspace_holding(pvcs, views, &pushed.project_dir, branch)
    });
    let workspace = match &elsewhere {
        None => Some(ctx.active_path()),
        Some(holding) => holding.as_deref(),
    };
    let result = judge_into(
        ctx,
        request,
        pushed,
        workspace,
        members,
        pvcs,
        views,
        project_url_remote,
        fetched,
        push_project,
        &mut refusals,
        &mut reported,
        &mut failures,
        &mut plan,
    );
    let finish = |plan, reported, refusal, shows_reports| Judgment {
        plan,
        reported,
        refusal: Some(refusal),
        shows_reports,
    };
    if !failures.is_empty() {
        if refusals.is_empty() {
            return finish(
                plan,
                reported,
                crate::untokened!(Tally, "{}", failures.join("\n")),
                false,
            );
        }
        for failure in &failures {
            refusals.note(failure);
        }
    }
    let asked_again: Vec<String> = refusals
        .lines()
        .iter()
        .filter(|line| line.state() == State::PushBranchForeignTip)
        .map(|line| line.repo().to_owned())
        .collect();
    for word in request.overwrite.words() {
        if asked_again.contains(&word.repo.to_string()) {
            continue;
        }
        let bound = BTreeMap::from([("<repo>", word.to_string())]);
        for choice in crate::diagnosis::choices(pvcs, &[Form::Republish], &bound) {
            for line in choice.run {
                refusals.join_also(line);
            }
        }
    }
    let branch = request
        .branch
        .map(|branch| format!("--branch {}", crate::path_spelling::shell_word(branch)));
    for flag in branch.into_iter().chain(request.filter.flags()) {
        refusals.join_also(format!("rwv push {flag}"));
    }
    if let Some(holding) = &elsewhere {
        for report in [&mut refusals, &mut reported] {
            report.where_checked_out(pushed.branch.as_str(), holding.as_deref());
        }
    }
    match (result, refusals.is_empty()) {
        (Err(e), true) => finish(plan, reported, e, false),
        (_, false) => finish(
            plan,
            reported,
            refusals
                .into_result()
                .expect_err("a report holding a line refuses"),
            true,
        ),
        (Ok(()), true) => Judgment {
            plan,
            reported,
            refusal: None,
            shows_reports: true,
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn judge_into(
    ctx: &WorkspaceContext,
    request: &PushRequest<'_>,
    pushed: &Pushed,
    workspace: Option<&Path>,
    members: &[Member],
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
    project_url_remote: Option<&RemoteHandle>,
    fetched: &Fetched,
    push_project: bool,
    refusals: &mut Report,
    reported: &mut Report,
    failures: &mut Vec<String>,
    plan: &mut Plan,
) -> anyhow::Result<()> {
    let primary = ctx.primary_path();
    let live = crate::pins::live_pins_sharing(views, primary, ctx.active_path(), &pushed.project)?;
    let aligner = if pushed.checked_out {
        Some(Aligner::open(
            views,
            ctx.active_path(),
            &pushed.project,
            Accounting::scan_sharing(views, primary, ctx.active_path(), &pushed.project)?,
        )?)
    } else {
        None
    };
    let target_lock = target_lock_of(pushed, pvcs, views, project_url_remote, refusals)?;
    let declared = declared_by_pushed_range(pushed, pvcs, views, project_url_remote)?;
    let whose = WhosePins::of(workspace, &pushed.project, &pushed.manifest);
    for member in members {
        if !member.acting {
            if request.filter.is_empty() {
                plan.default_skipped.push(member.path.clone());
            }
            continue;
        }
        if !member.dir.exists() {
            failures.push(format!(
                "{}: clone missing on disk; run `rwv update` from the workspace \
                 to re-materialize missing manifest members, then re-run `rwv push`",
                member.path.as_str(),
            ));
            continue;
        }
        judge_member(
            views,
            request,
            pushed,
            member,
            aligner.as_ref(),
            fetched.url_remote(&member.path),
            &live,
            &whose,
            target_lock.as_ref(),
            refusals,
            reported,
            failures,
            plan,
        )?;
        if let Some(names) = declared.get(&member.path) {
            plan_declared_branches(
                views,
                pushed,
                member,
                fetched.url_remote(&member.path),
                names,
                refusals,
                plan,
            )?;
        }
    }

    judge_project(
        request,
        pushed,
        members,
        pvcs,
        views,
        project_url_remote,
        push_project,
        refusals,
        reported,
        plan,
    )?;
    judge_overwrites(views, pushed, members, &live, push_project, refusals, plan)?;
    if push_project {
        report_pins_held_by_no_branch(
            pushed,
            members,
            pvcs,
            views,
            project_url_remote,
            fetched,
            reported,
        )?;
    }
    plan.complete = true;
    Ok(())
}

/// Each commit an `owned` or `fork` member is pinned at by a project commit
/// of the declared branch's pushed range that no branch or remote-tracking
/// branch reaches, with the project commits pinning it, the restore points holding
/// it, and whether the pushed tip's pin holds a recorded copy of it.
fn report_pins_held_by_no_branch(
    pushed: &Pushed,
    members: &[Member],
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
    project_url_remote: Option<&RemoteHandle>,
    fetched: &Fetched,
    reported: &mut Report,
) -> anyhow::Result<()> {
    if pushed.is_feature() {
        return Ok(());
    }
    let range = locks_of_unpushed_range(
        pvcs,
        views,
        &pushed.project_dir,
        &pushed.raw,
        &pushed.tip,
        project_url_remote,
    )?;
    let mut records = None;
    for member in members {
        if !member.acting
            || !member.dir.exists()
            || !matches!(member.entry.role, Role::Owned | Role::Fork)
        {
            continue;
        }
        let vcs = member.vcs.as_ref();
        let mut pinned_by: BTreeMap<crate::vcs::CommitId, Vec<crate::vcs::CommitId>> =
            BTreeMap::new();
        let versions: BTreeSet<&str> = range
            .iter()
            .filter_map(|(_, lock)| lock.get_entry(&member.path))
            .map(|entry| entry.version.as_str())
            .collect();
        let resolved = pins_at(vcs, views, &member.dir, &versions);
        for (project_commit, lock) in &range {
            let Some(pin) = lock
                .get_entry(&member.path)
                .and_then(|entry| resolved.get(entry.version.as_str()))
            else {
                continue;
            };
            pinned_by
                .entry(pin.id().clone())
                .or_default()
                .push(project_commit.id.clone());
        }
        let tip_pin = pushed
            .lock
            .as_ref()
            .and_then(|lock| lock.get_entry(&member.path))
            .and_then(|entry| pin_at(vcs, views, &member.dir, entry.version.as_str()));
        let mut backups = None;
        let mut unheld = Vec::new();
        let pinned: Vec<crate::vcs::CommitId> = pinned_by.keys().cloned().collect();
        let unreached = views.reached_by_no_branch_among(
            vcs,
            &member.dir,
            &pinned,
            crate::vcs::RemoteTracking::Counted,
        )?;
        for (pin, project_commits) in pinned_by {
            if !unreached.contains(&pin) {
                continue;
            }
            let backups = match &mut backups {
                Some(listed) => listed,
                None => backups.insert(views.listed_backups(
                    vcs,
                    &member.dir,
                    crate::vcs::RemoteTracking::Counted,
                )?),
            };
            let listing: Vec<String> = project_commits
                .iter()
                .map(|commit| {
                    format!(
                        "pinned by projects/{} {} of the range being pushed",
                        pushed.project,
                        commit.short()
                    )
                })
                .collect();
            let holding: Vec<String> = backups
                .iter()
                .filter(|listed| listed.held.iter().any(|commit| commit.id == pin))
                .map(|listed| listed.backup.name.to_string())
                .collect();
            unheld.push((pin, listing, holding));
        }
        let unbacked: BTreeSet<crate::vcs::CommitId> = unheld
            .iter()
            .filter(|(_, _, holding)| holding.is_empty())
            .map(|(pin, ..)| pin.clone())
            .collect();
        let mut moved_off = BTreeSet::new();
        if !unbacked.is_empty() {
            let records = match &mut records {
                Some(read) => read,
                None => records.insert(
                    range
                        .iter()
                        .flat_map(|(commit, _)| crate::repin::recorded(commit))
                        .collect::<Vec<_>>(),
                ),
            };
            moved_off =
                moved_off_by_name(vcs, views, &member.dir, &member.path, records, unbacked)?;
        }
        for (pin, mut listing, holding) in unheld {
            if holding.is_empty() && moved_off.contains(&pin) {
                continue;
            }
            listing.push(match holding.as_slice() {
                [] => "held by no restore point".to_owned(),
                names => format!("held by restore point {}", names.join(", ")),
            });
            if let Some(tip_pin) = &tip_pin {
                let copies = views
                    .store_handle(vcs, &member.dir)?
                    .history()
                    .commits(&Range {
                        to: vec![tip_pin.id().clone()],
                        excluding: vec![pin.clone()],
                        ..Range::default()
                    })?;
                if copies
                    .iter()
                    .any(|copy| copy.copied_from.as_ref() == Some(&pin))
                {
                    listing.push(format!(
                        "the pushed tip's pin {} carries a recorded copy of it",
                        tip_pin.id().short()
                    ));
                }
            }
            let remote = views
                .store(vcs, &member.dir)
                .map(|view| {
                    view.push_target(
                        &RawRefName::new(member.entry.branch.local_counterpart().as_str()),
                        fetched.url_remote(&member.path),
                    )
                })
                .ok()
                .flatten();
            let mut judging = State::PinHeldByNoBranch
                .of(&member.path)
                .member()
                .checkout(&member.dir)
                .subject(pin.short())
                .listing(listing)
                .bind("<m>", member.path.as_str())
                .bind("<sha>", pin.short());
            if let Some(remote) = remote {
                judging = judging.bind("<r>", remote);
            }
            reported.add(judging.judge(vcs));
        }
    }
    Ok(())
}

/// Which of `pins`, pins of `member` no branch or restore point holds, a record of
/// `records` re-pinned the member off by name, or off a commit containing
/// it.
fn moved_off_by_name(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    member: &RepoPath,
    records: &[crate::repin::Repin],
    pins: BTreeSet<crate::vcs::CommitId>,
) -> Result<BTreeSet<crate::vcs::CommitId>, crate::vcs::VcsError> {
    let exits: Vec<ResolvedRevisionId> = records
        .iter()
        .filter(|record| &record.member == member && record.is_by_name())
        .filter_map(|record| pin_at(vcs, views, dir, record.from.as_ref()?.as_str()))
        .collect();
    let mut moved_off = BTreeSet::new();
    for pin in pins {
        let Some(at) = pin_at(vcs, views, dir, pin.as_str()) else {
            continue;
        };
        for exit in &exits {
            if views
                .store_handle(vcs, dir)?
                .history()
                .is_ancestor(at.id(), exit.id())?
            {
                moved_off.insert(pin);
                break;
            }
        }
    }
    Ok(moved_off)
}

#[allow(clippy::too_many_arguments)]
fn judge_member(
    views: &crate::views::Views,
    request: &PushRequest<'_>,
    pushed: &Pushed,
    member: &Member,
    aligner: Option<&Aligner>,
    url_remote: Option<&RemoteHandle>,
    live: &BTreeMap<RepoPath, Vec<crate::pins::LivePin>>,
    whose: &WhosePins<'_>,
    target_lock: Option<&LockFile>,
    refusals: &mut Report,
    reported: &mut Report,
    failures: &mut Vec<String>,
    plan: &mut Plan,
) -> anyhow::Result<()> {
    let vcs = member.vcs.as_ref();
    let path = &member.path;
    let aligned = AlignedMember {
        path,
        entry: &member.entry,
        dir: &member.dir,
        vcs,
    };
    let expected = pushed.expected(member.entry.role, &member.entry);
    let mut branch = Some(expected.clone());
    if let Some(aligner) = aligner {
        let aligned_plan = aligner
            .plan(views, &aligned, pushed.lock.as_ref())
            .map_err(|e| crate::untokened!(EnvironmentPassthrough, "{path}: {e:#}"))?;
        if let Some(off) = aligner.refusal(views, &aligned, &aligned_plan, path)? {
            refusals.add(off);
        }
        branch = match &aligned_plan.target {
            Target::Branch { name, .. } => Some(name.clone()),
            Target::Detached { .. } | Target::AsFound => None,
        };
    }

    let judging = |state: State| {
        state
            .of(path)
            .member()
            .checkout(&member.dir)
            .bind("<m>", path.as_str())
    };
    let pin = match crate::alignment::pin_of(vcs, views, &member.dir, pushed.lock.as_ref(), path)? {
        Pin::None => {
            refusals.add(judging(State::PinNone).judge(vcs));
            return Ok(());
        }
        Pin::Unreachable => {
            let version = pushed
                .lock
                .as_ref()
                .and_then(|lock| lock.get_entry(path))
                .map(|entry| entry.version.short().to_owned())
                .unwrap_or_default();
            refusals.add(judging(State::PinUnreachable).subject(version).judge(vcs));
            return Ok(());
        }
        Pin::At(pin) => pin,
    };
    let Some(branch) = branch else {
        plan.quiet.insert(path.clone());
        return Ok(());
    };
    let head = match views
        .store(vcs, &member.dir)
        .map(|view| view.resolved_tip(&branch))?
    {
        Some(tip) => tip,
        None if pushed.checked_out => {
            failures.push(format!("{path}: branch {branch} does not exist"));
            return Ok(());
        }
        None => {
            plan.skip_quietly(path);
            return Ok(());
        }
    };
    let held = live.get(path).map(Vec::as_slice).unwrap_or_default();
    let standing = match crate::pins::standing(vcs, views, &member.dir, &head, &pin, held) {
        Ok(standing) => standing,
        Err(e) => {
            failures.push(format!("{path}: {e:#}"));
            return Ok(());
        }
    };
    let offers = crate::pins::Offers::default();
    if let Some(judged) =
        crate::pins::judge(&aligned, views, &standing, (&head, &pin), whose, &offers)
    {
        if judged.state() == State::PinAhead {
            reported.add(judged);
        } else {
            refusals.add(judged);
            return Ok(());
        }
    }

    let (branch_standing, target) =
        crate::push_branch::standing_of_branch(vcs, views, &member.dir, &branch, url_remote)
            .with_context(|| format!("{path}: failed to find where the branch publishes"))?;
    let subject = crate::push_branch::Subject {
        repo: path,
        checkout: &member.dir,
        branch: branch.as_str(),
        declared: Some(&member.entry.branch),
        member: true,
        republish: republishable(
            vcs,
            views,
            &member.dir,
            &branch,
            target.as_ref(),
            &branch_standing,
        ),
        why: None,
    };
    let judged = crate::push_branch::judge(vcs, views, &subject, &branch_standing);
    if pushed.is_feature()
        && matches!(member.entry.role, Role::Owned | Role::Fork)
        && !holds_commits_beyond_target_pin(vcs, views, member, &head, target_lock)?
    {
        plan.skip_quietly(path);
        plan.in_target.insert(path.clone());
        return Ok(());
    }
    let named = !request.filter.is_empty();
    let operand = RepoOperand::Member(path.clone());
    let replace = match &branch_standing {
        Standing::NoPushTarget | Standing::ForeignUpstream { .. } => {
            refusals.extend(judged);
            return Ok(());
        }
        Standing::Diverged { .. } if branch_standing.diverged_with_unpushed() => {
            let target = target.as_ref();
            match replacement(vcs, views, &member.dir, &branch, target, request, &operand)? {
                Ok(lease) => Replace::Leased(lease),
                Err(foreign_tip) => {
                    refusals.extend(foreign_tip.or(judged));
                    return Ok(());
                }
            }
        }
        Standing::Behind { .. } | Standing::Diverged { .. } => {
            reported.extend(judged);
            plan.skip_quietly(path);
            return Ok(());
        }
        Standing::Gone { .. } if !named => {
            reported.extend(judged);
            plan.skip_quietly(path);
            return Ok(());
        }
        Standing::Even => {
            plan.skip_quietly(path);
            return Ok(());
        }
        Standing::Ahead | Standing::Unpublished | Standing::Gone { .. } => Replace::FastForwardOnly,
    };
    let target = target.expect("a standing other than no push target has one");
    plan.items.push(PushPlanItem {
        repo_path: path.clone(),
        branch: branch.as_str().to_owned(),
        vcs_type: member.entry.vcs_type,
        publish_ref: PublishRef::judged(&LocalRefName::of_branch(&branch), head),
        target,
        replace,
        held_pins: Vec::new(),
    });
    Ok(())
}

/// The lease under which `--overwrite` replaces `branch`'s copy on `target`;
/// else the refusal of a copy at a commit `branch` never held, `None` where
/// the flag does not name the repo.
fn replacement(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    branch: &RawRefName,
    target: Option<&RemoteHandle>,
    request: &PushRequest<'_>,
    repo: &RepoOperand,
) -> anyhow::Result<Result<Lease, Option<Judged>>> {
    let view = views.store(vcs, dir)?;
    let copy = target.and_then(|target| view.on_remote(target, branch));
    let Some(tip) = copy.filter(|_| request.overwrite.named().any(|named| named == repo)) else {
        return Ok(Err(None));
    };
    let at = RemoteTipAt {
        branch: RemoteBranchAt {
            store: StoreAt(dir.to_path_buf()),
            remote: target.expect("its copy was read").clone(),
            branch: branch.clone(),
        },
        tip: tip.id().clone(),
    };
    let mut facts = Facts::default();
    facts
        .ever_ours
        .read(at.clone(), ever_ours(views, vcs, dir, &at)?);
    let mut words = Words::default();
    if request.overwrite.names_tip(repo, tip.id()) {
        words.remote_tips.insert(at.clone());
    }
    let deed = RemoteDeed::Overwritten {
        tip: at.tip,
        declared: false,
    };
    let verdicts = whose::judge(&facts, &[Change::RemoteBranch(at.branch, deed)], &words);
    let verdict = verdicts.first().expect("one change is judged");
    if let Some(lease) = request.overwrite.lease(repo, tip.clone(), verdict) {
        return Ok(Ok(lease));
    }
    let holds = verdict.held().map(|(holds, _)| holds).unwrap_or_default();
    let theirs = holds.iter().flat_map(|hold| match hold {
        Hold::Theirs(theirs) => theirs.as_slice(),
        _ => &[],
    });
    let mut judging = State::PushBranchForeignTip
        .of(repo)
        .checkout(dir)
        .subject(format!("{tip} is at {}", tip.id().short()))
        .listing(theirs.map(|by| {
            let commit = by.commit.short();
            format!("{commit} {} ({})", by.summary, by.author)
        }))
        .bind("<m>", repo)
        .bind("<repo>", repo)
        .bind("<sha>", tip.id().short());
    judging = match repo {
        RepoOperand::Project(_) => judging.project_repo(),
        RepoOperand::Member(_) => judging.member(),
    };
    if !crate::push_branch::upstream_is_push_branch(vcs, views, dir, branch, target) {
        judging = judging.without(&[ChoiceId::C2]);
    }
    Ok(Err(Some(judging.judge(vcs))))
}

/// `T`'s lock, read at `T`'s tip: the newer of the record's target and its
/// upstream. `None` where this is no feature or the target has no lock here;
/// a target diverged from its upstream is refused.
fn target_lock_of(
    pushed: &Pushed,
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
    project_url_remote: Option<&RemoteHandle>,
    refusals: &mut Report,
) -> anyhow::Result<Option<LockFile>> {
    let Record::Feature { target, .. } = &pushed.record else {
        return Ok(None);
    };
    let raw = RawRefName::new(target.as_str());
    let tip = match crate::push_branch::newer_of_branch_and_upstream(
        pvcs,
        views,
        &pushed.project_dir,
        &raw,
        project_url_remote,
    )? {
        NewerOfBranchAndUpstream::Tip(tip) => tip,
        NewerOfBranchAndUpstream::Nowhere => return Ok(None),
        NewerOfBranchAndUpstream::Diverged {
            local,
            upstream,
            upstream_tip,
        } => {
            refusals.add(
                State::PushBranchDiverged
                    .of(project_label(&pushed.project))
                    .project_repo()
                    .subject(format!("{target} and {upstream}"))
                    .listing([format!(
                        "{target} is at {} and {upstream} at {}; {target}'s tip, whose lock says \
                         what {} holds beyond it, is not one commit",
                        local.id().short(),
                        upstream_tip.id().short(),
                        pushed.branch
                    )])
                    .checkout(&pushed.project_dir)
                    .bind("<T>", target.as_str())
                    .judge(pvcs),
            );
            return Ok(None);
        }
    };
    Ok(
        crate::vcs::text_at(pvcs, &pushed.project_dir, tip.id(), LockFile::FILE_NAME)
            .and_then(|text| LockFile::from_json_str(&text).ok()),
    )
}

/// Whether a feature's member branch holds commits the target's pin for the
/// member lacks. A member the target's lock does not pin, or pins at a commit
/// this clone lacks, has no pin to lack them: the branch is published.
fn holds_commits_beyond_target_pin(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    member: &Member,
    head: &ResolvedRevisionId,
    target_lock: Option<&LockFile>,
) -> anyhow::Result<bool> {
    let Some(entry) = target_lock.and_then(|lock| lock.get_entry(&member.path)) else {
        return Ok(true);
    };
    let Some(pin) = pin_at(vcs, views, &member.dir, entry.version.as_str()) else {
        return Ok(true);
    };
    Ok(!views
        .store_handle(vcs, &member.dir)?
        .history()
        .relation(head.id(), pin.id())?
        .is_contained())
}

/// `commits` as a range lists them, oldest first: never a commit before one of
/// its parents.
pub(crate) fn oldest_first(
    mut commits: Vec<crate::vcs::CommitInfo>,
) -> Vec<crate::vcs::CommitInfo> {
    commits.reverse();
    commits
}

/// Tell on stderr how many commits of the project the judging reads, before it
/// reads them; nothing where there are none.
fn say_what_is_read(
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
    pushed: &Pushed,
    project_url_remote: Option<&RemoteHandle>,
) -> anyhow::Result<()> {
    let (_, target) = crate::push_branch::standing_of_branch(
        pvcs,
        views,
        &pushed.project_dir,
        &pushed.raw,
        project_url_remote,
    )?;
    let range = unpushed_project_range(
        pvcs,
        views,
        &pushed.project_dir,
        &pushed.raw,
        &pushed.tip,
        project_url_remote,
    )?;
    if let (false, Some(target)) = (range.is_empty(), target) {
        eprintln!(
            "rwv push: looking at the {} commits of {} that {target} doesn't have",
            range.len(),
            project_rel_path(&pushed.project),
        );
    }
    Ok(())
}

/// The commits of the project branch `raw`, at `tip`, that its push branch
/// lacks.
fn unpushed_project_range(
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    raw: &RawRefName,
    tip: &ResolvedRevisionId,
    project_url_remote: Option<&RemoteHandle>,
) -> anyhow::Result<Vec<crate::vcs::CommitInfo>> {
    let (standing, target) =
        crate::push_branch::standing_of_branch(pvcs, views, project_dir, raw, project_url_remote)?;
    let on_target = match (&standing, &target) {
        (Standing::Unpublished | Standing::Gone { .. }, _) | (_, None) => None,
        (_, Some(target)) => views
            .store(pvcs, project_dir)
            .map(|view| view.copies_of(raw))?
            .into_iter()
            .find(|copy| &copy.remote == target)
            .map(|copy| copy.tip),
    };
    let store = views.store_handle(pvcs, project_dir)?;
    let range = views
        .store(pvcs, project_dir)?
        .published_by(tip.id(), on_target.as_ref().map(ResolvedRevisionId::id));
    Ok(oldest_first(store.history().commits(&range)?))
}

/// Each commit of the project branch `raw` its push branch lacks, oldest
/// first, with the lock it records; a commit whose lock does not parse is
/// left out.
pub(crate) fn locks_of_unpushed_range(
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    raw: &RawRefName,
    tip: &ResolvedRevisionId,
    project_url_remote: Option<&RemoteHandle>,
) -> anyhow::Result<Vec<(crate::vcs::CommitInfo, LockFile)>> {
    let range = unpushed_project_range(pvcs, views, project_dir, raw, tip, project_url_remote)?;
    let texts = texts_of_range(views, pvcs, project_dir, &range, LockFile::FILE_NAME)?;
    Ok(range
        .into_iter()
        .zip(texts)
        .filter_map(|(commit, text)| Some((commit, LockFile::from_json_str(&text?).ok()?)))
        .collect())
}

/// `path` as each commit of `range` holds it, read together; `None` where it
/// is absent or does not read.
fn texts_of_range(
    views: &crate::views::Views,
    vcs: &dyn Vcs,
    dir: &Path,
    range: &[crate::vcs::CommitInfo],
    path: &str,
) -> anyhow::Result<Vec<Option<String>>> {
    let store = views.store_handle(vcs, dir)?;
    let at: Vec<crate::vcs::ContentAt<'_>> = range
        .iter()
        .map(|commit| crate::vcs::ContentAt::Commit(&commit.id))
        .collect();
    Ok(store
        .history()
        .texts_in_each(&at, path)
        .unwrap_or_else(|_| {
            at.iter()
                .map(|at| store.history().text(*at, path).ok().flatten())
                .collect()
        }))
}

/// Every branch a commit of the project branch `raw` its push branch lacks
/// declares, per member.
pub(crate) fn declared_by_unpushed_range(
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    raw: &RawRefName,
    tip: &ResolvedRevisionId,
    project_url_remote: Option<&RemoteHandle>,
) -> anyhow::Result<BTreeMap<RepoPath, std::collections::BTreeSet<String>>> {
    let mut declared: BTreeMap<RepoPath, std::collections::BTreeSet<String>> = BTreeMap::new();
    let range = unpushed_project_range(pvcs, views, project_dir, raw, tip, project_url_remote)?;
    let texts = texts_of_range(views, pvcs, project_dir, &range, Manifest::FILE_NAME)?;
    for text in texts {
        let Some(manifest) = text.and_then(|text| Manifest::from_toml_str(&text).ok()) else {
            continue;
        };
        for (path, entry) in manifest.iter_entries() {
            declared
                .entry(path.clone())
                .or_default()
                .insert(entry.branch.local_counterpart().as_str().to_owned());
        }
    }
    Ok(declared)
}

/// Every branch each member is declared on, by the project branch's tip and,
/// for a branch that is not a feature, by each commit of the range being pushed. A commit whose `rwv.toml` does not
/// parse under the current schema declares nothing.
fn declared_by_pushed_range(
    pushed: &Pushed,
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
    project_url_remote: Option<&RemoteHandle>,
) -> anyhow::Result<BTreeMap<RepoPath, std::collections::BTreeSet<String>>> {
    let mut declared: BTreeMap<RepoPath, std::collections::BTreeSet<String>> = BTreeMap::new();
    for (path, entry) in pushed.manifest.iter_entries() {
        declared
            .entry(path.clone())
            .or_default()
            .insert(entry.branch.local_counterpart().as_str().to_owned());
    }
    if pushed.is_feature() {
        return Ok(declared);
    }
    for (path, names) in declared_by_unpushed_range(
        pvcs,
        views,
        &pushed.project_dir,
        &pushed.raw,
        &pushed.tip,
        project_url_remote,
    )? {
        declared.entry(path).or_default().extend(names);
    }
    Ok(declared)
}

/// Each branch the tip or a commit of the pushed range declares for `member`,
/// other than the one already judged, goes to its push target when it exists
/// here and has commits the push target lacks or no push branch; one diverged
/// from its push branch while holding unpushed commits refuses.
fn plan_declared_branches(
    views: &crate::views::Views,
    pushed: &Pushed,
    member: &Member,
    url_remote: Option<&RemoteHandle>,
    names: &std::collections::BTreeSet<String>,
    refusals: &mut Report,
    plan: &mut Plan,
) -> anyhow::Result<()> {
    let vcs = member.vcs.as_ref();
    let judged = pushed.expected(member.entry.role, &member.entry);
    for name in names {
        let branch = RawRefName::new(name.clone());
        if branch == judged
            || plan
                .items
                .iter()
                .any(|i| i.repo_path == member.path && i.branch == *name)
        {
            continue;
        }
        let Some(tip) = views
            .store(vcs, &member.dir)
            .map(|view| view.resolved_tip(&branch))?
        else {
            continue;
        };
        let (standing, target) =
            crate::push_branch::standing_of_branch(vcs, views, &member.dir, &branch, url_remote)?;
        let Some(target) = target else { continue };
        let publishes = match standing {
            Standing::Unpublished => true,
            Standing::Ahead => !pushed.is_feature(),
            Standing::Diverged { .. }
                if standing.diverged_with_unpushed() && !pushed.is_feature() =>
            {
                let subject = crate::push_branch::Subject {
                    repo: &member.path,
                    checkout: &member.dir,
                    branch: name,
                    declared: None,
                    member: true,
                    republish: republishable(
                        vcs,
                        views,
                        &member.dir,
                        &branch,
                        Some(&target),
                        &standing,
                    ),
                    why: Some("is declared by a commit being pushed"),
                };
                refusals.extend(crate::push_branch::judge(vcs, views, &subject, &standing));
                plan.quiet.remove(&member.path);
                false
            }
            _ => false,
        };
        if publishes {
            plan.quiet.remove(&member.path);
            plan.items.push(PushPlanItem {
                repo_path: member.path.clone(),
                branch: name.clone(),
                vcs_type: member.entry.vcs_type,
                publish_ref: PublishRef::judged(&LocalRefName::of_branch(&branch), tip),
                target,
                replace: Replace::FastForwardOnly,
                held_pins: Vec::new(),
            });
        }
    }
    Ok(())
}

/// The pin rule for each member overwrite the plan holds: the replaced tip is
/// kept as a restore point, so what counts is a live pin a remote-tracking lock holds
/// that no remote-tracking branch of the member would reach. The lock of the
/// project branch this run publishes, fast-forward, is exempt where the lock
/// it publishes pins a commit the new member tip reaches.
fn judge_overwrites(
    views: &crate::views::Views,
    pushed: &Pushed,
    members: &[Member],
    live: &BTreeMap<RepoPath, Vec<crate::pins::LivePin>>,
    push_project: bool,
    refusals: &mut Report,
    plan: &mut Plan,
) -> anyhow::Result<()> {
    let replaced_project = plan
        .project
        .as_ref()
        .filter(|p| push_project && p.push_branch)
        .map(|p| BranchRef::Remote {
            remote: p.target.clone(),
            name: pushed.raw.clone(),
        });
    let mut kept = Vec::with_capacity(plan.items.len());
    for mut item in std::mem::take(&mut plan.items) {
        let Replace::Leased(lease) = &item.replace else {
            kept.push(item);
            continue;
        };
        let member = members
            .iter()
            .find(|m| m.path == item.repo_path)
            .expect("a planned member is a member");
        let vcs = member.vcs.as_ref();
        let head = item.publish_ref.commit();
        let new_lock_reached = pushed
            .lock
            .as_ref()
            .and_then(|lock| lock.get_entry(&member.path))
            .and_then(|entry| pin_at(vcs, views, &member.dir, entry.version.as_str()))
            .map(|pin| {
                views
                    .store_handle(vcs, &member.dir)?
                    .history()
                    .is_ancestor(pin.id(), head.id())
            })
            .transpose()?
            .unwrap_or(false);
        let exempt = |pin: &crate::pins::LivePin| {
            new_lock_reached
                && pin.project == pushed.project
                && replaced_project.as_ref() == Some(&pin.branch)
        };
        let replaced = BranchRef::Remote {
            remote: item.target.clone(),
            name: RawRefName::new(item.branch.clone()),
        };
        let change = crate::pins::RefChange {
            branch: &replaced,
            was: lease.expected(),
            now: Some(head),
            was_backed_up: true,
        };
        let held = live
            .get(&member.path)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let stranded = crate::pins::stranded_by(vcs, views, &member.dir, held, &change, exempt)?;
        if stranded.is_empty() {
            item.held_pins = held.to_vec();
            kept.push(item);
            continue;
        }
        refusals.add(
            State::PinWouldBeUnreachable
                .of(&member.path)
                .member()
                .checkout(&member.dir)
                .bind("<m>", member.path.as_str())
                .listing(stranded.iter().map(|s| s.line(&change)))
                .judge(vcs),
        );
    }
    plan.items = kept;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn judge_project(
    request: &PushRequest<'_>,
    pushed: &Pushed,
    members: &[Member],
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
    project_url_remote: Option<&RemoteHandle>,
    push_project: bool,
    refusals: &mut Report,
    reported: &mut Report,
    plan: &mut Plan,
) -> anyhow::Result<()> {
    if !push_project {
        return Ok(());
    }
    let label = project_label(&pushed.project);
    let (standing, target) = crate::push_branch::standing_of_branch(
        pvcs,
        views,
        &pushed.project_dir,
        &pushed.raw,
        project_url_remote,
    )
    .with_context(|| format!("failed to find where {} publishes", pushed.project))?;
    let subject = crate::push_branch::Subject {
        repo: &label,
        checkout: &pushed.project_dir,
        branch: pushed.branch.as_str(),
        declared: None,
        member: false,
        why: None,
        republish: republishable(
            pvcs,
            views,
            &pushed.project_dir,
            &pushed.raw,
            target.as_ref(),
            &standing,
        ),
    };
    let judged = crate::push_branch::judge(pvcs, views, &subject, &standing);
    let operand = RepoOperand::Project(pushed.project.clone());
    let mut replace = Replace::FastForwardOnly;
    let push_branch = match &standing {
        Standing::NoPushTarget | Standing::ForeignUpstream { .. } => {
            refusals.extend(judged);
            return Ok(());
        }
        Standing::Diverged { .. } if standing.diverged_with_unpushed() => {
            let (dir, target) = (&pushed.project_dir, target.as_ref());
            match replacement(pvcs, views, dir, &pushed.raw, target, request, &operand)? {
                Ok(lease) => {
                    replace = Replace::Leased(lease);
                    true
                }
                Err(foreign_tip) => {
                    refusals.extend(foreign_tip.or(judged));
                    return Ok(());
                }
            }
        }
        Standing::Behind { .. } | Standing::Diverged { .. } => {
            reported.extend(judged);
            false
        }
        Standing::Even => false,
        Standing::Gone { .. } => {
            reported.extend(judged);
            request.filter.names_text(&label)
        }
        Standing::Ahead | Standing::Unpublished => true,
    };
    let target = target.expect("a project branch with no push target was refused");
    if let Record::Feature {
        target: lands_into, ..
    } = &pushed.record
    {
        let published = views
            .store(pvcs, &pushed.project_dir)
            .map(|view| view.copies_of(&RawRefName::new(lands_into.as_str())))?
            .iter()
            .any(|copy| copy.remote == target);
        if !published {
            let minted =
                crate::naming::workweave_name_in(&pushed.project, lands_into.as_str()).is_some();
            refusals.add(
                State::PublishTargetUnpublished
                    .of(&label)
                    .project_repo()
                    .subject(format!(
                        "'{}' lands into '{lands_into}', which has no push branch on {target}",
                        pushed.branch
                    ))
                    .bind("<W>", &pushed.branch)
                    .bind("<target>", lands_into)
                    .checkout(&pushed.project_dir)
                    .by_verb("push")
                    .only_forms(if minted {
                        &[Form::C10, Form::C12Feature]
                    } else {
                        &[Form::C7PushTarget, Form::C12Feature]
                    })
                    .judge(pvcs),
            );
            return Ok(());
        }
    }

    if push_branch {
        judge_range(
            pushed, members, pvcs, views, &standing, &target, refusals, reported,
        )?;
    }
    let publish_record =
        Store::open(pvcs, views, &pushed.project_dir)?.would_publish(&pushed.branch, &target)?;
    plan.project_quiet = !push_branch && !publish_record;
    plan.project = Some(ProjectPlan {
        target,
        push_branch,
        publish_record,
        replace,
    });
    Ok(())
}

/// The merges in the range the project branch publishes: each member one
/// joined without joining the member is refused unless waived.
#[allow(clippy::too_many_arguments)]
fn judge_range(
    pushed: &Pushed,
    members: &[Member],
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
    standing: &Standing,
    target: &RemoteHandle,
    refusals: &mut Report,
    reported: &mut Report,
) -> anyhow::Result<()> {
    let tip = pushed.tip.clone();
    let pushed_tip = match standing {
        Standing::Unpublished | Standing::Gone { .. } => None,
        _ => views
            .store(pvcs, &pushed.project_dir)
            .map(|view| view.copies_of(&pushed.raw))?
            .into_iter()
            .find(|copy| &copy.remote == target)
            .map(|copy| copy.tip),
    };
    let store = views.store_handle(pvcs, &pushed.project_dir)?;
    let range = views
        .store(pvcs, &pushed.project_dir)?
        .published_by(tip.id(), pushed_tip.as_ref().map(ResolvedRevisionId::id));
    let range = oldest_first(store.history().commits(&range)?);
    if !range.iter().any(|commit| commit.parents.len() > 1) {
        return Ok(());
    }
    let judged: Vec<crate::unmerged::Member<'_>> = members
        .iter()
        .filter(|m| m.dir.exists())
        .map(|m| crate::unmerged::Member {
            path: &m.path,
            dir: m.dir.clone(),
            vcs: m.vcs.as_ref(),
        })
        .collect();
    let findings = crate::unmerged::analyze(pvcs, &pushed.project_dir, &judged, &range, tip.id())?;
    for finding in findings {
        let dir = members
            .iter()
            .find(|m| m.path == finding.member)
            .map(|m| m.dir.clone())
            .unwrap_or_default();
        let member_vcs = members
            .iter()
            .find(|m| m.path == finding.member)
            .map(|m| m.vcs.as_ref())
            .unwrap_or(pvcs);
        let pins = format!(
            "its parents pinned {} and {}",
            finding.pins.0.short(),
            finding.pins.1.short()
        );
        let untrusted = finding.untrusted.iter().map(|commit| {
            format!(
                "{} records re-pinning it by name to pins its lock does not hold, so it waives \
                 nothing",
                commit.short()
            )
        });
        let judging = |state: State| {
            state
                .of(&finding.member)
                .member()
                .checkout(&dir)
                .bind("<m>", finding.member.as_str())
                .subject(format!("merge {}", finding.merge.short()))
        };
        match &finding.verdict {
            crate::unmerged::Verdict::Unmerged => refusals.add(
                judging(State::PinUnmerged)
                    .listing(
                        [
                            pins,
                            "the pushed lock holds no commit containing both".to_owned(),
                        ]
                        .into_iter()
                        .chain(untrusted),
                    )
                    .bind("<pin>", finding.pins.1.short())
                    .judge(member_vcs),
            ),
            crate::unmerged::Verdict::ListedOnly => reported.add(
                judging(State::PinUnmerged)
                    .listing([
                        pins,
                        "the parents declare the member differently".to_owned(),
                    ])
                    .bind("<pin>", finding.pins.1.short())
                    .only(&[ChoiceId::C26])
                    .judge(member_vcs),
            ),
            crate::unmerged::Verdict::Waived { by, from, to, verb } => reported.add(
                judging(State::PinWaived)
                    .listing(
                        [
                            pins,
                            match from {
                                Some(from) if verb == crate::remap::REBASE_VERB => format!(
                                    "a rebase replaced it: {} became {}, recorded in {}",
                                    from.short(),
                                    to.short(),
                                    by.short()
                                ),
                                _ => format!(
                                    "re-pinned by name to {} in {}, by `rwv {verb}`",
                                    to.short(),
                                    by.short()
                                ),
                            },
                        ]
                        .into_iter()
                        .chain(untrusted),
                    )
                    .fact(Fact {
                        kind: FactKind::PinLanded,
                        about: None,
                    })
                    .judge(member_vcs),
            ),
        }
    }
    Ok(())
}

/// Push the members' branches, then judge the pins the project branch's lock
/// holds against what the remotes now hold, then publish the record and the
/// project branch.
#[allow(clippy::too_many_arguments)]
fn publish(
    ctx: &WorkspaceContext,
    request: &PushRequest<'_>,
    pushed: &Pushed,
    members: &[Member],
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
    project_url_remote: Option<&RemoteHandle>,
    fetched: &Fetched,
    plan: Plan,
    push_project: bool,
) -> anyhow::Result<()> {
    let output = request.output;
    let reported = &plan.reported;
    let parallel = request.jobs > 1;
    let write_lock: Mutex<()> = Mutex::new(());
    let plan_vcs: Vec<Box<dyn Vcs>> = plan.items.iter().map(|i| vcs_for(i.vcs_type)).collect();
    let dirs: Vec<PathBuf> = plan
        .items
        .iter()
        .map(|item| {
            members
                .iter()
                .find(|m| m.path == item.repo_path)
                .map(|m| m.dir.clone())
                .expect("a planned member is a member")
        })
        .collect();
    crate::test_pause::point("push-members");
    let raw_outcomes: Vec<PushOutcome> = run_in_parallel(&plan.items, request.jobs, |idx, item| {
        let reporter = if output.is_json() {
            Reporter::silent()
        } else if parallel {
            Reporter::parallel(item.repo_path.as_str().to_string(), &write_lock)
        } else {
            Reporter::serial()
        };
        push_one(plan_vcs[idx].as_ref(), views, item, &dirs[idx], &reporter)
    });

    let mut json_outcomes: Vec<PushOutcomeOutput> = Vec::new();
    let mut push_errors: Vec<String> = Vec::new();
    let mut withheld = Report::default();
    let mut pushed_count = 0usize;
    let mut skipped = 0usize;
    let wire_path = |path: &RepoPath| {
        crate::path_spelling::WirePath::of(
            &members
                .iter()
                .find(|m| &m.path == path)
                .map(|m| m.dir.clone())
                .unwrap_or_else(|| ctx.primary_path().join(path.as_path())),
        )
    };

    for path in &plan.default_skipped {
        if output == OutputMode::Text {
            outln!(
                "rwv push: skipped {} (not pushed by default)",
                path.as_str()
            );
        }
        skipped += 1;
        json_outcomes.push(PushOutcomeOutput::Skipped {
            path: path.as_str().to_string(),
            absolute_path: wire_path(path),
        });
    }
    for path in &plan.state_skipped {
        json_outcomes.push(PushOutcomeOutput::Skipped {
            path: path.as_str().to_string(),
            absolute_path: wire_path(path),
        });
    }
    for ((item, dir), raw) in plan.items.iter().zip(&dirs).zip(raw_outcomes) {
        let path = item.repo_path.to_string();
        let absolute_path = crate::path_spelling::WirePath::of(dir);
        match raw {
            PushOutcome::Pushed(Sent { replaced, tags }) => {
                pushed_count += 1;
                json_outcomes.push(PushOutcomeOutput::Pushed {
                    path,
                    absolute_path,
                    replaced,
                    tags,
                });
            }
            PushOutcome::Failed(message) => {
                push_errors.push(message.clone());
                let item_vcs = vcs_for(item.vcs_type);
                let failed = State::PublishWithheld
                    .of(&item.repo_path)
                    .listing(message.lines())
                    .checkout(dir)
                    .bind("<b>", &item.branch)
                    .bind("<r>", &item.target);
                withheld.add(
                    match views
                        .store(item_vcs.as_ref(), dir)
                        .map(|view| view.resolved_tip(&RawRefName::new(item.branch.as_str())))
                    {
                        Ok(Some(tip)) => failed.bind("<sha>", tip.id().short()),
                        _ => failed.without(&[ChoiceId::C27]),
                    }
                    .judge(item_vcs.as_ref()),
                );
                json_outcomes.push(PushOutcomeOutput::Failed {
                    path,
                    absolute_path,
                    message,
                });
            }
        }
    }

    if !push_errors.is_empty() {
        if output == OutputMode::Text {
            eprintln!(
                "rwv push: {}/{} member repo(s) failed; project repo not pushed:",
                push_errors.len(),
                plan.items.len(),
            );
            for msg in &push_errors {
                eprintln!("  - {msg}");
            }
        }
        withheld.note(format!(
            "projects/{} was not pushed; member pushes that succeeded are published",
            pushed.project
        ));
        let refusal = withheld
            .into_result()
            .expect_err("a failed member push is judged withheld");
        if output.is_json() {
            print_envelope(json_outcomes, &refusal, reported, ctx);
        }
        return Err(refusal);
    }

    if output == OutputMode::Text {
        if skipped > 0 {
            outln!(
                "rwv push: pushed {} member repo(s); {} skipped (not pushed by default; pass --repo or --role to include)",
                pushed_count, skipped
            );
        } else {
            outln!("rwv push: pushed {} member repo(s)", pushed_count);
        }
    }

    let Some(project_plan) = plan.project.as_ref().filter(|_| push_project) else {
        if output.is_json() {
            let envelope = PushJsonOutput {
                schema_url: PUSH_SCHEMA_URL.to_string(),
                outcomes: json_outcomes,
                refused: Vec::new(),
                reported: reported.output(),
                resolution: Some(ctx.resolution()),
            };
            outln!("{}", serde_json::to_string_pretty(&envelope)?);
        } else {
            outln!("rwv push: done");
        }
        return Ok(());
    };

    if project_plan.push_branch {
        let gate = gated(
            request,
            pushed,
            members,
            pvcs,
            views,
            project_url_remote,
            fetched,
            &plan.in_target,
            &BTreeMap::new(),
        )?;
        if let Err(refusal) = gate.into_result() {
            if output.is_json() {
                print_envelope(json_outcomes, &refusal, reported, ctx);
            }
            return Err(refusal);
        }
    }

    let project_path = project_label(&pushed.project);
    let project_abs = crate::path_spelling::WirePath::of(&pushed.project_dir);
    let store = Store::open(pvcs, views, &pushed.project_dir)?;
    let refetch = || {
        crate::fetch::pruning_fetch_of(
            pvcs,
            views,
            &pushed.project_dir,
            std::slice::from_ref(&project_plan.target),
        )
        .map(|_| ())
    };
    if output == OutputMode::Text && project_plan.publish_record {
        outln!(
            "rwv push: publishing the record of {} ({})",
            pushed.branch,
            project_plan.target,
        );
    }
    match store.publish(&pushed.branch, &project_plan.target, &refetch)? {
        Published::AlreadyThere => {}
        Published::Sent { dropped } => {
            json_outcomes.push(PushOutcomeOutput::RecordsPublished {
                path: project_path.clone(),
                absolute_path: project_abs.clone(),
                project: pushed.project.clone(),
                dropped,
            });
        }
        Published::Rejected(message) => {
            let line = State::PublishRecordsRejected
                .of(&project_path)
                .project_repo()
                .checkout(&pushed.project_dir)
                .subject(&project_plan.target)
                .listing([
                    format!("{} answered: {message}", project_plan.target),
                    format!(
                        "{} is published without its record on {}",
                        pushed.branch, project_plan.target
                    ),
                    format!(
                        "another machine opening {} is asked once how to treat it: `rwv fetch` \
                         where the record may be published elsewhere, else \
                         `rwv branch set-mode {} …`",
                        pushed.branch, pushed.branch
                    ),
                    format!(
                        "the next `rwv push` of {} publishes the record again",
                        pushed.branch
                    ),
                ])
                .judge(pvcs);
            json_outcomes.push(PushOutcomeOutput::RecordsRejected {
                path: project_path.clone(),
                absolute_path: project_abs.clone(),
                project: pushed.project.clone(),
                message,
            });
            if output == OutputMode::Text {
                let mut fact = Report::default();
                fact.add(line);
                eprint!("{}", fact.render_completed("push"));
            }
        }
    }

    let mut project_error = None;
    if project_plan.push_branch {
        if output == OutputMode::Text {
            outln!(
                "rwv push: pushing project repo projects/{} ({} -> {})",
                pushed.project,
                pushed.branch,
                project_plan.target,
            );
        }
        let judged = PublishRef::judged(&LocalRefName::of_branch(&pushed.raw), pushed.tip.clone());
        let result = publish_ref(
            pvcs,
            views,
            &pushed.project_dir,
            &project_plan.target,
            &judged,
            &project_plan.replace,
            &[],
        )
        .map_err(|e| format!("{e:#}"))
        .and_then(|sent| {
            if output == OutputMode::Text {
                for line in sent.lines(&project_path, &project_plan.target) {
                    outln!("{line}");
                }
            }
            give_upstream(
                pvcs,
                views,
                &pushed.project_dir,
                &pushed.raw,
                &project_plan.target,
            )
            .map(|()| sent)
            .map_err(|e| format!("pushed, but could not record the upstream: {e:#}"))
        });
        match result {
            Ok(Sent { replaced, tags }) => {
                json_outcomes.push(PushOutcomeOutput::ProjectRepoPushed {
                    path: project_path,
                    absolute_path: project_abs,
                    project: pushed.project.clone(),
                    replaced,
                    tags,
                });
            }
            Err(e) => {
                json_outcomes.push(PushOutcomeOutput::ProjectRepoFailed {
                    path: project_path,
                    absolute_path: project_abs,
                    project: pushed.project.clone(),
                    message: e.clone(),
                });
                project_error = Some(e);
            }
        }
    }

    if let Some(message) = project_error {
        let mut withheld = Report::default();
        withheld.add(
            State::PublishWithheld
                .of(project_label(&pushed.project))
                .project_repo()
                .checkout(&pushed.project_dir)
                .listing(message.lines())
                .bind("<b>", pushed.branch.as_str())
                .only(&[ChoiceId::C7, ChoiceId::SetPublishRemote])
                .judge(pvcs),
        );
        withheld.note(format!(
            "projects/{} {} was not pushed; the members' branches that were pushed are published",
            pushed.project, pushed.branch
        ));
        let refusal = withheld
            .into_result()
            .expect_err("a rejected project push is judged withheld");
        if output.is_json() {
            print_envelope(json_outcomes, &refusal, reported, ctx);
        }
        return Err(refusal);
    }

    if output.is_json() {
        let envelope = PushJsonOutput {
            schema_url: PUSH_SCHEMA_URL.to_string(),
            outcomes: json_outcomes,
            refused: Vec::new(),
            reported: reported.output(),
            resolution: Some(ctx.resolution()),
        };
        let out = serde_json::to_string_pretty(&envelope)
            .context("failed to serialize push outcomes to JSON")?;
        outln!("{out}");
    } else {
        outln!("rwv push: done");
    }
    Ok(())
}

/// The pins the project branch's lock holds, judged against what the remotes
/// hold after the members were pushed: a feature's `owned` and `fork` pins by
/// a remote-tracking branch of the url remote or the branch's push target, a
/// declared branch's by the push branch of the branch each member declares,
/// and a `dependency` or `reference` member's by a remote-tracking branch of
/// its url remote.
fn gate_reachability(
    views: &crate::views::Views,
    pushed: &Pushed,
    members: &[Member],
    fetched: &Fetched,
    in_target: &BTreeSet<RepoPath>,
    pending: &BTreeMap<RepoPath, ResolvedRevisionId>,
    gate: &mut Report,
) -> BTreeSet<RepoPath> {
    let mut withheld = BTreeSet::new();
    for member in members {
        let vcs = member.vcs.as_ref();
        let path = &member.path;
        let judging = |state: State| {
            state
                .of(path)
                .member()
                .checkout(&member.dir)
                .bind("<m>", path.as_str())
        };
        let Some(entry) = pushed.lock.as_ref().and_then(|lock| lock.get_entry(path)) else {
            gate.add(judging(State::PublishNoPin).judge(vcs));
            continue;
        };
        let pin = match member.dir.exists() {
            true => pin_at(vcs, views, &member.dir, entry.version.as_str()),
            false => None,
        };
        let Some(pin) = pin else {
            if member.dir.exists() {
                withheld.insert(path.clone());
            }
            gate.add(
                judging(State::PinUnreachable)
                    .subject(entry.version.short())
                    .judge(vcs),
            );
            continue;
        };
        let url_remote = fetched.url_remote(path);
        let reaches = |tip: &ResolvedRevisionId| {
            views
                .store_handle(vcs, &member.dir)
                .and_then(|store| store.history().is_ancestor(pin.id(), tip.id()))
                .unwrap_or(false)
        };
        let reached_by = |remote: Option<&RemoteHandle>| {
            remote.is_some_and(|remote| {
                views
                    .store_handle(vcs, &member.dir)
                    .and_then(|store| {
                        let view = views.store(vcs, &member.dir)?;
                        crate::vcs::reached_by_remote(&store, &view, pin.id(), remote)
                    })
                    .unwrap_or(false)
            })
        };
        let reached = match member.entry.role {
            Role::Owned | Role::Fork if pushed.is_feature() => {
                let target = views
                    .store(vcs, &member.dir)
                    .map(|view| view.push_target(&pushed.raw, url_remote))
                    .ok()
                    .flatten();
                reached_by(url_remote) || reached_by(target.as_ref())
            }
            Role::Owned | Role::Fork => {
                let declared = RawRefName::new(member.entry.branch.local_counterpart().as_str());
                let target = views
                    .store(vcs, &member.dir)
                    .map(|view| view.push_target(&declared, url_remote))
                    .ok()
                    .flatten();
                views
                    .store(vcs, &member.dir)
                    .map(|view| view.copies_of(&declared))
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|copy| Some(&copy.remote) == target.as_ref())
                    .any(|copy| reaches(&copy.tip))
            }
            Role::Dependency | Role::Reference => reached_by(url_remote),
        };
        let reached = reached || pending.get(path).is_some_and(&reaches);
        if reached {
            continue;
        }
        withheld.insert(path.clone());
        let reaching: Vec<String> = views
            .store(vcs, &member.dir)
            .map(|view| view.branch_tips())
            .unwrap_or_default()
            .into_iter()
            .filter(|tip| tip.label.contains('/'))
            .filter(|tip| reaches(&tip.tip))
            .map(|tip| tip.label)
            .collect();
        let listing = if reaching.is_empty() {
            format!(
                "the pin {} is reached by no remote-tracking branch",
                pin.id().short()
            )
        } else {
            format!(
                "the pin {} is reached only by {}",
                pin.id().short(),
                reaching.join(", ")
            )
        };
        let mut withheld = judging(State::PublishWithheld)
            .bind("<b>", member.entry.branch.local_counterpart().as_str())
            .bind("<sha>", pin.id().short());
        let publishing_remote = views
            .store(vcs, &member.dir)
            .map(|view| {
                view.push_target(
                    &RawRefName::new(member.entry.branch.local_counterpart().as_str()),
                    fetched.url_remote(path),
                )
            })
            .ok()
            .flatten();
        withheld = match publishing_remote {
            Some(remote) => withheld.bind("<r>", remote),
            None => withheld.without(&[ChoiceId::C27]),
        };
        gate.add(
            match pushed.record.target().filter(|_| in_target.contains(path)) {
                Some(target) => withheld
                    .listing([
                        listing,
                        format!(
                            "{} holds nothing beyond {target}'s pin, so {target}'s push \
                             publishes it",
                            pushed.branch
                        ),
                    ])
                    .bind("<target>", target)
                    .only_forms(&[Form::C7PushTarget, Form::C27]),
                None => withheld
                    .listing([listing])
                    .only(&[ChoiceId::C7, ChoiceId::C27]),
            }
            .judge(vcs),
        );
    }
    withheld
}

/// The lock the push target holds for the branch `raw`, as last fetched.
fn published_lock_of(
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    raw: &RawRefName,
    project_url_remote: Option<&RemoteHandle>,
) -> anyhow::Result<Option<LockFile>> {
    let view = views.store(pvcs, project_dir)?;
    let Some(target) = view.push_target(raw, project_url_remote) else {
        return Ok(None);
    };
    Ok(view
        .copies_of(raw)
        .into_iter()
        .find(|copy| copy.remote == target)
        .and_then(|copy| crate::vcs::text_at(pvcs, project_dir, copy.tip.id(), LockFile::FILE_NAME))
        .and_then(|text| LockFile::from_json_str(&text).ok()))
}

/// The members whose pin the pushed lock writes anew: one the lock published
/// for this branch does not hold, or, for a feature not yet published, one
/// the lock published for its target does not hold.
fn pins_written_anew(
    pushed: &Pushed,
    members: &[Member],
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
    project_url_remote: Option<&RemoteHandle>,
) -> anyhow::Result<BTreeSet<RepoPath>> {
    let mut published = published_lock_of(
        pvcs,
        views,
        &pushed.project_dir,
        &pushed.raw,
        project_url_remote,
    )?;
    if let (None, Record::Feature { target, .. }) = (&published, &pushed.record) {
        published = published_lock_of(
            pvcs,
            views,
            &pushed.project_dir,
            &RawRefName::new(target.as_str()),
            project_url_remote,
        )?;
    }
    let pin_in = |lock: Option<&LockFile>, path: &RepoPath| {
        lock.and_then(|lock| lock.get_entry(path))
            .map(|entry| entry.version.as_str().to_owned())
    };
    Ok(members
        .iter()
        .filter(|member| member.dir.exists())
        .filter(|member| {
            let pin = pin_in(pushed.lock.as_ref(), &member.path);
            pin.is_some() && pin != pin_in(published.as_ref(), &member.path)
        })
        .map(|member| member.path.clone())
        .collect())
}

/// `gate_reachability` on refs as just fetched for every member whose pin the
/// pushed lock writes anew, so a stale remote-tracking branch neither lets a
/// new pin through nor refuses one a remote holds; a pin it still finds
/// unreached in a member this push has not contacted is judged again after
/// that member is fetched.
#[allow(clippy::too_many_arguments)]
fn gated(
    request: &PushRequest<'_>,
    pushed: &Pushed,
    members: &[Member],
    pvcs: &dyn Vcs,
    views: &crate::views::Views,
    project_url_remote: Option<&RemoteHandle>,
    fetched: &Fetched,
    in_target: &BTreeSet<RepoPath>,
    pending: &BTreeMap<RepoPath, ResolvedRevisionId>,
) -> anyhow::Result<Report> {
    let mut fetched = fetched.clone();
    let anew = Contact {
        project: false,
        members: pins_written_anew(pushed, members, pvcs, views, project_url_remote)?
            .into_iter()
            .filter(|path| !fetched.contacted.contains(path.as_str()))
            .collect(),
    };
    if !anew.is_empty() {
        contact(
            request,
            pushed,
            members,
            pvcs,
            views,
            project_url_remote,
            &mut fetched,
            &anew,
        )?;
    }
    let mut gate = Report::default();
    let withheld = gate_reachability(
        views, pushed, members, &fetched, in_target, pending, &mut gate,
    );
    let stale = Contact {
        project: false,
        members: withheld
            .into_iter()
            .filter(|path| !fetched.contacted.contains(path.as_str()))
            .collect(),
    };
    if stale.is_empty() {
        return Ok(gate);
    }
    contact(
        request,
        pushed,
        members,
        pvcs,
        views,
        project_url_remote,
        &mut fetched,
        &stale,
    )?;
    let mut gate = Report::default();
    gate_reachability(
        views, pushed, members, &fetched, in_target, pending, &mut gate,
    );
    Ok(gate)
}

/// Per-repo worker: push one member branch to its push target. All
/// user-facing output is routed through `reporter`, which prefixes `[<repo>]`
/// and serializes writes under `-j > 1`.
fn push_one(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    item: &PushPlanItem,
    repo_dir: &Path,
    reporter: &Reporter<'_>,
) -> PushOutcome {
    reporter.out(&format!(
        "rwv push: pushing {} ({} -> {})",
        item.repo_path.as_str(),
        item.branch,
        item.target,
    ));
    match publish_ref(
        vcs,
        views,
        repo_dir,
        &item.target,
        &item.publish_ref,
        &item.replace,
        &item.held_pins,
    ) {
        Ok(sent) => {
            for line in sent.lines(item.repo_path.as_str(), &item.target) {
                reporter.out(&line);
            }
            let branch = RawRefName::new(item.branch.clone());
            match give_upstream(vcs, views, repo_dir, &branch, &item.target) {
                Ok(()) => PushOutcome::Pushed(sent),
                Err(e) => PushOutcome::Failed(format!(
                    "{}: pushed, but could not record the upstream: {e:#}",
                    item.repo_path.as_str()
                )),
            }
        }
        Err(e) => PushOutcome::Failed(format!("{}: {e:#}", item.repo_path.as_str())),
    }
}

/// Why a publish did not happen.
#[derive(Debug)]
enum PublishFailure {
    Backup(crate::vcs::VcsError),
    Push(crate::vcs::VcsError),
}

impl std::fmt::Display for PublishFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Backup(e) => write!(
                f,
                "could not keep the remote tip as a restore point first: {e:#}"
            ),
            Self::Push(e) => write!(f, "the push failed: {e:#}"),
        }
    }
}

/// Whether the republish recovery applies to `branch`: it has diverged from
/// its push branch holding unpushed commits, and a `rebased` restore point holds the
/// push branch's tip, so the divergence is rwv's own rebase of it.
fn republishable(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    branch: &RawRefName,
    target: Option<&RemoteHandle>,
    standing: &Standing,
) -> bool {
    if !standing.diverged_with_unpushed() {
        return false;
    }
    let view = views.store(vcs, dir).ok();
    view.and_then(|view| view.on_remote(target?, branch))
        .is_some_and(|tip| crate::backup::rebased_holding(vcs, views, dir, branch, tip.id()))
}

/// Publish `r` to `target`. A leased replace keeps the tip it replaces as a
/// restore point of the branch first, so the remote's commits stay reachable
/// here, and is what comes back.
fn publish_ref(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    target: &RemoteHandle,
    r: &PublishRef,
    replace: &Replace,
    held: &[crate::pins::LivePin],
) -> Result<Sent, PublishFailure> {
    let republish = match replace {
        Replace::Leased(lease) => {
            { crate::backup::rebased_holding(vcs, views, repo, r.name(), lease.expected().id()) }
                .then(|| lease.expected().id().clone())
        }
        Replace::FastForwardOnly => None,
    };
    if let (Replace::Leased(lease), None) = (replace, &republish) {
        views
            .store_write(vcs, repo, |store, _| {
                store.keep(
                    &BackupSource::Branch(r.name().clone()),
                    lease.expected().id(),
                    None,
                )
            })
            .map_err(PublishFailure::Backup)?;
    }
    let tags = views
        .store_write(vcs, repo, |store, _| {
            store.push(crate::vcs::Publish::Tip {
                remote: target.clone(),
                r: r.clone(),
                replace: replace.clone(),
            })
        })
        .map_err(PublishFailure::Push)?;
    match republish {
        Some(replaced) => crate::backup::drop_republished(vcs, views, repo, r.name(), &replaced),
        None if matches!(replace, Replace::Leased(_)) => {
            crate::backup::drop_rebased_of_branch(vcs, views, repo, r.name(), held);
        }
        None => {}
    }
    let Replace::Leased(lease) = replace else {
        return Ok(Sent {
            replaced: None,
            tags,
        });
    };
    let of_branch = BackupSource::Branch(r.name().clone());
    let view = views.store(vcs, repo).map_err(PublishFailure::Push)?;
    let mut kept = view.kept.backups.iter();
    let replaced = ReplacedOutput {
        commit: lease.expected().id().clone(),
        restore_point: kept
            .find(|kept| kept.source == of_branch && kept.tip == *lease.expected())
            .map(|kept| kept.name.to_string()),
    };
    Ok(Sent {
        replaced: Some(replaced),
        tags,
    })
}

/// The pushed branch takes in from its push branch when it takes in from
/// nothing yet; one that already has an upstream keeps it.
fn give_upstream(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    branch: &RawRefName,
    target: &RemoteHandle,
) -> Result<(), crate::vcs::VcsError> {
    if views
        .store(vcs, repo)
        .map(|view| view.takes_in_from(branch).cloned())?
        .is_some()
    {
        return Ok(());
    }
    let upstream = crate::vcs::Upstream {
        remote: target.clone(),
        branch: branch.clone(),
    };
    views.store_write(vcs, repo, |store, seen| {
        Ok((
            (),
            store.set_takes_in_from(branch, seen.takes_in_from(branch), Some(&upstream))?,
        ))
    })
}

/// Push publishes the project repo's last commit and plans from the
/// `rwv.toml` and `rwv.lock` it holds, so an uncommitted or untracked one of
/// those refuses; other uncommitted files are named as left out of the push.
fn refuse_uncommitted_project_state(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    project_name: &ProjectName,
    output: OutputMode,
) -> anyhow::Result<()> {
    let uncommitted = crate::switch::uncommitted_names(vcs, views, project_dir)
        .with_context(|| format!("failed to read project repo status for {project_name}"))?;
    let (lock_files, others): (Vec<String>, Vec<String>) = uncommitted
        .into_iter()
        .partition(|name| name == Manifest::FILE_NAME || name == LockFile::FILE_NAME);
    if !lock_files.is_empty() {
        let mut report = Report::default();
        report.add(
            State::EditsLockFilesUncommitted
                .of(project_rel_path(project_name))
                .listing(lock_files)
                .checkout(project_dir)
                .judge(vcs),
        );
        return report.into_result();
    }
    if !others.is_empty() && output == OutputMode::Text {
        eprintln!(
            "{}: uncommitted files left out of the push: {}",
            project_rel_path(project_name),
            others.join(", ")
        );
    }
    Ok(())
}

/// The commit each of the lock's pin `versions` names in the checkout at
/// `dir`; a version that names none is left out. Those spelled as a whole
/// commit id are asked of the store together.
fn pins_at<'a>(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    versions: &BTreeSet<&'a str>,
) -> BTreeMap<&'a str, ResolvedRevisionId> {
    let ids: BTreeMap<&str, crate::vcs::CommitId> = versions
        .iter()
        .filter_map(|version| Some((*version, crate::vcs::CommitId::parse(version).ok()?)))
        .collect();
    let held = views.store_handle(vcs, dir).ok().and_then(|store| {
        let asked: Vec<_> = ids.values().cloned().collect();
        store.history().held(&asked).ok()
    });
    let mut resolved = BTreeMap::new();
    for version in versions {
        let pin = match (ids.get(version), &held) {
            (Some(id), Some(held)) => held
                .contains(id)
                .then(|| ResolvedRevisionId::from(id.clone())),
            _ => pin_at(vcs, views, dir, version),
        };
        if let Some(pin) = pin {
            resolved.insert(*version, pin);
        }
    }
    resolved
}

/// The commit a lock's pin `version` names in the checkout at `dir`.
fn pin_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    version: &str,
) -> Option<ResolvedRevisionId> {
    views
        .handle(vcs, dir)
        .ok()?
        .resolve_spelled(&Spelled::in_lock(version))
        .ok()?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vcs::CommitId;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = crate::test_env::command("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn commit(dir: &Path, message: &str) -> CommitId {
        git(dir, &["commit", "-q", "--allow-empty", "-m", message]);
        CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap()
    }

    #[test]
    fn a_pin_a_record_moved_off_or_one_it_contains_is_moved_off_by_name_and_no_other() {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        git(&dir, &["init", "-q", "-b", "main"]);
        let base = commit(&dir, "base");
        let early = commit(&dir, "early");
        let left = commit(&dir, "left");
        git(&dir, &["checkout", "-q", "-b", "side", base.as_str()]);
        let side = commit(&dir, "side");
        let other = commit(&dir, "other member's");
        let m = RepoPath::new("m").unwrap();
        let record = |member: &RepoPath, from: &CommitId| crate::repin::Repin {
            member: member.clone(),
            from: Some(from.clone()),
            to: base.clone(),
            verb: "member pin".to_owned(),
        };
        let records = vec![
            record(&m, &left),
            record(&RepoPath::new("n").unwrap(), &other),
            crate::repin::Repin {
                verb: crate::repin::NOBODY_CAN_SAY.to_owned(),
                ..record(&m, &side)
            },
        ];
        let vcs = crate::git::git_vcs();
        let pins: BTreeSet<CommitId> = [&early, &left, &side, &other]
            .into_iter()
            .cloned()
            .collect();
        assert_eq!(
            moved_off_by_name(
                vcs.as_ref(),
                &crate::views::Views::new(),
                &dir,
                &m,
                &records,
                pins
            )
            .unwrap(),
            [early, left].into_iter().collect()
        );
    }
}
