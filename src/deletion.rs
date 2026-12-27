//! The deletion rule: of the branches that belong to a weave branch, which are
//! deleted and which survive, and why.
//!
//! What belongs to a weave branch `W` is the project branch `W` and, in each
//! member `W`'s `rwv.toml` lists, the branch named `W` that no live weave
//! branch declares. A branch that belongs is deleted when every commit on it
//! is reached by the branch it lands into, no live lock pins a commit only it
//! reaches, and, for the project branch, no published copy of it is an open
//! head and none of its member branches survive.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use schemars::JsonSchema;
use serde::Serialize;

use crate::branch_ref::BranchRef;
use crate::cli::consent::DiscardUnlandedConsent;
use crate::diagnosis::{Report, State};
use crate::manifest::LockFile;
use crate::manifest::{Manifest, ProjectName, RepoOperand, RepoPath};
use crate::pins::{stranded_by, LivePin, RefChange};
use crate::push_branch::{newer_of_branch_and_upstream, upstream_copy, NewerOfBranchAndUpstream};
use crate::records::{BranchName, Lookup, Mode, Store};
use crate::vcs::CommitId;
use crate::vcs::{
    project_vcs, vcs_for, DestroyProof, Range, RawRefName, RemoteHandle, RemoteTip,
    ResolvedRevisionId, Site, Vcs, VcsError,
};
use crate::whose::change::{BranchAt, RefAt, StoreAt, Thing};
use crate::whose::removal::{Home, Removal};
use crate::whose::{said, Hold, Verdict};
use crate::workspace::{project_dir, project_rel_path};

/// Why a branch that belongs survived the rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    /// It holds commits the branch it lands into does not reach.
    Unlanded,
    /// A live lock pins a commit that only it reaches.
    Pinned,
    /// Its published copy holds a change the branch it lands into does not
    /// carry: a pull request may be open against it.
    OpenHead,
    /// A member branch that belongs to it survives.
    Members,
    /// Another branch lands into it.
    Dependents,
    /// Another checkout has it checked out.
    CheckedOut,
    /// What it holds or what stands on it could not be read.
    Unread,
    /// A remote it has a copy on could not be fetched, or did not take the
    /// delete.
    Unconfirmed,
}

impl Reason {
    fn token(self) -> &'static str {
        match self {
            Self::Unlanded => "unlanded",
            Self::Pinned => "pinned",
            Self::OpenHead => "open-head",
            Self::Members => "members",
            Self::Dependents => "dependents",
            Self::CheckedOut => "checked-out",
            Self::Unread => "unread",
            Self::Unconfirmed => "unconfirmed",
        }
    }
}

/// A branch the rule deleted.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Deleted {
    /// The repo, as `rwv restore-point drop` names it.
    pub path: String,
    pub branch: String,
    /// `local`, or `remote <name>` for a push branch.
    pub site: String,
    /// What licensed it: the branch it landed on, or the restore point kept first.
    pub because: String,
    /// The restore point kept first, when the branch had not landed.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "restore_point")]
    pub backup: Option<String>,
}

/// A branch the rule kept.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Survivor {
    pub path: String,
    pub branch: String,
    pub reason: Reason,
    /// What the reason rests on: the commits, the locks, the remote's cause.
    pub detail: Vec<String>,
    /// What the operator can run to give the branch up.
    pub choices: Vec<crate::diagnosis::ChoiceOutput>,
}

/// A push branch of what belongs that the rule left on its remote.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Published {
    pub path: String,
    pub branch: String,
    pub remote: String,
    /// The branch it lands into.
    pub lands_into: String,
    pub standing: PublishedStanding,
}

/// How a published copy the rule left stands to the branch it lands into,
/// on its remote as last fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PublishedStanding {
    /// That branch reaches it: `--delete-remote` deletes it.
    Landed,
    /// That branch carries every change it holds, as other commits: deleting
    /// it takes `--discard-unlanded`, which keeps it as a restore point.
    Equivalent,
    /// It holds a change that branch does not carry.
    Unlanded,
}

/// What the rule did.
#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
pub struct Outcome {
    pub deleted: Vec<Deleted>,
    pub survivors: Vec<Survivor>,
    /// Push branches left on their remotes, for the operator to delete.
    pub published: Vec<Published>,
    /// Branches whose records the drop rule removed.
    pub records_dropped: Vec<String>,
}

impl Outcome {
    pub fn left_something(&self) -> bool {
        !self.survivors.is_empty()
    }

    /// Each branch deleted after a restore point, once: a local branch and its push
    /// branch deleted together share one restore point.
    pub fn backed_up(&self) -> Vec<&Deleted> {
        let mut seen: Vec<(&str, &str, &str)> = Vec::new();
        self.deleted
            .iter()
            .filter(|d| {
                let Some(backup) = &d.backup else {
                    return false;
                };
                let key = (d.path.as_str(), d.branch.as_str(), backup.as_str());
                let first = !seen.contains(&key);
                seen.push(key);
                first
            })
            .collect()
    }

    fn print_published(&self) {
        for standing in [
            PublishedStanding::Landed,
            PublishedStanding::Equivalent,
            PublishedStanding::Unlanded,
        ] {
            let group: Vec<&Published> = self
                .published
                .iter()
                .filter(|p| p.standing == standing)
                .collect();
            let Some(first) = group.first() else {
                continue;
            };
            let (branch, target) = (&first.branch, &first.lands_into);
            for p in &group {
                let copy = format!("{}: {}'s copy of {}", p.path, p.remote, p.branch);
                match standing {
                    PublishedStanding::Landed => {
                        eprintln!("published: {copy} has landed on {target}")
                    }
                    PublishedStanding::Equivalent => {
                        eprintln!("published: {copy} holds only changes {target} already carries")
                    }
                    PublishedStanding::Unlanded => eprintln!(
                        "published: {copy} holds commits {target} does not reach, as last fetched"
                    ),
                }
            }
            let discard = format!(
                "rwv branch delete {branch} --target {target} --discard-unlanded{}",
                group
                    .iter()
                    .map(|p| format!(" --delete-remote-unlanded {}", p.path))
                    .collect::<String>()
            );
            let line = |command: String| {
                eprintln!("    {}", crate::workspace::spelled_here(command));
            };
            eprintln!("choices:");
            match standing {
                PublishedStanding::Landed => {
                    eprintln!(
                        "  delete what landed on the remote, then publish the dropped records"
                    );
                    line(format!(
                        "rwv branch delete {branch} --target {target} --delete-remote"
                    ));
                    line("rwv push".to_owned());
                }
                PublishedStanding::Equivalent => {
                    eprintln!(
                        "  delete it, keeping it as a restore point, then publish the dropped records"
                    );
                    line(discard);
                    line("rwv push".to_owned());
                }
                PublishedStanding::Unlanded => {
                    eprintln!(
                        "  publish {target} and read the remote again, if it has landed since"
                    );
                    line(format!(
                        "rwv push --branch {}",
                        crate::path_spelling::shell_word(target)
                    ));
                    line("rwv fetch".to_owned());
                    eprintln!("  or give it up, keeping it as a restore point");
                    line(discard);
                    line("rwv push".to_owned());
                }
            }
        }
    }

    pub fn print(&self) {
        for deleted in self.backed_up() {
            if let Some(backup) = &deleted.backup {
                eprintln!(
                    "restore point: {}: {} kept as {backup} (`rwv restore-point list`)",
                    deleted.path, deleted.branch
                );
            }
        }
        for deleted in &self.deleted {
            outln!(
                "deleted {} {} ({}): {}",
                deleted.path,
                deleted.branch,
                deleted.site,
                deleted.because
            );
        }
        for survivor in &self.survivors {
            eprintln!(
                "left: {} {}: {}",
                survivor.path,
                survivor.branch,
                survivor.reason.token()
            );
            for line in &survivor.detail {
                eprintln!("  {line}");
            }
            if !survivor.choices.is_empty() {
                eprintln!("choices:");
                for choice in &survivor.choices {
                    eprintln!("  {}", choice.phrase);
                    for line in &choice.run {
                        eprintln!("    {line}");
                    }
                }
            }
        }
        self.print_published();
        for name in &self.records_dropped {
            outln!("dropped the record of {name}");
        }
    }
}

/// Which push branches the rule may delete besides the local branches.
#[derive(Debug, Clone, Default)]
pub struct RemoteDeletes {
    /// `--delete-remote`: each push branch that has landed.
    pub landed: bool,
    /// `--delete-remote-unlanded <repo>`: these repos' push branches, landed
    /// or not, once `--discard-unlanded` has confirmed them.
    pub unlanded: Vec<RepoOperand>,
}

impl RemoteDeletes {
    pub(crate) fn any(&self) -> bool {
        self.landed || !self.unlanded.is_empty()
    }
}

pub struct Request<'a> {
    pub primary: &'a Path,
    pub project: &'a ProjectName,
    pub branch: BranchName,
    pub target: BranchName,
    pub discard_unlanded: Option<DiscardUnlandedConsent>,
    pub remote_deletes: &'a RemoteDeletes,
    pub verb: &'static str,
}

struct Repo {
    operand: RepoOperand,
    dir: PathBuf,
    vcs: Box<dyn Vcs>,
    url_remote: Option<RemoteHandle>,
    member: Option<RepoPath>,
    names_in_target: Vec<RawRefName>,
}

const A_MEMBERS_STAYS: &str = "a member branch that belongs to it survives";

fn is_a_pin(hold: &Hold) -> bool {
    matches!(hold, Hold::PinnedBy { .. })
}

impl Repo {
    fn at(home: &Home) -> Self {
        Self {
            operand: home.repo.clone(),
            dir: home.dir.clone(),
            vcs: project_vcs(),
            url_remote: home.url_remote.clone(),
            member: match &home.repo {
                RepoOperand::Member(member) => Some(member.clone()),
                RepoOperand::Project(_) => None,
            },
            names_in_target: home.lands_into.clone(),
        }
    }

    fn label(&self) -> String {
        self.operand.to_string()
    }
}

/// The rule, with every refusal already judged and nothing yet changed.
pub struct Rule<'a> {
    request: Request<'a>,
    branch_name: RawRefName,
    repos: Vec<Repo>,
    w_record_mode: Option<Mode>,
    target_mode: Mode,
    unconfirmed: Unconfirmed,
}

/// The remotes that could not be fetched, each with the cause, by the clone they
/// are of.
type Unconfirmed = BTreeMap<PathBuf, BTreeMap<String, String>>;

type NamedTip = (BranchRef, ResolvedRevisionId);

/// Each of `names` here and its upstream copy: the branches a branch lands on.
fn landing_refs(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    names: &[RawRefName],
    home: Option<&RemoteHandle>,
) -> anyhow::Result<Vec<NamedTip>> {
    let mut refs: Vec<NamedTip> = Vec::new();
    for name in names {
        if let Some(tip) = views.store(vcs, dir).map(|view| view.resolved_tip(name))? {
            refs.push((BranchRef::Local(name.clone()), tip));
        }
        refs.extend(upstream_copy(vcs, views, dir, name, home)?);
    }
    Ok(refs)
}

fn tips(refs: &[NamedTip]) -> Vec<ResolvedRevisionId> {
    let mut tips: Vec<ResolvedRevisionId> = Vec::new();
    for (_, tip) in refs {
        if !tips.contains(tip) {
            tips.push(tip.clone());
        }
    }
    tips
}

pub(crate) fn branch_tip(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    name: &RawRefName,
    home: Option<&RemoteHandle>,
) -> anyhow::Result<Option<ResolvedRevisionId>> {
    Ok(
        match newer_of_branch_and_upstream(vcs, views, dir, name, home)? {
            NewerOfBranchAndUpstream::Tip(tip) => Some(tip),
            NewerOfBranchAndUpstream::Diverged { local, .. } => Some(local),
            NewerOfBranchAndUpstream::Nowhere => views
                .store(vcs, dir)
                .map(|view| view.copies_of(name))?
                .into_iter()
                .next()
                .map(|copy| copy.tip),
        },
    )
}

/// Whether the repo at `dir` has a branch `name`: local, or a copy on a remote.
fn holds(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    name: &RawRefName,
) -> anyhow::Result<bool> {
    let view = views.store(vcs, dir)?;
    Ok(view.resolved_tip(name).is_some() || !view.copies_of(name).is_empty())
}

/// The branches a branch that lands into `target` lands on, in each member.
pub(crate) struct LandsInto {
    target: RawRefName,
    mode: Mode,
    now: Option<Manifest>,
    history: Vec<Manifest>,
}

impl LandsInto {
    pub(crate) fn read(
        project: &dyn Vcs,
        views: &crate::views::Views,
        project_path: &Path,
        home: Option<&RemoteHandle>,
        target: &BranchName,
        mode: Mode,
    ) -> anyhow::Result<Self> {
        let target = RawRefName::new(target.as_str());
        let tip = branch_tip(project, views, project_path, &target, home)?;
        let (now, texts) = match &tip {
            Some(tip) => (
                manifest_at(project, views, project_path, tip),
                manifest_versions(project, views, project_path, tip)?,
            ),
            None => (None, Vec::new()),
        };
        let history = texts.iter();
        Ok(Self {
            target,
            mode,
            now,
            history: history
                .filter_map(|text| Manifest::reads_at_commit(text))
                .collect(),
        })
    }

    pub(crate) fn of_member(&self, member: &RepoPath) -> Vec<RawRefName> {
        let declared = |manifest: &Manifest| {
            let entry = manifest.get_entry(member)?;
            Some(RawRefName::new(entry.branch.local_counterpart().as_str()))
        };
        let now = match self.mode {
            Mode::Feature => Some(self.target.clone()),
            Mode::Declared => self.now.as_ref().and_then(declared),
        };
        let mut names: Vec<RawRefName> = Vec::new();
        for name in now
            .into_iter()
            .chain(self.history.iter().filter_map(declared))
        {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }
}

/// The members a branch the project repo does not have could be held in:
/// those of `target`'s tip, else those of the project checkout's `rwv.toml`.
fn weave_manifest(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_path: &Path,
    target: &RawRefName,
    home: Option<&RemoteHandle>,
) -> anyhow::Result<Option<Manifest>> {
    if let Some(tip) = branch_tip(vcs, views, project_path, target, home)? {
        if let Some(manifest) = manifest_at(vcs, views, project_path, &tip) {
            return Ok(Some(manifest));
        }
    }
    Ok(Manifest::from_path(&project_path.join(Manifest::FILE_NAME)).ok())
}

/// The repos of `project` that hold `branch`, as operands name them: the
/// project repo where it has the branch, then each member of the project
/// checkout's `rwv.toml` that has it, local or on a remote.
pub(crate) fn holders(
    views: &crate::views::Views,
    primary: &Path,
    project: &crate::manifest::ProjectName,
    branch: &BranchName,
) -> anyhow::Result<Vec<RepoOperand>> {
    let project_vcs = project_vcs();
    let project_path = project_dir(primary, project);
    let name = RawRefName::new(branch.as_str());
    let mut held = Vec::new();
    if holds(project_vcs.as_ref(), views, &project_path, &name)? {
        held.push(RepoOperand::Project(project.clone()));
    }
    if let Ok(manifest) = Manifest::from_path(&project_path.join(Manifest::FILE_NAME)) {
        for (path, entry) in manifest.iter_entries() {
            let dir = primary.join(path.as_path());
            let vcs = vcs_for(entry.vcs_type);
            if views.handle(vcs.as_ref(), &dir).is_ok() && holds(vcs.as_ref(), views, &dir, &name)?
            {
                held.push(RepoOperand::Member(path.clone()));
            }
        }
    }
    Ok(held)
}

/// Refuse while a landing's claim holds the branch.
fn refuse_claimed(views: &crate::views::Views, request: &Request) -> anyhow::Result<()> {
    let branch = request.branch.to_string();
    crate::landing_claim::refuse_moving_claimed(
        project_vcs().as_ref(),
        views,
        &project_dir(request.primary, request.project),
        request.project,
        &[(crate::manifest::RepoKey::Project, branch)],
        None,
    )
}

/// Refuse a remote delete of the branch in a member of `declared`, for which
/// live branches of the weave declare it.
fn refuse_declared(
    request: &Request,
    declared: &BTreeMap<RepoPath, Vec<String>>,
) -> anyhow::Result<()> {
    let deletes = request.remote_deletes;
    let mut protected = Report::default();
    for (member, by) in declared {
        if deletes.landed
            || deletes
                .unlanded
                .contains(&RepoOperand::Member(member.clone()))
        {
            protected.add(
                State::ProtectedDeclared
                    .of(member)
                    .member()
                    .subject(&request.branch)
                    .listing(by.iter().cloned())
                    .bind("<m>", member)
                    .without(&[crate::diagnosis::ChoiceId::C12])
                    .by_verb(request.verb)
                    .judge(project_vcs().as_ref()),
            );
        }
    }
    protected.into_result()
}

/// How the records have the target used, which refuses where they can't say,
/// and the branch.
fn recorded_modes(
    views: &crate::views::Views,
    request: &Request,
) -> anyhow::Result<(Mode, Option<Mode>)> {
    let vcs = project_vcs();
    let project_path = project_dir(request.primary, request.project);
    let store = Store::open(vcs.as_ref(), views, &project_path)?;
    let view = store.view()?;
    let of_the_branch = match view.lookup(&request.branch) {
        Lookup::Value(record) => Some(record.mode()),
        _ => None,
    };
    match view.lookup(&request.target) {
        Lookup::Value(record) => Ok((record.mode(), of_the_branch)),
        lookup => Err(crate::branch::judge_lookup(
            vcs.as_ref(),
            views,
            &store,
            request.project,
            &project_path,
            &request.target,
            lookup,
        )?
        .refused()),
    }
}

impl<'a> Rule<'a> {
    /// The rule over the clones a removal planned, whose branches are judged by
    /// what was read of them. Refuses what that doesn't tell: a claim on the
    /// branch, a target no record names, flags that make no sense together.
    pub(crate) fn over(
        views: &crate::views::Views,
        request: Request<'a>,
        plan: &Removal,
    ) -> anyhow::Result<Self> {
        refuse_claimed(views, &request)?;
        refuse_declared(&request, &plan.declared)?;
        let (target_mode, w_record_mode) = recorded_modes(views, &request)?;
        let rule = Self {
            branch_name: RawRefName::new(request.branch.as_str()),
            repos: plan.homes.iter().map(Repo::at).collect(),
            request,
            w_record_mode,
            target_mode,
            unconfirmed: Unconfirmed::new(),
        };
        rule.judge_flags()?;
        Ok(rule)
    }

    /// Ask the remotes, for they may have taken in what hasn't landed as last
    /// fetched. One that doesn't answer holds nothing back.
    pub(crate) fn ask_remotes(&mut self, views: &crate::views::Views) -> anyhow::Result<()> {
        self.unconfirmed = self.fetch(views)?;
        Ok(())
    }

    /// Take away the branches of `plan` that `judged` lets go, and leave the
    /// others, each with what holds it.
    pub(crate) fn take(
        mut self,
        views: &crate::views::Views,
        plan: &Removal,
        judged: &BTreeMap<Thing, Verdict>,
    ) -> anyhow::Result<Outcome> {
        self.repos = plan.homes.iter().map(Repo::at).collect();
        let mut outcome = Outcome::default();
        let mut stays = false;
        for index in (1..self.repos.len()).chain([0]) {
            let (repo, store) = (&self.repos[index], &plan.homes[index].store);
            stays |= self.take_remote(views, repo, store, plan, judged, &mut outcome)?;
            let local = views
                .store(repo.vcs.as_ref(), &repo.dir)
                .map(|view| view.resolved_tip(&self.branch_name))?;
            let at = Thing::Ref(RefAt::Branch(BranchAt {
                store: store.clone(),
                branch: self.branch_name.clone(),
            }));
            let (Some(local), Some(verdict)) = (local, judged.get(&at)) else {
                continue;
            };
            stays |= if let Some((reason, detail)) = self.held(views, repo, &local, verdict)? {
                self.survives(repo, reason, detail, &mut outcome);
                true
            } else if repo.member.is_some() {
                self.delete_local(views, repo, &local, &mut outcome)?
            } else if stays {
                self.survives(
                    repo,
                    Reason::Members,
                    vec![A_MEMBERS_STAYS.to_owned()],
                    &mut outcome,
                );
                true
            } else {
                self.delete_projects(views, repo, &local, &mut outcome)?
            };
        }
        let mut records = plan.records.iter().map(|at| Thing::Record(at.clone()));
        if !stays && records.any(|at| judged.get(&at).is_some_and(|v| !v.holds())) {
            outcome.records_dropped = crate::branch::drop_records(
                views,
                self.request.project,
                self.request.primary,
                Some(&self.request.branch),
                false,
            )?;
        }
        Ok(outcome)
    }

    /// Whether the branch stays at its remote though it was to go there.
    fn take_remote(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
        store: &StoreAt,
        plan: &Removal,
        judged: &BTreeMap<Thing, Verdict>,
        outcome: &mut Outcome,
    ) -> anyhow::Result<bool> {
        let Some(pushed) = self.push_branch_of(views, repo)? else {
            return Ok(false);
        };
        let onto = self.target_upstream_refs(views, repo)?;
        let site = Site::Remote(pushed.remote.clone());
        let (vcs, name) = (repo.vcs.as_ref(), &self.branch_name);
        let landed = DestroyProof::landed_on(vcs, &repo.dir, site.clone(), name, &onto)?;
        let mut goes = plan.at_remotes.iter().map(|goes| &goes.at.branch);
        let at = goes.find(|at| at.store == *store);
        match at.and_then(|at| judged.get(&Thing::RemoteBranch(at.clone()))) {
            Some(verdict) if !verdict.holds() => {
                self.destroy_at_its_remote(views, repo, landed, site, outcome)
            }
            Some(Verdict::Held { by, .. }) if by.iter().any(is_a_pin) => {
                let detail = by.iter().filter_map(|hold| self.pinned_by(hold)).collect();
                self.survives(repo, Reason::Pinned, detail, outcome);
                Ok(true)
            }
            _ => {
                let has_landed = landed.is_some();
                self.is_left_at_its_remote(views, repo, &pushed, &onto, has_landed, outcome);
                Ok(false)
            }
        }
    }

    fn pinned_by(&self, hold: &Hold) -> Option<String> {
        let Hold::PinnedBy { lock, commit } = hold else {
            return None;
        };
        let (commit, branch) = (commit.short(), &self.branch_name);
        Some(format!(
            "{commit} is pinned by {lock}, and only {branch} reaches it"
        ))
    }

    /// Why `verdict` has the branch of `repo` stay, `None` where it goes. What
    /// a word would let go is said only where nothing else holds it.
    fn held(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
        local: &ResolvedRevisionId,
        verdict: &Verdict,
    ) -> anyhow::Result<Option<(Reason, Vec<String>)>> {
        let Some((by, unknown)) = verdict.held() else {
            return Ok(None);
        };
        let mut reasons = Vec::new();
        let mut detail = Vec::new();
        for hold in by {
            let (reason, line) = match hold {
                Hold::PinnedBy { .. } => (Reason::Pinned, self.pinned_by(hold)),
                Hold::LandsIntoIt(from) => {
                    let line = crate::workspace::spelled_here(format!(
                        "rwv branch set-mode {from} feature --target {}",
                        self.request.target
                    ));
                    let line = format!("{from} lands into it; `{line}` has it land there instead");
                    (Reason::Dependents, Some(line))
                }
                Hold::StandsOnIt(at) => (Reason::CheckedOut, Some(format!("{at} is on it"))),
                Hold::BisectGoesBackToIt(at) => {
                    let ends = crate::vcs::spelled_in(
                        repo.vcs.as_ref(),
                        crate::vcs::Action::LeaveSearch,
                        &at.0,
                    );
                    let line = format!(
                        "a bisect stopped in {at} goes back to it; `{ends}` ends the bisect and \
                         leaves the checkout where it stands, while a plain reset goes back to \
                         the branch"
                    );
                    (Reason::CheckedOut, Some(line))
                }
                _ => continue,
            };
            reasons.push(reason);
            detail.extend(line);
        }
        let of_a_member = |hold: &Hold| matches!(hold, Hold::NamesOneThatStays(_));
        if let Some(reason) = reasons.first() {
            return Ok(Some((*reason, detail)));
        }
        if by.iter().any(of_a_member) {
            return Ok(Some((Reason::Members, vec![A_MEMBERS_STAYS.to_owned()])));
        }
        if let Some(doubt) = unknown.first() {
            return Ok(Some((Reason::Unread, vec![said::doubt(doubt)])));
        }
        let (vcs, home) = (repo.vcs.as_ref(), repo.url_remote.as_ref());
        let onto = landing_refs(vcs, views, &repo.dir, &repo.names_in_target, home)?;
        let mut detail = self.unlanded_commits(views, repo, local, &tips(&onto));
        let silent = self.cut_off(views, repo, &self.unconfirmed)?.into_iter();
        detail.extend(silent.map(|why| format!("as last fetched, for {why}")));
        Ok(Some((Reason::Unlanded, detail)))
    }

    /// Judge every refusal: the branch exists, its target has a record that
    /// reads, nothing lands into it, no workspace holds it checked out, the
    /// flags make sense together, and, after the pruning fetch, no remote
    /// delete reaches a declared branch. Only remote-tracking branches move.
    pub fn open(views: &crate::views::Views, request: Request<'a>) -> anyhow::Result<Self> {
        let project_vcs = project_vcs();
        let project_path = project_dir(request.primary, request.project);
        let project_label = project_rel_path(request.project);
        let branch_name = RawRefName::new(request.branch.as_str());
        refuse_claimed(views, &request)?;
        let store = Store::open(project_vcs.as_ref(), views, &project_path)?;
        let view = store.view()?;

        let dependents = crate::branch::live_dependents(
            &view,
            &request.branch,
            &crate::branch::ExistingBranches::read(
                project_vcs.as_ref(),
                views,
                request.project,
                request.primary,
                &crate::branch::dependent_names(&view, &request.branch),
            )?,
        );
        if !dependents.is_empty() {
            let mut report = Report::default();
            for dependent in dependents {
                report.add(
                    State::TargetDependents
                        .of(&project_label)
                        .project_repo()
                        .subject(&dependent)
                        .listing([format!("{dependent} lands into {}", request.branch)])
                        .dependent(
                            project_vcs.as_ref(),
                            views,
                            &project_path,
                            request.project,
                            dependent.as_str(),
                            Some(request.target.as_str()),
                        )
                        .bind(
                            "<ww>",
                            dependent
                                .as_str()
                                .strip_prefix(&format!("{}--", request.project))
                                .unwrap_or(dependent.as_str()),
                        )
                        .by_verb(request.verb)
                        .judge(project_vcs.as_ref()),
                );
            }
            report.into_result()?;
        }

        let (target_mode, w_record_mode) = recorded_modes(views, &request)?;

        let known = views
            .store(project_vcs.as_ref(), &project_path)
            .map(|view| view.named_branches())?;
        let project_holds = known.iter().any(|b| b.name == request.branch.as_str());

        let mut repos = vec![Repo {
            operand: RepoOperand::Project(request.project.clone()),
            dir: project_path.clone(),
            vcs: project_vcs,
            url_remote: None,
            member: None,
            names_in_target: vec![RawRefName::new(request.target.as_str())],
        }];
        let project_repo = &repos[0];
        let url_remote = views
            .store(project_repo.vcs.as_ref(), &project_repo.dir)
            .map(|view| view.project_url_remote())?;
        repos[0].url_remote = url_remote;

        let home = repos[0].url_remote.clone();
        let manifest = match project_holds {
            true => {
                let w_tip = branch_tip(
                    repos[0].vcs.as_ref(),
                    views,
                    &project_path,
                    &branch_name,
                    home.as_ref(),
                )?
                .expect("the branch was listed");
                crate::cherry_pick::branch_tip_manifest(
                    repos[0].vcs.as_ref(),
                    views,
                    project_rel_path(request.project),
                    &project_path,
                    &w_tip,
                    &request.branch,
                    request.verb,
                )?
            }
            false => weave_manifest(
                repos[0].vcs.as_ref(),
                views,
                &project_path,
                &RawRefName::new(request.target.as_str()),
                home.as_ref(),
            )?,
        };
        if let Some(manifest) = manifest {
            for (path, entry) in manifest.iter_entries() {
                let dir = request.primary.join(path.as_path());
                let vcs = vcs_for(entry.vcs_type);
                if !views.handle(vcs.as_ref(), &dir).is_ok()
                    || (!project_holds && !holds(vcs.as_ref(), views, &dir, &branch_name)?)
                {
                    continue;
                }
                let url_remote = crate::url_remote::present(vcs.as_ref(), views, &dir, &entry.url)?;
                repos.push(Repo {
                    operand: RepoOperand::Member(path.clone()),
                    dir,
                    vcs,
                    url_remote,
                    member: Some(path.clone()),
                    names_in_target: Vec::new(),
                });
            }
        }

        if !project_holds && repos.len() == 1 {
            return Err(State::NameNoSuchBranch
                .of(&project_label)
                .project_repo()
                .subject(&request.branch)
                .without(&[crate::diagnosis::ChoiceId::C33])
                .judge(repos[0].vcs.as_ref())
                .refused());
        }
        let rule = Self {
            request,
            branch_name,
            repos,
            w_record_mode,
            target_mode,
            unconfirmed: BTreeMap::new(),
        };
        let mut rule = rule;
        rule.judge_flags()?;
        rule.judge_checkouts(views)?;
        rule.unconfirmed = rule.fetch(views)?;
        rule.judge_declared(views)?;
        Ok(rule)
    }

    fn judge_flags(&self) -> anyhow::Result<()> {
        let named = &self.request.remote_deletes.unlanded;
        if named.is_empty() {
            return Ok(());
        }
        if self.request.discard_unlanded.is_none() {
            crate::refuse!(
                crate::refusal::RefusalKind::InapplicableFlag,
                "rwv {}: `--delete-remote-unlanded` deletes a push branch the deletion rule \
                 judged unlanded, which only `--discard-unlanded` confirms; name both",
                self.request.verb
            );
        }
        for operand in named {
            let Some(repo) = self.repos.iter().find(|r| &r.operand == operand) else {
                crate::refuse!(
                    crate::refusal::RefusalKind::InapplicableFlag,
                    "rwv {}: `--delete-remote-unlanded {operand}` names no repo that \
                     `{}` has a branch in; the repos are: {}",
                    self.request.verb,
                    self.request.branch,
                    self.repos
                        .iter()
                        .map(Repo::label)
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            };
            if repo.member.is_none() && self.w_record_mode == Some(Mode::Declared) {
                return Err(State::ProtectedDeclaredMode
                    .of(repo.label())
                    .project_repo()
                    .subject(&self.request.branch)
                    .bind("<W>", &self.request.branch)
                    .bind("<T>", &self.request.target)
                    .bind("<repo>", repo.label())
                    .without(&[crate::diagnosis::ChoiceId::C2])
                    .by_verb(self.request.verb)
                    .judge(repo.vcs.as_ref())
                    .refused());
            }
        }
        Ok(())
    }

    fn judge_checkouts(&self, views: &crate::views::Views) -> anyhow::Result<()> {
        let recorded = crate::sync::recorded_workweaves_sharing(
            self.request.primary,
            self.request.primary,
            self.request.project,
        )?;
        let mut report = Report::default();
        for repo in &self.repos {
            for checkout in views
                .store(repo.vcs.as_ref(), &repo.dir)
                .map(|view| view.holders(&self.branch_name))?
            {
                report.add(crate::sync::judge_checkout(
                    repo.vcs.as_ref(),
                    views,
                    repo.label(),
                    &checkout,
                    &repo.dir,
                    &recorded,
                    None,
                ));
            }
        }
        report.into_result()
    }

    fn remote_of(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
    ) -> anyhow::Result<BTreeSet<String>> {
        let mut remotes: BTreeSet<String> = BTreeSet::new();
        if let Some(upstream) = views
            .store(repo.vcs.as_ref(), &repo.dir)
            .map(|view| view.takes_in_from(&self.branch_name).cloned())?
        {
            remotes.insert(upstream.remote.name().to_owned());
        }
        for copy in views
            .store(repo.vcs.as_ref(), &repo.dir)
            .map(|view| view.copies_of(&self.branch_name))?
        {
            remotes.insert(copy.remote.name().to_owned());
        }
        Ok(remotes)
    }

    /// After the fetch: refuse a remote delete of a member branch a live weave
    /// branch declares, leave every such member branch out of the rule, and
    /// read the branches each other member lands on.
    fn judge_declared(&mut self, views: &crate::views::Views) -> anyhow::Result<()> {
        let declarations = crate::declarations::LiveDeclarations::scan_projects(
            views,
            self.request.primary,
            &crate::shared_members::projects_sharing(
                self.request.primary,
                self.request.primary,
                self.request.project,
            ),
        )?;
        let project = &self.repos[0];
        let lands_into = LandsInto::read(
            project.vcs.as_ref(),
            views,
            &project.dir,
            project.url_remote.as_ref(),
            &self.request.target,
            self.target_mode,
        )?;
        let mut declared: Vec<usize> = Vec::new();
        let mut by_member = BTreeMap::new();
        for (index, repo) in self.repos.iter_mut().enumerate().skip(1) {
            let path = repo
                .member
                .clone()
                .expect("every repo after the first is a member");
            let declarers = declarations.declarers(&path, self.request.branch.as_str());
            if !declarers.is_empty() {
                by_member.insert(path, declarers.iter().map(ToString::to_string).collect());
                declared.push(index);
                continue;
            }
            repo.names_in_target = lands_into.of_member(&path);
        }
        refuse_declared(&self.request, &by_member)?;
        for index in declared.into_iter().rev() {
            self.repos.remove(index);
        }
        Ok(())
    }

    /// Fetch the remotes the branches have an upstream or a push branch on,
    /// and return, per repo, the remotes that could not be fetched with the
    /// cause.
    fn fetch(&self, views: &crate::views::Views) -> anyhow::Result<Unconfirmed> {
        let mut unconfirmed = Unconfirmed::new();
        for repo in &self.repos {
            let remotes: Vec<RemoteHandle> = self
                .remote_of(views, repo)?
                .into_iter()
                .map(RemoteHandle::new)
                .collect();
            if remotes.is_empty() {
                continue;
            }
            let fetched =
                crate::fetch::pruning_fetch_of(repo.vcs.as_ref(), views, &repo.dir, &remotes)
                    .with_context(|| format!("{}: the pruning fetch failed", repo.label()))?;
            for remote in fetched.fetch.unconfirmed {
                unconfirmed
                    .entry(repo.dir.clone())
                    .or_default()
                    .insert(remote.remote, remote.cause);
            }
        }
        Ok(unconfirmed)
    }

    /// Run the rule: judge each branch that belongs, delete what it deletes,
    /// and drop the records it leaves without a branch.
    pub fn apply(self, views: &crate::views::Views) -> anyhow::Result<Outcome> {
        let unconfirmed = self.unconfirmed.clone();
        let pins = crate::pins::live_pins_sharing(
            views,
            self.request.primary,
            self.request.primary,
            self.request.project,
        )?;
        let mut outcome = Outcome::default();
        let mut member_survives = false;

        for index in 1..self.repos.len() {
            member_survives |=
                self.judge_member(views, index, &unconfirmed, &pins, &mut outcome)?;
        }
        self.judge_project(views, &unconfirmed, &pins, member_survives, &mut outcome)?;

        outcome.records_dropped = crate::branch::drop_records(
            views,
            self.request.project,
            self.request.primary,
            None,
            unconfirmed.contains_key(&self.repos[0].dir),
        )?;
        Ok(outcome)
    }

    fn cut_off(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
        unconfirmed: &Unconfirmed,
    ) -> anyhow::Result<Vec<String>> {
        let Some(blocked) = unconfirmed.get(&repo.dir) else {
            return Ok(Vec::new());
        };
        Ok(self
            .remote_of(views, repo)?
            .iter()
            .filter_map(|r| blocked.get(r).map(|cause| format!("{r}: {cause}")))
            .collect())
    }

    /// Whether the member branch survived.
    fn judge_member(
        &self,
        views: &crate::views::Views,
        index: usize,
        unconfirmed: &Unconfirmed,
        pins: &BTreeMap<RepoPath, Vec<LivePin>>,
        outcome: &mut Outcome,
    ) -> anyhow::Result<bool> {
        let repo = &self.repos[index];
        let local = views
            .store(repo.vcs.as_ref(), &repo.dir)
            .map(|view| view.resolved_tip(&self.branch_name))?;
        let cut_off = self.cut_off(views, repo, unconfirmed)?;
        if !cut_off.is_empty() {
            if local.is_none() {
                return Ok(false);
            }
            self.survives(repo, Reason::Unconfirmed, cut_off, outcome);
            return Ok(true);
        }
        let remote_kept = self.delete_remote(views, repo, pins, outcome)?;
        let Some(local) = local else {
            return Ok(remote_kept);
        };
        let member = repo.member.as_ref().expect("a member repo names its path");
        let held = self.pinned(views, repo, member, &local, pins)?;
        if !held.is_empty() {
            self.survives(repo, Reason::Pinned, held, outcome);
            return Ok(true);
        }
        Ok(self.delete_local(views, repo, &local, outcome)? || remote_kept)
    }

    fn judge_project(
        &self,
        views: &crate::views::Views,
        unconfirmed: &Unconfirmed,
        pins: &BTreeMap<RepoPath, Vec<LivePin>>,
        member_survives: bool,
        outcome: &mut Outcome,
    ) -> anyhow::Result<()> {
        let repo = &self.repos[0];
        let local = views
            .store(repo.vcs.as_ref(), &repo.dir)
            .map(|view| view.resolved_tip(&self.branch_name))?;
        let cut_off = self.cut_off(views, repo, unconfirmed)?;
        if !cut_off.is_empty() {
            if local.is_some() {
                self.survives(repo, Reason::Unconfirmed, cut_off, outcome);
            }
            return Ok(());
        }
        self.delete_remote(views, repo, pins, outcome)?;
        let Some(local) = local else {
            return Ok(());
        };
        if member_survives {
            self.survives(
                repo,
                Reason::Members,
                vec![A_MEMBERS_STAYS.to_owned()],
                outcome,
            );
            return Ok(());
        }
        self.delete_projects(views, repo, &local, outcome)?;
        Ok(())
    }

    /// [`Rule::delete_local`] of the project's branch, unless its published
    /// copy is an open head.
    fn delete_projects(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
        local: &ResolvedRevisionId,
        outcome: &mut Outcome,
    ) -> anyhow::Result<bool> {
        let Some(open) = self.open_head(views, repo)? else {
            return self.delete_local(views, repo, local, outcome);
        };
        self.survives(repo, Reason::OpenHead, open, outcome);
        if self.w_record_mode == Some(Mode::Declared) {
            if let Some(survivor) = outcome.survivors.last_mut() {
                survivor.choices = self.retire_choices(repo);
            }
        }
        Ok(true)
    }

    /// Delete the local branch when it has landed, or when
    /// `--discard-unlanded` backs it up first. Whether it survived.
    fn delete_local(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
        local: &ResolvedRevisionId,
        outcome: &mut Outcome,
    ) -> anyhow::Result<bool> {
        let refs = landing_refs(
            repo.vcs.as_ref(),
            views,
            &repo.dir,
            &repo.names_in_target,
            repo.url_remote.as_ref(),
        )?;
        let onto = tips(&refs);
        let proof = match DestroyProof::landed_on(
            repo.vcs.as_ref(),
            &repo.dir,
            Site::Local,
            &self.branch_name,
            &refs,
        )? {
            Some(proof) => proof,
            None => match self.request.discard_unlanded {
                Some(consent) => DestroyProof::backed_up(
                    repo.vcs.as_ref(),
                    &repo.dir,
                    Site::Local,
                    &self.branch_name,
                    consent,
                )?,
                None => {
                    let detail = self.unlanded_commits(views, repo, local, &onto);
                    self.survives(repo, Reason::Unlanded, detail, outcome);
                    return Ok(true);
                }
            },
        };
        let deleted = self.destroy(views, repo, proof, Site::Local, outcome)?;
        if deleted {
            let pins = crate::pins::live_pins_sharing(
                views,
                self.request.primary,
                self.request.primary,
                self.request.project,
            )?;
            let held = repo
                .member
                .as_ref()
                .and_then(|m| pins.get(m))
                .map(Vec::as_slice)
                .unwrap_or_default();
            crate::backup::drop_rebased_of_branch(
                repo.vcs.as_ref(),
                views,
                &repo.dir,
                &self.branch_name,
                held,
            );
        }
        Ok(!deleted)
    }

    fn survives(&self, repo: &Repo, reason: Reason, detail: Vec<String>, outcome: &mut Outcome) {
        let choices = match reason {
            Reason::Unlanded if outcome.survivors.iter().all(|s| s.choices.is_empty()) => {
                self.choices_of(repo, crate::diagnosis::Form::GiveUpUnlanded)
            }
            _ => Vec::new(),
        };
        outcome.survivors.push(Survivor {
            path: repo.label(),
            branch: self.branch_name.to_string(),
            reason,
            detail,
            choices,
        });
    }

    /// The route that gives up a declared line holding unlanded work.
    fn retire_choices(&self, repo: &Repo) -> Vec<crate::diagnosis::ChoiceOutput> {
        self.choices_of(repo, crate::diagnosis::Form::RetireDeclared)
    }

    fn choices_of(
        &self,
        repo: &Repo,
        form: crate::diagnosis::Form,
    ) -> Vec<crate::diagnosis::ChoiceOutput> {
        let bindings = std::collections::BTreeMap::from([
            ("<W>", self.request.branch.to_string()),
            ("<T>", self.request.target.to_string()),
            ("<repo>", repo.label()),
        ]);
        crate::diagnosis::choices(repo.vcs.as_ref(), &[form], &bindings)
    }

    /// Delete what `proof` names. A remote that does not take the delete
    /// keeps its branch, reported unconfirmed with its answer. Whether it was
    /// deleted.
    fn destroy(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
        proof: DestroyProof,
        site: Site,
        outcome: &mut Outcome,
    ) -> anyhow::Result<bool> {
        let because = proof.describe();
        let backup = proof.backup().map(|b| b.backup().name.to_string());
        match (
            views.store_write(repo.vcs.as_ref(), &repo.dir, |_, _| {
                Ok(((), crate::vcs::destroy(repo.vcs.as_ref(), proof)?))
            }),
            &site,
        ) {
            (Ok(()), _) => {}
            (Err(e), Site::Remote(remote)) => {
                let mut detail = vec![format!("{remote} did not take the delete: {e:#}")];
                detail.extend(backup.map(|b| format!("kept as restore point {b}")));
                self.survives(repo, Reason::Unconfirmed, detail, outcome);
                return Ok(false);
            }
            (Err(e), Site::Local) => {
                return Err(anyhow::Error::new(e).context(format!(
                    "{}: could not delete {}",
                    repo.label(),
                    self.branch_name
                )))
            }
        }
        outcome.deleted.push(Deleted {
            path: repo.label(),
            branch: self.branch_name.to_string(),
            site: match site {
                Site::Local => "local".to_owned(),
                Site::Remote(remote) => format!("remote {remote}"),
            },
            because,
            backup,
        });
        Ok(true)
    }

    fn push_branch_of(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
    ) -> anyhow::Result<Option<RemoteTip>> {
        let Some(target) = views
            .store(repo.vcs.as_ref(), &repo.dir)
            .map(|view| view.push_target(&self.branch_name, repo.url_remote.as_ref()))?
        else {
            return Ok(None);
        };
        Ok(views
            .store(repo.vcs.as_ref(), &repo.dir)
            .map(|view| view.copies_of(&self.branch_name))?
            .into_iter()
            .find(|copy| copy.remote == target))
    }

    fn target_upstream_refs(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
    ) -> anyhow::Result<Vec<NamedTip>> {
        let mut refs = Vec::new();
        for name in &repo.names_in_target {
            refs.extend(upstream_copy(
                repo.vcs.as_ref(),
                views,
                &repo.dir,
                name,
                repo.url_remote.as_ref(),
            )?);
        }
        Ok(refs)
    }

    /// The push branch, when `--delete-remote` or `--delete-remote-unlanded`
    /// reaches it and the proof it needs can be made.
    fn delete_remote(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
        pins: &BTreeMap<RepoPath, Vec<LivePin>>,
        outcome: &mut Outcome,
    ) -> anyhow::Result<bool> {
        let flags = self.request.remote_deletes;
        let named = flags.unlanded.contains(&repo.operand);
        let Some(pushed) = self.push_branch_of(views, repo)? else {
            return Ok(false);
        };
        let site = Site::Remote(pushed.remote.clone());
        let onto = self.target_upstream_refs(views, repo)?;
        let landed = DestroyProof::landed_on(
            repo.vcs.as_ref(),
            &repo.dir,
            site.clone(),
            &self.branch_name,
            &onto,
        )?;
        let reached = (flags.landed && landed.is_some())
            || (named && self.request.discard_unlanded.is_some());
        if !reached {
            self.is_left_at_its_remote(views, repo, &pushed, &onto, landed.is_some(), outcome);
            return Ok(false);
        }
        if let Some(member) = &repo.member {
            let removed = BranchRef::Remote {
                remote: pushed.remote.clone(),
                name: self.branch_name.clone(),
            };
            let change = RefChange {
                branch: &removed,
                was: &pushed.tip,
                now: None,
                was_backed_up: landed.is_none(),
            };
            let held = pins.get(member).map(Vec::as_slice).unwrap_or_default();
            let stranded =
                stranded_by(repo.vcs.as_ref(), views, &repo.dir, held, &change, |pin| {
                    self.own_lock_goes(views, pin)
                })?;
            if !stranded.is_empty() {
                let detail = stranded.iter().map(|s| s.line(&change)).collect();
                self.survives(repo, Reason::Pinned, detail, outcome);
                return Ok(true);
            }
        }
        self.destroy_at_its_remote(views, repo, landed, site, outcome)
    }

    /// Whether it stays there.
    fn destroy_at_its_remote(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
        landed: Option<DestroyProof>,
        site: Site,
        outcome: &mut Outcome,
    ) -> anyhow::Result<bool> {
        let proof = match (landed, self.request.discard_unlanded) {
            (Some(proof), _) => proof,
            (None, Some(consent)) => DestroyProof::backed_up(
                repo.vcs.as_ref(),
                &repo.dir,
                site.clone(),
                &self.branch_name,
                consent,
            )?,
            (None, None) => return Ok(false),
        };
        Ok(!self.destroy(views, repo, proof, site, outcome)?)
    }

    fn is_left_at_its_remote(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
        pushed: &RemoteTip,
        onto: &[NamedTip],
        has_landed: bool,
        outcome: &mut Outcome,
    ) {
        let standing = match has_landed {
            true => PublishedStanding::Landed,
            false if self.carries_every_change(views, repo, pushed, onto) => {
                PublishedStanding::Equivalent
            }
            false => PublishedStanding::Unlanded,
        };
        outcome.published.push(Published {
            path: repo.label(),
            branch: self.branch_name.to_string(),
            remote: pushed.remote.to_string(),
            lands_into: self.request.target.to_string(),
            standing,
        });
    }

    /// Whether a branch of `onto` carries every change the published copy
    /// holds beyond it. A member's copy is carried commit by commit or as
    /// one squashed change. The project's copy is judged by what its
    /// `rwv.lock` pins, which a landing derives afresh: each pin it moves
    /// from where it parted is carried on that branch's pin for the member,
    /// and each other path it changed holds its content there.
    fn carries_every_change(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
        pushed: &RemoteTip,
        onto: &[NamedTip],
    ) -> bool {
        onto.iter().any(|(_, tip)| match repo.member {
            Some(_) => carried(
                repo.vcs.as_ref(),
                views,
                &repo.dir,
                pushed.tip.id(),
                tip.id(),
            ),
            None => self.project_copy_carried(views, repo, pushed.tip.id(), tip.id()),
        })
    }

    fn project_copy_carried(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
        copy: &CommitId,
        onto: &CommitId,
    ) -> bool {
        let Ok(store) = views.store_handle(repo.vcs.as_ref(), &repo.dir) else {
            return false;
        };
        let history = store.history();
        let Some(base) = history
            .merge_bases(copy, onto)
            .ok()
            .and_then(|bases| bases.into_iter().next())
        else {
            return false;
        };
        let Ok(changed) = history.changed_paths(&base, copy) else {
            return false;
        };
        let lock_at = |at: &CommitId| {
            history
                .text(at, LockFile::FILE_NAME)
                .ok()
                .flatten()
                .and_then(|text| LockFile::from_json_str(&text).ok())
        };
        for path in &changed {
            if path == LockFile::FILE_NAME {
                continue;
            }
            match (
                history.file(copy.into(), path),
                history.file(onto.into(), path),
            ) {
                (Ok(ours), Ok(theirs)) if ours == theirs => {}
                _ => return false,
            }
        }
        if !changed.iter().any(|path| path == LockFile::FILE_NAME) {
            return true;
        }
        let was = crate::repin::pins_of(lock_at(&base).as_ref());
        let now = crate::repin::pins_of(lock_at(onto).as_ref());
        crate::repin::pins_of(lock_at(copy).as_ref())
            .into_iter()
            .filter(|(member, pin)| was.get(member) != Some(pin))
            .all(|(member, pin)| {
                let Some(theirs) = now.get(&member) else {
                    return false;
                };
                let Some(held) = self
                    .repos
                    .iter()
                    .find(|r| r.member.as_ref() == Some(&member))
                else {
                    return false;
                };
                carried(held.vcs.as_ref(), views, &held.dir, &pin, theirs)
            })
    }

    /// A lock of `W` itself whose branch this run deletes: the project branch
    /// here, and its push branch when the flags reach it.
    fn own_lock_goes(&self, views: &crate::views::Views, pin: &LivePin) -> bool {
        if pin.project != *self.request.project || pin.branch.name() != &self.branch_name {
            return false;
        }
        match &pin.branch {
            BranchRef::Local(_) => true,
            BranchRef::Remote { .. } => {
                let project = &self.repos[0];
                let flags = self.request.remote_deletes;
                (flags.unlanded.contains(&project.operand)
                    && self.request.discard_unlanded.is_some())
                    || (flags.landed && matches!(self.project_push_branch_landed(views), Ok(true)))
            }
        }
    }

    fn project_push_branch_landed(&self, views: &crate::views::Views) -> anyhow::Result<bool> {
        let project = &self.repos[0];
        let Some(pushed) = self.push_branch_of(views, project)? else {
            return Ok(false);
        };
        Ok(DestroyProof::landed_on(
            project.vcs.as_ref(),
            &project.dir,
            Site::Remote(pushed.remote),
            &self.branch_name,
            &self.target_upstream_refs(views, project)?,
        )?
        .is_some())
    }

    /// The commits on the published copy that the branch it lands into does
    /// not reach, when the project branch has a published copy holding a
    /// change that branch does not carry.
    fn open_head(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
    ) -> anyhow::Result<Option<Vec<String>>> {
        let Some(pushed) = self.push_branch_of(views, repo)? else {
            return Ok(None);
        };
        let refs = landing_refs(
            repo.vcs.as_ref(),
            views,
            &repo.dir,
            &repo.names_in_target,
            repo.url_remote.as_ref(),
        )?;
        let onto = tips(&refs);
        let store = views.store_handle(repo.vcs.as_ref(), &repo.dir)?;
        let history = store.history();
        for target in &onto {
            if history.is_ancestor(pushed.tip.id(), target.id())? {
                return Ok(None);
            }
        }
        if self.carries_every_change(views, repo, &pushed, &refs) {
            return Ok(None);
        }
        let lines = match onto.first() {
            Some(base) => history
                .commits(&Range::beyond(pushed.tip.id(), base.id()))?
                .iter()
                .map(|c| format!("{} {}", c.id.short(), c.summary))
                .collect(),
            None => Vec::new(),
        };
        let mut detail = vec![format!(
            "{}/{} holds commits {} does not reach",
            pushed.remote, self.branch_name, self.request.target
        )];
        detail.extend(lines);
        Ok(Some(detail))
    }

    fn unlanded_commits(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
        tip: &ResolvedRevisionId,
        onto: &[ResolvedRevisionId],
    ) -> Vec<String> {
        let mut best: Option<Vec<String>> = None;
        let store = views.store_handle(repo.vcs.as_ref(), &repo.dir).ok();
        for base in onto {
            let Some(Ok(commits)) = store
                .as_ref()
                .map(|store| store.history().commits(&Range::beyond(tip.id(), base.id())))
            else {
                continue;
            };
            let lines: Vec<String> = commits
                .iter()
                .map(|c| format!("{} {}", c.id.short(), c.summary))
                .collect();
            if best.as_ref().is_none_or(|b| lines.len() < b.len()) {
                best = Some(lines);
            }
        }
        let mut detail = vec![format!(
            "holds commits {}'s corresponding branch does not reach; \
             `--discard-unlanded` keeps them as a restore point and deletes the branch",
            self.request.target
        )];
        detail.extend(best.unwrap_or_default());
        detail
    }

    /// The live pins that only the local branch reaches: pins in locks
    /// other than the weave branch's own.
    fn pinned(
        &self,
        views: &crate::views::Views,
        repo: &Repo,
        member: &RepoPath,
        tip: &ResolvedRevisionId,
        pins: &BTreeMap<RepoPath, Vec<LivePin>>,
    ) -> anyhow::Result<Vec<String>> {
        let Some(live) = pins.get(member) else {
            return Ok(Vec::new());
        };
        let local = BranchRef::Local(self.branch_name.clone());
        let change = RefChange {
            branch: &local,
            was: tip,
            now: None,
            was_backed_up: false,
        };
        let own = |pin: &LivePin| {
            pin.project == *self.request.project && pin.branch.name() == &self.branch_name
        };
        Ok(
            stranded_by(repo.vcs.as_ref(), views, &repo.dir, live, &change, own)?
                .iter()
                .map(|s| s.line(&change))
                .collect(),
        )
    }
}

/// Whether `onto` carries every change `of` holds beyond it: it reaches
/// `of`, or holds commits carrying the same changes, each or squashed.
fn carried(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    of: &CommitId,
    onto: &CommitId,
) -> bool {
    let reaches = views
        .store_handle(vcs, dir)
        .ok()
        .and_then(|store| store.history().is_ancestor(of, onto).ok())
        .unwrap_or(false);
    reaches
        || crate::feature_sync::patch_equivalents(vcs, views, dir, of, onto).is_some_and(|found| {
            (found.unmatched.is_empty() && !found.matched.is_empty()) || found.combined.is_some()
        })
}

pub(crate) fn manifest_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    tip: &ResolvedRevisionId,
) -> Option<Manifest> {
    let text = views
        .store_handle(vcs, dir)
        .ok()?
        .history()
        .text(tip.id(), Manifest::FILE_NAME)
        .ok()??;
    Manifest::reads_at_commit(&text)
}

/// The distinct contents the manifest has had in the history `tip` reaches,
/// newest first.
fn manifest_versions(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    tip: &ResolvedRevisionId,
) -> Result<Vec<String>, VcsError> {
    let store = views.store_handle(vcs, dir)?;
    let history = store.history();
    let touching = Range {
        to: vec![tip.id().clone()],
        touching: vec![Manifest::FILE_NAME.to_owned()],
        ..Range::default()
    };
    let mut versions: Vec<String> = Vec::new();
    for commit in history.commits(&touching)? {
        if let Some(text) = history.text(&commit.id, Manifest::FILE_NAME)? {
            if !versions.contains(&text) {
                versions.push(text);
            }
        }
    }
    Ok(versions)
}
