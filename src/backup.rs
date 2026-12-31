//! `rwv restore-point list`, `drop` and `prune`: the restore points a weave's repos hold, and
//! the pin rule that governs dropping them.
//!
//! A restore point is kept by the VCS under its own spelling; this module holds only
//! the names the seam handed it. What a drop may not do is leave a live pin
//! reached by no branch, remote-tracking branch or restore point, and a pin is live
//! in every project of the weave, not only the one the verb runs in.

mod restore;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::add_remove::find_project;
use crate::cli::consent::DroppingKeptVersionsConsent;
use crate::diagnosis::State;
use crate::manifest::{Manifest, ProjectName, RepoOperand, RepoPath};
use crate::op_state::OwnerRecord;
use crate::parallel::OutputMode;
use crate::pins::{live_pins, LivePin};
use crate::vcs::{
    project_vcs, vcs_for, Backup, BackupHeld, BackupKept, BackupWitness, CommitId, DestroyProof,
    HeldState, ListedBackup, Operation, RemoteTracking, RestorePointMark, Vcs, VcsError,
};
use crate::views::Views;
use crate::workspace::{project_dir, WorkspaceContext};

pub const BACKUP_SCHEMA_URL: &str = crate::schema_url::schema_url!("restore-point");
pub const BACKUP_SHOW_SCHEMA_URL: &str = crate::schema_url::schema_url!("restore-point-show");
pub const BACKUP_RESTORE_SCHEMA_URL: &str = crate::schema_url::schema_url!("restore-point-restore");

/// How a path a restore point holds stands against this workspace's checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DiffersOutput {
    /// The file differs.
    Working,
    /// The version recorded for the next commit differs.
    NextCommit,
    /// The file and the version recorded for the next commit differ.
    Both,
    /// The restore point holds the path and the checkout does not.
    AbsentHere,
    /// The checkout holds the path and the restore point does not.
    AbsentThere,
}

impl From<crate::vcs::Differs> for DiffersOutput {
    fn from(differs: crate::vcs::Differs) -> Self {
        use crate::vcs::Differs;
        match differs {
            Differs::Working => Self::Working,
            Differs::NextCommit => Self::NextCommit,
            Differs::Both => Self::Both,
            Differs::AbsentHere => Self::AbsentHere,
            Differs::AbsentThere => Self::AbsentThere,
        }
    }
}

/// One path a restore point holds that differs from what stands.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ShownPathOutput {
    pub path: String,
    pub differs: DiffersOutput,
    /// A carry planned this version for the path.
    pub carried: bool,
}

/// One restore point `rwv restore-point show` read.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ShownRestorePointOutput {
    /// The name `rwv restore-point list` gives it.
    pub name: String,
    /// The paths it holds that differ from what stands; empty where none does.
    pub paths: Vec<ShownPathOutput>,
    /// The commits it holds that no branch reaches, newest first.
    pub held: Vec<HeldCommitOutput>,
    /// With `--history`, each value the slot has held, newest first, and `paths` and `held` are
    /// empty; absent otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<HistoryEntryOutput>,
}

/// A value a restore point's slot held.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct HistoryEntryOutput {
    /// The restore point's commit while the slot held it.
    pub sha: String,
    /// The first twelve characters of `sha`.
    pub short: String,
    /// When the slot took it, as the store records.
    pub at: String,
    /// What wrote it: the verb the store recorded.
    pub wrote: String,
}

/// The envelope `rwv restore-point show --json` prints.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RestorePointShowJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    /// The repo as `rwv restore-point show` names it: its workspace-relative path,
    /// or `projects/<name>` for the project repo.
    pub path: String,
    pub restore_points: Vec<ShownRestorePointOutput>,
}

/// Why a restore left a path as it stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum LeftWhyOutput {
    /// It changed after the restore kept what stood; both versions are kept.
    ChangedSince,
    /// The VCS does not compare the file with its entry, so its contents are
    /// not known to be kept.
    NotCompared,
    /// A repository of its own stands in the file's place.
    RepositoryThere,
}

/// A path a restore left as it stands.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct LeftPathOutput {
    pub path: String,
    pub why: LeftWhyOutput,
}

/// The envelope `rwv restore-point restore --json` prints.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RestorePointRestoreJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    /// The repo as `rwv restore-point restore` names it: its workspace-relative
    /// path, or `projects/<name>` for the project repo.
    pub path: String,
    /// The restore point restored from.
    #[serde(rename = "restore_point")]
    pub backup: String,
    /// The restore point that keeps what stood before the restore.
    pub kept: String,
    /// The paths the restore wrote.
    pub wrote: Vec<String>,
    /// The paths it left as they stand, each with why.
    pub left: Vec<LeftPathOutput>,
    /// Where a `--whole` restore stands detached; absent for any other.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detached_at: Option<CommitId>,
}

const LISTED_COMMITS_CAP: usize = 20;

/// One repo whose restore points a verb acts on: its operand spelling, where its
/// clone sits, and the backend that keeps its refs.
struct BackupRepo {
    operand: RepoOperand,
    member: Option<RepoPath>,
    dir: PathBuf,
    vcs: Box<dyn Vcs>,
    /// The url a member declares, whose remote a pruning fetch adds when the
    /// clone lacks it.
    url: Option<crate::registry::CloneUrl>,
}

/// The manifest naming the members on disk: while a merge or replay has
/// left `rwv.toml` unmerged, or the working file is not a manifest, the one
/// the checked-out commit holds.
pub(crate) fn members_manifest(
    views: &crate::views::Views,
    project_dir: &std::path::Path,
) -> anyhow::Result<Manifest> {
    let vcs = project_vcs();
    let unmerged = views.handle(&*vcs, project_dir).is_ok()
        && views
            .checkout(&*vcs, project_dir)
            .map(|view| view.unresolved_paths())?
            .iter()
            .any(|path| path == Manifest::FILE_NAME);
    let working = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME));
    if !unmerged && (working.is_ok() || !views.handle(&*vcs, project_dir).is_ok()) {
        return working;
    }
    let head = views.head(&*vcs, project_dir)?;
    let text = views
        .store_handle(&*vcs, project_dir)?
        .history()
        .text(head.id(), Manifest::FILE_NAME)?
        .ok_or_else(|| crate::refusal::file_not_at(project_dir, head.id(), Manifest::FILE_NAME))?;
    Manifest::at_commit(&text, project_dir, head.id())
}

fn repos_of_project(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
) -> anyhow::Result<(ProjectName, Vec<BackupRepo>)> {
    let (project, active_dir) = find_project(ctx)?;
    let manifest = members_manifest(views, &active_dir)
        .with_context(|| format!("failed to load the manifest of project `{project}`"))?;
    let primary = ctx.primary_path();
    let mut repos = vec![BackupRepo {
        operand: RepoOperand::Project(project.clone()),
        member: None,
        dir: project_dir(primary, &project),
        vcs: project_vcs(),
        url: None,
    }];
    for (path, entry) in manifest.iter_entries() {
        repos.push(BackupRepo {
            operand: RepoOperand::Member(path.clone()),
            member: Some(path.clone()),
            dir: primary.join(path.as_path()),
            vcs: vcs_for(entry.vcs_type),
            url: crate::registry::resolve_to_clone_info(&entry.url)
                .ok()
                .map(|info| info.url),
        });
    }
    repos.retain(|repo| views.is_checkout(&*repo.vcs, &repo.dir));
    Ok((project, repos))
}

fn repo_named(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    project: &ProjectName,
    operand: &RepoOperand,
) -> anyhow::Result<BackupRepo> {
    match operand {
        RepoOperand::Project(named) => {
            if named != project {
                return Err(crate::untokened!(
                    Owed,
                    "`{operand}` is the repo of project `{named}`, not of `{project}`; \
                 name this project's repo as `{}`",
                    RepoOperand::Project(project.clone())
                ));
            }
            Ok(BackupRepo {
                operand: operand.clone(),
                member: None,
                dir: project_dir(ctx.primary_path(), project),
                vcs: project_vcs(),
                url: None,
            })
        }
        RepoOperand::Member(path) => {
            let dir = ctx.primary_path().join(path.as_path());
            let declared = Manifest::from_path(
                &project_dir(ctx.primary_path(), project).join(Manifest::FILE_NAME),
            )
            .ok()
            .and_then(|manifest| manifest.get_entry(path).map(|entry| entry.vcs_type));
            let vcs_type = match declared {
                Some(vcs_type) => Some(vcs_type),
                None => crate::manifest::VcsType::opening(&dir)?,
            };
            let Some(vcs) = vcs_type
                .map(crate::vcs::vcs_for)
                .filter(|vcs| views.handle(vcs.as_ref(), &dir).is_ok())
            else {
                return Err(crate::untokened!(
                    Owed,
                    "`{operand}` is no repo in this weave; `rwv restore-point list` names the repos \
                 that hold restore points"
                ));
            };
            Ok(BackupRepo {
                operand: operand.clone(),
                member: Some(path.clone()),
                dir,
                vcs,
                url: None,
            })
        }
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct HeldCommitOutput {
    pub sha: CommitId,
    pub short: String,
    pub subject: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct RestorePointOutput {
    /// The name `rwv restore-point drop` takes.
    pub name: String,
    /// The commit the restore point holds.
    pub tip: CommitId,
    /// `rebased` for a branch a rebase rewrote; absent for any other.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mark: Option<RestorePointMark>,
    /// A branch reaches everything the restore point holds, so dropping it loses
    /// nothing.
    pub redundant: bool,
    /// The commits the restore point holds that no branch reaches, newest first.
    pub held: Vec<HeldCommitOutput>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct RepoRestorePointsOutput {
    /// The repo as `rwv restore-point drop` names it: its workspace-relative path, or
    /// `projects/<name>` for the project repo.
    pub path: String,
    pub restore_points: Vec<RestorePointOutput>,
}

/// The envelope `rwv restore-point list --json` prints.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RestorePointJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    /// Only repos that hold a restore point.
    pub repos: Vec<RepoRestorePointsOutput>,
}

fn output_of(listed: &ListedBackup) -> RestorePointOutput {
    RestorePointOutput {
        name: listed.backup.name.to_string(),
        tip: listed.backup.tip.id().clone(),
        mark: listed.backup.mark,
        redundant: listed.redundant(),
        held: listed
            .held
            .iter()
            .map(|c| HeldCommitOutput {
                sha: c.id.clone(),
                short: c.id.short().to_owned(),
                subject: c.subject.clone(),
            })
            .collect(),
    }
}

fn listing_error(repo: &BackupRepo, e: VcsError) -> anyhow::Error {
    anyhow::Error::new(e).context(format!(
        "{}: could not list its restore points",
        repo.operand
    ))
}

/// Every restore point the project's repos hold, as `rwv status` reports them: the
/// repos that hold one, with what each restore point holds.
pub(crate) fn held_by_project(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
) -> anyhow::Result<Vec<RepoRestorePointsOutput>> {
    let (_, repos) = repos_of_project(views, ctx)?;
    let mut held = Vec::new();
    for repo in &repos {
        let listed = views
            .listed_backups(repo.vcs.as_ref(), &repo.dir, RemoteTracking::Counted)
            .map_err(|e| listing_error(repo, e))?;
        if !listed.is_empty() {
            held.push(RepoRestorePointsOutput {
                path: repo.operand.to_string(),
                restore_points: listed.iter().map(output_of).collect(),
            });
        }
    }
    Ok(held)
}

/// `rwv restore-point list`: every restore point the project's repos hold.
pub fn run_list(ctx: &WorkspaceContext, output: OutputMode) -> anyhow::Result<()> {
    let views = &crate::views::Views::new();
    let (_, repos) = repos_of_project(views, ctx)?;
    let mut held: Vec<(String, Vec<ListedBackup>)> = Vec::new();
    for repo in &repos {
        let listed = views
            .listed_backups(repo.vcs.as_ref(), &repo.dir, RemoteTracking::Counted)
            .map_err(|e| listing_error(repo, e))?;
        if !listed.is_empty() {
            held.push((repo.operand.to_string(), listed));
        }
    }
    if output.is_json() {
        let envelope = RestorePointJsonOutput {
            schema_url: BACKUP_SCHEMA_URL.to_owned(),
            repos: held
                .iter()
                .map(|(path, listed)| RepoRestorePointsOutput {
                    path: path.clone(),
                    restore_points: listed.iter().map(output_of).collect(),
                })
                .collect(),
        };
        outln!("{}", serde_json::to_string_pretty(&envelope)?);
        return Ok(());
    }
    if held.is_empty() {
        outln!("no restore points");
        return Ok(());
    }
    for (path, listed) in &held {
        outln!("{path}");
        for entry in listed {
            outln!("  {}", backup_line(entry));
            for commit in entry.held.iter().take(LISTED_COMMITS_CAP) {
                outln!("    {} {}", commit.id.short(), commit.subject);
            }
            if entry.held.len() > LISTED_COMMITS_CAP {
                outln!(
                    "    ... and {} more (`rwv restore-point list --json` lists them all)",
                    entry.held.len() - LISTED_COMMITS_CAP
                );
            }
        }
    }
    Ok(())
}

fn backup_line(entry: &ListedBackup) -> String {
    let mut line = format!("{} -> {}", entry.backup.name, entry.backup.tip.id().short());
    if let Some(mark) = entry.backup.mark {
        line.push_str(&format!(" [{}]", crate::wire_token::wire_token(&mark)));
    }
    if entry.redundant() {
        line.push_str(" [redundant]");
    }
    line
}

/// Refuse to drop `dropping` from `repo` when that would leave a live pin
/// reached by no branch, remote-tracking branch or restore point, naming the locks.
fn apply_pin_rule(
    views: &crate::views::Views,
    repo: &BackupRepo,
    dropping: &[&Backup],
    pins: &BTreeMap<RepoPath, Vec<LivePin>>,
) -> anyhow::Result<Option<crate::diagnosis::Judged>> {
    let Some(member) = &repo.member else {
        return Ok(None);
    };
    let Some(live) = pins.get(member) else {
        return Ok(None);
    };
    let stranded =
        crate::pins::stranded_by_dropping(repo.vcs.as_ref(), views, &repo.dir, live, dropping)
            .with_context(|| format!("{}: could not judge the pin rule", repo.operand))?;
    if stranded.is_empty() {
        return Ok(None);
    }
    let listing: Vec<String> = stranded
        .iter()
        .map(|s| format!("{} is pinned by {}", s.commit.short(), s.held_by.join(", ")))
        .collect();
    Ok(Some(
        State::PinWouldBeUnreachable
            .of(&repo.operand)
            .listing(listing)
            .checkout(&repo.dir)
            .judge(repo.vcs.as_ref()),
    ))
}

/// A restore point a listing of `dir` read just now, as the witness a drop takes.
fn witness(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &std::path::Path,
    backup: &Backup,
) -> Result<BackupWitness, VcsError> {
    Ok(BackupWitness::listed(
        views.store_handle(vcs, dir)?.id().clone(),
        backup.clone(),
    ))
}

/// Drop `restore_point` of `dir` on the proof `prove` mints from its witness.
pub(crate) fn drop_proved(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &std::path::Path,
    backup: &Backup,
    prove: impl FnOnce(BackupWitness) -> Result<Result<DestroyProof, BackupKept>, VcsError>,
) -> Result<Result<(), BackupKept>, VcsError> {
    match prove(witness(vcs, views, dir, backup)?)? {
        Ok(proof) => {
            let effect = crate::vcs::destroy(vcs, proof)?;
            views.applied(vcs, dir, &effect)?;
            Ok(Ok(()))
        }
        Err(kept) => Ok(Err(kept)),
    }
}

/// What a checkout naming a restore point is doing with it, and the step that
/// frees it.
fn held_by(operand: &RepoOperand, name: &str, held: &BackupHeld) -> String {
    let at = held.by.display();
    match &held.state {
        HeldState::Interrupted(Operation::RestoreBackup) => format!(
            "a restore of restore point {name} was cut short in {at}; `rwv restore-point restore {operand} \
             {name}` there finishes it"
        ),
        HeldState::Interrupted(op) => format!(
            "{} was cut short in {at} and names restore point {name}; finish it, or walk away \
             from it with `rwv restore-point restore {operand} {name} --whole` there",
            crate::wire_token::wire_token(op)
        ),
        HeldState::Stopped(_) => format!(
            "a stop in {at} waits on restore point {name}; clear what it waits on and finish \
             it, or walk away from it with `rwv restore-point restore {operand} {name} --whole` there"
        ),
    }
}

fn kept_line(operand: &RepoOperand, name: &str, kept: &BackupKept) -> Option<String> {
    match kept {
        BackupKept::Held(held) => Some(held_by(operand, name, held)),
        BackupKept::SoleHome => Some(format!(
            "restore point {name} is the only home of versions rwv kept for you (see them with \
             `rwv restore-point show {operand} {name}`)"
        )),
        BackupKept::NotRedundant | BackupKept::NotRebased | BackupKept::Gone => None,
    }
}

fn drop_backups(repo: &BackupRepo, dropping: Vec<(&Backup, DestroyProof)>) -> anyhow::Result<()> {
    for (backup, proof) in dropping {
        crate::vcs::destroy(repo.vcs.as_ref(), proof)
            .with_context(|| format!("{}: could not drop {}", repo.operand, backup.name))?;
        outln!(
            "dropped {}: {} (held {})",
            repo.operand,
            backup.name,
            backup.tip.id().short()
        );
    }
    Ok(())
}

fn refuse_if_any(refusals: Vec<crate::diagnosis::Judged>) -> anyhow::Result<()> {
    let mut report = crate::diagnosis::Report::default();
    for judged in refusals {
        report.add(judged);
    }
    report.into_result()
}

/// The checkout of `operand` in the workspace the verb runs in, and its
/// view.
fn checkout_here(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    operand: &RepoOperand,
) -> anyhow::Result<(crate::vcs::Checkout, crate::vcs::CheckoutView)> {
    let (project, _) = find_project(ctx)?;
    let repo = repo_named(views, ctx, &project, operand)?;
    let dir = match operand {
        RepoOperand::Project(p) => project_dir(ctx.active_path(), p),
        RepoOperand::Member(path) => ctx.active_path().join(path.as_path()),
    };
    let checkout = views
        .handle(repo.vcs.as_ref(), &dir)
        .with_context(|| format!("{operand}: no checkout at {}", dir.display()))?;
    let view = (*views.checkout(repo.vcs.as_ref(), &dir)?).clone();
    Ok((checkout, view))
}

/// `rwv restore-point show <repo> <name> [-- <path>]`.
pub fn run_show(
    ctx: &WorkspaceContext,
    operand: &RepoOperand,
    names: &[String],
    version: Option<(String, crate::vcs::BackupVersion)>,
    history: bool,
    output: OutputMode,
) -> anyhow::Result<()> {
    if let ([_, _, ..], Some((path, _))) = (names, &version) {
        crate::refuse!(
            crate::refusal::RefusalKind::InapplicableFlag,
            "rwv restore-point show: a version of {path} is read from one restore point, and {} are named; \
             name one",
            names.len()
        );
    }
    let views = crate::views::Views::new();
    if let Some((path, version)) = version {
        let [name] = names else {
            unreachable!("one restore point is named for a version, as refused above")
        };
        return show_version(&views, ctx, operand, name, path, version);
    }
    let mut shown = Vec::new();
    for name in names {
        shown.push(if history {
            read_history(&views, ctx, operand, name)?
        } else {
            read_shown(&views, ctx, operand, name)?
        });
    }
    if output.is_json() {
        let envelope = RestorePointShowJsonOutput {
            schema_url: BACKUP_SHOW_SCHEMA_URL.to_owned(),
            path: operand.to_string(),
            restore_points: shown,
        };
        outln!("{}", serde_json::to_string_pretty(&envelope)?);
        return Ok(());
    }
    for (at, backup) in shown.iter().enumerate() {
        if names.len() > 1 {
            if at > 0 {
                outln!();
            }
            outln!("restore point {}:", backup.name);
        }
        print_shown(backup);
    }
    Ok(())
}

fn print_shown(backup: &ShownRestorePointOutput) {
    if !backup.history.is_empty() {
        outln!("restore point {} has held, newest first:", backup.name);
        for entry in &backup.history {
            outln!("  {}  {}  {}", entry.short, entry.at, entry.wrote);
        }
        return;
    }
    if backup.paths.is_empty() {
        outln!(
            "restore point {} holds nothing that differs from what stands",
            backup.name
        );
    }
    for p in &backup.paths {
        let how = match p.differs {
            DiffersOutput::Working => "the file differs",
            DiffersOutput::NextCommit => "the next-commit version differs",
            DiffersOutput::Both => "the file and the next-commit version differ",
            DiffersOutput::AbsentHere => "absent here",
            DiffersOutput::AbsentThere => "absent in the restore point",
        };
        let carried = if p.carried { " (carried)" } else { "" };
        outln!("{}  {how}{carried}", p.path);
    }
    if !backup.held.is_empty() {
        outln!("commits it holds that no branch reaches:");
        for commit in &backup.held {
            outln!("  {} {}", commit.short, commit.subject);
        }
    }
}

fn read_history(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    operand: &RepoOperand,
    name: &str,
) -> anyhow::Result<ShownRestorePointOutput> {
    use crate::vcs::{BackupRead, BackupReading};
    let (checkout, seen) = checkout_here(views, ctx, operand)?;
    let backup = crate::vcs::BackupName::new(name);
    let BackupReading::History(entries) =
        checkout.read_backup(&seen, &backup, BackupRead::History)?
    else {
        unreachable!("a history reads entries")
    };
    Ok(ShownRestorePointOutput {
        name: name.to_owned(),
        paths: Vec::new(),
        held: Vec::new(),
        history: entries
            .into_iter()
            .map(|entry| HistoryEntryOutput {
                sha: entry.tip.as_str().to_owned(),
                short: entry.tip.short().to_owned(),
                at: entry.at,
                wrote: entry.wrote,
            })
            .collect(),
    })
}

fn read_shown(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    operand: &RepoOperand,
    name: &str,
) -> anyhow::Result<ShownRestorePointOutput> {
    use crate::vcs::{BackupRead, BackupReading};
    let (checkout, seen) = checkout_here(views, ctx, operand)?;
    let backup = crate::vcs::BackupName::new(name);
    let BackupReading::Paths(paths) = checkout.read_backup(&seen, &backup, BackupRead::List)?
    else {
        unreachable!("a listing reads paths")
    };
    let (project, _) = find_project(ctx)?;
    let repo = repo_named(views, ctx, &project, operand)?;
    let held = views
        .listed_backups(
            repo.vcs.as_ref(),
            checkout.dir(),
            crate::vcs::RemoteTracking::Counted,
        )?
        .into_iter()
        .find(|listed| listed.backup.name == backup)
        .map(|listed| listed.held)
        .unwrap_or_default();
    Ok(ShownRestorePointOutput {
        name: name.to_owned(),
        paths: paths
            .into_iter()
            .map(|p| ShownPathOutput {
                path: p.path,
                differs: p.differs.into(),
                carried: p.planned_by_carry,
            })
            .collect(),
        held: held
            .iter()
            .map(|c| HeldCommitOutput {
                sha: c.id.clone(),
                short: c.id.short().to_owned(),
                subject: c.subject.clone(),
            })
            .collect(),
        history: Vec::new(),
    })
}

fn show_version(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    operand: &RepoOperand,
    name: &str,
    path: String,
    version: crate::vcs::BackupVersion,
) -> anyhow::Result<()> {
    use crate::vcs::{BackupRead, BackupReading};
    let (checkout, seen) = checkout_here(views, ctx, operand)?;
    let backup = crate::vcs::BackupName::new(name);
    let read = BackupRead::Version {
        path: path.clone(),
        version,
    };
    match checkout.read_backup(&seen, &backup, read)? {
        BackupReading::Bytes(Some(bytes)) => crate::stdout::write_bytes(&bytes)?,
        BackupReading::Bytes(None) => {
            return Err(crate::untokened!(
                Owed,
                "restore point {name} holds {path} as absent"
            ));
        }
        BackupReading::Paths(_) | BackupReading::History(_) => {
            unreachable!("a version reads bytes")
        }
    }
    Ok(())
}

/// `rwv restore-point restore <repo> <name> ...`.
pub fn run_restore(
    ctx: &WorkspaceContext,
    origin_dir: &std::path::Path,
    operand: &RepoOperand,
    name: &str,
    mut what: crate::vcs::BackupRestore,
    output: OutputMode,
) -> anyhow::Result<()> {
    let (checkout, seen) = checkout_here(&crate::views::Views::new(), ctx, operand)?;
    let seen = if seen.unanchored.is_empty() {
        seen
    } else {
        checkout.anchor_backups(&seen)?.0
    };
    let backup = crate::vcs::BackupName::new(name);
    let whole = matches!(what, crate::vcs::BackupRestore::Whole);
    let mut named = Vec::new();
    if let crate::vcs::BackupRestore::Paths {
        paths, typed_in, ..
    } = &mut what
    {
        named = paths.clone().unwrap_or_default();
        let [top, here] = [checkout.dir(), origin_dir].map(crate::path_spelling::CanonicalPath::of);
        let below = here.as_path().strip_prefix(top.as_path());
        let below = below.map(crate::path_spelling::weave_relative);
        *typed_in = below.ok().filter(|below| !below.is_empty());
    }
    if matches!(what, crate::vcs::BackupRestore::Paths { merge: false, .. }) {
        return restore::restore(ctx, operand, (&backup, &named), &what);
    }
    let restored = match checkout.restore_backup(&seen, &backup, what) {
        Ok(restored) => restored,
        Err(VcsError::Refused { refusal, .. }) => {
            return Err(restore_refused(
                operand,
                checkout.dir(),
                name,
                &refusal.why,
                seen.interrupted.as_ref(),
            ))
        }
        Err(e) => return Err(e.into()),
    };
    if output.is_json() {
        let envelope = RestorePointRestoreJsonOutput {
            schema_url: BACKUP_RESTORE_SCHEMA_URL.to_owned(),
            path: operand.to_string(),
            backup: name.to_owned(),
            kept: restored.kept.backup().name.to_string(),
            wrote: restored.wrote.clone(),
            left: restored
                .left
                .iter()
                .map(|(path, why)| LeftPathOutput {
                    path: path.clone(),
                    why: match why {
                        crate::vcs::LeftWhy::ChangedSince => LeftWhyOutput::ChangedSince,
                        crate::vcs::LeftWhy::NotCompared => LeftWhyOutput::NotCompared,
                        crate::vcs::LeftWhy::RepositoryThere => LeftWhyOutput::RepositoryThere,
                    },
                })
                .collect(),
            detached_at: whole.then(|| restored.view.on.commit().cloned()).flatten(),
        };
        outln!("{}", serde_json::to_string_pretty(&envelope)?);
        return Ok(());
    }
    outln!(
        "{operand}: what stood is kept as restore point {} (`rwv restore-point show {operand} {}`)",
        restored.kept.backup().name,
        restored.kept.backup().name
    );
    for path in &restored.wrote {
        outln!("restored {path}");
    }
    for (path, why) in &restored.left {
        match why {
            crate::vcs::LeftWhy::ChangedSince => outln!(
                "left {path}: it changed after the restore kept what stood; both versions are \
                 kept"
            ),
            crate::vcs::LeftWhy::NotCompared => outln!(
                "left {path}: the VCS does not compare this file with its entry, so its \
                 contents are not known to be kept"
            ),
            crate::vcs::LeftWhy::RepositoryThere => outln!(
                "left {path}: a repository of its own stands there; move it out of the way to \
                 have the file back"
            ),
        }
    }
    let left = restored.left.iter().map(|(path, _)| path);
    let told: Vec<&String> = restored.wrote.iter().chain(left).collect();
    for name in named {
        if !told.iter().any(|path| name.covers(path)) {
            outln!("nothing to restore at {name}: it stands as this restore would leave it");
        }
    }
    if let Some(renamed) = &restored.taken_back {
        outln!(
            "{operand}: every edit restore point {name} set aside is back in the checkout; the \
             restore point stays, renamed {renamed}, and no longer counts as the only home of \
             what it holds"
        );
    }
    if whole {
        if let Some(at) = restored.view.on.commit() {
            outln!(
                "{operand}: stands detached at {}, where restore point {name} was taken",
                at.short()
            );
        }
    }
    Ok(())
}

fn restore_refused(
    operand: &RepoOperand,
    dir: &std::path::Path,
    name: &str,
    why: &crate::vcs::Why,
    interrupted: Option<&crate::vcs::Interrupted>,
) -> anyhow::Error {
    use crate::vcs::Why;
    match why {
        Why::Busy(by) => crate::refusal::refusal(
            crate::refusal::RefusalKind::CheckoutBusy,
            format!("{operand}: {}", crate::check::busy_by_text(dir, by)),
        ),
        Why::EditsHeld(held) => {
            let paths: Vec<&str> = held.iter().map(|h| h.path.as_str()).collect();
            crate::untokened!(
                Owed,
                "{operand}: {} stands conflicted; resolve it first, or name it with --resolve \
                 to replace the conflict (a merge restores only once it is resolved)",
                paths.join(", ")
            )
        }
        Why::Interrupted => {
            let finish = match interrupted.and_then(|i| i.restoring.as_ref()) {
                Some(restoring) => format!(
                    "a restore of restore point {restoring} was cut short in this checkout; \
                     `rwv restore-point restore {operand} {restoring}` finishes it, before any other \
                     restore point is restored here"
                ),
                None => format!(
                    "an operation was cut short in this checkout; finish it first, or walk away \
                     from it with `{}`",
                    crate::workspace::spelled_here(format!(
                        "rwv restore-point restore {operand} <its restore point> --whole"
                    ))
                ),
            };
            crate::untokened!(Owed, "{operand}: {finish}")
        }
        Why::Stopped => crate::untokened!(
            Owed,
            "{operand}: an operation stopped in this checkout; finish or cancel it first (a \
             `--whole` of restore point {name} is refused too while a stop waits on what stands)"
        ),
        Why::Unsupported => crate::untokened!(
            Owed,
            "{operand}: restore point {name} was taken before the first commit, or is not a carry's \
             restore point; that restore needs a commit it stood on"
        ),
        other => crate::untokened!(
            Owed,
            "{operand}: restore of restore point {name} refused: {other:?}"
        ),
    }
}

/// Which restore points of a repo `rwv restore-point drop` drops.
pub enum Dropping {
    Named(Vec<String>),
    All,
}

/// `rwv restore-point drop <repo> <name>...` and `rwv restore-point drop <repo> --all`.
/// A restore point a checkout names is never dropped; one that is the only home of
/// a version rwv kept is dropped only under `kept_versions`.
pub fn run_drop(
    ctx: &WorkspaceContext,
    repo: &RepoOperand,
    dropping: &Dropping,
    kept_versions: Option<DroppingKeptVersionsConsent>,
) -> anyhow::Result<()> {
    let views = &crate::views::Views::new();
    let (project, _) = repos_of_project(views, ctx)?;
    let target = repo_named(views, ctx, &project, repo)?;
    let listed = views
        .listed_backups(target.vcs.as_ref(), &target.dir, RemoteTracking::Counted)
        .map_err(|e| listing_error(&target, e))?;
    let chosen: Vec<&Backup> = match dropping {
        Dropping::All => listed.iter().map(|l| &l.backup).collect(),
        Dropping::Named(names) => {
            let mut chosen = Vec::new();
            for name in names {
                match listed.iter().find(|l| l.backup.name.as_str() == name) {
                    Some(l) => chosen.push(&l.backup),
                    None => eprintln!(
                        "{}: no restore point named {name}; already dropped, or not a name \
                     `rwv restore-point list` shows",
                        target.operand
                    ),
                }
            }
            chosen
        }
    };
    if chosen.is_empty() {
        return Ok(());
    }
    let mut proved = Vec::new();
    let mut refused = Vec::new();
    for backup in &chosen {
        let w = witness(target.vcs.as_ref(), views, &target.dir, backup)?;
        match DestroyProof::named_backup(target.vcs.as_ref(), &target.dir, w, kept_versions)? {
            Ok(proof) => proved.push((*backup, proof)),
            Err(kept) => refused.extend(kept_line(&target.operand, backup.name.as_str(), &kept)),
        }
    }
    if !refused.is_empty() {
        let sole = chosen.len() > proved.len() && kept_versions.is_none();
        return Err(crate::untokened!(
            Owed,
            "{}: dropped nothing:\n  {}{}",
            target.operand,
            refused.join("\n  "),
            if sole {
                "\na restore point that is the only home of kept versions drops only under \
                 --dropping-kept-versions"
            } else {
                ""
            }
        ));
    }
    let pins = live_pins(views, ctx.primary_path())?;
    let refusal = apply_pin_rule(views, &target, &chosen, &pins)?;
    refuse_if_any(refusal.into_iter().collect())?;
    drop_backups(&target, proved)
}

/// `rwv restore-point prune`: after a pruning fetch, every redundant restore point of every
/// repo.
pub fn run_prune(ctx: &WorkspaceContext) -> anyhow::Result<()> {
    let views = &crate::views::Views::new();
    let (_, repos) = repos_of_project(views, ctx)?;
    let mut judged: Vec<(&BackupRepo, Vec<ListedBackup>, RemoteTracking)> = Vec::new();
    let mut taken = crate::diagnosis::Report::default();
    let mut planned = Vec::with_capacity(repos.len());
    for repo in &repos {
        let Some(url) = &repo.url else {
            planned.push(None);
            continue;
        };
        match crate::url_remote::find(
            repo.vcs.as_ref(),
            views,
            &repo.operand,
            "restore-point prune",
            &repo.dir,
            url,
        )?
        .plan()
        {
            Ok(plan) => planned.push(plan.add),
            Err(judged) => {
                taken.add(*judged);
                planned.push(None);
            }
        }
    }
    taken.into_result()?;
    for (repo, add) in repos.iter().zip(&planned) {
        let unconfirmed =
            crate::fetch::pruning_fetch(repo.vcs.as_ref(), views, &repo.dir, add.as_ref())
                .with_context(|| format!("{}: the pruning fetch failed", repo.operand))?
                .fetch
                .unconfirmed;
        for remote in &unconfirmed {
            eprintln!(
                "{}: remote {} unconfirmed ({}); its remote-tracking branches do not count \
                 toward a restore point being redundant",
                repo.operand, remote.remote, remote.cause
            );
        }
        let counted = if unconfirmed.is_empty() {
            RemoteTracking::Counted
        } else {
            RemoteTracking::Ignored
        };
        let redundant: Vec<ListedBackup> = views
            .listed_backups(repo.vcs.as_ref(), &repo.dir, counted)
            .map_err(|e| listing_error(repo, e))?
            .into_iter()
            .filter(ListedBackup::redundant)
            .collect();
        if !redundant.is_empty() {
            judged.push((repo, redundant, counted));
        }
    }
    if judged.is_empty() {
        outln!("nothing to prune");
        return Ok(());
    }
    let mut proved: Vec<(&BackupRepo, Vec<(&Backup, DestroyProof)>)> = Vec::new();
    for (repo, redundant, counted) in &judged {
        let mut dropping = Vec::new();
        for listed in redundant {
            let w = witness(repo.vcs.as_ref(), views, &repo.dir, &listed.backup)?;
            match DestroyProof::redundant_backup(
                repo.vcs.as_ref(),
                &repo.dir,
                &*views.store(repo.vcs.as_ref(), &repo.dir)?,
                w,
                *counted,
            )? {
                Ok(proof) => dropping.push((&listed.backup, proof)),
                Err(kept) => {
                    if let Some(line) = kept_line(&repo.operand, listed.backup.name.as_str(), &kept)
                    {
                        outln!("kept {}: {line}", repo.operand);
                    }
                }
            }
        }
        if !dropping.is_empty() {
            proved.push((repo, dropping));
        }
    }
    let pins = live_pins(views, ctx.primary_path())?;
    let mut refusals = Vec::new();
    for (repo, dropping) in &proved {
        let backups: Vec<&Backup> = dropping.iter().map(|(b, _)| *b).collect();
        refusals.extend(apply_pin_rule(views, repo, &backups, &pins)?);
    }
    refuse_if_any(refusals)?;
    for (repo, dropping) in proved {
        drop_backups(repo, dropping)?;
    }
    Ok(())
}

/// Whether `branch` is published: its push target holds a remote-tracking
/// copy of its name, as last fetched, whether or not it takes in from it.
pub(crate) fn published(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &std::path::Path,
    branch: &crate::vcs::RawRefName,
) -> bool {
    let upstream = views
        .store(vcs, dir)
        .map(|view| view.takes_in_from(branch).cloned())
        .ok()
        .flatten();
    let Ok(Some(target)) = views
        .store(vcs, dir)
        .map(|view| view.push_target(branch, upstream.as_ref().map(|u| &u.remote)))
    else {
        return false;
    };
    views
        .store(vcs, dir)
        .map(|view| view.copies_of(branch))
        .is_ok_and(|copies| copies.iter().any(|copy| copy.remote == target))
}

/// Keep `head`, the tip of `branch` a rebase is about to rewrite, as a
/// `rebased` restore point. One of an unpublished branch goes when the op
/// completes; one of a published branch stays until the republish replaces
/// its push branch. Either goes with an abort, which puts the branch back at
/// the tip it holds.
pub(crate) fn keep_rebased(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &std::path::Path,
    branch: &crate::vcs::RawRefName,
    head: &crate::vcs::ResolvedRevisionId,
) -> anyhow::Result<String> {
    let kept = views.store_write(vcs, dir, |store, _| {
        store.keep(
            &crate::vcs::BackupSource::Branch(branch.clone()),
            head.id(),
            Some(RestorePointMark::Rebased),
        )
    })?;
    Ok(kept.backup().name.as_str().to_owned())
}

/// The checkout of `repo` under `root` that `record`'s op works in, and its
/// backend; `None` for a member whose backend the op did not journal.
fn op_checkout(
    record: &crate::op_state::OwnerRecord,
    root: &std::path::Path,
    repo: &crate::manifest::RepoKey,
) -> Option<(std::path::PathBuf, Box<dyn crate::vcs::Vcs>)> {
    match repo {
        crate::manifest::RepoKey::Project => Some((
            project_dir(root, &record.project),
            crate::vcs::project_vcs(),
        )),
        crate::manifest::RepoKey::Member(path) => {
            Some((root.join(path.as_path()), record.backend(repo).ok()?))
        }
    }
}

/// The restore point of `branch`'s tip `tip` marked `mark` that `dir`'s store holds.
fn kept_at(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    dir: &std::path::Path,
    branch: &str,
    tip: &crate::vcs::CommitId,
    mark: Option<RestorePointMark>,
) -> Option<String> {
    let source = crate::vcs::BackupSource::Branch(crate::vcs::RawRefName::new(branch));
    views.store(vcs, dir).ok().and_then(|view| {
        view.kept
            .backups
            .iter()
            .find(|b| b.mark == mark && b.source == source && b.tip.id() == tip)
            .map(|b| b.name.as_str().to_owned())
    })
}

/// What each replay `record`'s op journaled moved, as reported, in the order
/// journaled: a branch rebased, its tip kept in a `rebased` restore point, or one
/// that followed its receiving branch, its tip kept in a restore point of its own.
/// A replay whose restore point the store does not hold has moved nothing yet.
pub(crate) fn replays_reported(
    views: &crate::views::Views,
    record: &crate::op_state::OwnerRecord,
    root: &std::path::Path,
) -> Vec<crate::op_state::LandingReport> {
    use crate::op_state::{Intent, LandingReport};
    let Some(take_in) = &record.take_in else {
        return Vec::new();
    };
    let mut reported: Vec<LandingReport> = Vec::new();
    for step in take_in.steps() {
        let Intent::Replay(r) = &step.intent else {
            continue;
        };
        let Some((dir, vcs)) = op_checkout(record, root, &r.repo) else {
            continue;
        };
        let follows = r.base == r.from && r.from != r.onto;
        let mark = (!follows).then_some(RestorePointMark::Rebased);
        let Some(backup) = kept_at(vcs.as_ref(), views, &dir, &r.branch, &r.from, mark) else {
            continue;
        };
        let report = match follows {
            true => LandingReport::Followed {
                repo: r.repo.clone(),
                to: r.onto.clone(),
                was: r.from.clone(),
                backup,
            },
            false => LandingReport::Rebased {
                repo: r.repo.clone(),
                was: r.from.clone(),
                backup,
            },
        };
        if !reported.contains(&report) {
            reported.push(report);
        }
        reported.extend(taken_kept(views, record, take_in, r, &dir, vcs.as_ref()));
    }
    reported
}

/// What the replay `r` left behind of each branch stated landed, whose
/// commits its restore point alone holds.
fn taken_kept(
    views: &crate::views::Views,
    record: &crate::op_state::OwnerRecord,
    take_in: &crate::op_state::TakeInRecord,
    r: &crate::op_state::Rebasing,
    dir: &std::path::Path,
    vcs: &dyn crate::vcs::Vcs,
) -> Vec<crate::op_state::LandingReport> {
    let Some(recorded) = &take_in.one_run else {
        return Vec::new();
    };
    let Some(backup) = kept_at(vcs, views, dir, &r.branch, &r.from, None) else {
        return Vec::new();
    };
    let key = crate::alignment::took_in_key(&r.repo, &record.project);
    recorded
        .left_behind_as_landed(&key, vcs, views, dir, &r.from, &r.onto)
        .unwrap_or_default()
        .into_iter()
        .map(|taken| crate::op_state::LandingReport::TakenKept {
            repo: r.repo.clone(),
            taken,
            was: r.from.clone(),
            backup: backup.clone(),
        })
        .collect()
}

/// The `rebased` restore points `record`'s op kept, one of each branch a step of
/// it replays or carries at the tip the step replays from, read from the
/// stores of `root`'s checkouts. One outlives the op where its branch is
/// published, where its carry composed fewer commits than it held, or where
/// a `--take-as-finished` continue took a result no record accounts for.
pub(crate) fn made_by(
    views: &crate::views::Views,
    record: &crate::op_state::OwnerRecord,
    root: &std::path::Path,
) -> Vec<crate::op_state::KeptBackup> {
    use crate::op_state::Intent;
    let Some(take_in) = &record.take_in else {
        return Vec::new();
    };
    let mut made: Vec<crate::op_state::KeptBackup> = Vec::new();
    let composed = crate::take_in::composed_carries(views, record, root);
    for step in take_in.steps() {
        let (repo, branch, from, carry) = match &step.intent {
            Intent::Replay(r) => (&r.repo, &r.branch, &r.from, None),
            Intent::Carry(c) => (&c.repo, &c.branch, &c.from, Some(c)),
            _ => continue,
        };
        let Some((dir, vcs)) = op_checkout(record, root, repo) else {
            continue;
        };
        let branch = crate::vcs::RawRefName::new(branch.clone());
        let Some(name) = kept_at(
            vcs.as_ref(),
            views,
            &dir,
            branch.as_str(),
            from,
            Some(RestorePointMark::Rebased),
        ) else {
            continue;
        };
        if made.iter().any(|m| &m.repo == repo && m.name == name) {
            continue;
        }
        let dropped_a_commit = carry.is_some_and(|c| {
            composed
                .iter()
                .find(|composed| composed.step == step.key(&record.id))
                .and_then(|composed| {
                    let store = views.store_handle(&*vcs, &dir).ok()?;
                    let history = store.history();
                    let now = history
                        .commits(&crate::vcs::Range::beyond(&composed.tip, &c.onto))
                        .ok()?
                        .len();
                    let was = history
                        .commits(&crate::vcs::Range::beyond(&c.from, &c.base))
                        .ok()?
                        .len();
                    Some(now < was)
                })
                .unwrap_or(false)
        });
        made.push(crate::op_state::KeptBackup {
            repo: repo.clone(),
            name,
            outlives_op: dropped_a_commit
                || take_in.taken_as_finished.contains_key(repo)
                || published(vcs.as_ref(), views, &dir, &branch),
        });
    }
    made
}

/// Name what the replays of `op` left out and no commit they took in makes, and
/// keep it in a restore point that outlives the op and the branch.
pub(crate) fn keep_left_out(
    views: &Views,
    op: &OwnerRecord,
    root: &Path,
    is_continued: bool,
) -> anyhow::Result<()> {
    use crate::feature_sync::patch_equivalents as twins;
    use crate::manifest::{LockFile, RepoKey};
    use crate::vcs::{spelled_in, Action, BackupSource, CommitInfo, Range, RawRefName};
    let target = op.target.as_ref().map_or(root, |target| target.as_path());
    for crate::op_state::Keyed { intent: r, key } in op.keyed_rebases() {
        let is_carried_past_its_base = r.base != r.onto;
        if !is_continued && !is_carried_past_its_base {
            continue;
        }
        let Some((dir, vcs)) = op_checkout(op, root, &r.repo) else {
            continue;
        };
        let vcs = vcs.as_ref();
        let Some(done) = crate::take_in::integrated(vcs, views, &dir, &key)
            .ok()
            .flatten()
        else {
            continue;
        };
        let store = views.store_handle(vcs, &dir)?;
        let history = store.history();
        let dropped = done.rewrites.map.iter().filter(|(_, now)| now.is_none());
        let mut left: Vec<_> = dropped
            .filter_map(|(id, _)| history.commit(id).ok()?)
            .collect();
        let at_a_stop: Vec<_> = left.iter().map(|c| c.id.clone()).collect();
        if is_carried_past_its_base {
            let below = history.commits(&Range::beyond(&r.base, &r.onto))?;
            left.extend(below.into_iter().rev().filter(|c| c.parents.len() == 1));
        }
        if left.is_empty() {
            continue;
        }
        let there = twins(vcs, views, &dir, &r.from, &r.onto).map_or(vec![], |found| found.matched);
        let mut of_onto = history.commits(&Range::beyond(&r.onto, &r.from))?;
        of_onto.retain(|c| !there.iter().any(|(_, twin)| *twin == c.id));
        let paths = |commit: &CommitInfo| {
            let parent = commit.parents.first();
            parent.and_then(|p| history.changed_paths(p, &commit.id).ok())
        };
        let all: Vec<_> = left.iter().filter_map(paths).flatten().collect();
        let mut derived = history.derived_among(&all, &r.onto)?;
        if r.repo == RepoKey::Project {
            derived.insert(LockFile::FILE_NAME.to_owned());
        }
        left.retain(|commit| {
            let is_namesake =
                |c: &CommitInfo| (&c.authored, &c.summary) == (&commit.authored, &commit.summary);
            let mut takes_namesake = || {
                of_onto
                    .iter()
                    .position(is_namesake)
                    .map(|at| of_onto.remove(at))
            };
            let is_there = there.iter().any(|(id, _)| *id == commit.id)
                || (!at_a_stop.contains(&commit.id) && takes_namesake().is_some());
            !is_there && !paths(commit).is_some_and(|p| p.iter().all(|p| derived.contains(p)))
        });
        if left.is_empty() {
            continue;
        }
        let branch = BackupSource::Branch(RawRefName::new(&r.branch));
        let kept = views.store_write(vcs, &dir, |store, _| store.keep(&branch, &r.from, None));
        let kept = kept.context(
            "the operation did its work, but could not keep a commit its rebase left out; once it \
             can, `--continue` ends the operation",
        )?;
        let named = left
            .iter()
            .map(|c| format!("{} {:?}", c.id.short(), c.summary));
        let named: Vec<_> = named.collect();
        let ids: Vec<_> = left.iter().map(|c| c.id.as_str()).collect();
        let at = op_checkout(op, target, &r.repo).map_or(dir.clone(), |(at, _)| at);
        let (of_merges, into) = (false, None);
        let copy = Action::CopyCommits {
            ids: "<ids>",
            of_merges,
            into,
        };
        eprintln!(
            "rwv: {}: the rebase left out {}, and no commit here makes the same change by itself, \
             though one made of several may; restore point {} keeps it, and this brings it back: {}",
            RepoOperand::of(&r.repo, &op.project),
            named.join(", "),
            kept.backup().name,
            spelled_in(vcs, copy, &at).replace("<ids>", &ids.join(" ")),
        );
    }
    Ok(())
}

/// Drop `rebased` restore points an op journaled, once nothing needs them: its
/// rebased commits hold their work, or an abort put the branch back at their
/// tip. One whose drop would leave a live pin reached by nothing stays,
/// reported, and so does every one while the live locks cannot be read.
pub(crate) fn drop_rebased<'a>(
    views: &crate::views::Views,
    primary: &std::path::Path,
    root: &std::path::Path,
    project: &ProjectName,
    backends: &std::collections::BTreeMap<crate::manifest::RepoKey, crate::manifest::VcsType>,
    kept: impl Iterator<Item = &'a crate::op_state::KeptBackup>,
) {
    let kept: Vec<_> = kept.collect();
    if kept.is_empty() {
        return;
    }
    let live = match crate::pins::live_pins_sharing(views, primary, root, project) {
        Ok(live) => live,
        Err(e) => {
            for one in &kept {
                eprintln!(
                    "rwv: kept the rebased restore point {}: could not read the live locks: {e:#}",
                    one.name
                );
            }
            return;
        }
    };
    for one in kept {
        let (dir, vcs, member) = match &one.repo {
            crate::manifest::RepoKey::Project => (project_dir(root, project), project_vcs(), None),
            crate::manifest::RepoKey::Member(path) => {
                let Some(vcs_type) = backends.get(&one.repo) else {
                    eprintln!(
                        "rwv: kept the rebased restore point {}: the op journaled no backend for {path}",
                        one.name
                    );
                    continue;
                };
                (
                    root.join(path.as_path()),
                    crate::vcs::vcs_for(*vcs_type),
                    Some(path),
                )
            }
        };
        let Ok(listed) = views.listed_backups(&*vcs, &dir, RemoteTracking::Counted) else {
            eprintln!(
                "rwv: kept the rebased restore point {}: {} could not be read",
                one.name,
                dir.display()
            );
            continue;
        };
        let Some(found) = listed
            .iter()
            .find(|l| l.backup.name.as_str() == one.name)
            .map(|l| l.backup.clone())
        else {
            continue;
        };
        let held = member
            .and_then(|m| live.get(m))
            .map(Vec::as_slice)
            .unwrap_or_default();
        match crate::pins::stranded_by_dropping(vcs.as_ref(), views, &dir, held, &[&found]) {
            Ok(stranded) if stranded.is_empty() => {
                match drop_proved(vcs.as_ref(), views, &dir, &found, |w| {
                    DestroyProof::spent_rebased_backup(vcs.as_ref(), &dir, w)
                }) {
                    Ok(Ok(())) => {}
                    Ok(Err(kept)) => {
                        eprintln!(
                            "rwv: kept the rebased restore point {}: {kept:?}",
                            found.name
                        )
                    }
                    Err(e) => eprintln!(
                        "rwv: could not drop the rebased restore point {}: {e:#}",
                        found.name
                    ),
                }
            }
            Ok(_) => eprintln!(
                "rwv: kept the rebased restore point {}: a live lock pins a commit only it reaches",
                found.name
            ),
            Err(e) => eprintln!(
                "rwv: kept the rebased restore point {}: could not judge the pin rule: {e:#}",
                found.name
            ),
        }
    }
}

fn rebased_of(backup: &Backup, branch: &crate::vcs::RawRefName, tip: &CommitId) -> bool {
    backup.mark == Some(RestorePointMark::Rebased)
        && backup.source == crate::vcs::BackupSource::Branch(branch.clone())
        && backup.tip.id() == tip
}

/// Drop `branch`'s `rebased` restore point of `dir` holding `replaced`, the push
/// branch tip a republish just replaced: the rebased commits now on the
/// remote hold its work.
pub(crate) fn drop_republished(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &std::path::Path,
    branch: &crate::vcs::RawRefName,
    replaced: &CommitId,
) {
    let Ok(listed) = views.listed_backups(vcs, dir, RemoteTracking::Counted) else {
        return;
    };
    for entry in listed {
        let backup = entry.backup;
        if rebased_of(&backup, branch, replaced) {
            match drop_proved(vcs, views, dir, &backup, |w| {
                DestroyProof::spent_rebased_backup(vcs, dir, w)
            }) {
                Ok(Ok(())) => eprintln!(
                    "dropped the rebased restore point {} (held {}): the republish replaced it",
                    backup.name,
                    replaced.short()
                ),
                Ok(Err(kept)) => {
                    eprintln!(
                        "rwv: kept the rebased restore point {}: {kept:?}",
                        backup.name
                    )
                }
                Err(e) => eprintln!(
                    "rwv: could not drop the rebased restore point {}: {e:#}",
                    backup.name
                ),
            }
        }
    }
}

/// Drop every `rebased` restore point of `branch` in `dir`, for a branch that is
/// gone or whose push branch an overwrite replaced: no republish recovery can
/// use them. One whose drop would leave a live pin in `held` reached by
/// nothing stays, reported.
pub(crate) fn drop_rebased_of_branch(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &std::path::Path,
    branch: &crate::vcs::RawRefName,
    held: &[crate::pins::LivePin],
) {
    let Ok(listed) = views.listed_backups(vcs, dir, RemoteTracking::Counted) else {
        return;
    };
    for entry in listed {
        let backup = entry.backup;
        let rebased_of_branch = backup.mark == Some(RestorePointMark::Rebased)
            && backup.source == crate::vcs::BackupSource::Branch(branch.clone());
        if !rebased_of_branch {
            continue;
        }
        match crate::pins::stranded_by_dropping(vcs, views, dir, held, &[&backup]) {
            Ok(stranded) if stranded.is_empty() => {
                match drop_proved(vcs, views, dir, &backup, |w| {
                    DestroyProof::spent_rebased_backup(vcs, dir, w)
                }) {
                    Ok(Ok(())) => eprintln!(
                        "dropped the rebased restore point {} (held {}): no republish can use it",
                        backup.name,
                        backup.tip.id().short()
                    ),
                    Ok(Err(kept)) => {
                        eprintln!(
                            "rwv: kept the rebased restore point {}: {kept:?}",
                            backup.name
                        )
                    }
                    Err(e) => eprintln!(
                        "rwv: could not drop the rebased restore point {}: {e:#}",
                        backup.name
                    ),
                }
            }
            Ok(_) => eprintln!(
                "rwv: kept the rebased restore point {}: a live lock pins a commit only it reaches",
                backup.name
            ),
            Err(e) => eprintln!(
                "rwv: kept the rebased restore point {}: could not judge the pin rule: {e:#}",
                backup.name
            ),
        }
    }
}

/// Whether a `rebased` restore point of `branch` in `dir` holds `push_tip`, the push
/// branch's tip: where one does, rwv's own rebase rewrote what was published,
/// and the republish recovery applies.
pub(crate) fn rebased_holding(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &std::path::Path,
    branch: &crate::vcs::RawRefName,
    push_tip: &CommitId,
) -> bool {
    views
        .listed_backups(vcs, dir, RemoteTracking::Counted)
        .is_ok_and(|listed| {
            listed
                .iter()
                .any(|l| rebased_of(&l.backup, branch, push_tip))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &std::path::Path, args: &[&str]) {
        let out = crate::test_env::command("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn a_branch_pushed_raw_with_no_upstream_is_published() {
        let tmp = crate::tempdir().unwrap();
        let (remote, repo) = (tmp.path().join("remote.git"), tmp.path().join("repo"));
        std::fs::create_dir_all(&remote).unwrap();
        git(&remote, &["init", "--bare", "-b", "main"]);
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-b", "main"]);
        for (key, value) in [
            ("user.email", "t@t"),
            ("user.name", "T"),
            ("remote.pushDefault", "origin"),
        ] {
            git(&repo, &["config", key, value]);
        }
        git(
            &repo,
            &["remote", "add", "origin", &remote.display().to_string()],
        );
        git(&repo, &["commit", "--allow-empty", "-m", "one"]);
        git(&repo, &["checkout", "-b", "feat"]);
        git(&repo, &["commit", "--allow-empty", "-m", "two"]);
        let vcs = crate::git::git_vcs();
        let feat = crate::vcs::RawRefName::new("feat");
        assert!(!published(
            vcs.as_ref(),
            &crate::views::Views::new(),
            &repo,
            &feat
        ));

        git(&repo, &["push", "origin", "feat"]);

        assert!(crate::views::Views::new()
            .store(vcs.as_ref(), &repo)
            .map(|view| view.takes_in_from(&feat).cloned())
            .unwrap()
            .is_none());
        assert!(published(
            vcs.as_ref(),
            &crate::views::Views::new(),
            &repo,
            &feat
        ));
    }

    fn init(dir: &std::path::Path) {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["config", "user.email", "t@t"]);
        git(dir, &["config", "user.name", "T"]);
    }

    fn lock_pinning(proj: &std::path::Path, commit: &CommitId) {
        std::fs::write(
            proj.join("rwv.lock"),
            format!(
                r#"{{"repositories":{{"app":{{"type":"git","url":"file:///app","version":"{commit}"}}}}}}"#
            ),
        )
        .unwrap();
        git(proj, &["add", "rwv.lock"]);
        git(proj, &["commit", "-q", "-m", "lock"]);
    }

    fn rebased_backups(vcs: &dyn Vcs, app: &std::path::Path) -> Vec<String> {
        crate::views::Views::new()
            .listed_backups(vcs, app, RemoteTracking::Counted)
            .unwrap()
            .into_iter()
            .filter(|l| l.backup.mark == Some(RestorePointMark::Rebased))
            .map(|l| l.backup.name.as_str().to_owned())
            .collect()
    }

    #[test]
    fn a_rebased_backup_holding_the_only_way_to_a_live_pin_is_kept_by_both_drops() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let (app, proj) = (root.join("app"), root.join("projects").join("proj"));
        init(&app);
        git(&app, &["commit", "-q", "--allow-empty", "-m", "base"]);
        git(&app, &["checkout", "-q", "-b", "feat"]);
        git(&app, &["commit", "-q", "--allow-empty", "-m", "old"]);
        let vcs = crate::git::git_vcs();
        let feat = crate::vcs::RawRefName::new("feat");
        let old = crate::views::Views::new().head(&*vcs, &app).unwrap();
        let backup_old = || {
            vcs.open_store(&app)
                .unwrap()
                .keep(
                    &crate::vcs::BackupSource::Branch(feat.clone()),
                    old.id(),
                    Some(RestorePointMark::Rebased),
                )
                .unwrap()
                .0
                .backup()
                .name
                .as_str()
                .to_owned()
        };
        let name = backup_old();
        git(
            &app,
            &["commit", "-q", "--amend", "--allow-empty", "-m", "new"],
        );
        let new = crate::views::Views::new().head(&*vcs, &app).unwrap();
        init(&proj);
        std::fs::write(proj.join("rwv.toml"), "").unwrap();
        git(&proj, &["add", "rwv.toml"]);
        lock_pinning(&proj, old.id());
        let project = ProjectName::new("proj").unwrap();
        let backends = std::collections::BTreeMap::from([(
            crate::manifest::RepoKey::Member(RepoPath::new("app").unwrap()),
            crate::manifest::VcsType::Git,
        )]);
        let kept = crate::op_state::KeptBackup {
            repo: crate::manifest::RepoKey::Member(RepoPath::new("app").unwrap()),
            name: name.clone(),
            outlives_op: false,
        };
        let app_pins = |root: &std::path::Path| {
            live_pins(&crate::views::Views::new(), root)
                .unwrap()
                .remove(&RepoPath::new("app").unwrap())
                .unwrap_or_default()
        };

        drop_rebased(
            &crate::views::Views::new(),
            root,
            root,
            &project,
            &backends,
            std::iter::once(&kept),
        );
        assert_eq!(rebased_backups(vcs.as_ref(), &app), vec![name.clone()]);
        drop_rebased_of_branch(
            vcs.as_ref(),
            &crate::views::Views::new(),
            &app,
            &feat,
            &app_pins(root),
        );
        assert_eq!(rebased_backups(vcs.as_ref(), &app), vec![name.clone()]);

        lock_pinning(&proj, new.id());
        drop_rebased(
            &crate::views::Views::new(),
            root,
            root,
            &project,
            &backends,
            std::iter::once(&kept),
        );
        assert!(rebased_backups(vcs.as_ref(), &app).is_empty());
        backup_old();
        drop_rebased_of_branch(
            vcs.as_ref(),
            &crate::views::Views::new(),
            &app,
            &feat,
            &app_pins(root),
        );
        assert!(rebased_backups(vcs.as_ref(), &app).is_empty());
    }
}
