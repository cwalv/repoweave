//! `rwv branch`: how each weave branch is used, and the gate that refuses the
//! verbs which align, lock, land or publish on a branch that has no record.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::add_remove::find_project;
use crate::alignment::planned::{Beside, Room};
use crate::diagnosis::{Form, Judged, Judging, Report, State};
use crate::manifest::{Manifest, ProjectName, RepoPath, Role};
use crate::names::{judge_feature_names, require_feature_names, NameScan};
use crate::parallel::OutputMode;
use crate::path_spelling::CanonicalPath;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Commit, Draft};
use crate::records::planned::RecordsAt;
use crate::records::{
    chain_text, BranchName, Entry, Lookup, Mode, NameError, Record, RecordsTo, Store, Unchanged,
    View, Write, WriteError,
};
use crate::refusal::{refusal, RefusalKind};
use crate::switch::planned::{Came, LackedPins, Moves, OfProject, Onto};
use crate::uncommitted::JudgedCheckout;
use crate::vcs::{
    project_vcs, short_revision, vcs_for, RawRefName, RemoteHandle, ResolvedRevisionId, Upstream,
    Vcs,
};
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::workspace::{project_rel_path, WorkspaceContext};

pub const BRANCH_SCHEMA_URL: &str = crate::schema_url::schema_url!("branch");
pub const BRANCH_DELETE_SCHEMA_URL: &str = crate::schema_url::schema_url!("branch-delete");
pub const BRANCH_CREATE_SCHEMA_URL: &str = crate::schema_url::schema_url!("branch-create");
pub const BRANCH_SET_MODE_SCHEMA_URL: &str = crate::schema_url::schema_url!("branch-set-mode");
pub const BRANCH_RENAME_SCHEMA_URL: &str = crate::schema_url::schema_url!("branch-rename");
pub const BRANCH_SET_HISTORY_SCHEMA_URL: &str =
    crate::schema_url::schema_url!("branch-set-history");

/// The envelope `rwv branch create --json` prints.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BranchCreateJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    pub branch: String,
    /// The record written for it.
    pub record: ValueOutput,
    /// The commit the branch starts at, in full.
    pub at: String,
}

/// The envelope `rwv branch set-mode --json` prints.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BranchSetModeJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    pub branch: String,
    /// The record it held before, `null` for none.
    pub was: Option<ValueOutput>,
    /// The record it holds now.
    pub record: ValueOutput,
}

/// The envelope `rwv branch rename --json` prints.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BranchRenameJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    pub from: String,
    pub to: String,
    /// The record, moved to the new name.
    pub record: ValueOutput,
    /// The branches whose records now land into the new name.
    pub retargeted: Vec<String>,
    /// Each remote that still has the old name, per repo.
    pub left: Vec<LeftRemote>,
}

/// A remote still holding a branch under the name a rename left.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LeftRemote {
    /// The repo's workspace-relative path, `projects/<name>` for the project
    /// repo.
    pub path: String,
    pub remote: String,
}

/// The envelope `rwv branch set-history --json` prints.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BranchSetHistoryJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    /// The setting written: `projects/<name>` for the top-level `history`, or
    /// a member's workspace-relative path.
    pub key: String,
    /// What the checked-out commit held before, `null` for no setting.
    pub was: Option<crate::manifest::History>,
    /// What it holds now, `null` for no setting.
    pub history: Option<crate::manifest::History>,
    /// Whether a commit recorded the change.
    pub committed: bool,
}

/// Print `envelope` as the run's one line of standard output.
pub(crate) fn print_envelope(envelope: &impl Serialize) -> anyhow::Result<()> {
    outln!("{}", serde_json::to_string_pretty(envelope)?);
    Ok(())
}

/// What `rwv branch set-mode` is asked to record.
#[derive(Debug, Clone)]
pub struct SetMode {
    /// The branch to record; the checked-out one when `None`.
    pub branch: Option<String>,
    pub mode: Mode,
    /// The branch a feature lands into.
    pub target: Option<String>,
}

pub(crate) fn label(project: &ProjectName) -> String {
    project_rel_path(project)
}

pub(crate) fn named(
    vcs: &dyn Vcs,
    project: &ProjectName,
    dir: &Path,
    text: &str,
) -> anyhow::Result<BranchName> {
    match BranchName::parse(vcs, text) {
        Ok(name) => Ok(name),
        Err(NameError::Reserved) => Err(State::NameReserved
            .of(label(project))
            .subject(text)
            .checkout(dir)
            .judge(vcs)
            .refused()),
        Err(NameError::Invalid(e)) => Err(refusal(
            RefusalKind::InvalidRefName,
            format!("`{text}` is not a usable branch name: {e:#}"),
        )),
    }
}

pub(crate) fn checked_out(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
) -> anyhow::Result<Option<String>> {
    Ok(views
        .checkout(vcs, dir)?
        .on
        .branch()
        .map(|name| name.as_str().to_owned()))
}

fn writer_text(store: &Store<'_>, branch: &BranchName) -> anyhow::Result<String> {
    Ok(match store.writer_of(branch)? {
        Some(release) => format!("written by rwv {release}"),
        None => "its commit names no rwv release".to_owned(),
    })
}

/// The branches `branch` could land into: each other weave branch with a
/// record that reads as one value and no chain of targets leading to
/// `branch`, the ones sharing the most history with `branch` first.
pub(crate) fn target_candidates(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    view: &View,
    branch: &BranchName,
) -> anyhow::Result<Vec<String>> {
    let tips = views.store(vcs, dir).map(|view| view.named_branches())?;
    let own = tips
        .iter()
        .find(|b| b.name == branch.as_str())
        .map(|own| ResolvedRevisionId::from(own.tip.clone()));
    let mut ranked: Vec<(usize, String)> = Vec::new();
    for other in &tips {
        let Ok(name) = BranchName::parse(vcs, &other.name) else {
            continue;
        };
        if &name == branch
            || !matches!(view.lookup(&name), Lookup::Value(_))
            || view.chain_back_to(branch, vec![name.clone()]).is_some()
        {
            continue;
        }
        let store = views.store_handle(vcs, dir)?;
        let history = store.history();
        if !matches!(history.text(&other.tip, Manifest::FILE_NAME), Ok(Some(_))) {
            continue;
        }
        let distance = match own.as_ref() {
            Some(own) => match history.merge_bases(own.id(), &other.tip)?.first() {
                Some(base) => history
                    .commits(&crate::vcs::Range::beyond(own.id(), base))?
                    .len(),
                None => usize::MAX,
            },
            None => usize::MAX,
        };
        ranked.push((distance, other.name.clone()));
    }
    ranked.sort();
    Ok(ranked.into_iter().map(|(_, name)| name).collect())
}

pub(crate) fn judge_lookup(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    store: &Store<'_>,
    project: &ProjectName,
    dir: &Path,
    branch: &BranchName,
    lookup: Lookup,
) -> anyhow::Result<Judged> {
    let judging = |state: State| {
        state
            .of(label(project))
            .project_repo()
            .subject(branch)
            .checkout(dir)
            .bind("<W>", branch)
    };
    Ok(match lookup {
        Lookup::Value(_) => unreachable!("a record that reads is not judged"),
        Lookup::Unrecorded => {
            if let Some(earlier) = crate::migrate::recognize(crate::migrate::Subject::Branch {
                dir,
                name: branch.as_str(),
            }) {
                return Err(earlier.refusal(dir));
            }
            let view = store.view()?;
            let candidates = target_candidates(vcs, views, dir, &view, branch)?;
            let mut judging = judging(State::TargetUnrecorded);
            if !candidates.is_empty() {
                judging = judging.listing([format!(
                    "--target candidates, nearest first: {}",
                    candidates.join(", ")
                )]);
            }
            judging.judge(vcs)
        }
        Lookup::Conflict(first, second) => judging(State::TargetConflict)
            .listing([first.to_string(), second.to_string()])
            .judge(vcs),
        Lookup::Unreadable(why) => judging(State::TargetUnreadable)
            .listing([why.to_string(), writer_text(store, branch)?])
            .judge(vcs),
        Lookup::Cycle(chain) => judging(State::TargetCycle)
            .listing([chain_text(&chain)])
            .judge(vcs),
    })
}

/// `branch` is recorded as `recorded` and something asks it to be `other`:
/// refused, the record standing, never redirected.
pub(crate) fn judge_differs(
    vcs: &dyn Vcs,
    project: &ProjectName,
    dir: &Path,
    branch: &BranchName,
    recorded: &Record,
    other: &Record,
) -> Judged {
    State::TargetDiffers
        .of(label(project))
        .project_repo()
        .subject(branch)
        .checkout(dir)
        .bind("<W>", branch)
        .listing([format!("recorded: {recorded}"), format!("asked: {other}")])
        .judge(vcs)
}

pub(crate) fn write_refusal(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    store: &Store<'_>,
    project: &ProjectName,
    dir: &Path,
    branch: &BranchName,
    error: WriteError,
) -> anyhow::Error {
    let judged = |target: &BranchName, lookup: Lookup| {
        judge_lookup(vcs, views, store, project, dir, target, lookup)
            .map_or_else(|e| e, Judged::refused)
    };
    match error {
        WriteError::Cycle(chain) => judged(branch, Lookup::Cycle(chain)),
        WriteError::TargetUnrecorded(target) | WriteError::Unrecorded(target) => {
            judged(&target, Lookup::Unrecorded)
        }
        WriteError::TargetUnreadable(target, lookup) => judged(&target, lookup),
        WriteError::Busy => crate::untokened!(EnvironmentPassthrough, "{}", WriteError::Busy),
        WriteError::Vcs(e) => anyhow::Error::new(e).context("could not write the branch record"),
        WriteError::Judging(e) => e.context("could not write the branch record"),
    }
}

/// `target` gone as `feature`'s record names it. The rebind names a target
/// the operator chooses among the candidates listed: never the gone target,
/// nor a branch landing into `feature`, which the rebind would refuse as a
/// cycle. A sole candidate is bound; with none, declaring `feature` is what
/// clears the state.
pub(crate) fn target_gone(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    dir: &Path,
    feature: &BranchName,
    target: &BranchName,
) -> anyhow::Result<Judging> {
    let view = view_of(&Store::open(vcs, views, dir)?)?;
    let candidates: Vec<String> = target_candidates(vcs, views, dir, &view, feature)?
        .into_iter()
        .filter(|name| name != target.as_str())
        .collect();
    let judging = State::TargetGone
        .of(label(project))
        .project_repo()
        .subject(target)
        .checkout(dir)
        .bind("<W>", feature);
    Ok(match candidates.as_slice() {
        [] => judging.only_forms(&[Form::C12Declared]),
        [only] => judging
            .bind("<T>", only)
            .listing([format!("--target candidate: {only}")])
            .only_forms(&[Form::C12Feature]),
        _ => judging
            .listing([format!(
                "--target candidates, nearest first: {}",
                candidates.join(", ")
            )])
            .only_forms(&[Form::C12Feature]),
    })
}

pub(crate) fn view_of(store: &Store<'_>) -> anyhow::Result<View> {
    store
        .view()
        .map_err(|e| anyhow::Error::new(e).context("could not read the branch records"))
}

/// The gate of the verbs that align, lock, land or publish: the project
/// repo's checked-out branch has a record that reads as one value, else the
/// verb refuses before changing anything. The records remotes' tips are
/// merged into the local records branch first.
///
/// A project repo that is not on a branch has no record to read; what that
/// state refuses is the alignment axis's.
pub fn require_recorded(views: &crate::views::Views, ctx: &WorkspaceContext) -> anyhow::Result<()> {
    require(views, ctx, recorded_value, true)
}

/// [`require_recorded`] with nothing written, for a verb that asks before it plans.
pub(crate) fn require_recorded_unwritten(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
) -> anyhow::Result<()> {
    require(views, ctx, recorded_value_unwritten, true)
}

/// [`require_recorded`] without the Names rule and with nothing written, for a
/// verb that records pins and neither aligns nor publishes.
pub fn require_record(views: &crate::views::Views, ctx: &WorkspaceContext) -> anyhow::Result<()> {
    require(views, ctx, recorded_value_unwritten, false)
}

type ReadsRecord =
    fn(&dyn Vcs, &crate::views::Views, &ProjectName, &Path, &BranchName) -> anyhow::Result<Record>;

fn require(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    reads: ReadsRecord,
    holds_names: bool,
) -> anyhow::Result<()> {
    let (project, dir) = find_project(ctx)?;
    let vcs = project_vcs();
    if !views.handle(vcs.as_ref(), &dir).is_ok() {
        return Ok(());
    }
    let Some(text) = checked_out(vcs.as_ref(), views, &dir)? else {
        return Ok(());
    };
    let branch = named(vcs.as_ref(), &project, &dir, &text)?;
    let record = reads(vcs.as_ref(), views, &project, &dir, &branch)?;
    if !holds_names {
        return Ok(());
    }
    let Ok(manifest) = Manifest::from_path(&dir.join(Manifest::FILE_NAME)) else {
        return Ok(());
    };
    require_feature_names(
        views,
        ctx.active_path(),
        &NameScan::of(views, ctx.primary_path(), ctx.active_path(), &project)?,
        &branch,
        &record,
        &manifest,
        None,
    )
}

/// `branch`'s record, the records remotes' tips merged into the local records
/// branch first; a record that does not read as one value refuses, judged.
pub(crate) fn recorded_value(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    dir: &Path,
    branch: &BranchName,
) -> anyhow::Result<Record> {
    let store = Store::open(vcs, views, dir)?;
    let written = store
        .write(|_| Ok(Vec::new()))
        .map_err(|e| write_refusal(vcs, views, &store, project, dir, branch, e))?;
    value_of(vcs, views, &store, project, dir, branch, &written.view)
}

/// [`recorded_value`] with the merge of the remotes' records computed in
/// memory and nothing written.
pub(crate) fn recorded_value_unwritten(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    dir: &Path,
    branch: &BranchName,
) -> anyhow::Result<Record> {
    let store = Store::open(vcs, views, dir)?;
    let view = store.view()?;
    value_of(vcs, views, &store, project, dir, branch, &view)
}

fn value_of(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    store: &Store<'_>,
    project: &ProjectName,
    dir: &Path,
    branch: &BranchName,
    view: &View,
) -> anyhow::Result<Record> {
    match view.lookup(branch) {
        Lookup::Value(record) => Ok(record),
        lookup => Err(judge_lookup(vcs, views, store, project, dir, branch, lookup)?.refused()),
    }
}

/// Record the project repo's checked-out branch as `declared` when it has no
/// record, after merging in the records its remotes hold: what `init` and
/// `clone` mean, "start from this project's trunk".
pub fn record_trunk(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    dir: &Path,
) -> anyhow::Result<()> {
    let Some(text) = checked_out(vcs, views, dir)? else {
        return Ok(());
    };
    let trunk = named(vcs, project, dir, &text)?;
    let store = Store::open(vcs, views, dir)?;
    store
        .write(|view| {
            Ok(match view.lookup(&trunk) {
                Lookup::Unrecorded => vec![Write {
                    branch: trunk.clone(),
                    record: Record::Declared,
                }],
                _ => Vec::new(),
            })
        })
        .map_err(|e| write_refusal(vcs, views, &store, project, dir, &trunk, e))?;
    Ok(())
}

/// [`record_trunk`] as part of a plan, for a checkout that is on `trunk`.
pub(crate) fn leads_trunk(
    asking: &Snapshot<'_>,
    draft: &mut Draft<Commit>,
    (vcs, views): (&dyn Vcs, &crate::views::Views),
    project: &ProjectName,
    (dir, at): (&Path, &StoreAt),
    trunk: &RawRefName,
) -> anyhow::Result<()> {
    let trunk = named(vcs, project, dir, trunk.as_str())?;
    let records = RecordsAt::asked(asking, vcs, views, dir, at)?;
    let write = Write {
        branch: trunk.clone(),
        record: Record::Declared,
    };
    let is_new = matches!(records.view().lookup(&trunk), Lookup::Unrecorded);
    let to = RecordsTo {
        writes: is_new.then_some(write).into_iter().collect(),
        drops: Vec::new(),
        unchanged: Unchanged::Skip,
    };
    if let Err(why) = records.leads(draft, &to) {
        let store = Store::open(vcs, views, dir)?;
        return Err(write_refusal(vcs, views, &store, project, dir, &trunk, why));
    }
    Ok(())
}

/// The record of `branch` as a feature onto `target`, which must have a
/// record that reads and must not lead back to `branch`; `target`'s mode as it
/// stands is stored as `as`.
pub(crate) fn feature_record(
    view: &View,
    branch: &BranchName,
    target: &BranchName,
) -> Result<Record, WriteError> {
    if let Some(chain) = view.chain_back_to(branch, vec![target.clone()]) {
        return Err(WriteError::Cycle(chain));
    }
    let as_mode = match view.lookup(target) {
        Lookup::Value(record) => record.mode(),
        Lookup::Unrecorded => return Err(WriteError::TargetUnrecorded(target.clone())),
        other => return Err(WriteError::TargetUnreadable(target.clone(), other)),
    };
    Ok(Record::Feature {
        target: target.clone(),
        as_mode,
    })
}

/// Record `minted`, the branch a new workweave of `project` is on, as a
/// feature onto `parent` with `parent`'s mode as it stands, and say where it
/// lands. A branch that already has a record keeps it.
pub fn record_workweave(
    views: &crate::views::Views,
    repo: &Path,
    project: &ProjectName,
    parent: &BranchName,
    minted: &str,
) -> anyhow::Result<Vec<String>> {
    let vcs = project_vcs();
    let branch = named(vcs.as_ref(), project, repo, minted)?;
    let store = Store::open(vcs.as_ref(), views, repo)?;
    let written = store
        .write(|view| {
            if !matches!(view.lookup(&branch), Lookup::Unrecorded) {
                return Ok(Vec::new());
            }
            Ok(vec![Write {
                branch: branch.clone(),
                record: feature_record(view, &branch, parent)?,
            }])
        })
        .map_err(|e| write_refusal(vcs.as_ref(), views, &store, project, repo, &branch, e))?;
    match written.view.lookup(&branch) {
        Lookup::Value(Record::Feature { target, as_mode }) => {
            target_recorded_lines(vcs.as_ref(), views, repo, &branch, &target, as_mode)
        }
        _ => Ok(Vec::new()),
    }
}

const SET_MODE: &str = "branch set-mode";

impl SetMode {
    /// The arguments as a person types them.
    fn args(&self) -> Vec<String> {
        let mut args: Vec<String> = self.branch.iter().cloned().collect();
        args.push(match self.mode {
            Mode::Feature => "feature".to_owned(),
            Mode::Declared => "declared".to_owned(),
        });
        let target = self.target.iter();
        args.extend(target.flat_map(|target| ["--target".to_owned(), target.clone()]));
        args
    }

    fn record(&self, view: &View, of: &BranchName, to: Option<&BranchName>) -> Asked {
        match (&self.mode, to) {
            (Mode::Declared, _) => Ok(Record::Declared),
            (Mode::Feature, Some(target)) => feature_record(view, of, target),
            (Mode::Feature, None) => unreachable!("dispatch requires --target with feature"),
        }
    }
}

type Asked = Result<Record, WriteError>;

/// `rwv branch set-mode [<W>] <feature|declared> [--target <T>]`: the record, and
/// where the branch is checked out here its members where the record has them, in one
/// plan. A member that can't go there stays, and is named.
pub fn run_set_mode(
    ctx: &WorkspaceContext,
    request: SetMode,
    output: OutputMode,
) -> anyhow::Result<()> {
    let diverted = output.is_json().then(crate::stdout::Diverted::begin);
    let (project, dir) = find_project(ctx)?;
    let vcs = project_vcs();
    let vcs = vcs.as_ref();
    let first = crate::views::Views::new();
    let moving = Moves {
        ctx,
        project: &project,
        dir: &dir,
        vcs,
        store: StoreAt(first.store_handle(vcs, &dir)?.shared_dir().to_path_buf()),
        verb: SET_MODE,
        leaves_behind: true,
    };
    let first = RefCell::new(Some(first));
    let look = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>, lacks: &mut LackedPins| {
        let views = first.take().unwrap_or_default();
        sets_mode(&moving, &request, &views, (asking, draft), lacks)
    };
    let (set, ended) = moving.written(request.args(), &look)?;
    let ModeSet {
        branch,
        record,
        before,
        after,
        began,
        members,
    } = set;
    began.iter().for_each(|line| eprintln!("{line}"));
    let was = match before.lookup(&branch) {
        Lookup::Value(was) => Some(was),
        _ => None,
    };
    match &was {
        Some(was) if *was == record => {
            outln!("rwv {SET_MODE}: {branch} is already {record}; nothing to change");
        }
        Some(was) => outln!("rwv {SET_MODE}: {branch}: {was} -> {record}"),
        None => outln!("rwv {SET_MODE}: {branch} is {record}"),
    }
    let views = &crate::views::Views::new();
    if let (true, Record::Feature { target, as_mode }) = (was.as_ref() != Some(&record), &record) {
        for line in target_recorded_lines(vcs, views, &dir, &branch, target, *as_mode)? {
            outln!("{line}");
        }
    }
    let names = dependent_names(&after, &branch);
    let existing = ExistingBranches::of_checkout(vcs, views, &dir, &names)?;
    report_dependents(&before, &after, &branch, &existing);
    if let Some(members) = members {
        moving.finishes(views, members, ended.as_ref())?;
    }
    if diverted.is_some() {
        drop(diverted);
        print_envelope(&BranchSetModeJsonOutput {
            schema_url: BRANCH_SET_MODE_SCHEMA_URL.to_owned(),
            branch: branch.to_string(),
            was: was.as_ref().map(value_output),
            record: value_output(&record),
        })?;
    }
    Ok(())
}

/// A record as it is planned, with what is said once it is there.
struct ModeSet {
    branch: BranchName,
    record: Record,
    before: View,
    after: View,
    /// How the records branch came to be, where it wasn't there.
    began: Option<String>,
    /// `None` where no member moves for it.
    members: Option<Came>,
}

fn sets_mode(
    moving: &Moves<'_>,
    request: &SetMode,
    views: &crate::views::Views,
    (asking, draft): (&Snapshot<'_>, &mut Draft<Commit>),
    lacks: &mut LackedPins,
) -> anyhow::Result<ModeSet> {
    let &Moves {
        ctx,
        project,
        dir,
        vcs,
        ..
    } = moving;
    moving.asks(asking, views)?;
    let checked_out = checked_out(vcs, views, dir)?;
    let text = request.branch.clone().or_else(|| checked_out.clone());
    let text = text.ok_or_else(|| {
        refusal(
            RefusalKind::HeadNotOnBranch,
            "rwv branch set-mode: the project repo stands on no branch, which has no branch to \
             record; name the branch: `rwv branch set-mode <W> <mode>`",
        )
    })?;
    let branch = named(vcs, project, dir, &text)?;
    let target = request.target.as_deref();
    let target = target.map(|target| named(vcs, project, dir, target));
    let target = target.transpose()?;
    crate::landing_claim::refuse_moving_claimed(
        vcs,
        views,
        dir,
        project,
        &[(crate::manifest::RepoKey::Project, branch.to_string())],
        None,
    )?;
    let known = views.store(vcs, dir).map(|view| view.named_branches())?;
    let Some(known) = known.iter().find(|b| b.name == branch.as_str()) else {
        return Err(State::NameNoSuchBranch
            .of(label(project))
            .project_repo()
            .subject(&branch)
            .judge(vcs)
            .refused());
    };
    let records = RecordsAt::asked(asking, vcs, views, dir, &moving.store)?;
    let before = records.view().clone();
    let asked = request.record(&before, &branch, target.as_ref());
    let stood = before.lookup(&branch);
    let is_new = !matches!((&stood, &asked), (Lookup::Value(now), Ok(asked)) if now == asked);
    if is_new && request.mode == Mode::Feature {
        let text = views.store_handle(vcs, dir)?;
        let text = text.history().text(&known.tip, Manifest::FILE_NAME)?;
        if let Some(manifest) = text.and_then(|text| Manifest::reads_at_commit(&text)) {
            let names = NameScan::of(views, ctx.primary_path(), ctx.active_path(), project)?;
            let root = ctx.active_path();
            let mut report = Report::default();
            judge_feature_names(views, root, &names, &branch, &manifest, Some(SET_MODE))?
                .into_iter()
                .for_each(|judged| report.add(judged));
            report.into_result()?;
        }
    }
    let to = target.as_ref();
    if let Some(judged) = judge_leaving_target(vcs, views, project, dir, &before, &branch, to)? {
        return Err(judged.refused());
    }
    if request.mode == Mode::Declared {
        judge_declaring_over_dependents(vcs, views, project, dir, &before, &branch)?
            .into_result()?;
    }
    let refused = |why| -> anyhow::Error {
        match Store::open(vcs, views, dir) {
            Ok(store) => write_refusal(vcs, views, &store, project, dir, &branch, why),
            Err(why) => why.into(),
        }
    };
    let record = asked.map_err(refused)?;

    let members = match is_new && checked_out.as_deref() == Some(branch.as_str()) {
        true => Some(leads_members(
            moving,
            views,
            (asking, draft),
            (&branch, &record),
            lacks,
        )?),
        false => {
            crate::alignment::leads_record(vcs, views, dir, draft, (&branch, &record))?;
            None
        }
    };
    let to = RecordsTo {
        writes: vec![Write {
            branch: branch.clone(),
            record: record.clone(),
        }],
        drops: Vec::new(),
        unchanged: Unchanged::Skip,
    };
    let written = records.leads(draft, &to).map_err(refused)?;
    Ok(ModeSet {
        branch,
        record,
        before,
        after: written.view,
        began: written.began.map(|began| began.to_string()),
        members,
    })
}

/// Have `draft` put each member that can go where it belongs once the branch that is
/// checked out has its new record.
fn leads_members(
    moving: &Moves<'_>,
    views: &crate::views::Views,
    (asking, draft): (&Snapshot<'_>, &mut Draft<Commit>),
    branch: (&BranchName, &Record),
    lacks: &mut LackedPins,
) -> anyhow::Result<Came> {
    let (vcs, dir) = (moving.vcs, moving.dir);
    let repo = label(moving.project);
    let judge = |views: &crate::views::Views| {
        let behind = JudgedCheckout::here(&repo, dir).left_by_a_move(vcs, views)?;
        let behind = behind.map_err(|held| held.project_repo().judge(vcs).refused())?;
        Ok((behind, Beside::default(), ()))
    };
    let (room, ()) = Room::judged(&repo, &CheckoutAt(dir.to_path_buf()), views, &judge)?;
    let head = views.head(vcs, dir)?;
    let (manifest, lock) = crate::switch::project_files(vcs, views, dir, &head)?;
    let manifest = manifest?;
    let onto = Onto {
        of_project: OfProject {
            on: None,
            room,
            kept: Vec::new(),
        },
        branch: Some(branch),
        writes_record: true,
        manifest: &manifest,
        lock: lock.as_ref(),
    };
    let mut report = Report::default();
    let members = moving.judges(views, &onto, &mut report, lacks)?;
    report.into_result()?;
    moving.leads(views, (asking, draft), &onto, members)
}

/// Refuse a record change that moves `branch` off the feature it lands into
/// while it holds commits of that feature's that the feature has not landed
/// and the new target, `to` (none when declared), lacks: the feature's
/// landing rebases them, and the change would leave `branch` on the old
/// copies, past the refusal that waits for them. Read in the project repo,
/// where a lock commit witnesses every member commit a feature takes in.
fn judge_leaving_target(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    dir: &Path,
    before: &View,
    branch: &BranchName,
    to: Option<&BranchName>,
) -> anyhow::Result<Option<Judged>> {
    let Lookup::Value(Record::Feature { target: from, .. }) = before.lookup(branch) else {
        return Ok(None);
    };
    if to.is_some_and(|to| to.as_str() == from.as_str()) {
        return Ok(None);
    }
    let Lookup::Value(Record::Feature {
        target: from_target,
        ..
    }) = before.lookup(&from)
    else {
        return Ok(None);
    };
    let tip = |name: &str| -> anyhow::Result<Option<crate::vcs::CommitId>> {
        Ok(views
            .store(vcs, dir)
            .map(|view| view.resolved_tip(&RawRefName::new(name)))?
            .map(|tip| tip.id().clone()))
    };
    let (Some(ours), Some(theirs)) = (tip(branch.as_str())?, tip(from.as_str())?) else {
        return Ok(None);
    };
    let mut excluding: Vec<_> = tip(from_target.as_str())?.into_iter().collect();
    if let Some(to) = to {
        excluding.extend(tip(to.as_str())?);
    }
    let store = views.store_handle(vcs, dir)?;
    let history = store.history();
    let unlanded = history.commits(&crate::vcs::Range {
        to: history.merge_bases(&ours, &theirs)?,
        excluding,
        ..crate::vcs::Range::default()
    })?;
    let Some(newest) = unlanded.first() else {
        return Ok(None);
    };
    let landing = match history.is_ancestor(&ours, &theirs)? {
        true => crate::diagnosis::Form::C35Retire,
        false => crate::diagnosis::Form::C35,
    };
    let lacking = to.map_or_else(|| "a declared branch".to_owned(), |to| format!("'{to}'"));
    Ok(Some(
        State::TargetHoldsUnlandedWork
            .of(label(project))
            .project_repo()
            .subject(format!(
                "{branch} holds work of {from} that {lacking} lacks"
            ))
            .listing([
                format!(
                    "{} commit(s) of '{from}' it has not landed, the newest {}",
                    unlanded.len(),
                    newest.id.short()
                ),
                format!(
                    "the landing of '{from}' rebases them into new ones, and '{branch}' would be \
                     left on the old copies; a record moves no commit"
                ),
            ])
            .dependent(
                vcs,
                views,
                dir,
                project,
                branch.as_str(),
                Some(from.as_str()),
            )
            .bind(
                "<ww>",
                branch
                    .as_str()
                    .strip_prefix(&format!("{project}--"))
                    .unwrap_or(branch.as_str()),
            )
            .only_forms(&[landing, crate::diagnosis::Form::OpenWorkweave])
            .checkout(dir)
            .by_verb("branch set-mode")
            .judge(vcs),
    ))
}

/// Refuse declaring the feature `branch` while a branch landing into it holds
/// commits of it its own target lacks: a declared branch is no landing target
/// a retarget is judged against, so the declaration would let that branch's
/// record move off them past the refusal that waits for them.
fn judge_declaring_over_dependents(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    dir: &Path,
    before: &View,
    branch: &BranchName,
) -> anyhow::Result<Report> {
    let mut report = Report::default();
    let Lookup::Value(Record::Feature { target, .. }) = before.lookup(branch) else {
        return Ok(report);
    };
    let tip = |name: &str| -> anyhow::Result<Option<crate::vcs::CommitId>> {
        Ok(views
            .store(vcs, dir)
            .map(|view| view.resolved_tip(&RawRefName::new(name)))?
            .map(|tip| tip.id().clone()))
    };
    let Some(ours) = tip(branch.as_str())? else {
        return Ok(report);
    };
    let excluding: Vec<_> = tip(target.as_str())?.into_iter().collect();
    for dependent in crate::merge_upstream::dependents_of(views, vcs, dir, branch.as_str())? {
        let Some(theirs) = tip(&dependent)? else {
            continue;
        };
        let store = views.store_handle(vcs, dir)?;
        let history = store.history();
        let unlanded = history.commits(&crate::vcs::Range {
            to: history.merge_bases(&theirs, &ours)?,
            excluding: excluding.clone(),
            ..crate::vcs::Range::default()
        })?;
        if unlanded.is_empty() {
            continue;
        }
        report.add(
            State::TargetDependents
                .of(label(project))
                .project_repo()
                .subject(format!("{dependent} lands into {branch}"))
                .listing([format!(
                    "'{dependent}' holds {} commit(s) of '{branch}' that '{target}' lacks; \
                     declaring '{branch}' would let its record move off them",
                    unlanded.len()
                )])
                .dependent(vcs, views, dir, project, &dependent, Some(target.as_str()))
                .bind(
                    "<ww>",
                    dependent
                        .strip_prefix(&format!("{project}--"))
                        .unwrap_or(&dependent),
                )
                .checkout(dir)
                .by_verb("branch set-mode")
                .judge(vcs),
        );
    }
    Ok(report)
}

/// What `rwv branch rename` is asked to do.
pub struct Rename {
    pub new: String,
    pub adopt: bool,
}

pub(crate) struct Moving {
    pub(crate) label: String,
    pub(crate) dir: std::path::PathBuf,
    pub(crate) vcs: Box<dyn Vcs>,
    url_remote: Option<RemoteHandle>,
    pub(crate) member: Option<RepoPath>,
    adopted: Option<Upstream>,
    /// The weave branches declaring this member's branch of the old name,
    /// which the rename leaves where it stands.
    declared_by: Vec<String>,
}

impl Moving {
    pub(crate) fn present(
        label: String,
        dir: PathBuf,
        vcs: Box<dyn Vcs>,
        member: Option<RepoPath>,
    ) -> Self {
        Self {
            label,
            dir,
            vcs,
            url_remote: None,
            member,
            adopted: None,
            declared_by: Vec::new(),
        }
    }

    pub(crate) fn judging(&self, state: State) -> Judging {
        let judging = state.of(&self.label).checkout(&self.dir);
        match &self.member {
            Some(path) => judging.member().bind("<m>", path),
            None => judging.project_repo(),
        }
    }
}

fn moving_repos(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    project: &ProjectName,
    dir: &Path,
    feature: bool,
    old: &RawRefName,
    old_name: &BranchName,
) -> anyhow::Result<Vec<Moving>> {
    let project_vcs = project_vcs();
    let url_remote = views
        .store(project_vcs.as_ref(), dir)
        .map(|view| view.project_url_remote())?;
    let mut repos = vec![Moving {
        label: label(project),
        dir: dir.to_path_buf(),
        vcs: project_vcs,
        url_remote,
        member: None,
        adopted: None,
        declared_by: Vec::new(),
    }];
    if !feature {
        return Ok(repos);
    }
    let manifest = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
    for (path, entry) in manifest.iter_entries() {
        if !matches!(entry.role, Role::Owned | Role::Fork) {
            continue;
        }
        if !crate::names::other_projects_with_feature(
            views,
            ctx.primary_path(),
            project,
            old_name,
            path,
        )?
        .is_empty()
        {
            continue;
        }
        let member_dir = ctx.active_path().join(path.as_path());
        let vcs = vcs_for(entry.vcs_type);
        if !views.handle(vcs.as_ref(), &member_dir).is_ok()
            || views
                .store(vcs.as_ref(), &member_dir)
                .map(|view| view.resolved_tip(old))?
                .is_none()
        {
            continue;
        }
        let url_remote = crate::url_remote::present(vcs.as_ref(), views, &member_dir, &entry.url)?;
        repos.push(Moving {
            label: path.to_string(),
            dir: member_dir,
            vcs,
            url_remote,
            member: Some(path.clone()),
            adopted: None,
            declared_by: Vec::new(),
        });
    }
    Ok(repos)
}

fn other_checkouts(
    views: &crate::views::Views,
    repo: &Moving,
    old: &RawRefName,
) -> anyhow::Result<Vec<PathBuf>> {
    let here = CanonicalPath::of(&repo.dir);
    Ok(views
        .store(repo.vcs.as_ref(), &repo.dir)
        .map(|view| view.holders(old))?
        .into_iter()
        .filter(|checkout| CanonicalPath::of(checkout) != here)
        .collect())
}

/// `name` taken in the repo: a local branch, or one a remote has as last
/// fetched unless `remote_is_free`. Reported as `name` exists, offering to open
/// the branch only if `offer_open`; whether it was taken is returned.
pub(crate) fn judge_name_taken(
    views: &crate::views::Views,
    repo: &Moving,
    name: &BranchName,
    remote_is_free: bool,
    offer_open: bool,
    verb: &'static str,
    report: &mut Report,
) -> anyhow::Result<bool> {
    let raw = RawRefName::new(name.as_str());
    let taken_locally = views
        .store(repo.vcs.as_ref(), &repo.dir)
        .map(|view| view.resolved_tip(&raw))?
        .is_some();
    let copies = views
        .store(repo.vcs.as_ref(), &repo.dir)
        .map(|view| view.copies_of(&raw))?;
    if !taken_locally && (copies.is_empty() || remote_is_free) {
        return Ok(false);
    }
    let mut listing = Vec::new();
    if taken_locally {
        listing.push(format!("{name} is a local branch"));
    }
    listing.extend(copies.iter().map(|c| format!("{name} is on {}", c.remote)));
    let judging = repo
        .judging(State::NameExists)
        .subject(name)
        .listing(listing)
        .bind("<W>", name)
        .by_verb(verb);
    let judging = match offer_open {
        true => judging,
        false => judging.without(&[crate::diagnosis::ChoiceId::OpenIt]),
    };
    report.add(judging.judge(repo.vcs.as_ref()));
    Ok(true)
}

fn judge_rename_of(
    views: &crate::views::Views,
    repo: &mut Moving,
    request: &Rename,
    old: &BranchName,
    new: &BranchName,
    scan: &NameScan<'_>,
    report: &mut Report,
) -> anyhow::Result<()> {
    let old_raw = RawRefName::new(old.as_str());
    let new_raw = RawRefName::new(new.as_str());
    if let Some(path) = &repo.member {
        repo.declared_by = scan.accounting.declarers(path, old.as_str());
    }
    if repo.declared_by.is_empty() {
        let recorded =
            crate::sync::recorded_workweaves_sharing(scan.primary, &scan.workspace, scan.project)?;
        for checkout in other_checkouts(views, repo, &old_raw)? {
            report.add(crate::sync::judge_checkout(
                repo.vcs.as_ref(),
                views,
                &repo.label,
                &checkout,
                &repo.dir,
                &recorded,
                None,
            ));
        }
    }
    if !repo.declared_by.is_empty() {
        let tip_of = |name: &RawRefName| {
            views
                .store(repo.vcs.as_ref(), &repo.dir)
                .map(|view| view.resolved_tip(name))
        };
        if tip_of(&new_raw)?.is_some() && tip_of(&new_raw)? == tip_of(&old_raw)? {
            return Ok(());
        }
    }
    if judge_name_taken(
        views,
        repo,
        new,
        request.adopt,
        true,
        "branch rename",
        report,
    )? {
        return Ok(());
    }
    if !request.adopt {
        return Ok(());
    }
    let copies = views
        .store(repo.vcs.as_ref(), &repo.dir)
        .map(|view| view.copies_of(&new_raw))?;
    let target = views
        .store(repo.vcs.as_ref(), &repo.dir)
        .map(|view| view.push_target(&old_raw, repo.url_remote.as_ref()))?;
    let Some(copy) = copies
        .into_iter()
        .find(|copy| Some(&copy.remote) == target.as_ref())
    else {
        if repo.member.is_none() {
            report.add(
                repo.judging(State::NameNoSuchBranch)
                    .subject(format!("{new} on the remote {} publishes to", repo.label))
                    .judge(repo.vcs.as_ref()),
            );
        }
        return Ok(());
    };
    let tip = views
        .store(repo.vcs.as_ref(), &repo.dir)
        .map(|view| view.resolved_tip(&old_raw))?
        .expect("a branch to rename exists");
    if views
        .store_handle(repo.vcs.as_ref(), &repo.dir)?
        .history()
        .relation(tip.id(), copy.tip.id())?
        .is_diverged()
    {
        let unpushed = views.unpushed_on(&*repo.vcs, &repo.dir, &old_raw)?;
        report.add(
            repo.judging(State::PushBranchDiverged)
                .subject(format!("{old} and {}/{new}", copy.remote))
                .listing(
                    unpushed
                        .iter()
                        .map(|c| format!("{} {}", short_revision(c.id.as_str()), c.subject)),
                )
                .judge(repo.vcs.as_ref()),
        );
    }
    repo.adopted = Some(Upstream {
        remote: copy.remote,
        branch: new_raw,
    });
    Ok(())
}

fn rename_in(
    views: &crate::views::Views,
    repo: &Moving,
    old: &RawRefName,
    new: &RawRefName,
) -> anyhow::Result<()> {
    let Some(tip) = views
        .store(repo.vcs.as_ref(), &repo.dir)
        .map(|view| view.resolved_tip(old))?
    else {
        return Ok(());
    };
    if repo.declared_by.is_empty() {
        views.store_write(repo.vcs.as_ref(), &repo.dir, |store, _| {
            Ok(((), store.rename_branch(old, new, tip.id())?))
        })?;
        outln!("renamed {}: {old} -> {new}", repo.label);
    } else {
        branch_off_declared(views, repo, old, new, &tip)?;
    }
    if let Some(upstream) = &repo.adopted {
        views.store_write(repo.vcs.as_ref(), &repo.dir, |store, seen| {
            Ok((
                (),
                store.set_takes_in_from(new, seen.takes_in_from(new), Some(upstream))?,
            ))
        })?;
        outln!(
            "adopted {}: {new} takes in from {}/{}",
            repo.label,
            upstream.remote,
            upstream.branch
        );
    }
    Ok(())
}

/// A member branch of the old name that a weave branch declares is not the
/// feature's own, so it stays: the feature's branch of the new name starts at
/// its tip, and a checkout on it here moves to the new one.
fn branch_off_declared(
    views: &crate::views::Views,
    repo: &Moving,
    old: &RawRefName,
    new: &RawRefName,
    tip: &ResolvedRevisionId,
) -> anyhow::Result<()> {
    let on_old = checked_out(repo.vcs.as_ref(), views, &repo.dir)?.as_deref() == Some(old.as_str());
    let made = views
        .store(repo.vcs.as_ref(), &repo.dir)
        .map(|view| view.resolved_tip(new))?
        .is_some();
    let departure =
        || crate::alignment::Departure::of_move(repo.vcs.as_ref(), views, &repo.dir, tip);
    match (made, on_old) {
        (false, true) => {
            views.bring_to(
                repo.vcs.as_ref(),
                &repo.dir,
                crate::vcs::BringTo::Switch {
                    branch: crate::vcs::FoundBranch::new_at(
                        repo.dir.clone(),
                        new.clone(),
                        tip.clone(),
                    ),
                    departure: departure()?,
                },
                None,
            )?;
        }
        (false, false) => {
            views.store_write(repo.vcs.as_ref(), &repo.dir, |store, _| {
                Ok(((), crate::vcs::create_branch(store, new, tip.id(), None)?))
            })?;
        }
        (true, true) => {
            let at = views
                .store(repo.vcs.as_ref(), &repo.dir)
                .map(|view| view.resolved_tip(new))?
                .unwrap_or_else(|| tip.clone());
            views.switch_to(repo.vcs.as_ref(), &repo.dir, new, &at, departure()?)?;
        }
        (true, false) => {}
    }
    outln!(
        "branched {}: {new} starts at {old}, which stays as {} declare it",
        repo.label,
        repo.declared_by.join(", ")
    );
    Ok(())
}

/// `rwv branch rename <new> [--adopt]`.
/// The refusal of a verb that needs the project repo on a branch: in a
/// workspace made detached, that it is one; else the table's detached project
/// repo, with the commits its HEAD holds.
pub(crate) fn refuse_off_branch(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    project: &ProjectName,
    verb: &'static str,
    why: &str,
) -> anyhow::Error {
    let detached_workspace = matches!(
        crate::alignment::read_state(vcs, views, dir).map(|reading| reading.state.aligned),
        Ok(Some(crate::alignment::Aligned::Detached))
    );
    if detached_workspace {
        return refusal(
            RefusalKind::HeadNotOnBranch,
            format!("rwv {verb}: this workspace is detached, so {why}"),
        );
    }
    match crate::alignment::project_detached(views, dir, project) {
        Ok(judging) => judging.by_verb(verb).judge(vcs).refused(),
        Err(e) => e,
    }
}

pub fn run_rename(
    ctx: &WorkspaceContext,
    request: Rename,
    output: OutputMode,
) -> anyhow::Result<()> {
    let diverted = output.is_json().then(crate::stdout::Diverted::begin);
    let (project, dir) = find_project(ctx)?;
    let vcs = project_vcs();
    let views = &crate::views::Views::new();
    let Some(old_text) = checked_out(vcs.as_ref(), views, &dir)? else {
        return Err(refuse_off_branch(
            vcs.as_ref(),
            views,
            &dir,
            &project,
            "branch rename",
            "there is no branch to rename",
        ));
    };
    crate::uncommitted::settle_project_drift(views, &project, &dir)?;
    let old = named(vcs.as_ref(), &project, &dir, &old_text)?;
    let new = named(vcs.as_ref(), &project, &dir, &request.new)?;
    let old_raw = RawRefName::new(old.as_str());
    let new_raw = RawRefName::new(new.as_str());
    if old == new {
        return Err(State::NameExists
            .of(label(&project))
            .project_repo()
            .subject(&new)
            .checkout(&dir)
            .by_verb("branch rename")
            .judge(vcs.as_ref())
            .refused());
    }
    crate::landing_claim::refuse_moving_claimed(
        vcs.as_ref(),
        views,
        &dir,
        &project,
        &[old.as_str(), new.as_str()]
            .map(|name| (crate::manifest::RepoKey::Project, name.to_owned())),
        None,
    )?;
    let store = Store::open(vcs.as_ref(), views, &dir)?;
    let view = store
        .settle()
        .map_err(|e| write_refusal(vcs.as_ref(), views, &store, &project, &dir, &old, e))?;
    let resuming =
        crate::alignment::is_renaming(vcs.as_ref(), views, &dir, old.as_str(), new.as_str())?;
    let record = match (view.lookup(&old), view.lookup(&new)) {
        (Lookup::Value(record), _) => record,
        (Lookup::Unrecorded, Lookup::Value(record)) if resuming => record,
        (lookup, _) => {
            return Err(
                judge_lookup(vcs.as_ref(), views, &store, &project, &dir, &old, lookup)?.refused(),
            )
        }
    };
    let mut report = Report::default();
    if let (Lookup::Value(moved), held) = (view.lookup(&old), view.lookup(&new)) {
        match held {
            Lookup::Unrecorded => {}
            Lookup::Value(ref existing) if *existing == moved => {}
            Lookup::Value(existing) if request.adopt => report.add(judge_differs(
                vcs.as_ref(),
                &project,
                &dir,
                &new,
                &existing,
                &moved,
            )),
            held if request.adopt => report.add(judge_lookup(
                vcs.as_ref(),
                views,
                &store,
                &project,
                &dir,
                &new,
                held,
            )?),
            _ => report.add(
                State::NameExists
                    .of(label(&project))
                    .project_repo()
                    .subject(&new)
                    .checkout(&dir)
                    .listing([format!("{new} has a record of another value")])
                    .by_verb("branch rename")
                    .judge(vcs.as_ref()),
            ),
        }
    }
    let dependents: Vec<BranchName> = live_dependents(
        &view,
        &old,
        &ExistingBranches::of_checkout(vcs.as_ref(), views, &dir, &dependent_names(&view, &old))?,
    )
    .into_iter()
    .filter(|dependent| *dependent != new)
    .collect();
    for dependent in &dependents {
        match view.lookup(dependent) {
            Lookup::Value(_) => {}
            lookup => report.add(judge_lookup(
                vcs.as_ref(),
                views,
                &store,
                &project,
                &dir,
                dependent,
                lookup,
            )?),
        }
    }
    if let Some(chain) = view.rename_cycle(&old, &new, &record) {
        report.add(judge_lookup(
            vcs.as_ref(),
            views,
            &store,
            &project,
            &dir,
            &new,
            Lookup::Cycle(chain),
        )?);
    }
    let mut repos = moving_repos(
        views,
        ctx,
        &project,
        &dir,
        record.mode() == Mode::Feature,
        &old_raw,
        &old,
    )?;
    let scan = NameScan::of(views, ctx.primary_path(), ctx.active_path(), &project)?;
    if record.mode() == Mode::Feature {
        let manifest = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
        for judged in judge_feature_names(
            views,
            ctx.active_path(),
            &scan,
            &new,
            &manifest,
            Some("branch rename"),
        )? {
            report.add(judged);
        }
    }
    for repo in &mut repos {
        judge_rename_of(views, repo, &request, &old, &new, &scan, &mut report)?;
        if repo.member.is_some() {
            let held = JudgedCheckout::here(&repo.label, &repo.dir)
                .held_by_drift(repo.vcs.as_ref(), views)?;
            report.extend(held.map(|held| held.judge(repo.vcs.as_ref())));
        }
    }
    report.into_result()?;

    crate::alignment::mark_renaming(
        vcs.as_ref(),
        views,
        &dir,
        Some((old.as_str(), new.as_str())),
    )?;
    for repo in repos.iter().filter(|repo| repo.member.is_some()) {
        rename_in(views, repo, &old_raw, &new_raw)?;
    }
    let written = store
        .rename(&old, &new)
        .map_err(|e| write_refusal(vcs.as_ref(), views, &store, &project, &dir, &old, e))?;
    let Lookup::Value(moved) = written.view.lookup(&new) else {
        unreachable!("the record just moved reads as one value");
    };
    outln!("moved the record of {old} to {new}: {moved}");
    for dependent in &dependents {
        outln!(
            "retargeted {dependent}: it now lands into {new}; `rwv push --branch {}` \
             publishes it",
            crate::path_spelling::shell_word(dependent.as_str())
        );
    }
    if let Some(why) =
        crate::alignment::rename_branch(vcs.as_ref(), views, &dir, old.as_str(), new.as_str())?
    {
        eprintln!(
            "rwv branch rename: the workspace state of {} reads as absent: {why}",
            label(&project)
        );
    }
    crate::one_run_take::rename(vcs.as_ref(), views, &dir, old.as_str(), new.as_str())?;
    if let Some(project_repo) = repos.iter().find(|repo| repo.member.is_none()) {
        rename_in(views, project_repo, &old_raw, &new_raw)?;
    }
    crate::alignment::mark_renaming(vcs.as_ref(), views, &dir, None)?;
    let mut left = Vec::new();
    for repo in repos.iter().filter(|repo| repo.declared_by.is_empty()) {
        let copies = views
            .store(repo.vcs.as_ref(), &repo.dir)
            .map(|view| view.copies_of(&old_raw))?;
        if copies.is_empty() {
            continue;
        }
        for copy in &copies {
            eprintln!("left: {} {old}: {} still has it", repo.label, copy.remote);
            left.push(LeftRemote {
                path: repo.label.to_string(),
                remote: copy.remote.to_string(),
            });
        }
        eprintln!(
            "  publish the new name, then delete what is landed:\n    rwv push\n    rwv branch \
             delete {old} --target {new} --delete-remote"
        );
    }
    if diverted.is_some() {
        drop(diverted);
        print_envelope(&BranchRenameJsonOutput {
            schema_url: BRANCH_RENAME_SCHEMA_URL.to_owned(),
            from: old.to_string(),
            to: new.to_string(),
            record: value_output(&moved),
            retargeted: dependents.iter().map(ToString::to_string).collect(),
            left,
        })?;
    }
    Ok(())
}

fn member_entries(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    tip: &ResolvedRevisionId,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    let text = views
        .store_handle(vcs, dir)
        .and_then(|store| store.history().text(tip.id(), Manifest::FILE_NAME))
        .map_err(anyhow::Error::from)
        .and_then(|text| {
            text.ok_or_else(|| crate::refusal::file_not_at(dir, tip.id(), Manifest::FILE_NAME))
        })
        .map_err(|e| format!("{e:#}"))?;
    let manifest = Manifest::at_commit(&text, dir, tip.id()).map_err(|e| format!("{e:#}"))?;
    Ok(manifest
        .iter_entries()
        .map(|(path, entry)| {
            (
                path.to_string(),
                toml::to_string(entry).unwrap_or_else(|e| format!("{e:#}")),
            )
        })
        .collect())
}

/// What recording `branch` as a feature onto `target` says about where it
/// lands, listing, where `target` is declared, the members whose entry in
/// `branch` differs from `target`'s.
pub(crate) fn target_recorded_lines(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    branch: &BranchName,
    target: &BranchName,
    as_mode: Mode,
) -> anyhow::Result<Vec<String>> {
    let mut lines = vec![format!("target-recorded: {branch} lands into {target}")];
    if as_mode == Mode::Feature {
        lines.extend(crate::set_history::unset_history_advisory(
            vcs, views, dir, target,
        ));
        return Ok(lines);
    }
    let known = views.store(vcs, dir).map(|view| view.named_branches())?;
    let tip = |name: &BranchName| {
        known
            .iter()
            .find(|b| b.name == name.as_str())
            .map(|b| ResolvedRevisionId::from(b.tip.clone()))
    };
    let (Some(own), Some(theirs)) = (tip(branch), tip(target)) else {
        return Ok(lines);
    };
    match (
        member_entries(vcs, views, dir, &own),
        member_entries(vcs, views, dir, &theirs),
    ) {
        (Ok(own), Ok(theirs)) => {
            let differing: Vec<&String> = own
                .keys()
                .chain(theirs.keys())
                .filter(|key| own.get(*key) != theirs.get(*key))
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            if !differing.is_empty() {
                lines.push(format!(
                    "target-recorded: members whose entry in {branch} differs from {target}'s: {}",
                    differing
                        .iter()
                        .map(|m| m.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        (Err(why), _) | (_, Err(why)) => {
            lines.push(format!(
                "target-recorded: member entries were not compared: {why}"
            ));
        }
    }
    Ok(lines)
}

fn report_dependents(
    before: &View,
    after: &View,
    branch: &BranchName,
    existing: &ExistingBranches,
) {
    let mode_before = match before.lookup(branch) {
        Lookup::Value(record) => Some(record.mode()),
        _ => None,
    };
    let Lookup::Value(record) = after.lookup(branch) else {
        return;
    };
    if mode_before == Some(record.mode()) {
        return;
    }
    for dependent in live_dependents(after, branch, existing) {
        if let Some(Entry::Value(Record::Feature { as_mode, .. })) = after.entry(&dependent) {
            if as_mode != record.mode() {
                outln!(
                    "dependent: {dependent} records {branch} as {}, and {branch} is now {}; \
                     it refuses to land until rebound with `rwv branch set-mode {dependent} \
                     feature --target {branch}`",
                    as_mode.token(),
                    record.mode().token(),
                );
            }
        }
    }
}

/// What `rwv branch delete` is asked to do.
pub struct Delete {
    pub branch: String,
    pub target: Option<String>,
    pub discard_unlanded: Option<crate::cli::consent::DiscardUnlandedConsent>,
    pub remote_deletes: crate::deletion::RemoteDeletes,
}

/// The envelope `rwv branch delete --json` prints.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BranchDeleteJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    pub branch: String,
    /// The branch the deleted branches were judged landed against; absent
    /// where only a record was left to delete.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub landed_on: Option<String>,
    #[serde(flatten)]
    pub outcome: crate::deletion::Outcome,
}

/// `rwv branch delete <W> [--target <T>] [--discard-unlanded]
/// [--delete-remote] [--delete-remote-unlanded <repo>]...`.
pub fn run_delete(
    ctx: &WorkspaceContext,
    request: Delete,
    output: OutputMode,
) -> anyhow::Result<()> {
    let (project, dir) = find_project(ctx)?;
    let vcs = project_vcs();
    let views = &crate::views::Views::new();
    let branch = named(vcs.as_ref(), &project, &dir, &request.branch)?;
    let store = Store::open(vcs.as_ref(), views, &dir)?;
    let view = view_of(&store)?;
    if crate::deletion::holders(views, ctx.primary_path(), &project, &branch)?.is_empty() {
        return drop_record_alone(views, ctx, vcs.as_ref(), &project, &branch, output);
    }
    let target = match (&request.target, view.lookup(&branch)) {
        (Some(text), _) => named(vcs.as_ref(), &project, &dir, text)?,
        (None, Lookup::Value(Record::Feature { target, .. })) => target,
        (None, Lookup::Value(Record::Declared)) => {
            return Err(State::TargetNoTarget
                .of(label(&project))
                .project_repo()
                .subject(&branch)
                .bind("<W>", &branch)
                .by_verb("branch delete")
                .judge(vcs.as_ref())
                .refused())
        }
        (None, Lookup::Unrecorded) => {
            return Err(unrecorded_for_delete(
                views,
                ctx,
                vcs.as_ref(),
                &store,
                &project,
                &dir,
                &branch,
            )?)
        }
        (None, lookup) => {
            return Err(
                judge_lookup(vcs.as_ref(), views, &store, &project, &dir, &branch, lookup)?
                    .refused(),
            )
        }
    };
    let deleted = crate::deletion::delete_branch(
        views,
        crate::deletion::Request {
            primary: ctx.primary_path(),
            project: &project,
            branch: branch.clone(),
            target: target.clone(),
            discard_unlanded: request.discard_unlanded,
            remote_deletes: &request.remote_deletes,
            verb: "branch delete",
        },
    );
    views.waited();
    let outcome = deleted?;
    told(&branch, Some(&target), &outcome, output)?;
    if outcome.left_something() {
        return Err(crate::exit_status::CompletedWithRemainder.into());
    }
    Ok(())
}

fn told(
    branch: &BranchName,
    landed_on: Option<&BranchName>,
    outcome: &crate::deletion::Outcome,
    output: OutputMode,
) -> anyhow::Result<()> {
    if output.is_json() {
        let envelope = BranchDeleteJsonOutput {
            schema_url: BRANCH_DELETE_SCHEMA_URL.to_owned(),
            branch: branch.to_string(),
            landed_on: landed_on.map(ToString::to_string),
            outcome: outcome.clone(),
        };
        outln!("{}", serde_json::to_string_pretty(&envelope)?);
    } else {
        if outcome.deleted.is_empty() && outcome.survivors.is_empty() {
            outln!("nothing of {branch} to delete");
        }
        outcome.print();
    }
    Ok(())
}

/// `rwv branch delete` of a name no repo has a branch of: its record goes,
/// and one without a record is refused.
fn drop_record_alone(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    vcs: &dyn Vcs,
    project: &ProjectName,
    branch: &BranchName,
    output: OutputMode,
) -> anyhow::Result<()> {
    let records_dropped =
        crate::deletion::drop_record_alone(views, ctx.primary_path(), project, branch)?;
    if records_dropped.is_empty() {
        return Err(State::NameNoSuchBranch
            .of(label(project))
            .project_repo()
            .subject(branch)
            .without(&[crate::diagnosis::ChoiceId::C33])
            .judge(vcs)
            .refused());
    }
    let outcome = crate::deletion::Outcome {
        records_dropped,
        ..Default::default()
    };
    told(branch, None, &outcome, output)
}

/// `rwv branch delete` of `branch`, which has no record: refused once,
/// naming the repos that hold it, with `--target` for this run offered
/// beside writing a record where the project repo holds it.
fn unrecorded_for_delete(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    vcs: &dyn Vcs,
    store: &Store<'_>,
    project: &ProjectName,
    dir: &Path,
    branch: &BranchName,
) -> anyhow::Result<anyhow::Error> {
    let holders = crate::deletion::holders(views, ctx.primary_path(), project, branch)?;
    let in_project = holders
        .iter()
        .any(|holder| matches!(holder, crate::manifest::RepoOperand::Project(_)));
    let named: Vec<String> = holders.iter().map(ToString::to_string).collect();
    let view = store.view()?;
    let candidates = target_candidates(vcs, views, dir, &view, branch)?;
    let mut judging = State::TargetUnrecorded
        .of(named.join(", "))
        .subject(branch)
        .bind("<W>", branch)
        .by_verb("branch delete")
        .listing([format!("held by: {}", named.join(", "))]);
    judging = match in_project {
        true => judging.project_repo().checkout(dir),
        false => judging.only(&[crate::diagnosis::ChoiceId::NameLandedOn]),
    };
    if !candidates.is_empty() {
        judging = judging.listing([format!(
            "--target candidates, nearest first: {}",
            candidates.join(", ")
        )]);
    }
    Ok(judging.judge(vcs).refused())
}

/// Of the weave branches of a project asked about, those that exist
/// somewhere: a local or remote-tracking branch of its project repo, or the
/// branch a workspace of this machine is aligned for. A record of a branch
/// outside them is stale: no reader counts it, and `rwv doctor --fix`
/// drops it.
pub(crate) struct ExistingBranches(std::collections::BTreeSet<String>);

impl ExistingBranches {
    /// Which of `asked` exist. The workspaces' alignments are read only
    /// where a branch of `asked` is no branch of the project repo.
    pub(crate) fn read(
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        project: &ProjectName,
        primary: &Path,
        asked: &[String],
    ) -> anyhow::Result<Self> {
        let asked: std::collections::BTreeSet<&String> = asked.iter().collect();
        if asked.is_empty() {
            return Ok(Self(std::collections::BTreeSet::new()));
        }
        let dir = crate::workspace::project_dir(primary, project);
        let mut existing: std::collections::BTreeSet<String> = views
            .store(vcs, &dir)
            .map(|view| view.named_branches())?
            .into_iter()
            .map(|b| b.name)
            .filter(|name| asked.contains(name))
            .collect();
        if existing.len() == asked.len() {
            return Ok(Self(existing));
        }
        for state in states_of_workspaces(vcs, views, project, primary)? {
            let aligned = crate::alignment::read_state_at(&state)?.aligned_for();
            existing.extend(aligned.filter(|aligned| asked.contains(aligned)));
        }
        Ok(Self(existing))
    }

    /// [`ExistingBranches::read`] for the project whose checkout is `dir`,
    /// in the primary or a workweave: its project repo shares the primary's
    /// store.
    pub(crate) fn of_checkout(
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        asked: &[String],
    ) -> anyhow::Result<Self> {
        if asked.is_empty() {
            return Ok(Self(std::collections::BTreeSet::new()));
        }
        let store = crate::workweave::store_behind(vcs, views, dir);
        let home =
            crate::workspace::enclosing_weaves(&store, crate::workspace::WeaveSearch::AbovePath)
                .find_map(|root| {
                    Some((crate::workspace::project_name_from_dir(root, &store)?, root))
                });
        match home {
            Some((project, primary)) => {
                Self::read(vcs, views, &ProjectName::new(project)?, primary, asked)
            }
            None => Err(crate::untokened!(
                InternalInvariant,
                "{} is no project checkout: its store {} is not a weave's project repo",
                dir.display(),
                store.display()
            )),
        }
    }

    pub(crate) fn holds(&self, branch: &str) -> bool {
        self.0.contains(branch)
    }
}

/// The file in which each workspace of `project` keeps what it was last aligned
/// for, of those that stand.
pub(crate) fn states_of_workspaces(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    primary: &Path,
) -> anyhow::Result<Vec<crate::state_file::StatePath>> {
    let dir = crate::workspace::project_dir(primary, project);
    let mut workspaces: Vec<std::path::PathBuf> = vec![dir.clone()];
    for (_, root) in crate::sync::recorded_workweaves_of(primary, std::slice::from_ref(project))? {
        workspaces.push(crate::workspace::project_dir(root.as_path(), project));
    }
    let store = views.store(vcs, &dir)?;
    let mut states = Vec::new();
    for workspace in workspaces {
        states.extend(match store.registration(&workspace) {
            Some(crate::vcs::Registered {
                private_dir: Some(private_dir),
                gone: false,
                ..
            }) => Some(crate::state_file::StateFile::WorkspaceState.in_dir(private_dir)),
            _ => crate::alignment::state_path(vcs, views, &workspace)?,
        });
    }
    Ok(states)
}

/// The branches whose records land into `branch` and that exist somewhere.
/// The branches the records hold as landing into `branch`, as
/// [`ExistingBranches`] is asked about them.
pub(crate) fn dependent_names(view: &View, branch: &BranchName) -> Vec<String> {
    view.dependents(branch)
        .into_iter()
        .map(|dependent| dependent.to_string())
        .collect()
}

pub(crate) fn live_dependents(
    view: &View,
    branch: &BranchName,
    existing: &ExistingBranches,
) -> Vec<BranchName> {
    view.dependents(branch)
        .into_iter()
        .filter(|dependent| existing.holds(dependent.as_str()))
        .collect()
}

/// The branches of which the records here tell, and which exist nowhere, as
/// [`ExistingBranches`] says.
pub(crate) fn stale_records(
    views: &crate::views::Views,
    project: &ProjectName,
    primary: &Path,
) -> anyhow::Result<Vec<String>> {
    let vcs = project_vcs();
    let dir = crate::workspace::project_dir(primary, project);
    let held = Store::open(vcs.as_ref(), views, &dir)?.held_here()?;
    let existing = ExistingBranches::read(vcs.as_ref(), views, project, primary, &held)?;
    Ok(held
        .into_iter()
        .filter(|name| !existing.holds(name))
        .collect())
}

/// Drop the records of those of `branches` that exist nowhere, as
/// `ExistingBranches` says. What exists is read once per attempt, as the
/// write that drops reads the records; a writer that creates a branch creates
/// it before it writes the record, and that write always commits, so a drop
/// judged before the branch existed loses its compare-and-swap and judges
/// again. What cannot be read fails the drop.
pub fn drop_records(
    views: &crate::views::Views,
    project: &ProjectName,
    primary: &Path,
    branches: &[String],
) -> anyhow::Result<Vec<String>> {
    let vcs = project_vcs();
    let dir = crate::workspace::project_dir(primary, project);
    let gone = |names: &[String]| -> anyhow::Result<std::collections::BTreeSet<String>> {
        views.waited();
        let asked: Vec<String> = names
            .iter()
            .filter(|name| branches.contains(name))
            .cloned()
            .collect();
        let existing = ExistingBranches::read(vcs.as_ref(), views, project, primary, &asked)?;
        Ok(asked
            .into_iter()
            .filter(|name| !existing.holds(name))
            .collect())
    };
    let store = Store::open(vcs.as_ref(), views, &dir)?;
    let written = store
        .write_dropping(|_| Ok(Vec::new()), &gone)
        .map_err(|e| anyhow::Error::new(e).context("could not drop the branch records"))?;
    Ok(written.dropped)
}

/// One weave branch's record, as `rwv branch list --json` carries it.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum RecordOutput {
    Declared,
    Feature {
        /// The branch the feature lands into.
        target_branch: String,
        #[serde(rename = "as")]
        as_mode: Mode,
    },
    /// The branch has no record here.
    Unrecorded,
    /// Two writers recorded the branch differently; both values are listed.
    Conflict {
        values: Vec<ValueOutput>,
    },
    /// The entry does not read as a record.
    Unreadable {
        reason: String,
    },
    /// The branch's target chain returns to it.
    Cycle {
        chain: Vec<String>,
    },
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ValueOutput {
    pub mode: Mode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_branch: Option<String>,
    #[serde(rename = "as", skip_serializing_if = "Option::is_none")]
    pub as_mode: Option<Mode>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ListedBranch {
    pub name: String,
    /// The project repo is on this branch.
    pub checked_out: bool,
    /// The branch exists locally; false for one only on a remote, as last
    /// fetched.
    pub local: bool,
    pub record: RecordOutput,
    /// A remote's records, as last fetched, hold this entry. False for an
    /// entry only this machine has, which a push of the branch publishes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published: Option<bool>,
    /// The record's target exists nowhere, local or remote.
    pub target_gone: bool,
}

/// The envelope `rwv branch list --json` prints.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BranchListJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    pub branches: Vec<ListedBranch>,
}

pub(crate) fn value_output(record: &Record) -> ValueOutput {
    match record {
        Record::Declared => ValueOutput {
            mode: Mode::Declared,
            target_branch: None,
            as_mode: None,
        },
        Record::Feature { target, as_mode } => ValueOutput {
            mode: Mode::Feature,
            target_branch: Some(target.to_string()),
            as_mode: Some(*as_mode),
        },
    }
}

fn record_output(lookup: &Lookup) -> RecordOutput {
    match lookup {
        Lookup::Unrecorded => RecordOutput::Unrecorded,
        Lookup::Value(Record::Declared) => RecordOutput::Declared,
        Lookup::Value(Record::Feature { target, as_mode }) => RecordOutput::Feature {
            target_branch: target.to_string(),
            as_mode: *as_mode,
        },
        Lookup::Conflict(first, second) => RecordOutput::Conflict {
            values: vec![value_output(first), value_output(second)],
        },
        Lookup::Unreadable(why) => RecordOutput::Unreadable {
            reason: why.to_string(),
        },
        Lookup::Cycle(chain) => RecordOutput::Cycle {
            chain: chain.iter().map(ToString::to_string).collect(),
        },
    }
}

fn record_line(lookup: &Lookup) -> String {
    match lookup {
        Lookup::Unrecorded => "unrecorded".to_owned(),
        Lookup::Value(record) => record.to_string(),
        Lookup::Conflict(first, second) => format!("conflict: {first} | {second}"),
        Lookup::Unreadable(why) => format!("unreadable: {why}"),
        Lookup::Cycle(chain) => format!("cycle: {}", chain_text(chain)),
    }
}

/// A project repo's checked-out branch and what its record reads as, with the
/// branches that land into it, as `rwv status` shows it.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct BranchRecordStatus {
    pub project: ProjectName,
    pub branch: String,
    pub record: RecordOutput,
    /// The branches whose records name this one as their target.
    pub dependents: Vec<String>,
}

impl BranchRecordStatus {
    pub fn line(&self) -> String {
        let record = match &self.record {
            RecordOutput::Declared => "declared".to_owned(),
            RecordOutput::Feature {
                target_branch,
                as_mode,
            } => {
                format!("feature onto {target_branch}, a {} branch", as_mode.token())
            }
            RecordOutput::Unrecorded => "unrecorded".to_owned(),
            RecordOutput::Conflict { .. } => "conflict".to_owned(),
            RecordOutput::Unreadable { reason } => format!("unreadable: {reason}"),
            RecordOutput::Cycle { chain } => format!("cycle: {}", chain.join(" -> ")),
        };
        let mut line = format!("record: {} {}: {record}", self.project, self.branch);
        if matches!(self.record, RecordOutput::Unrecorded) {
            line.push_str(&format!(
                "; `rwv fetch` brings a record published elsewhere, else `rwv branch set-mode {} declared` records it",
                self.branch
            ));
        }
        if !self.dependents.is_empty() {
            line.push_str(&format!("; landed into by {}", self.dependents.join(", ")));
        }
        line
    }
}

/// The record of the branch the project repo at `dir` is on, computed in
/// memory from the local records branch and the records remotes as last
/// fetched. `None` where the repo is not on a branch.
pub fn project_record(
    views: &crate::views::Views,
    project: &ProjectName,
    dir: &Path,
) -> anyhow::Result<Option<BranchRecordStatus>> {
    let vcs = project_vcs();
    if !views.handle(vcs.as_ref(), dir).is_ok() {
        return Ok(None);
    }
    let Some(text) = checked_out(vcs.as_ref(), views, dir)? else {
        return Ok(None);
    };
    let branch = named(vcs.as_ref(), project, dir, &text)?;
    let store = Store::open(vcs.as_ref(), views, dir)?;
    let view = view_of(&store)?;
    Ok(Some(BranchRecordStatus {
        project: project.clone(),
        record: record_output(&view.lookup(&branch)),
        dependents: live_dependents(
            &view,
            &branch,
            &ExistingBranches::of_checkout(
                vcs.as_ref(),
                views,
                dir,
                &dependent_names(&view, &branch),
            )?,
        )
        .iter()
        .map(ToString::to_string)
        .collect(),
        branch: text,
    }))
}

/// `rwv branch list`: every weave branch with its record, computed in memory
/// from the local records branch and the records remotes' as last fetched.
pub fn run_list(ctx: &WorkspaceContext, output: OutputMode) -> anyhow::Result<()> {
    let (_, dir) = find_project(ctx)?;
    let vcs = project_vcs();
    let views = &crate::views::Views::new();
    let current = checked_out(vcs.as_ref(), views, &dir)?;
    let store = Store::open(vcs.as_ref(), views, &dir)?;
    let view = view_of(&store)?;
    let branches = views
        .store(vcs.as_ref(), &dir)
        .map(|view| view.named_branches())?;
    let published_names = store.published_names(&view)?;
    let mut listed: Vec<ListedBranch> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    for branch in &branches {
        let Ok(name) = BranchName::parse(vcs.as_ref(), &branch.name) else {
            continue;
        };
        let has_manifest = views
            .store_handle(vcs.as_ref(), &dir)
            .and_then(|store| store.history().text(&branch.tip, Manifest::FILE_NAME));
        if !matches!(has_manifest, Ok(Some(_))) {
            continue;
        }
        let lookup = view.lookup(&name);
        let published = match lookup {
            Lookup::Unrecorded => None,
            _ => Some(published_names.contains(name.as_str())),
        };
        let target_gone = match &lookup {
            Lookup::Value(Record::Feature { target, .. }) => {
                !branches.iter().any(|b| b.name == target.as_str())
            }
            _ => false,
        };
        let checked_out = current.as_deref() == Some(branch.name.as_str());
        let mut line = format!(
            "{} {:<24} {}",
            if checked_out { "*" } else { " " },
            branch.name,
            record_line(&lookup)
        );
        if target_gone {
            line.push_str(" [target gone]");
        }
        if published == Some(false) {
            line.push_str(" [unpublished]");
        }
        if !branch.local {
            line.push_str(" [remote only]");
        }
        lines.push(line);
        listed.push(ListedBranch {
            name: branch.name.clone(),
            checked_out,
            local: branch.local,
            record: record_output(&lookup),
            published,
            target_gone,
        });
    }
    if output.is_json() {
        let envelope = BranchListJsonOutput {
            schema_url: BRANCH_SCHEMA_URL.to_owned(),
            branches: listed,
        };
        outln!("{}", serde_json::to_string_pretty(&envelope)?);
        return Ok(());
    }
    if lines.is_empty() {
        outln!("no weave branches");
    }
    for line in lines {
        outln!("{line}");
    }
    Ok(())
}
