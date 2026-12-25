//! `rwv leave`: repositories stop being rwv's and stay whole for whoever goes
//! on in them without it.
//!
//! Each step is finished in every repository before the next begins, and
//! nothing is removed before all of them hold everything on their own. No step
//! is recorded: each reads where things stand, so a run a kill cut short is
//! finished by running it again.

use crate::git::{RWV_MERGE_DRIVER_COMMAND, RWV_MERGE_DRIVER_CONFIG_KEY};
use crate::manifest::{Manifest, RepoOperand};
use crate::parallel::OutputMode;
use crate::path_spelling::{CanonicalPath, WirePath};
use crate::refusal::RefusalKind;
use crate::vcs::{
    InConflict, LeaveBlock, LeaveHeld, LeaveJudged, Leaving, Stays, UnfinishedVerb, Vcs,
};
use crate::workspace::{project_dir, WorkspaceContext};
use anyhow::Context;
use schemars::JsonSchema;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const VERB: &str = "leave";

/// The settings rwv makes in a project repo's own configuration, each with
/// the value it writes, this release's and the one before it.
const LOCK_DRIVER_SETTINGS: [(&str, &str); 4] = [
    (RWV_MERGE_DRIVER_CONFIG_KEY, RWV_MERGE_DRIVER_COMMAND),
    (
        crate::git::RWV_MERGE_DRIVER_NAME_KEY,
        crate::git::RWV_MERGE_DRIVER_NAME_DESC,
    ),
    ("merge.rwv-ours.driver", "true"),
    (
        "merge.rwv-ours.name",
        "keep ours during replay (rwv replay-exclusion)",
    ),
];

pub const LEAVE_SCHEMA_URL: &str = crate::schema_url::schema_url!("leave");

/// The envelope `rwv leave --json` prints once every repository is left.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LeaveJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    /// The repositories left, sorted by path.
    pub repos: Vec<LeftRepoOutput>,
    /// The repositories that `--all` did not leave, since a link leads to them
    /// in another workspace. Empty exactly when the exit status is `0`.
    pub not_left: Vec<NotLeftOutput>,
    /// Whether the weave's log of operations was removed, which `--all` does. An
    /// entry stays where another rwv began a verb while this one ran.
    pub log_removed: bool,
}

/// A repository rwv left.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LeftRepoOutput {
    /// A member's path below the weave root, or `projects/<name>`.
    pub path: String,
    pub absolute_path: WirePath,
    /// Every checkout of it that stands, the primary's first.
    pub checkouts: Vec<WirePath>,
    /// Why jj's store was not read, where it does not open. What only it listed
    /// is then not among `branches`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unread: Option<String>,
    /// The branches made for commits that were on none.
    pub branches: Vec<BranchMadeOutput>,
    /// The branches on a commit that jj holds in conflict.
    pub in_conflict: Vec<InConflictOutput>,
    /// The names of its restore points, which stay.
    pub restore_points: Vec<String>,
    /// What else stays, and why.
    pub kept: Vec<KeptOutput>,
    /// Each `.jj` that was removed, jj's log of operations with the primary's.
    pub removed: Vec<WirePath>,
}

/// A repository of another workspace, which nothing was written in.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct NotLeftOutput {
    /// A member's path below the weave root, or `projects/<name>`.
    pub path: String,
    /// The link, and the workspace it leads to.
    pub why: String,
}

/// A branch made for commits that only jj listed.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BranchMadeOutput {
    pub name: String,
    pub commit: String,
    /// Those of the commits that are on it, newest first.
    pub holds: Vec<JjListedCommitOutput>,
}

/// A commit that only jj listed.
#[derive(Debug, Serialize, JsonSchema)]
pub struct JjListedCommitOutput {
    pub id: String,
    /// Its change id, shortened, as jj's log shows it.
    pub change: String,
    /// The first line of its description, empty where it has none.
    pub subject: String,
}

/// A branch on a commit that jj holds in conflict: git shows directories
/// named `.jjconflict-*` there in place of the files.
#[derive(Debug, Serialize, JsonSchema)]
pub struct InConflictOutput {
    pub branch: String,
    pub commit: String,
    /// Where the branch last stood on a commit without a conflict; absent
    /// where the VCS's log of its moves names none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<BeforeConflictOutput>,
}

/// An entry of the VCS's log of a branch's moves (for git, its reflog).
#[derive(Debug, Serialize, JsonSchema)]
pub struct BeforeConflictOutput {
    pub commit: String,
    /// The entry, as `<branch>@{<n>}`.
    pub entry: String,
}

/// Something `rwv leave` did not remove.
#[derive(Debug, Serialize, JsonSchema)]
pub struct KeptOutput {
    pub what: String,
    pub why: String,
}

/// The repositories a run leaves.
pub enum Which {
    Named(Vec<RepoOperand>),
    All,
}

/// The weave's log of operations: whether the run was to remove it, and whether
/// it is gone.
struct Log {
    named: bool,
    removed: bool,
}

struct Repo {
    operand: RepoOperand,
    home: PathBuf,
    judged: LeaveJudged,
    held: LeaveHeld,
    /// What the project repo's settings hold that is not rwv's.
    settings: Vec<Stays>,
    removed: Vec<PathBuf>,
}

/// Every refusal of a run, each under the repository it is about.
#[derive(Default)]
struct Refused {
    kind: Option<RefusalKind>,
    said: Vec<String>,
}

impl Refused {
    fn add(&mut self, kind: Option<RefusalKind>, said: String) {
        self.kind = self.kind.or(kind);
        self.said.push(said);
    }

    /// Refuse with all that was said and, after it, `outcome`.
    fn into_result(self, outcome: &str) -> anyhow::Result<()> {
        if self.said.is_empty() {
            return Ok(());
        }
        let said = format!("{}\n{outcome}", self.said.join("\n"));
        Err(match self.kind {
            Some(kind) => crate::refusal::refusal(kind, said),
            None => crate::untokened!(EnvironmentPassthrough, "{said}"),
        })
    }
}

pub fn run_leave(ctx: &WorkspaceContext, which: &Which, output: OutputMode) -> anyhow::Result<()> {
    let primary = ctx.primary_path();
    if ctx.primary_identity().is_none() {
        let args = match which {
            Which::All => "--all".to_owned(),
            Which::Named(repos) => repos
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" "),
        };
        crate::refuse!(
            RefusalKind::WrongCheckoutKind,
            "rwv {VERB} takes a repository with every checkout of it, and the primary weave \
             holds the store of them all. Run it there:\n  {}",
            crate::workspace::rwv_line(primary, &format!("{VERB} {args}"))
        );
    }
    let vcs = crate::vcs::project_vcs();
    let leaving = vcs.leaving().ok_or_else(|| {
        crate::untokened!(InternalInvariant, "this backend cannot leave a repository")
    })?;
    let everything = matches!(which, Which::All);
    let (judged, _) = judge(leaving, primary, which, "Nothing was changed.")?;
    crate::test_pause::point("leave-judged");
    crate::engine::set_access(crate::engine::Access::Writes);
    let locked = judged.iter().map(|repo| {
        leaving
            .lock(&repo.home)
            .with_context(|| format!("{}: nothing was removed", repo.operand))
    });
    let _locked: Vec<_> = locked.collect::<anyhow::Result<_>>()?;
    // Whoever wrote there until now may have changed what was judged.
    let (mut repos, not_left) = judge(leaving, primary, which, "Nothing was removed.")?;

    crate::undo::changes_something()?;
    for repo in &mut repos {
        repo.held = leaving
            .hold(&repo.home)
            .with_context(|| format!("{}: nothing was removed", repo.operand))?;
    }
    crate::test_pause::point("leave-held");
    if !output.is_json() {
        repos.iter().for_each(print_held);
    }
    for repo in &mut repos {
        leaving.release(&repo.home, &repo.held)?;
        if everything && repo.operand.project().is_some() {
            repo.settings = drop_lock_drivers(leaving, &repo.home)?;
        }
    }
    crate::test_pause::point("leave-released");
    for repo in &mut repos {
        repo.removed = leaving.remove(&repo.home)?;
    }
    let log_removed = everything && leaving.remove_log(primary)?;
    if log_removed {
        // Whatever else stands in it keeps it.
        let _ = std::fs::remove_dir(primary.join(".rwv"));
    }
    let log = Log {
        named: everything,
        removed: log_removed,
    };
    let remains = !not_left.is_empty();
    report(
        leaving,
        vcs.as_ref(),
        primary,
        &repos,
        not_left,
        log,
        output,
    )?;
    if remains {
        return Err(crate::exit_status::CompletedWithRemainder.into());
    }
    Ok(())
}

fn holds_a_repository(dir: &Path) -> bool {
    [crate::git::GIT_DIR_ENTRY_NAME, ".jj"]
        .iter()
        .any(|name| dir.join(name).symlink_metadata().is_ok())
}

fn chosen(primary: &Path, which: &Which) -> anyhow::Result<BTreeMap<String, RepoOperand>> {
    let mut chosen = BTreeMap::new();
    match which {
        Which::Named(repos) => {
            for operand in repos {
                chosen.insert(operand.to_string(), operand.clone());
            }
        }
        Which::All => {
            let mut members = crate::workspace::scan_repos_on_disk(primary);
            for project in crate::workspace::discover_projects(primary) {
                let dir = project_dir(primary, &project);
                members.extend(
                    Manifest::from_path(&dir.join(Manifest::FILE_NAME))?
                        .iter_repo_paths()
                        .cloned(),
                );
                let operand = RepoOperand::Project(project);
                chosen.insert(operand.to_string(), operand);
            }
            for member in members {
                chosen.insert(member.to_string(), RepoOperand::Member(member));
            }
            chosen.retain(|_, operand| holds_a_repository(&home_of(primary, operand)));
        }
    }
    Ok(chosen)
}

fn home_of(primary: &Path, operand: &RepoOperand) -> PathBuf {
    match operand {
        RepoOperand::Project(project) => project_dir(primary, project),
        RepoOperand::Member(path) => primary.join(path.as_path()),
    }
}

/// The repositories to leave, and those of `--all` that are another
/// workspace's.
fn judge(
    leaving: &dyn Leaving,
    primary: &Path,
    which: &Which,
    outcome: &str,
) -> anyhow::Result<(Vec<Repo>, Vec<NotLeftOutput>)> {
    let mut refused = Refused::default();
    let mut repos = Vec::new();
    let mut not_left = Vec::new();
    for (_, operand) in chosen(primary, which)? {
        let home = home_of(primary, &operand);
        if !holds_a_repository(&home) {
            refused.add(
                Some(RefusalKind::MissingCanonicalClone),
                format!("{operand}: no repository stands at {}", home.display()),
            );
            continue;
        }
        if let Some(why) = crate::workspace::link_into_another(primary, &home) {
            match which {
                Which::All => not_left.push(NotLeftOutput {
                    path: operand.to_string(),
                    why,
                }),
                Which::Named(_) => refused.add(
                    Some(RefusalKind::SharedCloneReferenced),
                    format!(
                        "{operand}: {why}. Leaving it would take jj's store, and its log of \
                         operations, from that workspace too. Run `rwv {VERB}` there to leave it, \
                         or `rwv {VERB} --all` here, which goes past it"
                    ),
                ),
            }
            continue;
        }
        match leaving.judge(&home) {
            Err(why) => refused.add(None, format!("{operand}: {why}")),
            Ok(judged) => {
                for block in &judged.blocks {
                    let why = said_of(block, &home);
                    refused.add(kind_of(block), format!("{operand}: {why}"));
                }
                repos.push(Repo {
                    operand,
                    home,
                    judged,
                    held: LeaveHeld::default(),
                    settings: Vec::new(),
                    removed: Vec::new(),
                });
            }
        }
    }
    let mut workspaces = workspaces_of(primary, &repos)?;
    for verb in leaving.unfinished_verbs(primary)? {
        match verb {
            UnfinishedVerb::InOperation(workspace) => {
                let at = CanonicalPath::of(&workspace);
                if !workspaces.iter().any(|known| at.same_directory(known)) {
                    workspaces.push(workspace);
                }
            }
            UnfinishedVerb::Unreadable(why) => {
                refused.add(Some(RefusalKind::UnreadableLogEntry), why);
            }
            UnfinishedVerb::Alone {
                runs,
                verb,
                workspace,
                entry,
            } => {
                let at = workspace.display();
                let said = match runs {
                    true => format!(
                        "`rwv {verb}` is still running in {at} (log entry {entry}). Run `rwv \
                         {VERB}` again once it is done."
                    ),
                    false => format!(
                        "`rwv {verb}` was cut short in {at} (log entry {entry}). This finishes it \
                         or takes it back:\n  {}\nThen run `rwv {VERB}` again.",
                        crate::workspace::rwv_line(primary, &format!("undo {entry}"))
                    ),
                };
                refused.add(Some(RefusalKind::UnfinishedVerb), said);
            }
        }
    }
    for workspace in workspaces {
        if let Err(held) = crate::op_state::check_no_op_in_progress(&[&workspace]) {
            refused.add(crate::refusal::kind_of(&held), format!("{held:#}"));
        }
    }
    refused.into_result(outcome)?;
    Ok((repos, not_left))
}

/// `None` for a checkout that waits: no verb has a way out of that to print.
fn kind_of(block: &LeaveBlock) -> Option<RefusalKind> {
    match block {
        LeaveBlock::RepositoryInside { .. } => Some(RefusalKind::RepositoryInsideJj),
        LeaveBlock::WorkspaceOutside { .. } => Some(RefusalKind::JjWorkspaceOutsideGit),
        LeaveBlock::LinkedElsewhere { .. } => Some(RefusalKind::CloneTopology),
        LeaveBlock::Waits { .. } => None,
    }
}

fn said_of(block: &LeaveBlock, home: &Path) -> String {
    let at = crate::workspace::quoted(home);
    match block {
        LeaveBlock::RepositoryInside { at: inside } => {
            let way = if home.join(crate::git::GIT_DIR_ENTRY_NAME).exists() {
                format!(
                    "Another repository stands beside it, so move this one to a place of its \
                     own first:\n  mv {} {}",
                    crate::workspace::quoted(inside),
                    crate::workspace::quoted(&home.join("from-jj.git"))
                )
            } else {
                format!("Bring it out first:\n  cd {at} && jj git colocation enable")
            };
            format!(
                "jj keeps a git repository at {}, so removing .jj would remove every commit \
                     in it. {way}",
                inside.display()
            )
        }
        LeaveBlock::WorkspaceOutside { name, dir } => format!(
            "the jj workspace {name} at {} is no git worktree, so without jj's store its \
                 edits would be in no repository. Commit what you want to keep there, then have \
                 jj forget it:\n  cd {} && jj commit\n  cd {at} && jj workspace forget {name}",
            dir.display(),
            crate::workspace::quoted(dir)
        ),
        LeaveBlock::LinkedElsewhere { home: lives } => format!(
            "{} is a linked checkout of the repository at {}, which this weave does not hold",
            home.display(),
            lives.display()
        ),
        LeaveBlock::Waits { dir } => format!(
            "the checkout at {} stopped on a conflict, and only rwv can go on from there or \
                 put it back. Do either first",
            dir.display()
        ),
    }
}

/// The primary, and each workweave that has one of the checkouts.
fn workspaces_of(primary: &Path, repos: &[Repo]) -> anyhow::Result<Vec<PathBuf>> {
    let checkouts: Vec<CanonicalPath> = repos
        .iter()
        .flat_map(|repo| &repo.judged.checkouts)
        .map(|dir| CanonicalPath::of(dir))
        .collect();
    let mut found = vec![primary.to_path_buf()];
    for project in crate::workspace::discover_projects(primary) {
        let Some(index) = crate::workweave_index::read(primary, &project)? else {
            continue;
        };
        for entry in index.workweaves.values() {
            let root = CanonicalPath::of(entry.path.as_path());
            if checkouts.iter().any(|dir| root.contains(dir)) {
                found.push(root.into_path_buf());
            }
        }
    }
    Ok(found)
}

/// Drop the lock's merge driver from the project repo at `home`: git runs it
/// by name, and fails to merge the lock where no rwv is left to run.
fn drop_lock_drivers(leaving: &dyn Leaving, home: &Path) -> anyhow::Result<Vec<Stays>> {
    let mut stays = Vec::new();
    for (key, value) in LOCK_DRIVER_SETTINGS {
        for other in leaving.drop_setting(home, key, value)? {
            stays.push(Stays {
                what: format!("the setting {key} = {other}"),
                why: "it is not the value this rwv writes".to_owned(),
            });
        }
    }
    Ok(stays)
}

fn print_held(repo: &Repo) {
    let count = repo.judged.checkouts.len();
    let plural = if count == 1 { "" } else { "s" };
    outln!("{}: {count} checkout{plural}", repo.operand);
    for dir in &repo.judged.checkouts {
        outln!("  {}", dir.display());
    }
    if let Some(why) = &repo.held.unread {
        outln!("  {why}, so a commit that only it listed may be missing here");
    }
    for made in &repo.held.branches {
        outln!(
            "  branch {} made for what only jj listed, now on it:",
            made.name
        );
        for commit in &made.holds {
            let subject = match commit.subject.as_str() {
                "" => "no description",
                subject => subject,
            };
            outln!("    {} {} {subject}", commit.id.short(), commit.listed_as);
        }
    }
    for InConflict {
        branch,
        commit,
        before,
    } in &repo.held.in_conflict
    {
        let before = match before {
            Some((at, entry)) => format!("before that it was at {} ({entry})", at.short()),
            None => "nothing records where it was before that".to_owned(),
        };
        outln!(
            "  branch {branch} is at {}, which jj holds in conflict: git shows .jjconflict-* \
             directories there; {before}",
            commit.short()
        );
    }
    repo.held.stays.iter().for_each(print_stays);
}

fn print_stays(stays: &Stays) {
    outln!("  {} stays: {}", stays.what, stays.why);
}

fn report(
    leaving: &dyn Leaving,
    vcs: &dyn Vcs,
    primary: &Path,
    repos: &[Repo],
    not_left: Vec<NotLeftOutput>,
    log: Log,
    output: OutputMode,
) -> anyhow::Result<()> {
    let mut left = Vec::new();
    for repo in repos {
        let points = leaving.restore_points(&repo.home)?;
        left.push(LeftRepoOutput {
            path: repo.operand.to_string(),
            absolute_path: WirePath::of(&repo.home),
            checkouts: repo
                .judged
                .checkouts
                .iter()
                .map(|d| WirePath::of(d))
                .collect(),
            unread: repo.held.unread.clone(),
            branches: repo.held.branches.iter().map(branch_output).collect(),
            in_conflict: repo.held.in_conflict.iter().map(conflict_output).collect(),
            restore_points: points.iter().map(|p| p.name.to_string()).collect(),
            kept: repo
                .held
                .stays
                .iter()
                .chain(&repo.settings)
                .map(|stays| KeptOutput {
                    what: stays.what.clone(),
                    why: stays.why.clone(),
                })
                .collect(),
            removed: repo.removed.iter().map(|dir| WirePath::of(dir)).collect(),
        });
    }
    if output.is_json() {
        let envelope = LeaveJsonOutput {
            schema_url: LEAVE_SCHEMA_URL.to_owned(),
            repos: left,
            not_left,
            log_removed: log.removed,
        };
        outln!("{}", serde_json::to_string_pretty(&envelope)?);
        return Ok(());
    }
    for (repo, said) in repos.iter().zip(&left) {
        outln!("left {}: it needs neither rwv nor jj now", repo.operand);
        for dir in &repo.removed {
            outln!("  {} is removed", dir.display());
        }
        if !repo.removed.is_empty() {
            let edits = match repo.held.keeping_refs_stay {
                true => "",
                false => ", and the thrown-away edits jj still had",
            };
            outln!("  jj's log of operations went with it{edits}: `jj undo` cannot go back now");
        }
        repo.settings.iter().for_each(print_stays);
        if !said.restore_points.is_empty() {
            outln!("  restore points stay: {}", said.restore_points.join(", "));
        }
    }
    for repo in &not_left {
        outln!("not left {}: {}", repo.path, repo.why);
    }
    if left.iter().any(|repo| !repo.restore_points.is_empty()) {
        outln!(
            "`{}` lists the restore points",
            crate::workspace::rwv_line(primary, "restore-point list")
        );
    }
    let records = vcs.project_store().map(|store| store.records_branch());
    if let Some(records) = records.filter(|_| repos.iter().any(|r| r.operand.project().is_some())) {
        outln!("rwv.toml, rwv.lock and the branch {records} stay in the project repo");
    }
    outln!("the next rwv verb that writes in one of these repositories takes it up again");
    if log.named && !log.removed {
        outln!("rwv's log of operations stays for a verb that began while this one ran");
    }
    if log.named {
        outln!(
            "and `{}` then sets the lock's merge driver again",
            crate::workspace::rwv_line(primary, "doctor --fix")
        );
    }
    Ok(())
}

fn branch_output(made: &crate::vcs::BranchMade) -> BranchMadeOutput {
    BranchMadeOutput {
        name: made.name.to_string(),
        commit: made.commit.to_string(),
        holds: made
            .holds
            .iter()
            .map(|commit| JjListedCommitOutput {
                id: commit.id.to_string(),
                change: commit.listed_as.clone(),
                subject: commit.subject.clone(),
            })
            .collect(),
    }
}

fn conflict_output(found: &InConflict) -> InConflictOutput {
    InConflictOutput {
        branch: found.branch.to_string(),
        commit: found.commit.to_string(),
        before: found
            .before
            .as_ref()
            .map(|(at, entry)| BeforeConflictOutput {
                commit: at.to_string(),
                entry: entry.clone(),
            }),
    }
}
