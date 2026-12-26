//! Where each member of a workspace sits, and the engine that puts it there.
//!
//! A workspace is aligned when every member is in its expected state: the
//! state the checked-out project branch's record, its member entries and its
//! lock say. The engine reads the refs and the workspace's own pointer state
//! and nothing else; uncommitted edits only stop it from moving a checkout.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::diagnosis::{Fact, FactKind, Form, Judged, Judging, State};
use crate::manifest::{LockFile, Manifest, ProjectName, RepoEntry, RepoPath, Role};
use crate::records::{BranchName, Lookup, Record, Store};
use crate::state_file::StateFile;
use crate::uncommitted::{Counting, JudgedCheckout};
use crate::vcs::{
    project_vcs, CommitSummary, Edit, EditKind, On, RawRefName, ResolvedRevisionId, Upstream, Vcs,
};

pub const WORKSPACE_STATE_FILE: &str = "rwv-workspace-state";

/// Proof that alignment found a checkout may leave the attachment it has:
/// every commit it holds stays reachable from a ref after the move.
///
/// Minted only in this module, only after the stray set of the move was read.
#[derive(Debug, Clone, Copy)]
pub struct Departure(());

impl Departure {
    /// Mint unconditionally, for in-crate test fixtures. Absent from the
    /// library the binary and the integration tests link against.
    #[cfg(test)]
    pub(crate) fn granted() -> Self {
        Self(())
    }

    /// The proof for a checkout's own move to `destination`: a detached HEAD
    /// that `destination` does not reach keeps what it holds as a restore point
    /// first, and a branch keeps its own commits.
    pub fn of_move(
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        destination: &ResolvedRevisionId,
    ) -> anyhow::Result<Self> {
        if let crate::vcs::On::Branch { tip: None, .. } = views.checkout(vcs, dir)?.on {
            return Ok(Self(()));
        }
        let head = views.head(vcs, dir)?;
        if !views
            .store_handle(vcs, dir)?
            .history()
            .is_ancestor(head.id(), destination.id())?
        {
            views.keep_unpreserved_head(vcs, dir)?;
        }
        Ok(Self(()))
    }

    /// [`Departure::of_move`], except that a HEAD the integration recorded
    /// under `key` names, as its tip or as a commit it wrote, needs no
    /// restore point: that record keeps it.
    pub(crate) fn of_move_off_recorded(
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        destination: &ResolvedRevisionId,
        key: &crate::vcs::RecordKey,
    ) -> anyhow::Result<Self> {
        let head = views.head(vcs, dir)?;
        let kept = crate::take_in::integrated(vcs, views, dir, key)?.is_some_and(|done| {
            &done.tip == head.id()
                || done.rewrites.written.contains(head.id())
                || done.rewrites.superseded.contains(head.id())
        });
        if kept {
            return Ok(Self(()));
        }
        Self::of_move(vcs, views, dir, destination)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Aligned {
    Branch(String),
    Detached,
}

/// The pointer state a workspace keeps for itself: the branch it last aligned
/// members for, and what it stored for each branch it aligned.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aligned: Option<Aligned>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stored: BTreeMap<String, Stored>,
    /// The record this workspace last saw each branch hold, beside what it
    /// stored for the branches it aligned: one is stored for a branch it never
    /// aligned too.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub records: BTreeMap<String, SeenRecord>,
    /// A `branch rename` begun here and not finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renaming: Option<Renaming>,
    /// For each branch, the commit of each member it last took in from the
    /// branch it lands on: where it forked, or its last sync. What the branch
    /// holds beyond it is its own work.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub took_in: BTreeMap<String, BTreeMap<String, crate::vcs::CommitId>>,
    /// The weave root this state was last written at: after the root moves,
    /// the state moves with it and names where the weave was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<crate::path_spelling::CanonicalPath>,
}

/// A branch's record as a workspace stored it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeenRecord {
    pub mode: crate::records::Mode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(rename = "as", default, skip_serializing_if = "Option::is_none")]
    pub as_mode: Option<crate::records::Mode>,
}

impl From<&Record> for SeenRecord {
    fn from(record: &Record) -> Self {
        match record {
            Record::Declared => Self {
                mode: crate::records::Mode::Declared,
                target: None,
                as_mode: None,
            },
            Record::Feature { target, as_mode } => Self {
                mode: crate::records::Mode::Feature,
                target: Some(target.to_string()),
                as_mode: Some(*as_mode),
            },
        }
    }
}

impl std::fmt::Display for SeenRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.target, self.as_mode) {
            (Some(target), Some(as_mode)) => {
                write!(f, "feature onto {target}, a {} branch", as_mode.token())
            }
            _ => f.write_str(self.mode.token()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Renaming {
    pub from: String,
    pub to: String,
}

/// Whether the workspace at `project_dir` holds a rename of `from` to `to`
/// begun and not finished.
pub fn is_renaming(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    from: &str,
    to: &str,
) -> anyhow::Result<bool> {
    let wanted = Renaming {
        from: from.to_owned(),
        to: to.to_owned(),
    };
    Ok(read_state(vcs, views, project_dir)?.state.renaming == Some(wanted))
}

/// Note in the workspace at `project_dir` that a rename of `from` to `to` has
/// begun (`Some`) or finished (`None`). A state that reads as absent is left
/// as it is.
pub fn mark_renaming(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    renaming: Option<(&str, &str)>,
) -> anyhow::Result<()> {
    let StateReading { mut state, corrupt } = read_state(vcs, views, project_dir)?;
    if corrupt.is_some() {
        return Ok(());
    }
    state.renaming = renaming.map(|(from, to)| Renaming {
        from: from.to_owned(),
        to: to.to_owned(),
    });
    store_state(vcs, views, project_dir, &state)?;
    Ok(())
}

/// What a workspace last aligned one branch by.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stored {
    pub mode: crate::records::Mode,
    pub entries: BTreeMap<String, RepoEntry>,
    /// The entries the branch last stood in without a change to report: what
    /// an entry change is reported against until its push branch carries it.
    pub baseline: BTreeMap<String, RepoEntry>,
}

/// Forget what the workspace at `project_dir` stored for `branch`, as for a
/// branch created under the name. Whether the state file changed is returned.
pub fn forget_branch(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    branch: &str,
) -> anyhow::Result<bool> {
    let StateReading { mut state, corrupt } = read_state(vcs, views, project_dir)?;
    if corrupt.is_some() || state.stored.remove(branch).is_none() {
        return Ok(false);
    }
    store_state(vcs, views, project_dir, &state)
}

pub struct StateReading {
    pub state: WorkspaceState,
    pub corrupt: Option<String>,
}

fn state_path(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
) -> anyhow::Result<Option<crate::state_file::StatePath>> {
    let checkout = match views.handle(vcs, project_dir) {
        Ok(checkout) => checkout,
        Err(crate::vcs::VcsError::Open {
            failure: crate::vcs::OpenFailure::NotACheckout,
            ..
        }) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    Ok(Some(
        StateFile::WorkspaceState.in_dir(checkout.private_dir()?),
    ))
}

/// The workspace state of the project repo at `project_dir`. A file that
/// cannot be read or does not parse reads as absent, and the reading says so;
/// one that names a field or a value this rwv does not know refuses.
pub fn read_state(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
) -> anyhow::Result<StateReading> {
    match state_path(vcs, views, project_dir)? {
        Some(path) => read_state_at(&path),
        None => Ok(StateReading {
            state: WorkspaceState::default(),
            corrupt: None,
        }),
    }
}

/// [`read_state`] of the checkout whose own state the VCS keeps in
/// `private_dir`.
pub fn read_state_in(private_dir: &Path) -> anyhow::Result<StateReading> {
    read_state_at(&StateFile::WorkspaceState.in_dir(private_dir))
}

fn read_state_at(path: &crate::state_file::StatePath) -> anyhow::Result<StateReading> {
    let absent = |corrupt| StateReading {
        state: WorkspaceState::default(),
        corrupt,
    };
    let bytes = match path.read() {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(absent(None)),
        Err(e) => return Ok(absent(Some(format!("it could not be read: {e:#}")))),
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(absent(Some("it is not UTF-8".to_owned())));
    };
    match crate::known_schema::from_json(text) {
        Ok(state) => Ok(StateReading {
            state,
            corrupt: None,
        }),
        Err(crate::known_schema::Unread::Malformed(cause)) => {
            Ok(absent(Some(format!("it does not parse: {cause}"))))
        }
        Err(crate::known_schema::Unread::Newer(cause)) => Err(crate::refusal::refusing(
            crate::refusal::RefusalKind::NewerWorkspaceState,
            anyhow::Error::new(crate::known_schema::WrittenByNewer {
                file: format!("the workspace state at {path}"),
                cause,
            }),
        )),
    }
}

/// Make `next` the workspace state, writing the file only when its bytes
/// differ from what is there. Whether it wrote is returned.
pub fn store_state(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    next: &WorkspaceState,
) -> anyhow::Result<bool> {
    let Some(path) = state_path(vcs, views, project_dir)? else {
        return Ok(false);
    };
    let mut next = next.clone();
    next.root =
        crate::workspace::enclosing_weaves(project_dir, crate::workspace::WeaveSearch::AbovePath)
            .next()
            .map(crate::path_spelling::CanonicalPath::of);
    let bytes = serde_json::to_vec_pretty(&next).context("failed to render the workspace state")?;
    if path.read().is_ok_and(|held| held == bytes) {
        return Ok(false);
    }
    path.publish(&bytes)?;
    Ok(true)
}

/// Record `tips` as the commits each member of `branch` last took in from
/// the branch it lands on, keeping what is recorded for other members. A
/// state file that reads as absent is left as it is.
pub fn record_took_in(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    branch: &str,
    tips: &BTreeMap<String, crate::vcs::CommitId>,
) -> anyhow::Result<()> {
    if tips.is_empty() {
        return Ok(());
    }
    let StateReading { mut state, corrupt } = read_state(vcs, views, project_dir)?;
    if corrupt.is_some() {
        return Ok(());
    }
    state
        .took_in
        .entry(branch.to_owned())
        .or_default()
        .extend(tips.iter().map(|(path, tip)| (path.clone(), tip.clone())));
    store_state(vcs, views, project_dir, &state)?;
    Ok(())
}

/// The key `took_in` holds `repo`'s commit under: the operand naming it.
pub fn took_in_key(
    repo: &crate::manifest::RepoKey,
    project: &crate::manifest::ProjectName,
) -> String {
    crate::manifest::RepoOperand::of(repo, project).to_string()
}

/// The branch `branch`'s record lands it into, the one its took-in record
/// is taken from; none where it is no feature.
pub fn recorded_target(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    branch: &str,
) -> anyhow::Result<Option<String>> {
    let Ok(name) = BranchName::parse(vcs, branch) else {
        return Ok(None);
    };
    let view = Store::open(vcs, views, project_dir)?.view()?;
    Ok(match view.lookup(&name) {
        Lookup::Value(Record::Feature { target, .. }) => Some(target.to_string()),
        _ => None,
    })
}

/// What the workspace at `project_dir` records `branch` took in, per repo.
pub fn took_in(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    branch: &str,
) -> anyhow::Result<BTreeMap<String, crate::vcs::CommitId>> {
    Ok(read_state(vcs, views, project_dir)?
        .state
        .took_in
        .remove(branch)
        .unwrap_or_default())
}

/// Carry what the workspace at `project_dir` holds for the branch `from` to
/// the branch `to`: the branch it last aligned for, and the member entries it
/// last aligned that branch by. A state file that reads as absent is left as
/// it is, and why it reads so is returned.
pub fn rename_branch(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    from: &str,
    to: &str,
) -> anyhow::Result<Option<String>> {
    let StateReading { mut state, corrupt } = read_state(vcs, views, project_dir)?;
    if corrupt.is_some() {
        return Ok(corrupt);
    }
    if state.aligned == Some(Aligned::Branch(from.to_owned())) {
        state.aligned = Some(Aligned::Branch(to.to_owned()));
    }
    if let Some(stored) = state.stored.remove(from) {
        state.stored.insert(to.to_owned(), stored);
    }
    if let Some(record) = state.records.remove(from) {
        state.records.insert(to.to_owned(), record);
    }
    if let Some(took_in) = state.took_in.remove(from) {
        state.took_in.insert(to.to_owned(), took_in);
    }
    for record in state.records.values_mut() {
        if record.target.as_deref() == Some(from) {
            record.target = Some(to.to_owned());
        }
    }
    store_state(vcs, views, project_dir, &state)?;
    Ok(None)
}

/// Store `record` as the one the workspace at `project_dir` saw `branch`
/// hold, as a verb that writes the record does: this workspace's own change
/// is never reported to it. A state file that does not read is left for the
/// next aligning verb to write whole.
pub(crate) fn store_record(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    branch: &BranchName,
    record: &Record,
) -> anyhow::Result<()> {
    let StateReading { mut state, corrupt } = read_state(vcs, views, project_dir)?;
    if corrupt.is_some() {
        return Ok(());
    }
    state
        .records
        .insert(branch.to_string(), SeenRecord::from(record));
    store_state(vcs, views, project_dir, &state)?;
    Ok(())
}

/// The `record changed` line for `branch`, read as recorded by `record`,
/// against the record `state` stored for it: `None` when they agree or
/// nothing is stored. The choices accept the new record or restore the old,
/// where the old target still has a record to land into.
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_change_line(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    project_dir: &Path,
    state: &WorkspaceState,
    branch: &BranchName,
    record: &Record,
    verb: &'static str,
) -> anyhow::Result<Option<Judged>> {
    let now = SeenRecord::from(record);
    let Some(was) = state.records.get(branch.as_str()) else {
        return Ok(None);
    };
    if *was == now {
        return Ok(None);
    }
    let store = Store::open(vcs, views, project_dir)?;
    let view = store.view()?;
    let arrival = if store.published_names(&view)?.contains(branch.as_str()) {
        "arrived by fetch"
    } else {
        "written in another workspace of this clone"
    };
    let restore = match &was.target {
        Some(target) => BranchName::parse(vcs, target)
            .is_ok_and(|target| matches!(view.lookup(&target), Lookup::Value(_)))
            .then_some(crate::diagnosis::Form::C12Feature),
        None => Some(crate::diagnosis::Form::C12Declared),
    };
    let forms: Vec<_> = std::iter::once(crate::diagnosis::Form::C6)
        .chain(restore)
        .collect();
    let mut judging = State::TargetRecordChanged
        .of(crate::workspace::project_rel_path(project))
        .project_repo()
        .subject(branch)
        .listing([
            format!("was: {was}"),
            format!("now: {now}"),
            arrival.to_owned(),
        ])
        .bind("<W>", branch)
        .checkout(project_dir)
        .by_verb(verb)
        .only_forms(&forms);
    if let Some(target) = &was.target {
        judging = judging.bind("<T>", target);
    }
    Ok(Some(judging.judge(vcs)))
}

/// The gate of a verb that moves work by `branch`'s record: the
/// `record changed` line when the record read differs from the one the
/// workspace at `project_dir` stored for it, else `None`. With nothing stored
/// the record is stored, silently, so losing workspace state loses no record.
pub(crate) fn unseen_record_change(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    project_dir: &Path,
    branch: &BranchName,
    record: &Record,
    verb: &'static str,
) -> anyhow::Result<Option<Judged>> {
    let StateReading { state, corrupt } = read_state(vcs, views, project_dir)?;
    if corrupt.is_none() && !state.records.contains_key(branch.as_str()) {
        store_record(vcs, views, project_dir, branch, record)?;
        return Ok(None);
    }
    record_change_line(
        vcs,
        views,
        project,
        project_dir,
        &state,
        branch,
        record,
        verb,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Declared,
    Feature { branch: String },
    Detached,
}

/// Where the project repo stands against the workspace's aligned branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectStanding {
    Aligned,
    Moved { aligned: String },
    Unaligned,
    Detached,
}

/// Record the workspace at `root` as aligned for the branch its project repo
/// has checked out, as `rwv update` does once it has aligned every member.
/// Whether the state file changed is returned.
pub fn record(
    views: &crate::views::Views,
    root: &Path,
    project: &ProjectName,
) -> anyhow::Result<bool> {
    let vcs = project_vcs();
    let project_dir = crate::workspace::project_dir(root, project);
    if !views.handle(&*vcs, &project_dir).is_ok() {
        return Ok(false);
    }
    let aligner = Aligner::open(views, root, project, Accounting::default())?;
    if aligner.standing == ProjectStanding::Detached {
        return Ok(false);
    }
    let manifest = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))?;
    store_state(
        vcs.as_ref(),
        views,
        &project_dir,
        &aligner.next_state(&manifest),
    )
}

/// Branches nothing the operator made by hand explains: the declared branches
/// of each member across the weave's live weave branches, and the names of the
/// recorded weave branches. Each live branch's `history` for each member it
/// lists is read with them.
#[derive(Debug, Clone, Default)]
pub struct Accounting {
    declarations: crate::declarations::LiveDeclarations,
    recorded: BTreeSet<String>,
}

pub use crate::declarations::RecordedHistory;

impl Accounting {
    /// Read every project of the weave at `primary`: what its live weave
    /// branches declare, and which branches have a record. A project whose
    /// branches or records cannot be read is an error.
    pub fn scan(views: &crate::views::Views, primary: &Path) -> anyhow::Result<Self> {
        Self::scan_projects(
            views,
            primary,
            &crate::workspace::discover_projects(primary),
        )
    }

    /// [`Self::scan`] for a verb acting on `project`: only `project` and the
    /// projects listing a member it lists are read.
    pub fn scan_sharing(
        views: &crate::views::Views,
        primary: &Path,
        workspace: &Path,
        project: &ProjectName,
    ) -> anyhow::Result<Self> {
        Self::scan_projects(
            views,
            primary,
            &crate::shared_members::projects_sharing(primary, workspace, project),
        )
    }

    fn scan_projects(
        views: &crate::views::Views,
        primary: &Path,
        projects: &[ProjectName],
    ) -> anyhow::Result<Self> {
        let mut recorded = BTreeSet::new();
        let vcs = project_vcs();
        for project in projects {
            let dir = crate::workspace::project_dir(primary, project);
            if !views.handle(&*vcs, &dir).is_ok() {
                continue;
            }
            let view = Store::open(vcs.as_ref(), views, &dir)?.view()?;
            recorded.extend(view.names().map(ToOwned::to_owned));
        }
        Ok(Self {
            declarations: crate::declarations::LiveDeclarations::scan_projects(
                views, primary, projects,
            )?,
            recorded,
        })
    }

    /// Each member for which two projects' live weave branches record
    /// different `history`, with every live branch that records one for it.
    /// Branches of one project differing among themselves are no
    /// disagreement: each project's landings follow its own setting.
    pub fn history_disagreements(&self) -> Vec<(RepoPath, Vec<RecordedHistory>)> {
        self.declarations
            .histories()
            .iter()
            .filter(|(_, recorded)| {
                recorded.iter().any(|a| {
                    recorded
                        .iter()
                        .any(|b| a.project != b.project && a.history != b.history)
                })
            })
            .map(|(member, recorded)| {
                let mut recorded = recorded.clone();
                recorded.sort();
                (member.clone(), recorded)
            })
            .collect()
    }

    pub fn declares(&self, member: &RepoPath, branch: &str) -> bool {
        self.declarations.declares(member, branch)
    }

    /// The live weave branches that declare `branch` for `member`, as an
    /// operator reads them.
    pub fn declarers(&self, member: &RepoPath, branch: &str) -> Vec<String> {
        self.declarations
            .declarers(member, branch)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    pub fn declarations(&self) -> &crate::declarations::LiveDeclarations {
        &self.declarations
    }

    pub fn is_recorded(&self, branch: &str) -> bool {
        self.recorded.contains(branch)
    }
}

/// The commit a lock pins for a member, as this checkout can see it.
#[derive(Debug, Clone)]
pub enum Pin {
    None,
    Unreachable,
    At(ResolvedRevisionId),
}

pub fn pin_of(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    lock: Option<&LockFile>,
    path: &RepoPath,
) -> Result<Pin, crate::vcs::VcsError> {
    let Some(entry) = lock.and_then(|lock| lock.get_entry(path)) else {
        return Ok(Pin::None);
    };
    let spelled = crate::vcs::Spelled::in_lock(entry.version.as_str());
    Ok(match views.handle(vcs, dir)?.resolve_spelled(&spelled)? {
        Some(at) => Pin::At(at),
        None => Pin::Unreachable,
    })
}

/// What finding a member's expected branch `E` made of the refs.
#[derive(Debug, Clone)]
pub enum Found {
    /// A local branch to use as it is.
    Local { tip: ResolvedRevisionId },
    /// A local branch that is given the upstream of its own name first.
    LocalGivenUpstream {
        tip: ResolvedRevisionId,
        upstream: Upstream,
    },
    /// A local branch taking in from a branch of another name.
    Foreign { upstream: Upstream },
    /// Only a remote has it: created from the upstream.
    OnRemote {
        upstream: Upstream,
        tip: ResolvedRevisionId,
    },
    /// Nowhere.
    Nowhere,
}

pub(crate) fn find_e(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    entry: &RepoEntry,
    branch: &RawRefName,
) -> anyhow::Result<Found> {
    let local = views
        .store(vcs, dir)
        .map(|view| view.resolved_tip(branch))?;
    let copies = views.store(vcs, dir).map(|view| view.copies_of(branch))?;
    let chosen = || -> anyhow::Result<Option<crate::vcs::RemoteTip>> {
        match copies.as_slice() {
            [] => Ok(None),
            [only] => Ok(Some(only.clone())),
            several => {
                let url_remote = crate::url_remote::present(vcs, views, dir, &entry.url)?;
                let Some(url_remote) = url_remote else {
                    return Ok(None);
                };
                let home = views
                    .store(vcs, dir)
                    .map(|view| view.home_remote(&url_remote))?;
                Ok(several.iter().find(|copy| copy.remote == home).cloned())
            }
        }
    };
    let same_name = |remote: crate::vcs::RemoteHandle| Upstream {
        remote,
        branch: branch.clone(),
    };
    match local {
        Some(tip) => match views
            .store(vcs, dir)
            .map(|view| view.takes_in_from(branch).cloned())?
        {
            Some(upstream) if upstream.branch == *branch => Ok(Found::Local { tip }),
            Some(upstream) => Ok(Found::Foreign { upstream }),
            None => Ok(match chosen()? {
                Some(copy) => Found::LocalGivenUpstream {
                    tip,
                    upstream: same_name(copy.remote),
                },
                None => Found::Local { tip },
            }),
        },
        None => Ok(match chosen()? {
            Some(copy) => Found::OnRemote {
                upstream: same_name(copy.remote),
                tip: copy.tip,
            },
            None => Found::Nowhere,
        }),
    }
}

/// The member `repo` declares `branch`, which exists nowhere: not locally, not
/// on a remote as last fetched.
pub(crate) fn declared_nowhere(
    repo: impl std::fmt::Display,
    dir: &Path,
    branch: impl std::fmt::Display,
) -> crate::diagnosis::Judging {
    let branch = branch.to_string();
    State::NameNoSuchBranch
        .of(&repo)
        .member()
        .subject(&branch)
        .bind("<m>", repo)
        .bind("<b>", branch)
        .checkout(dir)
}

/// The member `m` is detached at `pin`, which neither `branch` nor its
/// upstream reaches: the commits of `pin` both lack are listed, oldest first,
/// as the ones a copy onto `branch` takes.
pub(crate) fn not_on_declared_branch(
    views: &crate::views::Views,
    m: &Member<'_>,
    repo: impl std::fmt::Display,
    branch: &str,
    pin: &ResolvedRevisionId,
) -> anyhow::Result<crate::diagnosis::Judging> {
    let name = RawRefName::new(branch);
    let view = views.store(m.vcs, m.dir)?;
    let excluding = view
        .resolved_tip(&name)
        .into_iter()
        .chain(view.copies_of(&name).into_iter().map(|copy| copy.tip))
        .map(|tip| tip.id().clone())
        .collect();
    let mut commits = views
        .store_handle(m.vcs, m.dir)?
        .history()
        .commits(&crate::vcs::Range {
            to: vec![pin.id().clone()],
            excluding,
            ..crate::vcs::Range::default()
        })?;
    commits.reverse();
    Ok(State::PinNotOnDeclaredBranch
        .of(&repo)
        .member()
        .subject(branch)
        .checkout(m.dir)
        .bind("<m>", m.path)
        .bind("<b>", branch)
        .bind_list("<ids>", commits.iter().map(|c| c.id.short()))
        .listing(
            commits
                .iter()
                .map(|c| format!("{} {}", c.id.short(), c.summary)),
        ))
}

/// How a member is expected to sit, and why it sits there.
#[derive(Debug, Clone)]
pub enum Target {
    /// On the branch, created first where the refs call for it, and
    /// fast-forwarded to the pin where it is behind.
    Branch {
        name: RawRefName,
        found: Found,
        fast_forward_to: Option<ResolvedRevisionId>,
    },
    /// Detached at the pin.
    Detached {
        at: ResolvedRevisionId,
        why: DetachedBecause,
    },
    /// Where it is: the pin is missing or unreachable and no branch is found.
    AsFound,
}

#[derive(Debug, Clone)]
pub enum DetachedBecause {
    Workspace,
    CheckedOutElsewhere { branch: String, at: Vec<PathBuf> },
    NotOnDeclaredBranch { branch: String },
}

impl DetachedBecause {
    pub fn fact(&self) -> Option<Fact> {
        match self {
            Self::CheckedOutElsewhere { branch, at } => Some(Fact {
                kind: FactKind::Checkout,
                about: Some(format!(
                    "stays at its pin on no branch, as {branch} is checked out in {}",
                    at.iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
            }),
            Self::Workspace | Self::NotOnDeclaredBranch { .. } => None,
        }
    }
}

/// What a member's expected state is, read from the refs.
#[derive(Debug, Clone)]
pub struct Plan {
    pub target: Target,
    pub pin: Pin,
    /// The declared branch that exists nowhere, which no alignment creates.
    pub unfound: Option<String>,
    /// A feature's member branch found nowhere for a member with no pin,
    /// which no alignment creates.
    pub unaligned: bool,
}

/// One member as the engine sees it: where it sits in this workspace.
pub struct Member<'a> {
    pub path: &'a RepoPath,
    pub entry: &'a RepoEntry,
    pub dir: &'a Path,
    pub vcs: &'a dyn Vcs,
}

/// The member's branch, and its files, forward to `pin`.
fn advance(
    views: &crate::views::Views,
    m: &Member<'_>,
    pin: &ResolvedRevisionId,
) -> anyhow::Result<()> {
    views.bring_to(
        m.vcs,
        m.dir,
        crate::vcs::BringTo::Advance {
            to: pin.id().clone(),
            warrant: crate::vcs::MoveWarrant::FastForward,
        },
        None,
    )?;
    Ok(())
}

fn reaches(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    pin: &ResolvedRevisionId,
    tip: &ResolvedRevisionId,
) -> anyhow::Result<bool> {
    Ok(views
        .store_handle(vcs, dir)?
        .history()
        .is_ancestor(pin.id(), tip.id())?)
}

fn checked_out_elsewhere(
    views: &crate::views::Views,
    m: &Member<'_>,
    branch: &RawRefName,
) -> anyhow::Result<Vec<PathBuf>> {
    let own = crate::path_spelling::CanonicalPath::of(m.dir);
    Ok(views
        .store(m.vcs, m.dir)
        .map(|view| view.holders(branch))?
        .into_iter()
        .filter(|p| crate::path_spelling::CanonicalPath::of(p) != own)
        .collect())
}

/// The commit the checkout at `dir`, detached, stands on, where that is unpushed
/// and on no branch, and `own` is behind it and free to be moved there: as `jj
/// commit` leaves the two.
fn left_behind_by_jj(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    own: &RawRefName,
) -> Option<ResolvedRevisionId> {
    if crate::engine::running() != crate::engine::Engine::Jj {
        return None;
    }
    let store = views.store(vcs, dir).ok()?;
    let (tip, head) = (store.resolved_tip(own)?, views.head(vcs, dir).ok()?);
    let is_free = store.holders(own).is_empty();
    let on_top = is_free && reaches(vcs, views, dir, &tip, &head).ok()?;
    let unpushed = views.stray_commits(vcs, dir, head.id(), None, None).ok()?;
    (on_top && !unpushed.is_empty()).then_some(head)
}

/// The project repo at `project_dir`, judged on no branch: its choices name
/// the commit it stands on and the branch it left, where the VCS knows it.
pub fn detached_project(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    project: &ProjectName,
) -> crate::diagnosis::Judging {
    let mut judging = State::AlignmentProjectDetached
        .of(crate::workspace::project_rel_path(project))
        .project_repo()
        .checkout(project_dir);
    if let Ok(head) = views.head(vcs, project_dir) {
        judging = judging.bind("<sha>", head.id().short());
    }
    let still_there = |left: &crate::vcs::RawRefName| {
        matches!(
            views
                .store(vcs, project_dir)
                .map(|view| view.resolved_tip(left)),
            Ok(Some(_))
        )
    };
    if let Some(left) = views
        .checkout(vcs, project_dir)
        .ok()
        .and_then(|seen| seen.left.clone())
    {
        if still_there(&left) {
            judging = judging.bind("<b>", left.as_str());
        }
    }
    let own = read_state(vcs, views, project_dir).map(|reading| reading.state.aligned);
    if let Ok(Some(Aligned::Branch(own))) = own {
        let own = RawRefName::new(own);
        if let Some(at) = left_behind_by_jj(vcs, views, project_dir, &own) {
            return judging
                .bind("<own>", &own)
                .bind("<at>", at.id().short())
                .only_forms(&[Form::BringBranchAlongThenSwitch]);
        }
    }
    judging
}

/// The line for a project repo whose HEAD is on no branch and whose
/// workspace was not made detached: the commits it holds that no branch
/// reaches, listed, with the choice that keeps them where it holds any, else
/// the one that returns the project repo to a branch. One a merge of its
/// edits left set back is judged as that.
pub fn project_detached(
    views: &crate::views::Views,
    project_dir: &Path,
    project: &ProjectName,
) -> anyhow::Result<crate::diagnosis::Judging> {
    let vcs = project_vcs();
    let held = JudgedCheckout::here(crate::workspace::project_rel_path(project), project_dir)
        .held_by_operation(&*vcs, views)?;
    if let Some(back) = held.filter(|held| held.judged_state() == State::EditsSetBack) {
        return Ok(back.project_repo());
    }
    let head = views.head(&*vcs, project_dir)?;
    let held = views.stray_commits(&*vcs, project_dir, head.id(), None, None)?;
    let choice = if held.is_empty() {
        &[crate::diagnosis::ChoiceId::C30][..]
    } else {
        use crate::diagnosis::ChoiceId::{BringBranchAlong, C14};
        &[BringBranchAlong, C14]
    };
    Ok(detached_project(vcs.as_ref(), views, project_dir, project)
        .listing(held.iter().map(|c| {
            format!(
                "{} {}",
                crate::vcs::short_revision(c.id.as_str()),
                c.subject
            )
        }))
        .checkout(project_dir)
        .only(choice))
}

pub struct Aligner {
    pub root: PathBuf,
    pub project: ProjectName,
    pub project_dir: PathBuf,
    pub mode: Mode,
    pub standing: ProjectStanding,
    pub state: WorkspaceState,
    pub corrupt: Option<String>,
    pub accounting: Accounting,
    pub record: Option<(BranchName, Record)>,
    checked_out: Option<String>,
    outgoing: Option<Box<Aligner>>,
    carry_edits: bool,
}

impl Aligner {
    /// Read the workspace the project repo at `<root>/projects/<project>`
    /// belongs to. The project repo's branch must be recorded, or the
    /// workspace detached.
    pub fn open(
        views: &crate::views::Views,
        root: &Path,
        project: &ProjectName,
        accounting: Accounting,
    ) -> anyhow::Result<Self> {
        let root = root.to_path_buf();
        let project_dir = crate::workspace::project_dir(&root, project);
        let vcs = project_vcs();
        let reading = read_state(vcs.as_ref(), views, &project_dir)?;
        let head = if views.handle(&*vcs, &project_dir).is_ok() {
            Some(views.on(&*vcs, &project_dir)?)
        } else {
            None
        };
        let checked_out = match &head {
            Some(On::Branch { name, .. }) => Some(name.as_str().to_owned()),
            _ => None,
        };
        let mut record = None;
        let mode = match (&head, &checked_out) {
            (None, _) => Mode::Declared,
            (Some(_), Some(branch)) => {
                let name = BranchName::parse(vcs.as_ref(), branch).map_err(|e| {
                    crate::untokened!(
                        InternalInvariant,
                        "`{branch}` is not a usable weave branch name: {e:?}"
                    )
                })?;
                let store = Store::open(vcs.as_ref(), views, &project_dir)?;
                let lookup = store.view()?.lookup(&name);
                if let Lookup::Unreadable(_) = &lookup {
                    return Err(crate::branch::judge_lookup(
                        vcs.as_ref(),
                        views,
                        &store,
                        project,
                        &project_dir,
                        &name,
                        lookup,
                    )?
                    .refused());
                }
                let mode = match &lookup {
                    Lookup::Value(Record::Feature { .. }) => Mode::Feature {
                        branch: branch.clone(),
                    },
                    _ => Mode::Declared,
                };
                if let Lookup::Value(value) = lookup {
                    record = Some((name, value));
                }
                mode
            }
            (Some(_), None) => Mode::Detached,
        };
        let standing = match (&mode, &reading.state.aligned) {
            (Mode::Detached, Some(Aligned::Detached)) => ProjectStanding::Aligned,
            (Mode::Detached, _) => ProjectStanding::Detached,
            (_, None) => ProjectStanding::Unaligned,
            (_, Some(Aligned::Detached)) => ProjectStanding::Unaligned,
            (_, Some(Aligned::Branch(aligned))) => {
                if checked_out.as_deref() == Some(aligned.as_str()) {
                    ProjectStanding::Aligned
                } else if views
                    .store(&*vcs, &project_dir)
                    .map(|view| view.resolved_tip(&RawRefName::new(aligned.clone())))?
                    .is_some()
                {
                    ProjectStanding::Moved {
                        aligned: aligned.clone(),
                    }
                } else {
                    ProjectStanding::Unaligned
                }
            }
        };
        Ok(Self {
            root,
            project: project.clone(),
            project_dir,
            mode,
            standing,
            state: reading.state,
            corrupt: reading.corrupt,
            accounting,
            record,
            checked_out,
            outgoing: None,
            carry_edits: false,
        })
    }

    /// The workspace as it will read once the project repo is on `branch`
    /// (`None`: detached), judged before the project repo moves. Members that
    /// hold edits move as the VCS carries them.
    pub fn prospective(
        views: &crate::views::Views,
        root: &Path,
        project: &ProjectName,
        accounting: Accounting,
        branch: Option<(&BranchName, &Record)>,
    ) -> anyhow::Result<Self> {
        let project_dir = crate::workspace::project_dir(root, project);
        let reading = read_state(project_vcs().as_ref(), views, &project_dir)?;
        let (mode, checked_out) = match branch {
            Some((name, Record::Feature { .. })) => (
                Mode::Feature {
                    branch: name.to_string(),
                },
                Some(name.to_string()),
            ),
            Some((name, Record::Declared)) => (Mode::Declared, Some(name.to_string())),
            None => (Mode::Detached, None),
        };
        Ok(Self {
            root: root.to_path_buf(),
            project: project.clone(),
            project_dir,
            mode,
            standing: ProjectStanding::Aligned,
            state: reading.state,
            corrupt: reading.corrupt,
            accounting,
            record: branch.map(|(name, record)| (name.clone(), record.clone())),
            checked_out,
            outgoing: None,
            carry_edits: true,
        })
    }

    /// Move a member that holds edits as the VCS carries them: only edits the
    /// move would overwrite hold it back.
    pub fn carrying_edits(mut self) -> Self {
        self.carry_edits = true;
        self
    }

    /// Count a member aligned for `outgoing`'s branch as one that may be left,
    /// as a switch of the presented project does.
    pub fn leaving(mut self, outgoing: Aligner) -> Self {
        self.outgoing = Some(Box::new(outgoing));
        self
    }

    /// The branch the project repo has checked out.
    pub fn checked_out(&self) -> Option<&str> {
        self.checked_out.as_deref()
    }

    /// [`project_detached`] for this workspace's project repo.
    pub fn project_detached(
        &self,
        views: &crate::views::Views,
    ) -> anyhow::Result<crate::diagnosis::Judging> {
        project_detached(views, &self.project_dir, &self.project)
    }

    /// The aligned branch as a choice spells it: its name, or `detached`.
    pub fn state_aligned_text(&self) -> String {
        match &self.state.aligned {
            Some(Aligned::Branch(name)) => name.clone(),
            Some(Aligned::Detached) => "detached".to_owned(),
            None => String::new(),
        }
    }

    pub fn is_detached_workspace(&self) -> bool {
        self.mode == Mode::Detached && self.standing == ProjectStanding::Aligned
    }

    /// The branch `E` a member sits on in this workspace, and whether it is
    /// the branch its entry declares rather than the feature's own.
    pub(crate) fn wanted(&self, role: Role, entry: &RepoEntry) -> (RawRefName, bool) {
        match (&self.mode, role) {
            (Mode::Feature { branch }, Role::Owned | Role::Fork) => {
                (RawRefName::new(branch.clone()), false)
            }
            _ => (
                RawRefName::new(entry.branch.local_counterpart().as_str()),
                true,
            ),
        }
    }

    /// Usability: the member's expected state against its pin.
    pub fn plan(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        lock: Option<&LockFile>,
    ) -> anyhow::Result<Plan> {
        let pin = pin_of(m.vcs, views, m.dir, lock, m.path)?;
        let (branch, declared) = self.wanted(m.entry.role, m.entry);
        let found = find_e(m.vcs, views, m.dir, m.entry, &branch)?;
        let unfound =
            (declared && matches!(found, Found::Nowhere)).then(|| branch.as_str().to_owned());
        let unaligned = !declared
            && matches!(found, Found::Nowhere)
            && matches!(pin, Pin::None)
            && self.mode != Mode::Detached;
        let target = match (&pin, self.mode == Mode::Detached) {
            (Pin::At(at), true) => Target::Detached {
                at: at.clone(),
                why: DetachedBecause::Workspace,
            },
            (Pin::None, _) => match &found {
                Found::Foreign { .. } | Found::Nowhere => Target::AsFound,
                _ if !checked_out_elsewhere(views, m, &branch)?.is_empty() => Target::AsFound,
                _ => Target::Branch {
                    name: branch,
                    found,
                    fast_forward_to: None,
                },
            },
            (Pin::Unreachable, _) => Target::AsFound,
            (Pin::At(_), false) if unfound.is_some() => Target::AsFound,
            (Pin::At(at), false) => self.usable(views, m, &branch, declared, found, at.clone())?,
        };
        Ok(Plan {
            target,
            pin,
            unfound,
            unaligned,
        })
    }

    fn usable(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        branch: &RawRefName,
        declared: bool,
        found: Found,
        pin: ResolvedRevisionId,
    ) -> anyhow::Result<Target> {
        let elsewhere = checked_out_elsewhere(views, m, branch)?;
        if !elsewhere.is_empty() {
            return Ok(Target::Detached {
                at: pin,
                why: DetachedBecause::CheckedOutElsewhere {
                    branch: branch.as_str().to_owned(),
                    at: elsewhere,
                },
            });
        }
        let tip = match &found {
            Found::Local { tip } | Found::LocalGivenUpstream { tip, .. } => Some(tip.clone()),
            Found::OnRemote { tip, .. } => Some(tip.clone()),
            Found::Foreign { .. } | Found::Nowhere => None,
        };
        if declared {
            let upstream_tip = match &found {
                Found::Local { .. } | Found::LocalGivenUpstream { .. } => views
                    .store(m.vcs, m.dir)
                    .map(|view| view.copies_of(branch))?
                    .into_iter()
                    .map(|copy| copy.tip)
                    .collect::<Vec<_>>(),
                Found::OnRemote { tip, .. } => vec![tip.clone()],
                _ => Vec::new(),
            };
            let mut on_declared = false;
            for tip in tip.iter().chain(upstream_tip.iter()) {
                if reaches(m.vcs, views, m.dir, &pin, tip)? {
                    on_declared = true;
                    break;
                }
            }
            if !matches!(found, Found::Foreign { .. } | Found::Nowhere) && !on_declared {
                return Ok(Target::Detached {
                    at: pin,
                    why: DetachedBecause::NotOnDeclaredBranch {
                        branch: branch.as_str().to_owned(),
                    },
                });
            }
        }
        let fast_forward_to = match &found {
            Found::Local { tip } | Found::LocalGivenUpstream { tip, .. }
                if *tip != pin && reaches(m.vcs, views, m.dir, tip, &pin)? =>
            {
                Some(pin)
            }
            _ => None,
        };
        Ok(Target::Branch {
            name: branch.clone(),
            found,
            fast_forward_to,
        })
    }

    /// Whether the member sits where the plan says, by attachment.
    pub fn is_aligned(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        plan: &Plan,
    ) -> anyhow::Result<bool> {
        let head = match views.at_rest(m.vcs, m.dir)? {
            Some(on) => on,
            None => views.on(m.vcs, m.dir)?,
        };
        Ok(match (&plan.target, &head) {
            (Target::AsFound, _) => true,
            (Target::Detached { at, .. }, On::Detached { at: now }) => now == at.id(),
            (Target::Detached { .. }, _) => false,
            (
                Target::Branch { name, found, .. },
                On::Branch {
                    name: on,
                    tip: Some(_),
                },
            ) => on == name && !matches!(found, Found::Nowhere | Found::OnRemote { .. }),
            (Target::Branch { .. }, _) => false,
        })
    }

    /// What a member that is not aligned is standing on.
    pub fn standing_of(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        plan: &Plan,
    ) -> anyhow::Result<Off> {
        let head = views.on(m.vcs, m.dir)?;
        let onto = match &plan.target {
            Target::Branch {
                found:
                    Found::Local { tip }
                    | Found::LocalGivenUpstream { tip, .. }
                    | Found::OnRemote { tip, .. },
                ..
            } => Some(tip.clone()),
            Target::Detached { at, .. } => Some(at.clone()),
            _ => None,
        };
        Ok(match head {
            On::Branch {
                name: leaving,
                tip: Some(_),
            } => {
                let tip = views.head(m.vcs, m.dir)?;
                let mut stray = views.stray_commits(
                    m.vcs,
                    m.dir,
                    tip.id(),
                    Some(&leaving),
                    onto.as_ref().map(ResolvedRevisionId::id),
                )?;
                let wanted = self.wanted(m.entry.role, m.entry).0;
                if let (false, Some(wanted_tip)) = (
                    stray.is_empty(),
                    views
                        .store(m.vcs, m.dir)
                        .map(|view| view.resolved_tip(&wanted))?,
                ) {
                    let ids: Vec<_> = stray.iter().map(|c| c.id.clone()).collect();
                    let copied: BTreeSet<_> = views
                        .store_handle(m.vcs, m.dir)?
                        .history()
                        .commits(&crate::vcs::Range {
                            to: vec![wanted_tip.id().clone()],
                            excluding: ids,
                            ..crate::vcs::Range::default()
                        })?
                        .into_iter()
                        .filter_map(|c| c.copied_from)
                        .collect();
                    stray.retain(|c| !copied.contains(&c.id));
                }
                Off::OnBranch {
                    branch: leaving.to_string(),
                    stray,
                }
            }
            On::Branch { name, tip: None } => Off::OnBranch {
                branch: name.as_str().to_owned(),
                stray: Vec::new(),
            },
            On::Detached { at } => {
                let unpushed = views.stray_commits(m.vcs, m.dir, &at, None, None)?;
                if unpushed.is_empty() {
                    Off::DetachedElsewhere
                } else {
                    Off::DetachedUnpushed { commits: unpushed }
                }
            }
        })
    }

    fn may_leave(&self, m: &Member<'_>, off: &Off) -> bool {
        match off {
            Off::DetachedElsewhere => true,
            Off::DetachedUnpushed { .. } => false,
            Off::OnBranch { branch, stray } => {
                stray.is_empty()
                    || self.accounting.declares(m.path, branch)
                    || self.accounting.is_recorded(branch)
                    || self.aligned_for_aligned_branch(m, branch)
            }
        }
    }

    fn aligned_for_aligned_branch(&self, m: &Member<'_>, branch: &str) -> bool {
        self.held_by_aligned_branch(m, branch)
            || self
                .outgoing
                .as_ref()
                .is_some_and(|outgoing| outgoing.aligned_for_aligned_branch(m, branch))
    }

    fn held_by_aligned_branch(&self, m: &Member<'_>, branch: &str) -> bool {
        let Some(Aligned::Branch(aligned)) = &self.state.aligned else {
            return false;
        };
        let Some(stored) = self.state.stored.get(aligned) else {
            return false;
        };
        let Some(entry) = stored.entries.get(m.path.as_str()) else {
            return false;
        };
        match (stored.mode, entry.role) {
            (crate::records::Mode::Feature, Role::Owned | Role::Fork) => aligned == branch,
            _ => entry.branch.local_counterpart().as_str() == branch,
        }
    }
}

/// A member that is not in its expected state, and what it is on instead.
#[derive(Debug, Clone)]
pub enum Off {
    OnBranch {
        branch: String,
        stray: Vec<CommitSummary>,
    },
    DetachedElsewhere,
    DetachedUnpushed {
        commits: Vec<CommitSummary>,
    },
}

/// What aligning one member did.
#[derive(Debug)]
pub enum Applied {
    Aligned {
        moved_from: Option<String>,
        facts: Vec<Fact>,
        /// Lines that report the state the member was put in.
        notes: Vec<Judged>,
    },
    /// Not moved; the lines say why and what the operator can run.
    Left { judged: Vec<Judged> },
}

impl Aligner {
    /// Put the member in its expected state when it may move there.
    pub fn apply(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        plan: &Plan,
        repo: &dyn std::fmt::Display,
    ) -> anyhow::Result<Applied> {
        if views.at_rest(m.vcs, m.dir)?.is_none() {
            views.finish_own_in(m.vcs, m.dir, crate::vcs::Operation::Switch)?;
        }
        let facts: Vec<Fact> = match &plan.target {
            Target::Detached { why, .. } => why.fact().into_iter().collect(),
            _ => Vec::new(),
        };
        let mut notes = self.notes(views, m, plan, repo)?;
        notes.extend(Self::pin_note(m, plan, repo));
        if let Target::Branch {
            found: Found::Foreign { upstream },
            name,
            ..
        } = &plan.target
        {
            return Ok(Applied::Left {
                judged: vec![State::PushBranchForeignUpstream
                    .of(repo)
                    .member()
                    .subject(format!(
                        "{name} takes in from {}/{}",
                        upstream.remote, upstream.branch
                    ))
                    .checkout(m.dir)
                    .bind("<b>", name)
                    .judge(m.vcs)],
            });
        }
        if let Target::Branch {
            found: Found::LocalGivenUpstream { upstream, .. },
            name,
            ..
        } = &plan.target
        {
            views.store_write(m.vcs, m.dir, |store, seen| {
                Ok((
                    (),
                    store.set_takes_in_from(name, seen.takes_in_from(name), Some(upstream))?,
                ))
            })?;
        }
        if self.is_aligned(views, m, plan)? {
            self.finish_in_place(views, m, plan)?;
            return Ok(Applied::Aligned {
                moved_from: None,
                facts,
                notes,
            });
        }
        let blocked = self.blocked(views, m, plan, repo)?;
        if !blocked.is_empty() {
            return Ok(Applied::Left { judged: blocked });
        }
        let off = self.standing_of(views, m, plan)?;
        let departure = Departure(());
        let moved_from = match &off {
            Off::OnBranch { branch, .. }
                if !self.accounting.declares(m.path, branch)
                    && !self.accounting.is_recorded(branch)
                    && !self.aligned_for_aligned_branch(m, branch) =>
            {
                Some(branch.clone())
            }
            _ => None,
        };
        self.move_to(views, m, plan, &departure)?;
        Ok(Applied::Aligned {
            moved_from,
            facts,
            notes,
        })
    }

    /// Refuse a plan that would switch the member onto a branch a live
    /// landing claim of another op names. A verb judging a move it has not
    /// begun calls this; an op's own alignment under its claim does not.
    pub fn refuse_claimed(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        plan: &Plan,
    ) -> anyhow::Result<()> {
        let Target::Branch { name, .. } = &plan.target else {
            return Ok(());
        };
        if self.is_aligned(views, m, plan)? {
            return Ok(());
        }
        crate::landing_claim::refuse_moving_claimed(
            crate::vcs::project_vcs().as_ref(),
            views,
            &self.project_dir,
            &self.project,
            &[(
                crate::manifest::RepoKey::Member(m.path.clone()),
                name.as_str().to_owned(),
            )],
            None,
        )
    }

    /// The lines that say why a member cannot move to where its plan puts it:
    /// none where it is there already, or may leave where it is; only the
    /// operation in progress where it is stopped in one. A detached checkout
    /// already at its branch's commit keeps its edits as it is put on it.
    pub fn blocked(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        plan: &Plan,
        repo: &dyn std::fmt::Display,
    ) -> anyhow::Result<Vec<Judged>> {
        if self.is_aligned(views, m, plan)? {
            return Ok(Vec::new());
        }
        let facts: Vec<Fact> = match &plan.target {
            Target::Detached { why, .. } => why.fact().into_iter().collect(),
            _ => Vec::new(),
        };
        let off = self.standing_of(views, m, plan)?;
        let at = JudgedCheckout::here(repo, m.dir);
        if let Some(stopped) = at.held_by_operation(m.vcs, views)? {
            return Ok(vec![stopped.judge(m.vcs)]);
        }
        let only_attaches = matches!(off, Off::DetachedElsewhere)
            && matches!(plan.target, Target::Branch { .. })
            && Self::destination(views, m, plan)? == Some(views.head(m.vcs, m.dir)?);
        let written = std::cell::OnceCell::new();
        let at_risk = |edit: &Edit| {
            let stays = only_attaches && !matches!(edit.kind, EditKind::Unresolved(_));
            edit.is_tracked()
                && !stays
                && (!self.carry_edits
                    || match written.get_or_init(|| self.written(views, m, plan)) {
                        Ok(Some(written)) => written.contains(&edit.path),
                        Ok(None) => true,
                        Err(_) => false,
                    })
        };
        let edits = at.held_by_edits(m.vcs, views, Counting::Where(&at_risk))?;
        if let Some(Err(e)) = written.into_inner() {
            return Err(e);
        }
        if edits.is_none() {
            Self::refuse_edits_that_cannot_move(views, m, plan)
                .with_context(|| repo.to_string())?;
            if self.may_leave(m, &off) {
                return Ok(Vec::new());
            }
        }
        let mut judged = vec![self.judge_off(views, m, &off, repo, &facts)];
        judged.extend(edits.map(|edits| edits.judge(m.vcs)));
        Ok(judged)
    }

    /// Refuse an edit that the backend cannot carry to the plan's commit.
    fn refuse_edits_that_cannot_move(
        views: &crate::views::Views,
        m: &Member<'_>,
        plan: &Plan,
    ) -> anyhow::Result<()> {
        let Some(to) = Self::destination(views, m, plan)? else {
            return Ok(());
        };
        if views.head(m.vcs, m.dir).is_ok_and(|from| from != to) {
            let seen = views.checkout(m.vcs, m.dir)?;
            let checkout = views.handle(m.vcs, m.dir)?;
            checkout.refuse_edits_it_cannot_move(&seen, to.id())?;
        }
        Ok(())
    }

    /// The commit the plan leaves the member's checkout at, where it has one.
    fn destination(
        views: &crate::views::Views,
        m: &Member<'_>,
        plan: &Plan,
    ) -> anyhow::Result<Option<ResolvedRevisionId>> {
        Ok(match &plan.target {
            Target::AsFound => None,
            Target::Detached { at, .. } => Some(at.clone()),
            Target::Branch {
                fast_forward_to: Some(to),
                ..
            } => Some(to.clone()),
            Target::Branch { found, .. } => match (found, &plan.pin) {
                (Found::Local { tip } | Found::LocalGivenUpstream { tip, .. }, _) => {
                    Some(tip.clone())
                }
                (Found::OnRemote { tip, .. }, Pin::At(pin))
                    if reaches(m.vcs, views, m.dir, pin, tip)? =>
                {
                    Some(pin.clone())
                }
                (Found::OnRemote { tip, .. }, _) => Some(tip.clone()),
                (Found::Nowhere, Pin::At(pin)) => Some(pin.clone()),
                (Found::Foreign { .. } | Found::Nowhere, _) => None,
            },
        })
    }

    /// The files the move to the plan's commit writes; `None` where that
    /// commit is not known, so any file may be one.
    fn written(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        plan: &Plan,
    ) -> anyhow::Result<Option<Vec<String>>> {
        let Some(to) = Self::destination(views, m, plan)? else {
            return Ok(None);
        };
        let from = views.head(m.vcs, m.dir)?;
        Ok(Some(
            views
                .store_handle(m.vcs, m.dir)?
                .history()
                .changed_paths(from.id(), to.id())?,
        ))
    }

    /// The refusal for a member that is not where its plan puts it, `None`
    /// where it is, or where the plan leaves it as found. A member stopped in
    /// a VCS operation is refused for that operation alone: where it stands
    /// mid-operation is the operation's, not its alignment.
    pub fn refusal(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        plan: &Plan,
        repo: &dyn std::fmt::Display,
    ) -> anyhow::Result<Option<Judged>> {
        self.refusal_in(views, m, plan, repo, None)
    }

    /// [`Aligner::refusal`] for a checkout judged in `workspace`, not the one
    /// the verb runs in: its choices run there.
    pub fn refusal_in(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        plan: &Plan,
        repo: &dyn std::fmt::Display,
        workspace: Option<&Path>,
    ) -> anyhow::Result<Option<Judged>> {
        if matches!(plan.target, Target::AsFound) || self.is_aligned(views, m, plan)? {
            return Ok(None);
        }
        let at = JudgedCheckout::here(repo, m.dir).elsewhere(workspace);
        if let Some(busy) = at.held_by_operation(m.vcs, views)? {
            return Ok(Some(busy.judge(m.vcs)));
        }
        let facts: Vec<Fact> = match &plan.target {
            Target::Detached { why, .. } => why.fact().into_iter().collect(),
            _ => Vec::new(),
        };
        let off = self.standing_of(views, m, plan)?;
        let mut judging = self.judging_off(views, m, &off, repo, &facts);
        if let Some(workspace) = workspace {
            judging = judging.elsewhere(workspace);
        }
        Ok(Some(judging.judge(m.vcs)))
    }

    pub fn pin_note(m: &Member<'_>, plan: &Plan, repo: &dyn std::fmt::Display) -> Option<Judged> {
        let state = match plan.pin {
            Pin::At(_) => return None,
            Pin::None => State::PinNone,
            Pin::Unreachable => State::PinUnreachable,
        };
        Some(
            state
                .of(repo)
                .member()
                .checkout(m.dir)
                .bind("<m>", m.path)
                .judge(m.vcs),
        )
    }

    fn notes(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        plan: &Plan,
        repo: &dyn std::fmt::Display,
    ) -> anyhow::Result<Vec<Judged>> {
        if let Some(branch) = &plan.unfound {
            return Ok(vec![declared_nowhere(repo, m.dir, branch).judge(m.vcs)]);
        }
        if plan.unaligned {
            return Ok(vec![State::AlignmentUnaligned
                .of(repo)
                .member()
                .checkout(m.dir)
                .bind("<m>", m.path)
                .judge(m.vcs)]);
        }
        Ok(match &plan.target {
            Target::Detached {
                at,
                why: DetachedBecause::NotOnDeclaredBranch { branch },
            } => vec![not_on_declared_branch(views, m, repo, branch, at)?.judge(m.vcs)],
            _ => Vec::new(),
        })
    }

    fn finish_in_place(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        plan: &Plan,
    ) -> anyhow::Result<()> {
        if let Target::Branch {
            fast_forward_to: Some(pin),
            ..
        } = &plan.target
        {
            if views.on(m.vcs, m.dir)?.attached().is_some() {
                advance(views, m, pin)?;
            }
        }
        Ok(())
    }

    fn move_to(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        plan: &Plan,
        departure: &Departure,
    ) -> anyhow::Result<()> {
        let head = views.on(m.vcs, m.dir)?;
        match &plan.target {
            Target::AsFound => {}
            Target::Detached { at, .. } => match head {
                On::Branch { tip: Some(_), .. } | On::Detached { .. } => {
                    views.bring_to(
                        m.vcs,
                        m.dir,
                        crate::vcs::BringTo::Detach {
                            at: at.id().clone(),
                            departure: *departure,
                        },
                        None,
                    )?;
                }
                On::Branch { tip: None, .. } => {
                    return Err(crate::untokened!(
                        InternalInvariant,
                        "{}: an unborn branch cannot be detached",
                        m.path
                    ))
                }
            },
            Target::Branch {
                name,
                found,
                fast_forward_to,
            } => {
                match found {
                    Found::OnRemote { upstream, tip } => {
                        let at = match &plan.pin {
                            Pin::At(pin) if reaches(m.vcs, views, m.dir, pin, tip)? => pin.clone(),
                            _ => tip.clone(),
                        };
                        views.store_write(m.vcs, m.dir, |store, _| {
                            Ok((
                                (),
                                crate::vcs::create_branch(store, name, at.id(), Some(upstream))?,
                            ))
                        })?;
                    }
                    Found::Nowhere => {
                        let Pin::At(pin) = &plan.pin else {
                            return Ok(());
                        };
                        views.store_write(m.vcs, m.dir, |store, _| {
                            Ok(((), crate::vcs::create_branch(store, name, pin.id(), None)?))
                        })?;
                    }
                    _ => {}
                }
                let tip: ResolvedRevisionId = views
                    .store(m.vcs, m.dir)?
                    .branches
                    .get(name)
                    .map(|facts| facts.tip.clone().into())
                    .ok_or_else(|| {
                        crate::untokened!(
                            InternalInvariant,
                            "{}: branch {name} is absent after it was created",
                            m.path
                        )
                    })?;
                views.switch_to(m.vcs, m.dir, name, &tip, *departure)?;
                if let Some(pin) = fast_forward_to {
                    if views.on(m.vcs, m.dir)?.attached().is_some() {
                        advance(views, m, pin)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn judge_off(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        off: &Off,
        repo: &dyn std::fmt::Display,
        facts: &[Fact],
    ) -> Judged {
        self.judging_off(views, m, off, repo, facts).judge(m.vcs)
    }

    fn judging_off(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        off: &Off,
        repo: &dyn std::fmt::Display,
        facts: &[Fact],
    ) -> Judging {
        let commits = match off {
            Off::OnBranch { stray, .. } => stray.as_slice(),
            Off::DetachedUnpushed { commits } => commits.as_slice(),
            Off::DetachedElsewhere => &[],
        };
        let ids: Vec<String> = commits
            .iter()
            .rev()
            .map(|c| crate::vcs::short_revision(c.id.as_str()).to_string())
            .collect();
        let (state, listing, subject) = match off {
            Off::OnBranch { branch, stray } => (
                if stray.is_empty() {
                    State::AlignmentOnBranch
                } else {
                    State::AlignmentOnBranchWithStrayCommits
                },
                stray
                    .iter()
                    .map(|c| {
                        format!(
                            "{} {}",
                            crate::vcs::short_revision(c.id.as_str()),
                            c.subject
                        )
                    })
                    .collect::<Vec<_>>(),
                Some(branch.clone()),
            ),
            Off::DetachedElsewhere => (State::AlignmentDetachedElsewhere, Vec::new(), None),
            Off::DetachedUnpushed { commits } => (
                State::AlignmentDetachedUnpushed,
                commits
                    .iter()
                    .map(|c| {
                        format!(
                            "{} {}",
                            crate::vcs::short_revision(c.id.as_str()),
                            c.subject
                        )
                    })
                    .collect(),
                None,
            ),
        };
        let wanted = self.wanted(m.entry.role, m.entry).0;
        let mut judging = state
            .of(repo)
            .member()
            .listing(listing)
            .checkout(m.dir)
            .bind("<m>", m.path)
            .bind("<b>", &wanted)
            .bind_list("<ids>", &ids);
        if !commits.is_empty() {
            let sits_on_it = matches!(off, Off::DetachedUnpushed { .. })
                && matches!(m.entry.role, Role::Owned | Role::Fork)
                && self.mode != Mode::Detached;
            let already_on_wanted =
                matches!(off, Off::OnBranch { branch, .. } if *branch == wanted.to_string());
            let onto = checked_out_elsewhere(views, m, &wanted)
                .unwrap_or_default()
                .into_iter()
                .next()
                .filter(|_| !already_on_wanted);
            judging = match onto {
                Some(onto) => judging
                    .bind_place("<b-checkout>", &onto)
                    .only_forms(&[Form::C15OntoCheckedOut, Form::C14Keep]),
                None => match sits_on_it
                    .then(|| left_behind_by_jj(m.vcs, views, m.dir, &wanted))
                    .flatten()
                {
                    Some(at) => judging
                        .bind("<own>", &wanted)
                        .bind("<at>", at.id().short())
                        .only_forms(&[Form::BringBranchAlong]),
                    None => judging.only_forms(&[Form::C14Keep]),
                },
            };
        }
        if let Some(subject) = subject {
            judging = judging.subject(subject);
        }
        for fact in facts {
            judging = judging.fact(fact.clone());
        }
        judging
    }

    /// The line for a member that is not in its expected state, judged as an
    /// activation of this project would: `None` when it is, or when there is no
    /// expected state to put it in.
    pub fn activation_line(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        lock: Option<&LockFile>,
        repo: &dyn std::fmt::Display,
    ) -> anyhow::Result<Option<Judged>> {
        let plan = self.plan(views, m, lock)?;
        if self.is_aligned(views, m, &plan)? {
            return Ok(None);
        }
        let facts: Vec<Fact> = match &plan.target {
            Target::Detached { why, .. } => why.fact().into_iter().collect(),
            _ => Vec::new(),
        };
        let off = self.standing_of(views, m, &plan)?;
        Ok(Some(
            self.judging_off(views, m, &off, repo, &facts)
                .by_verb(crate::diagnosis::ACTIVATE)
                .bind("<project>", &self.project)
                .judge(m.vcs),
        ))
    }

    /// The lines `rwv status` reports for the member: its alignment, when it
    /// is not aligned, and the pin state it was detached for.
    pub fn status_lines(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        lock: Option<&LockFile>,
        repo: &dyn std::fmt::Display,
    ) -> anyhow::Result<Vec<Judged>> {
        if views.checkout(m.vcs, m.dir)?.carry_holds() {
            return Ok(Vec::new());
        }
        let plan = self.plan(views, m, lock)?;
        let facts: Vec<Fact> = match &plan.target {
            Target::Detached { why, .. } => why.fact().into_iter().collect(),
            _ => Vec::new(),
        };
        let mut lines = Vec::new();
        if !self.is_aligned(views, m, &plan)? && !matches!(plan.target, Target::AsFound) {
            let off = self.standing_of(views, m, &plan)?;
            lines.push(self.judge_off(views, m, &off, repo, &facts));
        }
        lines.extend(self.notes(views, m, &plan, repo)?);
        Ok(lines)
    }

    /// The `record changed` line for the checked-out branch, judged against
    /// the record this workspace stored for it.
    pub fn record_change_line(
        &self,
        views: &crate::views::Views,
        verb: &'static str,
    ) -> anyhow::Result<Option<Judged>> {
        let Some((branch, record)) = &self.record else {
            return Ok(None);
        };
        record_change_line(
            project_vcs().as_ref(),
            views,
            &self.project,
            &self.project_dir,
            &self.state,
            branch,
            record,
            verb,
        )
    }

    /// Print the `record changed` line for the checked-out branch, for `verb`,
    /// as a report: nothing is refused.
    pub fn report_record_change(
        &self,
        views: &crate::views::Views,
        verb: &'static str,
    ) -> anyhow::Result<()> {
        if let Some(line) = self.record_change_line(views, verb)? {
            let mut report = crate::diagnosis::Report::default();
            report.add(line);
            eprint!("{}", report.render_completed(verb));
        }
        Ok(())
    }

    /// [`Self::report_record_change`] for a run that stores the new record:
    /// the change as a fact, then that it is accepted.
    pub fn report_accepted_record_change(
        &self,
        views: &crate::views::Views,
        verb: &'static str,
    ) -> anyhow::Result<()> {
        let (Some(line), Some((branch, _))) = (self.record_change_line(views, verb)?, &self.record)
        else {
            return Ok(());
        };
        let mut report = crate::diagnosis::Report::default();
        report.add(line);
        eprint!("{}", report.without_choices().render_completed(verb));
        eprintln!("rwv {verb}: accepted the new record of '{branch}'");
        Ok(())
    }

    /// The pointer state after members were aligned for the checked-out
    /// branch.
    pub fn next_state(&self, manifest: &Manifest) -> WorkspaceState {
        self.next_state_storing(manifest, true)
    }

    /// [`Self::next_state`], keeping the baseline an entry change is reported
    /// against where `advance_baseline` is false: a change still reported
    /// stays reported.
    pub fn next_state_storing(
        &self,
        manifest: &Manifest,
        advance_baseline: bool,
    ) -> WorkspaceState {
        let mut next = self.state.clone();
        let mode = match &self.mode {
            Mode::Detached => {
                next.aligned = Some(Aligned::Detached);
                return next;
            }
            Mode::Feature { .. } => crate::records::Mode::Feature,
            Mode::Declared => crate::records::Mode::Declared,
        };
        let Some(branch) = &self.checked_out else {
            return next;
        };
        next.aligned = Some(Aligned::Branch(branch.clone()));
        if let Some((name, record)) = &self.record {
            next.records
                .insert(name.to_string(), SeenRecord::from(record));
        }
        let current: BTreeMap<String, RepoEntry> = manifest
            .iter_entries()
            .map(|(path, entry)| (path.to_string(), entry.clone()))
            .collect();
        let baseline = match next.stored.remove(branch) {
            Some(held) if !advance_baseline => held.baseline,
            _ => current.clone(),
        };
        next.stored.insert(
            branch.clone(),
            Stored {
                mode,
                entries: current,
                baseline,
            },
        );
        next
    }
}
