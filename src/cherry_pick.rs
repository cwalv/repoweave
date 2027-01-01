//! `rwv cherry-pick <rev>`: port one project commit onto the checked-out
//! feature.
//!
//! The commit's lock is read against its parent's. Each `owned` or `fork`
//! member whose pin it moves forward gains copies of the commits of that
//! range its branch lacks; each `dependency` or `reference` member's new pin
//! is carried by name; then one project commit mirrors the commit, its
//! project files and the relock. Member entries and the top-level `history`
//! are never ported, only reported. Every refusal is judged before anything
//! moves, and the copies run under the op record.

use crate::alignment::{Accounting, Aligner, Member};
use crate::diagnosis::{ChoiceId, Form, Judging, Report, State};
use crate::entry_report::fields_between;
use crate::manifest::{
    LockFile, Manifest, ProjectName, RepoEntry, RepoKey, RepoOperand, RepoPath, Role,
};
use crate::merge_upstream::Op;
use crate::op_state::{MemberPick, OpVerb, PickRecord, SavepointKey, TakeInRecord};
use crate::parallel::OutputMode;
use crate::records::Record;
use crate::refusal::RefusalKind;
use crate::uncommitted::{Counting, JudgedCheckout};
use crate::vcs::{
    project_vcs, vcs_for, Annotation, CommitId, CommitInfo, Edit, Range, ResolvedRevisionId,
    Spelled, Vcs, VcsError,
};
use crate::whose::pins::WhosePins;
use crate::workspace::{project_dir, project_rel_path, WorkspaceContext};
use anyhow::Context;
use schemars::JsonSchema;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const VERB: &str = "cherry-pick";

/// The annotation the project commit records the commit it mirrors under.
pub const PICKED_FROM: &str = "Rwv-Picked-From";

pub const CHERRY_PICK_JSON_SCHEMA_URL: &str = crate::schema_url::schema_url!("cherry-pick");

/// What `rwv cherry-pick` was asked to port.
#[derive(Debug, Clone)]
pub struct Args {
    pub rev: String,
    pub mainline: Option<usize>,
    pub except: Vec<RepoOperand>,
}

pub enum Run {
    Fresh(Args),
    Continue,
}

/// Top-level envelope for `rwv cherry-pick --json`.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct CherryPickJsonOutput {
    #[serde(rename = "$schema")]
    pub schema: String,
    /// The project commit ported, once it resolved.
    pub rev: Option<String>,
    /// Each `owned` or `fork` member the port copies onto.
    pub members: Vec<MemberPickOutput>,
    /// Each `dependency` or `reference` member whose pin the port carries.
    pub carried: Vec<CarriedOutput>,
    /// Each member `--except` left out, with the tip recorded for it.
    pub excepted: Vec<ExceptedOutput>,
    /// Each change to a member entry or the top-level `history` the commit
    /// made that the port leaves to its setter. With `--continue`, each one
    /// the resolved `rwv.toml` makes by hand, which the port sets back:
    /// `parent` and `here` are this branch's value, `rev` the resolved one.
    pub not_ported: Vec<NotPortedOutput>,
    /// Each `owned` or `fork` member whose range starts past commits this
    /// branch holds no copy of, which the port does not bring.
    pub base_not_held: Vec<BaseNotHeldOutput>,
    /// The project commit the port made; absent where it made none.
    pub commit: Option<String>,
    /// True iff the port ran to its end and cleared its op-state.
    pub complete: bool,
    /// Each repo the run judged when it refused, with that state's choices.
    pub refused: Vec<crate::diagnosis::JudgedOutput>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MemberPickOutput {
    pub path: String,
    /// Each commit copied, with the commit that copies it.
    pub copied: Vec<CopiedOutput>,
    /// The commits no copy was made of: the change is here already, or the VCS
    /// left the commit out.
    pub dropped: Vec<String>,
    /// The commits of the range this branch already holds, not copied.
    pub left_out: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct BaseNotHeldOutput {
    pub path: String,
    /// The parent's pin, which the port's range starts from.
    pub pin: String,
    /// Each commit the pin reaches that this branch holds no copy of, oldest
    /// first.
    pub commits: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct CopiedOutput {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct CarriedOutput {
    pub path: String,
    /// The pin this branch held; absent where it held none.
    pub from: Option<String>,
    pub to: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ExceptedOutput {
    pub path: String,
    pub tip: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct NotPortedOutput {
    /// The member's path, or `projects/<p>` for the top-level `history`.
    pub entry: String,
    /// The field, or `added` / `removed` for the member itself.
    pub field: String,
    pub parent: Option<String>,
    pub rev: Option<String>,
    pub here: Option<String>,
}

pub fn run_cherry_pick(ctx: &WorkspaceContext, run: Run, output: OutputMode) -> anyhow::Result<()> {
    let mut reported = CherryPickJsonOutput {
        schema: CHERRY_PICK_JSON_SCHEMA_URL.to_owned(),
        ..CherryPickJsonOutput::default()
    };
    let views = &crate::views::Views::new();
    let result = pick(ctx, views, run, output, &mut reported);
    if output.is_json() {
        reported.complete = result.is_ok();
        reported.refused = result
            .as_ref()
            .err()
            .map(crate::diagnosis::refused_output)
            .unwrap_or_default();
        outln!(
            "{}",
            serde_json::to_string_pretty(&reported)
                .context("failed to serialize cherry-pick output")?
        );
    }
    result
}

fn say(output: OutputMode, line: &str) {
    if output == OutputMode::Text {
        eprintln!("rwv {VERB}: {line}");
    }
}

fn rev(commit: &CommitId) -> ResolvedRevisionId {
    ResolvedRevisionId::from(commit.clone())
}

/// `commit`'s `rwv.toml` in the project repo `label` at `dir`; `None` where
/// it has none. One that does not parse is refused, never read as declaring
/// nothing.
fn manifest_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    label: &str,
    dir: &Path,
    commit: &CommitId,
) -> anyhow::Result<Option<Manifest>> {
    let Some(text) = text_at(vcs, views, dir, commit, Manifest::FILE_NAME) else {
        return Ok(None);
    };
    Manifest::at_commit(&text, dir, commit)
        .map(Some)
        .map_err(|error| unparseable_commit(vcs, label, dir, commit, &error))
}

/// The refusal of a verb that reads `commit` in the project repo `label` at
/// `dir`, whose `rwv.toml` does not parse, with the parser's `error`.
pub(crate) fn unparseable_commit(
    vcs: &dyn Vcs,
    label: impl std::fmt::Display,
    dir: &Path,
    commit: &CommitId,
    error: &anyhow::Error,
) -> anyhow::Error {
    let error = format!("{error:#}");
    State::UnparseableProjectCommit
        .of(label)
        .project_repo()
        .subject(commit.short())
        .listing(error.lines())
        .checkout(dir)
        .judge(vcs)
        .refused()
}

/// `rwv.toml` at `tip`, the tip of `branch` a verb acts on in the project
/// repo `label` at `dir`, judged before anything moves: `None` where the tip
/// has none; one that does not parse, or names keys an earlier release wrote,
/// refuses the verb.
pub(crate) fn branch_tip_manifest(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    label: impl std::fmt::Display,
    dir: &Path,
    tip: &ResolvedRevisionId,
    branch: impl std::fmt::Display,
    verb: &'static str,
) -> anyhow::Result<Option<Manifest>> {
    let Some(text) = views
        .store_handle(vcs, dir)?
        .history()
        .text(tip.id(), Manifest::FILE_NAME)?
    else {
        return Ok(None);
    };
    let branch = branch.to_string();
    match Manifest::at_commit(&text, dir, tip.id()) {
        Ok(manifest) => Ok(Some(manifest)),
        Err(e) => Err(State::UnparseableProjectAt
            .of(label)
            .project_repo()
            .subject(&branch)
            .listing([format!("{e:#}")])
            .bind("<b>", &branch)
            .fixed_on_branch(&branch)
            .by_verb(verb)
            .judge(vcs)
            .refused()),
    }
}

/// `manifest`, read at `commit` in the project repo `label` at `dir`, with a
/// file that is there and does not parse refused as [`unparseable_commit`].
pub(crate) fn refuse_unparseable_at(
    vcs: &dyn Vcs,
    label: impl std::fmt::Display,
    dir: &Path,
    commit: &CommitId,
    manifest: anyhow::Result<Manifest>,
) -> anyhow::Result<anyhow::Result<Manifest>> {
    match manifest {
        Err(error) if error.downcast_ref::<crate::vcs::VcsError>().is_none() => {
            Err(unparseable_commit(vcs, label, dir, commit, &error))
        }
        read => Ok(read),
    }
}

fn text_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    commit: &CommitId,
    path: &str,
) -> Option<String> {
    views
        .store_handle(vcs, dir)
        .ok()?
        .history()
        .text(commit, path)
        .ok()?
}

fn lock_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    commit: &CommitId,
) -> anyhow::Result<Option<LockFile>> {
    crate::lock::lock_held(
        text_at(vcs, views, dir, commit, LockFile::FILE_NAME).as_deref(),
        dir,
        crate::lock::LockSite::Commit(commit),
    )
}

fn pins_of(lock: Option<&LockFile>) -> BTreeMap<RepoPath, CommitId> {
    lock.into_iter()
        .flat_map(LockFile::iter_entries)
        .map(|(path, entry)| (path.clone(), entry.version.clone()))
        .collect()
}

fn listed(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    commits: &[CommitId],
) -> Vec<String> {
    let subjects: BTreeMap<CommitId, String> = commits
        .iter()
        .filter_map(|c| Some((c.clone(), info_of(vcs, views, dir, c).ok()?.summary)))
        .collect();
    commits
        .iter()
        .map(|c| match subjects.get(c) {
            Some(subject) => format!("{} {subject}", c.short()),
            None => c.short().to_owned(),
        })
        .collect()
}

/// The workspace's project and the branch it has checked out.
struct Here<'a> {
    ctx: &'a WorkspaceContext,
    views: &'a crate::views::Views,
    project: ProjectName,
    dir: PathBuf,
    vcs: Box<dyn Vcs>,
}

impl Here<'_> {
    fn label(&self) -> String {
        project_rel_path(&self.project)
    }

    fn member_dir(&self, path: &RepoPath) -> PathBuf {
        self.ctx.active_path().join(path.as_path())
    }
}

fn pick(
    ctx: &WorkspaceContext,
    views: &crate::views::Views,
    run: Run,
    output: OutputMode,
    reported: &mut CherryPickJsonOutput,
) -> anyhow::Result<()> {
    let project = ctx.require_bound_project()?.clone();
    let dir = project_dir(ctx.active_path(), &project);
    let vcs = project_vcs();
    let here = Here {
        ctx,
        views,
        project,
        dir,
        vcs,
    };
    match run {
        Run::Fresh(args) => fresh(&here, args, output, reported),
        Run::Continue => {
            let (op, recorded, take_in) = Op::resume(ctx, OpVerb::CherryPick)?;
            views.enter_operation(op.id.clone());
            if recorded != here.project {
                return Err(crate::untokened!(
                    Owed,
                    "the op was started for project `{recorded}`, not `{}`",
                    here.project
                ));
            }
            let record = take_in
                .pick
                .clone()
                .context("the op record holds no port to resume")?;
            reported.rev = Some(record.rev.to_string());
            act(&here, &op, record, true, output, reported)
        }
    }
}

/// One change `<rev>`, or a hand resolution, made to an entry or the
/// top-level `history`, left to its setter.
struct NotPorted {
    repo: String,
    field: String,
    parent: Option<String>,
    rev: Option<String>,
    here: Option<String>,
    form: Option<(Form, &'static str)>,
    role: Option<String>,
    /// The branch an added member declares, which its add takes no flag for.
    branch: Option<String>,
}

impl NotPorted {
    fn output(&self) -> NotPortedOutput {
        NotPortedOutput {
            entry: self.repo.clone(),
            field: self.field.clone(),
            parent: self.parent.clone(),
            rev: self.rev.clone(),
            here: self.here.clone(),
        }
    }

    fn render(&self, vcs: &dyn Vcs, made_in: &str) -> String {
        let shown = |v: &Option<String>| v.clone().unwrap_or_else(|| "none".to_owned());
        let mut text = format!(
            "rwv {VERB}: {}: not-ported {}: {} -> {} in {made_in}; here {}\n",
            self.repo,
            self.field,
            shown(&self.parent),
            shown(&self.rev),
            shown(&self.here),
        );
        if let Some((form, key)) = self.form {
            let mut bindings = BTreeMap::new();
            if self.repo.starts_with("projects/") {
                bindings.insert("<repo>", self.repo.clone());
            } else {
                bindings.insert("<m>", self.repo.clone());
            }
            if let Some(value) = &self.rev {
                bindings.insert(key, value.clone());
            }
            if let Some(role) = &self.role {
                bindings.insert("<role>", role.clone());
            }
            text.push_str(&crate::diagnosis::next_text(vcs, &[form], &bindings));
            if let Some(branch) = &self.branch {
                bindings.insert("<b>", branch.clone());
                text.push_str(&crate::diagnosis::next_text(
                    vcs,
                    &[Form::C11SetBranch],
                    &bindings,
                ));
            }
        }
        text
    }
}

fn setter_of(field: &str, unset: bool) -> (Form, &'static str) {
    match field {
        "branch" => (Form::C11SetBranch, "<b>"),
        "url" => (Form::C11SetUrl, "<url>"),
        "role" => (Form::C11SetRole, "<role>"),
        "history" if unset => (Form::C11UnsetHistory, "<h>"),
        "history" => (Form::C11SetHistory, "<h>"),
        _ => (Form::C11SetRecurseSubmodules, "<bool>"),
    }
}

/// Each change `<rev>` made to a member entry or the top-level `history`,
/// with the value this branch holds.
fn not_ported(
    label: &str,
    parent: &Manifest,
    theirs: &Manifest,
    ours: &Manifest,
) -> Vec<NotPorted> {
    let mut out = Vec::new();
    let paths: BTreeSet<&RepoPath> = parent
        .iter_entries()
        .chain(theirs.iter_entries())
        .map(|(path, _)| path)
        .collect();
    for path in paths {
        let here = ours.get_entry(path);
        match (parent.get_entry(path), theirs.get_entry(path)) {
            (Some(was), Some(now)) => {
                for field in fields_between(was, now) {
                    let here_value = here.map(|h| {
                        fields_between(now, h)
                            .into_iter()
                            .find(|f| f.name == field.name)
                            .map_or_else(|| field.now.clone(), |f| f.now)
                    });
                    out.push(NotPorted {
                        repo: path.to_string(),
                        field: field.name.to_owned(),
                        parent: Some(field.was.clone()),
                        rev: Some(field.now.clone()),
                        here: here_value,
                        form: Some(setter_of(field.name, now.history.is_none())),
                        role: None,
                        branch: None,
                    });
                }
            }
            (None, Some(now)) => out.push(NotPorted {
                repo: path.to_string(),
                field: "added".to_owned(),
                parent: None,
                rev: Some(now.url.to_string()),
                here: here.map(|h| h.url.to_string()),
                form: Some((Form::C11MemberAdd, "<url>")),
                role: Some(now.role.to_string()),
                branch: Some(now.branch.to_string()),
            }),
            (Some(was), None) => out.push(NotPorted {
                repo: path.to_string(),
                field: "removed".to_owned(),
                parent: Some(was.url.to_string()),
                rev: None,
                here: here.map(|h| h.url.to_string()),
                form: here.map(|_| (Form::C11MemberRemove, "<m>")),
                role: None,
                branch: None,
            }),
            (None, None) => {}
        }
    }
    if parent.history != theirs.history {
        let spelled = crate::set_history::spelled;
        out.push(NotPorted {
            repo: label.to_owned(),
            field: "history".to_owned(),
            parent: Some(spelled(parent.history)),
            rev: Some(spelled(theirs.history)),
            here: Some(spelled(ours.history)),
            form: Some(if theirs.history.is_none() {
                (Form::C11UnsetTopHistory, "<h>")
            } else {
                (Form::C11SetTopHistory, "<h>")
            }),
            role: None,
            branch: None,
        });
    }
    out
}

/// Each change a hand resolution of `rwv.toml` made to a member entry or the
/// top-level `history` that the port sets back to `ours`. A value `theirs`
/// holds came with the picked commit's text and is not one.
fn set_back(
    label: &str,
    ours: &Manifest,
    theirs: &Manifest,
    resolved: &Manifest,
) -> Vec<NotPorted> {
    let whole = |change: &NotPorted| ["added", "removed"].contains(&change.field.as_str());
    let from_theirs = not_ported(label, theirs, resolved, ours);
    let mut changes = not_ported(label, ours, resolved, ours);
    changes.retain(|change| {
        from_theirs.iter().any(|other| {
            other.repo == change.repo
                && (other.field == change.field || whole(other) || whole(change))
        })
    });
    changes
}

/// Whether `text`, made from `resolved`, lacks a line of it that `theirs`, the
/// picked commit's own text, does not hold either.
fn drops_a_line(resolved: &str, text: &str, theirs: &str) -> bool {
    let kept: BTreeSet<&str> = text.lines().chain(theirs.lines()).collect();
    resolved.lines().any(|line| !kept.contains(line))
}

/// What the run is to do, judged whole before anything moves.
struct Plan {
    record: PickRecord,
    not_ported: Vec<NotPorted>,
    notes: Vec<String>,
    base_not_held: Vec<BaseNotHeld>,
    carried_from: BTreeMap<RepoKey, Option<CommitId>>,
    project_moves: bool,
}

/// A member whose range starts past commits this branch does not hold.
struct BaseNotHeld {
    path: RepoPath,
    pin: CommitId,
    commits: Vec<CommitId>,
    /// The oldest of `commits`, as `<short id> <subject>`.
    shown: Vec<String>,
}

fn fresh(
    here: &Here<'_>,
    args: Args,
    output: OutputMode,
    reported: &mut CherryPickJsonOutput,
) -> anyhow::Result<()> {
    let ctx = here.ctx;
    let vcs = here.vcs.as_ref();
    let dir = &here.dir;
    let label = here.label();
    let views = here.views;
    crate::uncommitted::settle_project_drift(views, &here.project, dir)?;
    let Some(branch) = crate::branch::checked_out(vcs, views, dir)? else {
        return Err(
            crate::alignment::detached_project(vcs, views, dir, &here.project)
                .judge(vcs)
                .refused(),
        );
    };
    crate::branch::require_recorded(views, ctx)?;
    let name = crate::branch::named(vcs, &here.project, dir, &branch)?;
    let record = crate::branch::recorded_value(vcs, views, &here.project, dir, &name)?;
    if let Some(line) = crate::alignment::unseen_record_change(
        vcs,
        views,
        &here.project,
        dir,
        &name,
        &record,
        VERB,
    )? {
        return Err(line.refused());
    }
    if let Record::Declared = record {
        return Err(State::TargetNoTarget
            .of(&label)
            .project_repo()
            .subject(&branch)
            .checkout(dir)
            .by_verb(VERB)
            .only_forms(&[Form::C37BranchCreate, Form::C37WorkweaveCreate])
            .judge(vcs)
            .refused());
    }
    let plan = plan(here, &args)?;
    reported.rev = Some(plan.record.rev.to_string());
    for line in &plan.notes {
        say(output, line);
    }
    for gap in &plan.base_not_held {
        say(
            output,
            &format!(
                "{}: not ported: {} commit(s) the parent's pin {} reaches, which this branch \
                 holds no copy of; {} ports only what it moves past them. Port the project \
                 commits that pinned them first, or copy them by hand:\n  {}{}",
                gap.path,
                gap.commits.len(),
                gap.pin.short(),
                plan.record.rev.short(),
                gap.shown.join("\n  "),
                match gap.commits.len() - gap.shown.len() {
                    0 => String::new(),
                    more => format!("\n  and {more} more"),
                }
            ),
        );
        reported.base_not_held.push(BaseNotHeldOutput {
            path: gap.path.to_string(),
            pin: gap.pin.to_string(),
            commits: gap.commits.iter().map(ToString::to_string).collect(),
        });
    }
    let report_not_ported = |reported: &mut CherryPickJsonOutput| {
        for change in &plan.not_ported {
            if output == OutputMode::Text {
                eprint!("{}", change.render(vcs, "the commit"));
            }
            reported.not_ported.push(change.output());
        }
    };
    let nothing = plan.record.members.iter().all(|m| m.commits.is_empty())
        && plan.record.carried.is_empty()
        && plan.record.excepted.is_empty()
        && !plan.project_moves;
    if nothing {
        report_not_ported(reported);
        for member in &plan.record.members {
            reported.members.push(member_output(member, None));
        }
        say(
            output,
            &format!(
                "{label}: already holds what {} introduced; nothing to port",
                plan.record.rev.short()
            ),
        );
        reported.complete = true;
        return Ok(());
    }
    report_not_ported(reported);
    for (key, from) in &plan.carried_from {
        let (RepoKey::Member(path), Some(to)) = (key, plan.record.carried.get(key)) else {
            continue;
        };
        reported.carried.push(CarriedOutput {
            path: path.to_string(),
            from: from.as_ref().map(ToString::to_string),
            to: to.to_string(),
        });
    }
    let take_in = TakeInRecord {
        pick: Some(plan.record.clone()),
        ..TakeInRecord::default()
    };
    let ours = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
    let repos = savepoint_repos(here, &ours, &plan.record);
    views.waited();
    let op = Op::begin(
        views,
        ctx.active_path(),
        &here.project,
        OpVerb::CherryPick,
        None,
        take_in,
        &repos,
    )?;
    act(here, &op, plan.record, false, output, reported)
}

/// The repos the port moves: the project repo and each member of `ours` it
/// copies onto.
fn savepoint_repos(
    here: &Here<'_>,
    ours: &Manifest,
    record: &PickRecord,
) -> Vec<(PathBuf, Box<dyn Vcs>)> {
    let mut repos: Vec<(PathBuf, Box<dyn Vcs>)> = vec![(here.dir.clone(), project_vcs())];
    for pick in record.members.iter().filter(|m| !m.commits.is_empty()) {
        let RepoKey::Member(path) = &pick.repo else {
            continue;
        };
        if let Some(entry) = ours.get_entry(path) {
            repos.push((here.member_dir(path), vcs_for(entry.vcs_type)));
        }
    }
    repos
}

/// The parent `<rev>` is read against, judged as the VCS's own cherry-pick
/// judges `-m`.
fn judge_mainline(
    here: &Here<'_>,
    args: &Args,
    commit: &CommitId,
    parents: &[CommitId],
) -> anyhow::Result<Option<CommitId>> {
    let vcs = here.vcs.as_ref();
    let listing: Vec<String> = parents
        .iter()
        .enumerate()
        .map(|(i, parent)| {
            format!(
                "{} {}",
                i + 1,
                listed(vcs, here.views, &here.dir, std::slice::from_ref(parent)).join("")
            )
        })
        .collect();
    let refuse = |subject: String, form: Form| {
        State::PortMainline
            .of(here.label())
            .project_repo()
            .subject(subject)
            .listing(listing.clone())
            .bind("<rev>", &args.rev)
            .checkout(&here.dir)
            .only_forms(&[form])
            .judge(vcs)
            .refused()
    };
    match (args.mainline, parents.len()) {
        (None, 0 | 1) => Ok(parents.first().cloned()),
        (None, _) => Err(refuse(
            format!(
                "{} is a merge; name the parent to pick it against",
                commit.short()
            ),
            Form::C38,
        )),
        (Some(_), 0 | 1) => Err(refuse(
            format!("{} is no merge, so `-m` names nothing", commit.short()),
            Form::C38NoMainline,
        )),
        (Some(n), count) if n == 0 || n > count => Err(refuse(
            format!("{} has no parent {n}", commit.short()),
            Form::C38,
        )),
        (Some(n), _) => Ok(Some(parents[n - 1].clone())),
    }
}

fn plan(here: &Here<'_>, args: &Args) -> anyhow::Result<Plan> {
    let ctx = here.ctx;
    let vcs = here.vcs.as_ref();
    let dir = &here.dir;
    let label = here.label();
    let views = here.views;
    let mut report = Report::default();

    let Some(resolved) = views
        .handle(vcs, dir)?
        .resolve_spelled(&Spelled::by_operator(args.rev.as_str()))?
    else {
        return Err(State::NameNoSuchBranch
            .of(&label)
            .project_repo()
            .subject(&args.rev)
            .checkout(dir)
            .by_verb(VERB)
            .only(&[ChoiceId::C33])
            .judge(vcs)
            .refused());
    };
    let commit = resolved.id().clone();
    let parents = info_of(vcs, views, dir, &commit)?.parents;
    let parent = judge_mainline(here, args, &commit, &parents)?;

    let empty = Manifest::from_toml_str("[repositories]\n")?;
    let theirs = manifest_at(vcs, views, &label, dir, &commit)?.unwrap_or_else(|| empty.clone());
    let base = match &parent {
        Some(p) => manifest_at(vcs, views, &label, dir, p)?,
        None => None,
    }
    .unwrap_or_else(|| empty.clone());
    let p0s = pins_of(
        match &parent {
            Some(p) => lock_at(vcs, views, dir, p)?,
            None => None,
        }
        .as_ref(),
    );
    let p1s = pins_of(lock_at(vcs, views, dir, &commit)?.as_ref());

    let head = views.head(vcs, dir)?.id().clone();
    let ours = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
    let our_lock = lock_at(vcs, views, dir, &head)?;
    let our_pins = pins_of(our_lock.as_ref());

    let authored = crate::activate::authored_paths(ctx.active_path(), &here.project, &ours);
    let not_authored = |edit: &Edit| edit.is_tracked() && !authored.contains(&edit.path);
    let at = JudgedCheckout::here(&label, dir);
    let edits = at.read(vcs, views, Counting::Where(&not_authored))?.edits();
    let lock_files = [Manifest::FILE_NAME, LockFile::FILE_NAME];
    if let Some(busy) = at.held_by_operation(vcs, views)? {
        report.add(busy.judge(vcs));
    } else if !edits.is_empty() && edits.iter().all(|p| lock_files.contains(&p.as_str())) {
        report.add(
            State::EditsLockFilesUncommitted
                .of(&label)
                .project_repo()
                .listing(edits)
                .checkout(dir)
                .judge(vcs),
        );
    } else {
        let held = at.held_by_edits(vcs, views, Counting::Where(&not_authored))?;
        report.extend(held.map(|held| held.judge(vcs)));
    }

    let moved: BTreeSet<RepoPath> = p0s
        .keys()
        .chain(p1s.keys())
        .filter(|path| p0s.get(*path) != p1s.get(*path))
        .cloned()
        .collect();
    let mut except: BTreeSet<RepoPath> = BTreeSet::new();
    for named in &args.except {
        match named {
            RepoOperand::Member(path) if moved.contains(path) => {
                except.insert(path.clone());
            }
            _ => crate::refuse!(
                RefusalKind::InapplicableFlag,
                "`--except {named}` names no member {} moves; it moves {}",
                commit.short(),
                if moved.is_empty() {
                    "none".to_owned()
                } else {
                    moved
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            ),
        }
    }

    let aligner = Aligner::open(
        views,
        ctx.active_path(),
        &here.project,
        Accounting::default(),
    )?;
    let live = crate::pins::live_pins_sharing(
        views,
        ctx.primary_path(),
        ctx.active_path(),
        &here.project,
    )?;
    let whose = WhosePins::of(Some(ctx.active_path()), &here.project, &ours);
    let mut record = PickRecord {
        rev: commit.clone(),
        mainline: args.mainline,
        except: args.except.iter().map(ToString::to_string).collect(),
        members: Vec::new(),
        carried: BTreeMap::new(),
        excepted: BTreeMap::new(),
        head: head.clone(),
    };
    let mut notes = Vec::new();
    let mut base_not_held = Vec::new();
    let mut carried_from = BTreeMap::new();

    for path in &moved {
        let (p0, p1) = (p0s.get(path), p1s.get(path));
        let entry = ours.get_entry(path);
        if except.contains(path) {
            if let Some(entry) = entry {
                if let Some(tip) =
                    judge_excepted(here, &aligner, path, entry, our_pins.get(path), &mut report)?
                {
                    record.excepted.insert(RepoKey::Member(path.clone()), tip);
                } else if our_pins.contains_key(path)
                    && views
                        .handle(vcs_for(entry.vcs_type).as_ref(), &here.member_dir(path))
                        .is_ok()
                {
                    notes.push(format!("{path}: left out; its checkout is at its pin here"));
                } else {
                    notes.push(format!(
                        "{path}: left out; no checkout here records anything"
                    ));
                }
            } else {
                notes.push(format!("{path}: left out; this branch does not list it"));
            }
            continue;
        }
        let Some(entry) = entry else {
            let listed = theirs.get_entry(path).or_else(|| base.get_entry(path));
            let mut judging = State::PortNotListed
                .of(path)
                .member()
                .subject(format!("{} moves its pin", commit.short()))
                .bind("<m>", path);
            if let Some(listed) = listed {
                judging = judging
                    .bind("<url>", &listed.url)
                    .bind("<role>", listed.role);
            }
            report.add(judging.judge(vcs));
            continue;
        };
        let (Some(p0), Some(p1)) = (p0, p1) else {
            notes.push(format!(
                "{path}: {} has no range for it ({}); its pin here stays",
                commit.short(),
                if p0.is_none() {
                    "the parent does not pin it"
                } else {
                    "the commit does not pin it"
                }
            ));
            continue;
        };
        let mdir = here.member_dir(path);
        let mvcs = vcs_for(entry.vcs_type);
        if !views.handle(mvcs.as_ref(), &mdir).is_ok() {
            return Err(crate::untokened!(
                Owed,
                "{path}: no checkout in this workspace; run `rwv update` to create it, then run \
                 `rwv cherry-pick` again"
            ));
        }
        let mvcs = mvcs.as_ref();
        let unreachable: Vec<&CommitId> = [p0, p1]
            .into_iter()
            .filter(|c| {
                !views
                    .handle(mvcs, &mdir)
                    .and_then(|checkout| checkout.resolve(&Spelled::in_lock(c.as_str())))
                    .is_ok_and(|found| found.is_some())
            })
            .collect();
        if !unreachable.is_empty() {
            report.add(
                State::PinUnreachable
                    .of(path)
                    .member()
                    .checkout(&mdir)
                    .bind("<m>", path)
                    .subject(format!(
                        "{} pins {} for it, which this clone lacks",
                        commit.short(),
                        unreachable
                            .iter()
                            .map(|c| c.short().to_owned())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                    .judge(mvcs),
            );
            continue;
        }
        if !views
            .store_handle(mvcs, &mdir)?
            .history()
            .is_ancestor(p0, p1)?
        {
            let dropped = views
                .store_handle(mvcs, &mdir)?
                .history()
                .commits(&Range::beyond(p0, p1))?;
            let ids: Vec<CommitId> = dropped.iter().rev().map(|c| c.id.clone()).collect();
            let owned = matches!(entry.role, Role::Owned | Role::Fork);
            let mut judging = State::PortBackward
                .of(path)
                .member()
                .subject(format!(
                    "{} moves it from {} to {}",
                    commit.short(),
                    p0.short(),
                    p1.short()
                ))
                .listing(listed(mvcs, views, &mdir, &ids))
                .checkout(&mdir)
                .bind("<m>", path)
                .bind("<rev>", p1.short())
                .bind_list("<ids>", dropped.iter().map(|c| c.id.short()))
                .only_forms(&[if owned {
                    Form::C39
                } else {
                    Form::C25AtCherryPick
                }]);
            if owned {
                judging = judging.bind_place("<b-checkout>", &mdir);
            }
            report.add(judging.judge(mvcs));
            continue;
        }
        let member = Member {
            path,
            entry,
            dir: &mdir,
            vcs: mvcs,
        };
        match entry.role {
            Role::Owned | Role::Fork => {
                if let Some(pick) = plan_copies(
                    views,
                    &aligner,
                    &member,
                    (p0, p1),
                    args.mainline,
                    our_pins.get(path),
                    &live,
                    &whose,
                    &mut report,
                )? {
                    if !pick.base_not_held.is_empty() {
                        const SHOWN: usize = 10;
                        let shown = &pick.base_not_held[..pick.base_not_held.len().min(SHOWN)];
                        base_not_held.push(BaseNotHeld {
                            path: path.clone(),
                            pin: p0.clone(),
                            shown: listed(mvcs, views, &mdir, shown),
                            commits: pick.base_not_held.clone(),
                        });
                    }
                    if !pick.commits.is_empty() || !pick.left_out_is_empty() {
                        record.members.push(pick.into_record());
                    }
                }
            }
            Role::Dependency | Role::Reference => {
                let here_pin = our_pins.get(path);
                if let Some(pin) = here_pin {
                    if views
                        .store_handle(mvcs, &mdir)?
                        .history()
                        .is_ancestor(p1, pin)?
                    {
                        continue;
                    }
                }
                let candidate =
                    crate::lock::with_pins(&ours, our_lock.as_ref(), [(path, &rev(p1))]);
                for line in
                    crate::member_pin::pin_refusals(views, &aligner, &member, &candidate, true)?
                {
                    if line.state() == State::PinNotOnDeclaredBranch {
                        report.add(
                            State::PinNotOnDeclaredBranch
                                .of(path)
                                .member()
                                .subject(format!(
                                    "{} is on neither '{}' nor its upstream",
                                    p1.short(),
                                    entry.branch.local_counterpart().as_str()
                                ))
                                .checkout(&mdir)
                                .bind("<m>", path)
                                .by_verb(VERB)
                                .only_forms(&[Form::C11SetBranchOther, Form::C25AtCherryPick])
                                .judge(mvcs),
                        );
                    } else {
                        report.add(line);
                    }
                }
                let key = RepoKey::Member(path.clone());
                record.carried.insert(key.clone(), p1.clone());
                carried_from.insert(key, here_pin.cloned());
            }
        }
    }

    let project_moves = project_files_move(
        vcs,
        views,
        dir,
        &head,
        parent.as_ref(),
        &commit,
        &ours,
        &base,
        &theirs,
    )?;
    report.into_result()?;
    if project_moves {
        let added = match &parent {
            Some(parent) => views
                .store_handle(vcs, dir)?
                .history()
                .changed_paths(parent, &commit)?,
            None => Vec::new(),
        };
        let tracked = views.tracked(vcs, dir)?;
        let mut in_the_way = Vec::new();
        for path in added {
            if dir.join(&path).exists() && !tracked.holds(&path) {
                in_the_way.push(path);
            }
        }
        if !in_the_way.is_empty() {
            crate::refuse!(
                RefusalKind::UntrackedCollision,
                "{label}: {} writes {}, which stand{} here untracked; move {} aside, then run \
                 `rwv cherry-pick {}` again",
                commit.short(),
                in_the_way.join(", "),
                if in_the_way.len() == 1 { "s" } else { "" },
                if in_the_way.len() == 1 { "it" } else { "them" },
                args.rev,
            );
        }
    }
    let not_ported = not_ported(&label, &base, &theirs, &ours);
    Ok(Plan {
        record,
        not_ported,
        notes,
        base_not_held,
        carried_from,
        project_moves,
    })
}

/// A member's copies, as planned.
struct PlannedCopies {
    repo: RepoKey,
    commits: Vec<CommitId>,
    mainline: Option<usize>,
    left_out: Vec<CommitId>,
    /// The commits the parent's pin reaches that this branch holds neither
    /// nor a copy of: the port moves past them without bringing them.
    base_not_held: Vec<CommitId>,
    branch: String,
    start: CommitId,
}

impl PlannedCopies {
    fn left_out_is_empty(&self) -> bool {
        self.left_out.is_empty()
    }

    fn into_record(self) -> MemberPick {
        MemberPick {
            repo: self.repo,
            commits: self.commits,
            mainline: self.mainline,
            left_out: self.left_out,
            branch: self.branch,
            start: self.start,
        }
    }
}

/// The copies an `owned` or `fork` member takes, `p0` → `p1` being the change
/// `<rev>` made to its pin; judged as a member the port moves.
#[allow(clippy::too_many_arguments)]
fn plan_copies(
    views: &crate::views::Views,
    aligner: &Aligner,
    member: &Member<'_>,
    (p0, p1): (&CommitId, &CommitId),
    mainline: Option<usize>,
    pin_here: Option<&CommitId>,
    live: &BTreeMap<RepoPath, Vec<crate::pins::LivePin>>,
    whose: &WhosePins<'_>,
    report: &mut Report,
) -> anyhow::Result<Option<PlannedCopies>> {
    let (path, mdir, mvcs) = (member.path, member.dir, member.vcs);
    let head = views.head(mvcs, mdir)?;
    let store = views.store_handle(mvcs, mdir)?;
    let history = store.history();
    let range = crate::push::oldest_first(history.commits(&Range::beyond(p1, p0))?);
    let mut unreached = Vec::new();
    for one in &range {
        if !history.is_ancestor(&one.id, head.id())? {
            unreached.push(one.id.clone());
        }
    }
    let held_as_copies = changes_held(history, &unreached, head.id(), p1)?;
    let (left_out, copy): (Vec<CommitInfo>, Vec<CommitInfo>) = range
        .iter()
        .cloned()
        .partition(|one| !unreached.contains(&one.id) || held_as_copies.contains(&one.id));
    let left_out: Vec<CommitId> = left_out.into_iter().map(|one| one.id).collect();
    let lacking: Vec<CommitId> =
        crate::push::oldest_first(history.commits(&Range::beyond(p0, head.id()))?)
            .into_iter()
            .map(|one| one.id)
            .collect();
    let held = changes_held(history, &lacking, head.id(), p0)?;
    let base_not_held: Vec<CommitId> = lacking
        .into_iter()
        .filter(|one| !held.contains(one))
        .collect();
    if copy.is_empty() {
        return Ok(Some(PlannedCopies {
            repo: RepoKey::Member(path.clone()),
            commits: Vec::new(),
            mainline: None,
            left_out,
            base_not_held,
            branch: crate::branch::checked_out(mvcs, views, mdir)?.unwrap_or_default(),
            start: head.id().clone(),
        }));
    }
    let landing_merge = mainline.and_then(|n| {
        let tip = range.iter().find(|c| &c.id == p1)?;
        (tip.parents.get(n.checked_sub(1)?) == Some(p0)).then_some(n)
    });
    let (commits, member_mainline) = match landing_merge {
        Some(n) => (vec![p1.clone()], Some(n)),
        None => {
            if copy.iter().any(|c| c.parents.len() > 1) {
                let ids: Vec<CommitId> = copy.iter().map(|c| c.id.clone()).collect();
                let mut chain = Vec::new();
                let mut at = Some(p1.clone());
                while let Some(id) = at.filter(|id| ids.contains(id)) {
                    at = copy
                        .iter()
                        .find(|c| c.id == id)
                        .and_then(|c| c.parents.first().cloned());
                    chain.push(id);
                }
                chain.reverse();
                let merges: BTreeSet<&CommitId> = copy
                    .iter()
                    .filter(|c| c.parents.len() > 1)
                    .map(|c| &c.id)
                    .collect();
                let lines =
                    listed(mvcs, views, mdir, &ids)
                        .into_iter()
                        .zip(&ids)
                        .map(|(line, id)| {
                            if merges.contains(id) {
                                format!("{line} (merge)")
                            } else {
                                line
                            }
                        });
                report.add(
                    State::PortMergeInRange
                        .of(path)
                        .member()
                        .subject(format!("{} to {}", p0.short(), p1.short()))
                        .listing(lines)
                        .checkout(mdir)
                        .bind_place("<b-checkout>", mdir)
                        .bind("<m>", path)
                        .bind("<pin>", p1.short())
                        .bind_list("<ids>", chain.iter().map(CommitId::short))
                        .judge(mvcs),
                );
                return Ok(None);
            }
            (copy.iter().map(|c| c.id.clone()).collect(), None)
        }
    };

    let plan = aligner.plan(views, member, None)?;
    if let Some(off) = aligner.refusal(views, member, &plan, path)? {
        report.add(off);
        return Ok(None);
    }
    let held = JudgedCheckout::here(path, mdir).held_by_edits(mvcs, views, Counting::Tracked)?;
    report.extend(held.map(|held| held.judge(mvcs)));
    if views.on(mvcs, mdir)?.attached().is_none() {
        return Err(crate::untokened!(
            Owed,
            "{path}: its checkout is on no branch here, so there is no branch to copy onto"
        ));
    }
    match pin_here {
        Some(pin) => {
            let held = live.get(path).map(Vec::as_slice).unwrap_or_default();
            let standing = crate::pins::standing(mvcs, views, mdir, &head, &rev(pin), held)?;
            let (rev, offers) = (rev(pin), crate::pins::Offers::default());
            let line = crate::pins::judge(member, views, &standing, (&head, &rev), whose, &offers);
            line.into_iter().for_each(|line| report.add(line));
        }
        None => report.add(
            State::PinNone
                .of(path)
                .member()
                .checkout(mdir)
                .bind("<m>", path)
                .judge(mvcs),
        ),
    }
    let branch = crate::branch::checked_out(mvcs, views, mdir)?.unwrap_or_default();
    Ok(Some(PlannedCopies {
        repo: RepoKey::Member(path.clone()),
        commits,
        mainline: member_mainline,
        left_out,
        base_not_held,
        branch,
        start: head.id().clone(),
    }))
}

/// Which of `commits`, oldest first, the branch at `head` holds the change
/// of under another id, among the commits it reaches that `from` does not: a
/// copy made before the commit was rebased.
fn changes_held(
    history: &dyn crate::vcs::History,
    commits: &[CommitId],
    head: &CommitId,
    from: &CommitId,
) -> anyhow::Result<BTreeSet<CommitId>> {
    if commits.is_empty() {
        return Ok(BTreeSet::new());
    }
    let newest_first: Vec<CommitId> = commits.iter().rev().cloned().collect();
    Ok(history
        .patch_equivalents(&newest_first, &Range::beyond(head, from))?
        .matched
        .into_iter()
        .map(|(commit, _)| commit)
        .collect())
}

/// A member `--except` names: its checked-out tip, to record as `lock`
/// records it, aligned and forward only. `None` where it records nothing:
/// no checkout, a refusal reported, or its tip already its pin.
fn judge_excepted(
    here: &Here<'_>,
    aligner: &Aligner,
    path: &RepoPath,
    entry: &RepoEntry,
    pin: Option<&CommitId>,
    report: &mut Report,
) -> anyhow::Result<Option<CommitId>> {
    let views = here.views;
    let mdir = here.member_dir(path);
    let mvcs = vcs_for(entry.vcs_type);
    if !views.handle(mvcs.as_ref(), &mdir).is_ok() {
        return Ok(None);
    }
    let mvcs = mvcs.as_ref();
    if let Some(busy) =
        JudgedCheckout::here(path, &mdir).held_by_edits(mvcs, views, Counting::Tracked)?
    {
        report.add(busy.judge(mvcs));
        return Ok(None);
    }
    let member = Member {
        path,
        entry,
        dir: &mdir,
        vcs: mvcs,
    };
    let planned = aligner.plan(views, &member, None)?;
    if let Some(off) = aligner.refusal(views, &member, &planned, path)? {
        report.add(off);
        return Ok(None);
    }
    let tip = views.head(mvcs, &mdir)?;
    if let Some(pin) = pin {
        let pinned = rev(pin);
        let forward = views
            .handle(mvcs, &mdir)
            .and_then(|checkout| checkout.resolve(&Spelled::in_lock(pin.as_str())))
            .is_ok_and(|found| found.is_some())
            && views
                .store_handle(mvcs, &mdir)?
                .history()
                .is_ancestor(pinned.id(), tip.id())?;
        if !forward {
            let relation = views
                .store_handle(mvcs, &mdir)?
                .history()
                .relation(tip.id(), pinned.id())?;
            let subject = crate::lock::backwards_subject("its checkout", &tip, &pinned, relation);
            report.add(
                crate::lock::backwards_line(path, &mdir, subject, Some(tip.id().short()))
                    .judge(mvcs),
            );
            return Ok(None);
        }
        if pin == tip.id() {
            return Ok(None);
        }
    }
    Ok(Some(tip.id().clone()))
}

/// Whether porting `<rev>`'s project files changes anything here: a file
/// other than the lock files whose content here differs from `<rev>`'s, or a
/// table of `rwv.toml` other than the entries and `history` that `<rev>`
/// changed and this branch does not hold as `<rev>` has it.
#[allow(clippy::too_many_arguments)]
fn project_files_move(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    head: &CommitId,
    parent: Option<&CommitId>,
    commit: &CommitId,
    ours: &Manifest,
    base: &Manifest,
    theirs: &Manifest,
) -> anyhow::Result<bool> {
    let changed = match parent {
        Some(parent) => views
            .store_handle(vcs, dir)?
            .history()
            .changed_paths(parent, commit)?,
        None => views
            .store_handle(vcs, dir)?
            .history()
            .files(commit)?
            .into_iter()
            .map(|f| f.path)
            .collect(),
    };
    for path in changed {
        if path == LockFile::FILE_NAME || path == Manifest::FILE_NAME {
            continue;
        }
        let at = |c: &CommitId| text_at(vcs, views, dir, c, &path);
        if at(head) != at(commit) {
            return Ok(true);
        }
    }
    let tables = ported_tables(base, theirs, ours);
    Ok(!tables.taken.is_empty() || !tables.conflicted.is_empty())
}

/// The tables of `rwv.toml` that port as content, each as JSON.
fn tables(manifest: &Manifest) -> BTreeMap<&'static str, serde_json::Value> {
    BTreeMap::from([
        (
            "integrations",
            serde_json::to_value(&manifest.integrations).unwrap_or_default(),
        ),
        (
            "workweave",
            serde_json::to_value(&manifest.workweave).unwrap_or_default(),
        ),
    ])
}

/// The three-way merge of the tables that port as content.
struct Tables {
    taken: Vec<&'static str>,
    conflicted: Vec<&'static str>,
}

fn ported_tables(base: &Manifest, theirs: &Manifest, ours: &Manifest) -> Tables {
    let (base, theirs, ours) = (tables(base), tables(theirs), tables(ours));
    let mut out = Tables {
        taken: Vec::new(),
        conflicted: Vec::new(),
    };
    for (name, was) in &base {
        let (now, here) = (&theirs[name], &ours[name]);
        if now == was || now == here {
            continue;
        }
        if here == was {
            out.taken.push(name);
        } else {
            out.conflicted.push(name);
        }
    }
    out
}

/// `ours` with the tables `taken` names set to `theirs`'.
fn with_tables(ours: &Manifest, theirs: &Manifest, taken: &[&str]) -> Manifest {
    let mut merged = ours.clone();
    for name in taken {
        match *name {
            "integrations" => merged.integrations = theirs.integrations.clone(),
            "workweave" => merged.workweave = theirs.workweave.clone(),
            _ => {}
        }
    }
    merged
}

fn member_output(pick: &MemberPick, rewrites: Option<&crate::vcs::Rewrites>) -> MemberPickOutput {
    let map = rewrites.map(|r| r.map.as_slice()).unwrap_or_default();
    MemberPickOutput {
        path: match &pick.repo {
            RepoKey::Member(path) => path.to_string(),
            RepoKey::Project => String::new(),
        },
        copied: map
            .iter()
            .filter_map(|(from, to)| {
                Some(CopiedOutput {
                    from: from.to_string(),
                    to: to.as_ref()?.to_string(),
                })
            })
            .collect(),
        dropped: map
            .iter()
            .filter(|(_, to)| to.is_none())
            .map(|(from, _)| from.to_string())
            .collect(),
        left_out: pick.left_out.iter().map(ToString::to_string).collect(),
    }
}

/// The copies `pick` made in the checkout at `dir`, read from its step's
/// record; `None` until the step is done.
fn copies(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    op: &Op,
    pick: &MemberPick,
) -> anyhow::Result<Option<crate::vcs::Rewrites>> {
    let Some(key) = copy_step(op, pick)? else {
        return Ok(None);
    };
    Ok(crate::take_in::rewrites(vcs, views, dir, &key)?)
}

/// Each member's copies, as [`copies`] reads them.
fn member_copies(
    here: &Here<'_>,
    op: &Op,
    ours: &Manifest,
    record: &PickRecord,
) -> anyhow::Result<Vec<Option<crate::vcs::Rewrites>>> {
    record
        .members
        .iter()
        .map(|pick| {
            let RepoKey::Member(path) = &pick.repo else {
                return Ok(None);
            };
            let Some(entry) = ours.get_entry(path) else {
                return Ok(None);
            };
            copies(
                vcs_for(entry.vcs_type).as_ref(),
                here.views,
                &here.member_dir(path),
                op,
                pick,
            )
        })
        .collect()
}

/// The key of the step that copies `pick`'s commits, where it is journaled.
fn copy_step(op: &Op, pick: &MemberPick) -> anyhow::Result<Option<crate::vcs::RecordKey>> {
    step_of(op, copying(pick))
}

/// The key of the step that makes `copying`, where it is journaled.
fn step_of(
    op: &Op,
    copying: crate::op_state::Copying,
) -> anyhow::Result<Option<crate::vcs::RecordKey>> {
    let Some(owner) = crate::op_state::read_owner(&op.workspace)? else {
        return Ok(None);
    };
    Ok(owner.take_in.and_then(|take_in| {
        take_in
            .steps()
            .iter()
            .find(|step| step.intent == crate::op_state::Intent::Copy(copying.clone()))
            .map(|step| step.key(&owner.id))
    }))
}

/// The project commit's copy, the one commit a port copies onto the
/// project branch.
fn project_copying(record: &PickRecord) -> crate::op_state::Copying {
    crate::op_state::Copying {
        repo: RepoKey::Project,
        commits: vec![record.rev.clone()],
        mainline: record.mainline,
    }
}

fn copying(pick: &MemberPick) -> crate::op_state::Copying {
    crate::op_state::Copying {
        repo: pick.repo.clone(),
        commits: pick.commits.clone(),
        mainline: pick.mainline,
    }
}

fn save(op: &Op, record: &PickRecord) -> anyhow::Result<()> {
    let mut owner = crate::op_state::read_owner(&op.workspace)?
        .context("the op record vanished while the port ran")?;
    if let Some(take_in) = owner.take_in.as_mut() {
        take_in.pick = Some(record.clone());
    }
    crate::op_state::write_owner(&op.workspace, &owner)
}

fn conflict_stop(
    repo: &str,
    checkout: &Path,
    paths: &[String],
    what: &str,
    note: &str,
    vcs: &dyn Vcs,
) -> anyhow::Error {
    crate::refusal::refusal(
        RefusalKind::OpParked,
        format!(
            "rwv {VERB}: the copy of {what} in {repo} stopped on a conflict ({}) at {}.\n{note}{}\
             then run\n  {}\nor put everything back as it was\n  rwv abort",
            paths.join(", "),
            checkout.display(),
            crate::manifest_conflict::resolution_hint(
                vcs,
                checkout,
                crate::vcs::ConflictOp::Rebase,
                paths,
                &[note.to_owned()]
                    .into_iter()
                    .filter(|note| !note.is_empty())
                    .collect::<Vec<_>>()
            ),
            crate::op_state::resume_command(OpVerb::CherryPick),
        ),
    )
}

/// What is said of a commit this run did not itself find to change nothing.
fn no_copy_of(repo: &str, commit: &CommitId) -> String {
    format!(
        "{repo}: no copy of {} was made here; its change may already be here, or the VCS left it \
         out: look before you delete what it came from",
        commit.short()
    )
}

/// A copy the VCS refused to begin, which going on would leave out.
fn not_begun(repo: &str, record: &PickRecord, vcs_said: &str) -> anyhow::Error {
    let mut again = format!("rwv {VERB} {}", record.rev.short());
    if let Some(n) = record.mainline {
        again.push_str(&format!(" -m {n}"));
    }
    for repo in &record.except {
        let repo = crate::workspace::quoted(Path::new(repo));
        again.push_str(&format!(" --except {repo}"));
    }
    crate::refusal::refusal(
        RefusalKind::OpParked,
        format!(
            "rwv {VERB}: the copy in {repo} cannot go on.\n{vcs_said}\nMove aside what is in \
             the way, if anything is, then put everything back as it was, which keeps the \
             copies and what stands here in a restore point\n  rwv abort\nand copy it all again\n  {again}"
        ),
    )
}

/// A step the VCS refused once the op had started: the op is held.
fn held(repo: &str, what: &str, error: &dyn std::fmt::Display) -> anyhow::Error {
    crate::refusal::refusal(
        RefusalKind::OpParked,
        format!(
            "rwv {VERB}: the copy of {what} in {repo} failed: {error:#}\nThe port is held: once what \
             stopped it is fixed, run `{}`, or `rwv abort` to put everything back as it was",
            crate::op_state::resume_command(OpVerb::CherryPick),
        ),
    )
}

/// A checkout no longer on the branch the port copies onto.
fn off_branch(
    repo: &str,
    dir: &Path,
    vcs: &dyn Vcs,
    branch: &str,
    found: Option<&str>,
) -> anyhow::Error {
    let switch = crate::vcs::spelled(vcs, crate::vcs::Action::SwitchTo("<E>"))
        .replace("<checkout>", &crate::workspace::quoted(dir))
        .replace("<E>", branch);
    let found = found.map_or_else(|| "no branch".to_owned(), |b| format!("'{b}'"));
    crate::refusal::refusal(
        RefusalKind::HeadNotOnBranch,
        format!(
            "rwv {VERB}: {repo}: the port copies onto '{branch}', and its checkout has {found} \
             checked out.\nSwitch it back (`{switch}`), then run `{}`; or `rwv abort` to put \
             everything back as it was",
            crate::op_state::resume_command(OpVerb::CherryPick),
        ),
    )
}

/// What `--continue` finds before it moves anything: each repo the port
/// moves on the branch it planned against, and no operation in progress the
/// port did not start; each excepted member judged again at its tip. A
/// commit made on a branch at the stop is taken in: the port goes on from
/// it, as every `--continue` does.
fn recheck(
    here: &Here<'_>,
    op: &Op,
    ours: &Manifest,
    record: &mut PickRecord,
) -> anyhow::Result<()> {
    let views = here.views;
    for pick in &record.members {
        let RepoKey::Member(path) = &pick.repo else {
            continue;
        };
        if pick.commits.is_empty() {
            continue;
        }
        let entry = ours
            .get_entry(path)
            .with_context(|| format!("{path} is no member of the project"))?;
        let dir = here.member_dir(path);
        let vcs = vcs_for(entry.vcs_type);
        let vcs = vcs.as_ref();
        let found = crate::branch::checked_out(vcs, views, &dir)?;
        if found.as_deref() != Some(pick.branch.as_str()) {
            return Err(off_branch(
                path.as_str(),
                &dir,
                vcs,
                &pick.branch,
                found.as_deref(),
            ));
        }
        crate::sync::hold_on_drift(vcs, views, path, &dir, Judging::member, OpVerb::CherryPick)?;
        let seen = views.checkout(vcs, &dir)?;
        if seen.stopped.is_none() {
            continue;
        }
        let own =
            copy_step(op, pick)?.is_some_and(|key| crate::take_in::stopped_under(&seen, &key));
        if !own {
            if let Some(busy) = JudgedCheckout::here(path, &dir).held_by_operation(vcs, views)? {
                return Err(busy.judge(vcs).refused());
            }
        }
    }
    crate::sync::hold_on_drift(
        here.vcs.as_ref(),
        views,
        here.label(),
        &here.dir,
        Judging::project_repo,
        OpVerb::CherryPick,
    )?;
    if step_of(op, project_copying(record))?.is_none() {
        let vcs = here.vcs.as_ref();
        if let Some(busy) =
            JudgedCheckout::here(here.label(), &here.dir).held_by_operation(vcs, views)?
        {
            return Err(busy.judge(vcs).refused());
        }
        record.head = views.head(vcs, &here.dir)?.id().clone();
    }
    if !record.excepted.is_empty() {
        let aligner = Aligner::open(
            views,
            here.ctx.active_path(),
            &here.project,
            Accounting::default(),
        )?;
        let our_pins =
            pins_of(lock_at(here.vcs.as_ref(), views, &here.dir, &record.head)?.as_ref());
        let mut report = Report::default();
        let mut excepted = BTreeMap::new();
        for key in record.excepted.keys() {
            let RepoKey::Member(path) = key else {
                continue;
            };
            let Some(entry) = ours.get_entry(path) else {
                continue;
            };
            if let Some(tip) =
                judge_excepted(here, &aligner, path, entry, our_pins.get(path), &mut report)?
            {
                excepted.insert(key.clone(), tip);
            }
        }
        report.into_result()?;
        record.excepted = excepted;
    }
    Ok(())
}

/// A repo the port moves: its label, checkout, vcs.as_ref(), the tip it was planned
/// on and the branch it copies onto.
type Moved<'a> = (String, PathBuf, Box<dyn Vcs>, &'a CommitId, Option<&'a str>);

/// Every repo the port moves has its starting state before it moves: one an
/// interrupted start did not take is taken where the repo still sits at the
/// tip the port was planned on.
fn ensure_savepoints(
    here: &Here<'_>,
    op: &Op,
    ours: &Manifest,
    record: &PickRecord,
) -> anyhow::Result<()> {
    let views = here.views;
    let key = SavepointKey::Op(op.id.clone());
    let mut repos: Vec<Moved<'_>> = Vec::new();
    for pick in &record.members {
        let RepoKey::Member(path) = &pick.repo else {
            continue;
        };
        if pick.commits.is_empty() {
            continue;
        }
        let Some(entry) = ours.get_entry(path) else {
            continue;
        };
        repos.push((
            path.to_string(),
            here.member_dir(path),
            vcs_for(entry.vcs_type),
            &pick.start,
            Some(pick.branch.as_str()),
        ));
    }
    repos.push((
        here.label(),
        here.dir.clone(),
        project_vcs(),
        &record.head,
        None,
    ));
    for (repo, dir, vcs, start, branch) in repos {
        if views
            .store(vcs.as_ref(), &dir)
            .ok()
            .and_then(|view| view.saved_tip(&key))
            .is_some()
        {
            continue;
        }
        let head = views.head(vcs.as_ref(), &dir)?.id().clone();
        let on = crate::branch::checked_out(vcs.as_ref(), views, &dir)?;
        let off_branch = branch.is_some_and(|b| on.as_deref() != Some(b));
        let seen = views.checkout(vcs.as_ref(), &dir)?;
        if head != *start || off_branch || seen.mid_operation().is_some() {
            return Err(crate::untokened!(
                Owed,
                "{repo}: the op's starting state of it is gone and it has moved since the port began, so \
                 nothing would put it back; run `rwv abort` and port again"
            ));
        }
        let filing = [crate::vcs::SavepointFiling::checkout(&dir, &seen)];
        if let Err(e) = views.store_write(vcs.as_ref(), &dir, |store, _| {
            Ok(((), store.file_savepoints(&key, &filing)?))
        }) {
            crate::refuse!(
                RefusalKind::StartingStateUnfiled,
                "{repo}: its starting state could not be filed again, so the port does not go on: {e:#}\n\
                 Clear what kept the VCS from writing it, then go on:\n  {}\n\
                 or roll the port back:\n  {}",
                crate::op_state::resume_command_at(OpVerb::CherryPick, &op.workspace),
                crate::op_state::abort_command_at(&op.workspace)
            );
        }
    }
    Ok(())
}

/// Carry out the port, or resume it: each member's remaining copies, then the
/// project commit. Every step records that it starts before it moves
/// anything, and a resumed run reads the repo to learn whether it did.
fn act(
    here: &Here<'_>,
    op: &Op,
    mut record: PickRecord,
    resumed: bool,
    output: OutputMode,
    reported: &mut CherryPickJsonOutput,
) -> anyhow::Result<()> {
    let views = here.views;
    let pre_head = record.head.clone();
    let ours = manifest_at(
        here.vcs.as_ref(),
        views,
        &here.label(),
        &here.dir,
        &pre_head,
    )?
    .context("the project had no rwv.toml when the port began")?;
    if resumed {
        recheck(here, op, &ours, &mut record)?;
        save(op, &record)?;
    }
    ensure_savepoints(here, op, &ours, &record)?;
    let result = copy_members(here, op, &ours, &record, output);
    let copied = member_copies(here, op, &ours, &record)?;
    reported.members = record
        .members
        .iter()
        .zip(&copied)
        .map(|(pick, rewrites)| member_output(pick, rewrites.as_ref()))
        .collect();
    reported.excepted = record
        .excepted
        .iter()
        .filter_map(|(key, tip)| match key {
            RepoKey::Member(path) => Some(ExceptedOutput {
                path: path.to_string(),
                tip: tip.to_string(),
            }),
            RepoKey::Project => None,
        })
        .collect();
    result?;
    let made = commit_project(here, op, &ours, &pre_head, &mut record, output, reported)?;
    reported.commit = made.as_ref().map(ToString::to_string);
    if reported.carried.is_empty() {
        let before = pins_of(lock_at(here.vcs.as_ref(), views, &here.dir, &pre_head)?.as_ref());
        for (key, to) in &record.carried {
            if let RepoKey::Member(path) = key {
                reported.carried.push(CarriedOutput {
                    path: path.to_string(),
                    from: before.get(path).map(ToString::to_string),
                    to: to.to_string(),
                });
            }
        }
    }
    let changed = crate::update::changed_between(
        here.vcs.as_ref(),
        &here.dir,
        &pre_head,
        views.head(here.vcs.as_ref(), &here.dir)?.id(),
        record
            .members
            .iter()
            .map(|pick| &pick.repo)
            .chain(record.carried.keys())
            .filter_map(|key| match key {
                RepoKey::Member(path) => Some(path.clone()),
                RepoKey::Project => None,
            }),
    );
    let run =
        crate::update::align_after(views, here.ctx, 1, output, VERB, (changed.as_deref(), true));
    let repos = savepoint_repos(here, &ours, &record);
    let run = run?;
    run.tail?;
    op.finish(views, &repos);
    match made {
        Some(commit) => say(
            output,
            &format!(
                "{}: ported {} as {}",
                here.label(),
                record.rev.short(),
                commit.short()
            ),
        ),
        None => say(
            output,
            &format!(
                "{}: already holds what {} introduced; no commit made",
                here.label(),
                record.rev.short()
            ),
        ),
    }
    Ok(())
}

fn copy_members(
    here: &Here<'_>,
    op: &Op,
    ours: &Manifest,
    record: &PickRecord,
    output: OutputMode,
) -> anyhow::Result<()> {
    let views = here.views;
    for pick in &record.members {
        let RepoKey::Member(path) = &pick.repo else {
            continue;
        };
        if pick.commits.is_empty() {
            continue;
        }
        let entry = ours
            .get_entry(path)
            .with_context(|| format!("{path} is no member of the project"))?;
        let dir = here.member_dir(path);
        let vcs = vcs_for(entry.vcs_type);
        let vcs = vcs.as_ref();
        if let Some(made) = copies(vcs, views, &dir, op, pick)? {
            for (from, _) in made.map.iter().filter(|(_, to)| to.is_none()) {
                say(output, &no_copy_of(path.as_str(), from));
            }
            continue;
        }
        let resumes = views.checkout(vcs, &dir)?.stopped.is_some();
        let what = match pick.commits.as_slice() {
            [only] => only.short().to_string(),
            [first, .., last] => format!("{}..{}", first.short(), last.short()),
            [] => continue,
        };
        let key = crate::op_state::journal_copying(&op.workspace, copying(pick))?;
        let taken = crate::take_in::integrate(
            vcs,
            views,
            &dir,
            crate::vcs::Integration::Copy {
                commits: pick.commits.clone(),
                mainline: pick.mainline,
                conclude: crate::vcs::Conclude::ByVcs,
                key: key.clone(),
            },
        )
        .map_err(|e| held(path.as_str(), &what, &e))?;
        crate::test_pause::point("cherry-pick-member-copied");
        if let crate::take_in::Taken::Stopped { paths, vcs_said } = taken {
            let seen = views.checkout(vcs, &dir)?;
            if paths.is_empty() && seen.stopped.as_ref().is_some_and(|s| s.at.is_none()) {
                return Err(not_begun(path.as_str(), record, &vcs_said));
            }
            return Err(conflict_stop(path.as_str(), &dir, &paths, &what, "", vcs));
        }
        let rewrites = crate::take_in::rewrites(vcs, views, &dir, &key)?.unwrap_or_default();
        for (from, to) in &rewrites.map {
            say(
                output,
                &match to {
                    Some(to) => format!("{path}: copied {} as {}", from.short(), to.short()),
                    None if resumes => no_copy_of(path.as_str(), from),
                    None => format!(
                        "{path}: dropped {}; its change is already here",
                        from.short()
                    ),
                },
            );
        }
    }
    Ok(())
}

/// Where the project copy stands: applied by this run, or by an earlier one
/// that stopped, its conflicted paths listed, or committed by an earlier run
/// that stopped before recording it.
enum ProjectCopy {
    Applied(Vec<String>),
    Conflicted(Vec<String>),
    Made(CommitId),
}

fn start_project_copy(
    here: &Here<'_>,
    op: &Op,
    ours: &Manifest,
    record: &PickRecord,
    output: OutputMode,
) -> anyhow::Result<ProjectCopy> {
    let views = here.views;
    let vcs = here.vcs.as_ref();
    let dir = &here.dir;
    let label = here.label();
    let commit = record.rev.clone();
    if let Some(key) = step_of(op, project_copying(record))? {
        if let Some(done) = crate::take_in::integrated(vcs, views, dir, &key)? {
            return Ok(ProjectCopy::Made(done.tip));
        }
        let at = JudgedCheckout::here(&label, dir);
        let seen = views.checkout(vcs, dir)?;
        if crate::take_in::stopped_under(&seen, &key) {
            return Ok(ProjectCopy::Conflicted(seen.unresolved_paths()));
        }
        if seen.stopped.is_some() {
            let busy = at
                .held_by_operation(vcs, views)?
                .context("a checkout in an operation is judged busy")?;
            return Err(busy.judge(vcs).refused());
        }
        let authored = crate::activate::authored_paths(here.ctx.active_path(), &here.project, ours);
        let not_authored = |edit: &Edit| edit.is_tracked() && !authored.contains(&edit.path);
        if let Some(busy) = at.held_by_edits(vcs, views, Counting::Where(&not_authored))? {
            return Err(busy.judge(vcs).refused());
        }
    }
    let authored = crate::activate::authored_paths(here.ctx.active_path(), &here.project, ours);
    if let Some(set_aside) = crate::activate::set_aside_authored(vcs, views, dir, &authored)? {
        say(output, &set_aside.line(&label));
    }
    let key = crate::op_state::journal_copying(&op.workspace, project_copying(record))?;
    crate::test_pause::point("cherry-pick-project-copy");
    let taken = crate::take_in::integrate(
        vcs,
        views,
        dir,
        crate::vcs::Integration::Copy {
            commits: vec![commit.clone()],
            mainline: record.mainline,
            conclude: crate::vcs::Conclude::ByCore,
            key,
        },
    )
    .map_err(|e| held(&label, commit.short(), &e))?;
    Ok(ProjectCopy::Applied(match taken {
        crate::take_in::Taken::Stopped { paths, .. } => paths,
        crate::take_in::Taken::Done(_) | crate::take_in::Taken::Composed(_) => Vec::new(),
    }))
}

/// The project commit: `<rev>`'s project files, the ported tables of
/// `rwv.toml` and the relock, recording the commit it mirrors. `None` where
/// nothing changed, and no commit was made.
fn commit_project(
    here: &Here<'_>,
    op: &Op,
    ours: &Manifest,
    pre_head: &CommitId,
    record: &mut PickRecord,
    output: OutputMode,
    reported: &mut CherryPickJsonOutput,
) -> anyhow::Result<Option<CommitId>> {
    let views = here.views;
    let vcs = here.vcs.as_ref();
    let dir = &here.dir;
    let label = here.label();
    let commit = record.rev.clone();
    let parents = info_of(vcs, views, dir, &commit)?.parents;
    let parent = match record.mainline {
        Some(n) => parents.get(n - 1).cloned(),
        None => parents.first().cloned(),
    };
    let empty = Manifest::from_toml_str("[repositories]\n")?;
    let theirs = manifest_at(vcs, views, &label, dir, &commit)?.unwrap_or_else(|| empty.clone());
    let base = match &parent {
        Some(p) => manifest_at(vcs, views, &label, dir, p)?,
        None => None,
    }
    .unwrap_or_else(|| empty.clone());
    let ported = ported_tables(&base, &theirs, ours);

    let (mut conflicted, applied) = match start_project_copy(here, op, ours, record, output)? {
        ProjectCopy::Applied(paths) => (paths, true),
        ProjectCopy::Conflicted(paths) => (paths, false),
        ProjectCopy::Made(tip) => {
            return Ok(Some(tip));
        }
    };
    conflicted.retain(|p| p != LockFile::FILE_NAME);
    let settled_by_hand = !applied && !conflicted.iter().any(|p| p == Manifest::FILE_NAME);

    let manifest_path = dir.join(Manifest::FILE_NAME);
    let ours_text = views
        .store_handle(vcs, dir)?
        .history()
        .text(pre_head, Manifest::FILE_NAME)?
        .ok_or_else(|| crate::refusal::file_not_at(dir, pre_head, Manifest::FILE_NAME))?;
    let mut differs = Vec::new();
    if applied
        && !ported.conflicted.is_empty()
        && !conflicted.iter().any(|p| p == Manifest::FILE_NAME)
    {
        let sides =
            crate::manifest_conflict::sides_at(vcs, views, dir, parent.as_ref(), pre_head, &commit);
        let text_merge = std::fs::read_to_string(&manifest_path)
            .with_context(|| format!("{label}: failed to read the merged rwv.toml"))?;
        if let Some(lines) = crate::manifest_conflict::check_ported_text_merge(
            dir,
            &op.workspace,
            &sides,
            &text_merge,
            ours,
        )? {
            differs = lines;
            conflicted.push(Manifest::FILE_NAME.to_owned());
        }
    }
    if ported.conflicted.is_empty() {
        conflicted.retain(|p| p != Manifest::FILE_NAME);
        if !settled_by_hand {
            let settled = with_tables(ours, &theirs, &ported.taken);
            let (settled_text, _) = Manifest::edit_text(&ours_text, |m| *m = settled)?;
            crate::durable_file::replace(&manifest_path, settled_text.as_bytes())?;
        }
    } else if applied && differs.is_empty() && conflicted.iter().any(|p| p == Manifest::FILE_NAME) {
        crate::durable_file::replace(&manifest_path, ours_text.as_bytes())?;
    }

    let held_lock = lock_at(vcs, views, dir, pre_head)?;
    let mut pins: Vec<(RepoPath, ResolvedRevisionId)> = Vec::new();
    for (member, copied) in record
        .members
        .iter()
        .zip(member_copies(here, op, ours, record)?)
    {
        let last = copied.and_then(|c| c.map.into_iter().rev().find_map(|(_, to)| to));
        if let (RepoKey::Member(path), Some(to)) = (&member.repo, last) {
            pins.push((path.clone(), rev(&to)));
        }
    }
    for (key, to) in record.carried.iter().chain(record.excepted.iter()) {
        if let RepoKey::Member(path) = key {
            pins.push((path.clone(), rev(to)));
        }
    }
    let lock = crate::lock::with_pins(ours, held_lock.as_ref(), pins.iter().map(|(p, c)| (p, c)));
    crate::lock::write_lock_in(views, &lock, dir)?;
    let settled_files: Vec<&str> =
        if settled_by_hand || conflicted.iter().any(|p| p == Manifest::FILE_NAME) {
            vec![LockFile::FILE_NAME]
        } else {
            vec![Manifest::FILE_NAME, LockFile::FILE_NAME]
        };
    views.stage(vcs, dir, crate::vcs::Staging::Add(&settled_files))?;

    if !conflicted.is_empty() {
        let note = if conflicted.iter().any(|p| p == Manifest::FILE_NAME) {
            let theirs_tables = tables(&theirs);
            let shown: Vec<String> = ported
                .conflicted
                .iter()
                .map(|name| {
                    format!(
                        "[{name}] in {}: {}",
                        commit.short(),
                        theirs_tables
                            .get(name)
                            .map_or_else(String::new, ToString::to_string)
                    )
                })
                .collect();
            let listed: String = differs.iter().map(|line| format!("{line}\n")).collect();
            let holds = if !differs.is_empty() {
                "rwv.toml holds the VCS's text merge"
            } else if applied {
                "rwv.toml holds this branch's tables"
            } else {
                "rwv.toml is unmerged"
            };
            let settle = if differs.is_empty() {
                format!(
                    "then mark it resolved:\n  {}\n",
                    crate::manifest_conflict::mark_resolved(vcs, dir)
                )
            } else {
                let resume = crate::op_state::resume_command(OpVerb::CherryPick);
                format!(
                    "then take it as it stands in the working copy:\n  {resume} --keep working\n\
                     or {}:\n  {resume} --keep text-merge\n",
                    crate::manifest_conflict::KEEP_TEXT_MERGE
                )
            };
            format!(
                "{listed}{holds}, and {} changed on both sides; set them as wanted there ({}), \
                 {settle}",
                ported.conflicted.join(", "),
                shown.join("; "),
            )
        } else {
            String::new()
        };
        return Err(conflict_stop(
            &label,
            dir,
            &conflicted,
            commit.short(),
            &note,
            vcs,
        ));
    }

    if settled_by_hand || !ported.conflicted.is_empty() {
        let resume = crate::op_state::resume_command(OpVerb::CherryPick);
        let unreadable = |error: &dyn std::fmt::Display| {
            crate::project_merge::unparseable_result(
                vcs,
                &label,
                dir,
                (&resume, crate::project_merge::Produced::ResolvedCopy),
                error,
            )
        };
        let staged = views
            .handle(vcs, dir)?
            .next_commit_version(Manifest::FILE_NAME)?
            .ok_or_else(|| unreadable(&crate::project_merge::NO_MANIFEST_STAGED))?;
        let resolved = Manifest::in_checkout(&staged, dir).map_err(|error| unreadable(&error))?;
        crate::project_merge::refuse_unparseable_working_manifest(
            vcs, &label, dir, &resume, &staged,
        )?;
        if !crate::op_state::manifest_kept_working(&op.workspace) {
            let hold = |m: &mut Manifest| {
                m.history = ours.history;
                m.keep_repositories_of(ours);
            };
            let (text, _) = Manifest::edit_text(&staged, hold)?;
            if settled_by_hand {
                let changes = set_back(&label, ours, &theirs, &resolved);
                for change in &changes {
                    if output == OutputMode::Text {
                        eprint!("{}", change.render(vcs, "the resolved rwv.toml"));
                    }
                    reported.not_ported.push(change.output());
                }
                let theirs_text =
                    text_at(vcs, views, dir, &commit, Manifest::FILE_NAME).unwrap_or_default();
                if !changes.is_empty() || drops_a_line(&staged, &text, &theirs_text) {
                    if let Some(kept) = views.keep_edits(vcs, dir)? {
                        let name = &kept.backup().name;
                        eprintln!(
                            "rwv {VERB}: {label}: rwv.toml as you resolved it is kept in restore \
                             point {name}, shown by:\n  {}",
                            crate::diagnosis::for_spelled_project(format!(
                                "rwv restore-point show {label} {name} --next-commit -- {}",
                                Manifest::FILE_NAME
                            ))
                        );
                    }
                }
            }
            let saved_since = views
                .checkout(vcs, dir)?
                .edits
                .iter()
                .any(|edit| edit.path == Manifest::FILE_NAME && edit.file);
            if saved_since {
                views.stage(
                    vcs,
                    dir,
                    crate::vcs::Staging::Content {
                        path: Path::new(Manifest::FILE_NAME),
                        bytes: text.as_bytes(),
                    },
                )?;
            } else {
                Manifest::edit_file(&manifest_path, hold)?;
                views.stage(vcs, dir, crate::vcs::Staging::Add(&[Manifest::FILE_NAME]))?;
            }
        }
    }

    let paths: Vec<String> = views
        .checkout(vcs, dir)?
        .edits
        .iter()
        .filter(|edit| edit.next_commit)
        .map(|edit| edit.path.clone())
        .collect();
    if let Some(parent) = &parent {
        let copied = views
            .store_handle(vcs, dir)?
            .history()
            .changed_paths(parent, &commit)?;
        let by_hand: Vec<&str> = paths
            .iter()
            .map(String::as_str)
            .filter(|path| {
                ![Manifest::FILE_NAME, LockFile::FILE_NAME].contains(path)
                    && !copied.iter().any(|c| c == path)
            })
            .collect();
        if !by_hand.is_empty() {
            say(
                output,
                &format!(
                    "{label}: the ported commit also holds {}, recorded here by hand for the next commit",
                    by_hand.join(", ")
                ),
            );
        }
    }
    views.stage(vcs, dir, crate::vcs::Staging::Add(&[LockFile::FILE_NAME]))?;
    let copied = views
        .store_handle(vcs, dir)?
        .history()
        .commits(&crate::vcs::Range::only(&commit))?
        .into_iter()
        .next()
        .ok_or_else(|| VcsError::NotInStore {
            repo: dir.to_path_buf(),
            id: commit.to_string(),
        })?;
    let message = copied.message;
    let naming = crate::repin::Naming::of_a_copy(&copied.annotations).and_by_name(
        VERB,
        record.carried.keys().filter_map(|key| match key {
            RepoKey::Member(path) => Some(path.clone()),
            RepoKey::Project => None,
        }),
    );
    let key = crate::op_state::journal_copying(&op.workspace, project_copying(record))?;
    let mut notes: Vec<Annotation> = copied
        .annotations
        .into_iter()
        .filter(|a| ![crate::repin::KEY, PICKED_FROM].contains(&a.key.as_ref()))
        .collect();
    notes.extend(crate::repin::merge_notes(
        vcs,
        views,
        dir,
        pre_head,
        &lock,
        &naming,
        Vec::new(),
    ));
    notes.push(Annotation {
        key: PICKED_FROM.into(),
        value: commit.to_string(),
    });
    let Some(tip) = crate::take_in::conclude(vcs, views, dir, &key, &message, &notes)? else {
        return Ok(None);
    };
    crate::test_pause::point("cherry-pick-project-committed");
    let before = pins_of(held_lock.as_ref());
    for (key, to) in &record.carried {
        let RepoKey::Member(path) = key else {
            continue;
        };
        let Some(entry) = ours.get_entry(path) else {
            continue;
        };
        let mvcs = vcs_for(entry.vcs_type);
        let mdir = here.member_dir(path);
        match before.get(path) {
            Some(was) => crate::lock::report_backward_repin(
                mvcs.as_ref(),
                views,
                &mdir,
                VERB,
                path,
                &rev(was),
                &rev(to),
            )?,
            None => say(
                output,
                &format!("{path}: pinned at {}; it had no pin", to.short()),
            ),
        }
    }
    Ok(Some(tip))
}

/// `commit`'s own facts: its parents, summary and annotations.
fn info_of(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    commit: &CommitId,
) -> Result<CommitInfo, VcsError> {
    views
        .store_handle(vcs, dir)?
        .history()
        .commit(commit)?
        .ok_or_else(|| VcsError::NotInStore {
            repo: dir.to_path_buf(),
            id: commit.to_string(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(app: &str) -> Manifest {
        Manifest::from_toml_str(&format!("[repositories]\n{app}")).unwrap()
    }

    fn app(branch: &str, role: &str) -> String {
        format!(
            "[repositories.\"github/acme/app\"]\ntype = \"git\"\n\
             url = \"https://github.com/acme/app.git\"\nbranch = \"{branch}\"\nrole = \"{role}\"\n"
        )
    }

    #[test]
    fn a_resolution_is_named_for_what_neither_side_holds() {
        let (stable, main) = (app("stable", "owned"), app("main", "owned"));
        for (ours, theirs, resolved, named) in [
            (stable.as_str(), main.as_str(), stable.as_str(), &[][..]),
            (&stable, &main, &main, &[]),
            (&stable, &main, &app("stable", "fork"), &["role"]),
            (&stable, &main, &app("main", "fork"), &["role"]),
            (&stable, &main, &app("other", "owned"), &["branch"]),
            (&stable, &main, "", &["removed"]),
            (&stable, "", "", &[]),
            (&stable, "", &app("stable", "fork"), &["role"]),
            ("", &main, &main, &[]),
            ("", &main, &app("main", "fork"), &["added"]),
            ("", "", &main, &["added"]),
        ] {
            let changes = set_back(
                "projects/p",
                &manifest(ours),
                &manifest(theirs),
                &manifest(resolved),
            );
            let fields: Vec<&str> = changes.iter().map(|c| c.field.as_str()).collect();
            assert_eq!(fields, named, "{ours}\n{theirs}\n{resolved}");
        }
    }
}
