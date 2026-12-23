//! One verb's jj operations undone in one store, by a new operation. What
//! later operations did stays: a revert is a merge, never a return to an
//! earlier view, which every checkout of the store shares.

use super::engine::{self, home_of, index_entries, jj_id, rwv_id, workspace_name, JjId, Session};
use super::present::head::{self, RefMove, HEADS};
use super::present::{config, index, stops};
use super::store::registered;
use super::{failed, gix_at, pending, OrFailed};
use crate::vcs::{BusyBy, CommitId, Held, HeldWhy, On, RawRefName, StoreOps, VcsError, Why};
use futures::TryStreamExt as _;
use jj_lib::commit::Commit;
use jj_lib::merged_tree::MergedTree;
use jj_lib::object_id::ObjectId as _;
use jj_lib::op_store::{OpStoreError, OperationId, RefTarget};
use jj_lib::op_walk;
use jj_lib::operation::Operation;
use jj_lib::ref_name::{RefName, WorkspaceName, WorkspaceNameBuf};
use jj_lib::repo::{ReadonlyRepo, Repo as _};
use jj_lib::revset::{self, RevsetStreamExt as _};
use jj_lib::transaction::Transaction;
use jj_lib::view::View;
use pollster::FutureExt as _;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a revert changes besides the operation it is.
#[derive(Debug)]
pub(super) struct Changes {
    pub(super) moved: Vec<RefMove>,
    pub(super) brought: Vec<PathBuf>,
    /// jj's view holds each again; its directory and its git worktree are the
    /// caller's to make.
    pub(super) checkouts_gone: Vec<CheckoutGone>,
    pub(super) still_held: Vec<StillHeld>,
}

/// A checkout a reverted operation removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CheckoutGone {
    pub(super) name: String,
    pub(super) stood_on: Option<CommitId>,
    /// jj's commit of its files, edits included.
    pub(super) files: CommitId,
}

/// Commits a branch goes back off, which the checkout at `dir` took in since
/// and will bring with it when it lands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StillHeld {
    pub(super) dir: PathBuf,
    pub(super) commits: Vec<CommitId>,
}

#[derive(Debug)]
pub(super) struct Reverted {
    /// jj's id of the revert.
    pub(super) op: String,
    pub(super) changes: Changes,
}

/// A later operation, as jj's log lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Later {
    pub(super) op: String,
    pub(super) description: String,
}

impl Later {
    fn of(op: &Operation) -> Self {
        Self {
            op: op.id().hex(),
            description: op.metadata().description.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Refused {
    BranchBuiltOn {
        branch: RawRefName,
        by: Option<Later>,
    },
    CheckoutMoved {
        dir: PathBuf,
        by: Option<Later>,
    },
    /// The operation made the branch, and a checkout stands on it.
    BranchHeld {
        branch: RawRefName,
        dir: PathBuf,
    },
    /// HEAD was on another branch, whose name jj does not hold.
    Switched {
        dir: PathBuf,
    },
    Stopped {
        dir: PathBuf,
    },
    EditsHeld {
        dir: PathBuf,
        held: Vec<Held>,
    },
    /// Work done since stands on a commit the operation made.
    BuiltOn {
        commit: CommitId,
        by: Holder,
    },
    /// The operation made the checkout, and it is still there.
    CheckoutMade {
        dir: PathBuf,
    },
    /// The operation removed the checkout, and one of its name was made since.
    CheckoutRemade {
        name: String,
    },
    AlreadyUndone,
    /// The operation only took in what git or an editor did.
    NotRwvs(Later),
    HistoryGone {
        op: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Holder {
    Checkout(PathBuf),
    Branch(RawRefName),
    /// jj shows it, on no branch and in no checkout.
    Nothing,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let named = |op: &Later| format!("operation {:.12} ({})", op.op, op.description);
        let by = |op: &Option<Later>| {
            op.as_ref()
                .map(|op| format!(", by {}", named(op)))
                .unwrap_or_default()
        };
        match self {
            Self::BranchBuiltOn { branch, by: op } => {
                write!(f, "branch {branch} moved since{}", by(op))
            }
            Self::CheckoutMoved { dir, by: op } => {
                write!(f, "the checkout at {} moved since{}", dir.display(), by(op))
            }
            Self::BranchHeld { branch, dir } => write!(
                f,
                "it made branch {branch}, which the checkout at {} is on",
                dir.display()
            ),
            Self::Switched { dir } => write!(
                f,
                "it took the checkout at {} off another branch",
                dir.display()
            ),
            Self::Stopped { dir } => {
                write!(f, "an operation is stopped in {}", dir.display())
            }
            Self::EditsHeld { dir, held } => {
                write!(f, "in {}, {}", dir.display(), Why::EditsHeld(held.clone()))
            }
            Self::BuiltOn { commit, by } => match by {
                Holder::Checkout(dir) => write!(
                    f,
                    "the checkout at {} holds {commit}, made on what it would undo",
                    dir.display()
                ),
                Holder::Branch(branch) => write!(
                    f,
                    "branch {branch} holds {commit}, made on what it would undo"
                ),
                Holder::Nothing => write!(f, "{commit} was made on what it would undo"),
            },
            Self::CheckoutMade { dir } => write!(
                f,
                "it made the checkout at {}, which is still there",
                dir.display()
            ),
            Self::CheckoutRemade { name } => write!(
                f,
                "it removed checkout {name}, and another of that name was made since"
            ),
            Self::AlreadyUndone => f.write_str("it is undone already"),
            Self::NotRwvs(op) => write!(f, "{} is not rwv's to undo", named(op)),
            Self::HistoryGone { op } => write!(f, "jj no longer holds operation {op:.12}"),
        }
    }
}

#[derive(Debug)]
pub(super) enum NotReverted {
    /// Nothing was written.
    Refused(Refused),
    Failed(VcsError),
}

impl std::fmt::Display for NotReverted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(why) => write!(f, "{why}"),
            Self::Failed(e) => write!(f, "{e:#}"),
        }
    }
}

impl From<VcsError> for NotReverted {
    fn from(e: VcsError) -> Self {
        Self::Failed(e)
    }
}

impl From<Refused> for NotReverted {
    fn from(why: Refused) -> Self {
        Self::Refused(why)
    }
}

/// Whether `ops` can be reverted now, and what that would change. Nothing is
/// moved; jj is told what git and the files hold, as every session tells it.
pub(super) fn check(store: &dyn StoreOps, ops: &[&str]) -> Result<Changes, NotReverted> {
    check_undone(store, &undone(&at_home(store)?.repo, ops)?)
}

/// Revert `ops`, one verb's operations in one store, as one operation. It
/// reads the store's head and checks again itself, so a caller that holds
/// other writers off this store need hold them off only during this call.
pub(super) fn revert(store: &dyn StoreOps, ops: &[&str]) -> Result<Reverted, NotReverted> {
    revert_undone(store, &undone(&at_home(store)?.repo, ops)?)
}

/// [`check`], of operations already read, newest first.
pub(super) fn check_undone(
    store: &dyn StoreOps,
    undone: &[Undone],
) -> Result<Changes, NotReverted> {
    Ok(plan(store, undone)?.changes)
}

/// [`revert`], of operations already read, newest first.
pub(super) fn revert_undone(
    store: &dyn StoreOps,
    undone: &[Undone],
) -> Result<Reverted, NotReverted> {
    Ok(plan(store, undone)?.run()?)
}

/// A session on the store's own checkout, every write a kill cut short in any
/// of its checkouts finished first.
fn at_home(store: &dyn StoreOps) -> Result<Session, VcsError> {
    let store = gix_at(store.shared_dir())?;
    for reg in registered(&store)?.iter().filter(|reg| !reg.gone) {
        let git = gix_at(&reg.dir)?;
        pending::recover(&reg.dir, git.git_dir(), git.common_dir())?;
    }
    Session::open(&home_of(&store)?)
}

/// The operations after `before` up to `through`, newest first, without those
/// that only record what git or an editor did. A sibling's operation may be
/// among them, and is not the caller's to revert.
pub(super) fn between(
    store: &dyn StoreOps,
    before: &str,
    through: &str,
) -> Result<Vec<Later>, NotReverted> {
    let home = at_home(store)?;
    let before = operation(&home.repo, before)?;
    let through = operation(&home.repo, through)?;
    let found = walked(&through, Some(&before))?;
    let reaches =
        before.id() == through.id() || found.iter().any(|op| op.parent_ids().contains(before.id()));
    if !reaches {
        let why = format!(
            "{} does not follow {}",
            through.id().hex(),
            before.id().hex()
        );
        return Err(failed("read jj's operation log", why).into());
    }
    Ok(found
        .iter()
        .filter(|op| !only_records(op))
        .map(Later::of)
        .collect())
}

/// A checkout to bring: `was` names the commit its files were last brought
/// to, which is not HEAD's where its branch moved without them.
struct Bring {
    session: Session,
    dir: PathBuf,
    was: On,
    to: On,
    moved: Option<RefMove>,
    files: MergedTree,
}

/// A revert nothing refuses, not yet written.
struct Plan {
    common_dir: PathBuf,
    tx: Transaction,
    what: String,
    bring: Vec<Bring>,
    /// Each brought checkout's new working-copy commit, in `bring`'s order.
    files: Vec<Commit>,
    changes: Changes,
}

/// An operation to undo: the store as it was before it and after it. The two
/// come as they were kept, never by asking `op` for its parent: `jj op
/// abandon` gives an operation another parent, and against that one the merge
/// takes back all that was abandoned.
pub(super) struct Undone {
    /// Only names it; `None` where jj no longer holds it.
    pub(super) op: Option<Operation>,
    pub(super) before: Arc<ReadonlyRepo>,
    pub(super) after: Arc<ReadonlyRepo>,
}

fn operation(repo: &ReadonlyRepo, id: &str) -> Result<Operation, NotReverted> {
    let parsed = OperationId::try_from_hex(id)
        .ok_or_else(|| failed("read an operation", format!("{id} is no operation id")))?;
    match repo.loader().load_operation(&parsed).block_on() {
        Ok(op) => Ok(op),
        Err(OpStoreError::ObjectNotFound { .. }) => {
            Err(Refused::HistoryGone { op: id.to_owned() }.into())
        }
        Err(e) => Err(failed("read an operation", e).into()),
    }
}

/// Whether `op` changed nothing itself, only told jj what is on disk.
fn only_records(op: &Operation) -> bool {
    let said = op.metadata();
    said.is_snapshot
        || op.parent_ids().len() != 1
        || said.description == engine::TAKE_IN
        || said.description.starts_with("import git ")
        || said.description.starts_with("add workspace ")
}

/// `from` and the operations before it, newest first, down to `until`.
fn walked(from: &Operation, until: Option<&Operation>) -> Result<Vec<Operation>, VcsError> {
    op_walk::walk_ancestors_range(
        std::slice::from_ref(from),
        until.map_or(&[], std::slice::from_ref),
    )
    .try_collect()
    .block_on()
    .or_failed("read jj's operation log")
}

/// The operations `ids` names, newest first.
fn undone(repo: &ReadonlyRepo, ids: &[&str]) -> Result<Vec<Undone>, NotReverted> {
    let mut left = ids
        .iter()
        .map(|id| operation(repo, id))
        .collect::<Result<Vec<_>, _>>()?;
    let mut log = Box::pin(op_walk::walk_ancestors(std::slice::from_ref(
        repo.operation(),
    )));
    let mut found = Vec::new();
    while !left.is_empty() {
        let Some(op) = log
            .try_next()
            .block_on()
            .or_failed("read jj's operation log")?
        else {
            let op = left[0].id().hex();
            return Err(Refused::HistoryGone { op }.into());
        };
        let asked = left.len();
        left.retain(|l| l.id() != op.id());
        if left.len() == asked {
            continue;
        }
        let made_a_checkout = op.metadata().description.starts_with("add workspace ");
        let [parent] = op.parent_ids() else {
            return Err(Refused::NotRwvs(Later::of(&op)).into());
        };
        if only_records(&op) && !made_a_checkout {
            return Err(Refused::NotRwvs(Later::of(&op)).into());
        }
        let parent = operation(repo, &parent.hex())?;
        let at = |op: &Operation| repo.loader().load_at(op).block_on();
        found.push(Undone {
            before: at(&parent).or_failed("read an earlier operation")?,
            after: at(&op).or_failed("read an earlier operation")?,
            op: Some(op),
        });
    }
    Ok(found)
}

/// The first operation after `since` that changed what `reads` gives, where
/// jj's log still tells.
fn later<T: PartialEq>(
    repo: &ReadonlyRepo,
    since: Option<&Operation>,
    reads: impl Fn(&View) -> T,
) -> Result<Option<Later>, VcsError> {
    let Some(since) = since else {
        return Ok(None);
    };
    let value = |op: &Operation| {
        op.view()
            .block_on()
            .map(|view| reads(&view))
            .or_failed("read jj's operation log")
    };
    for op in walked(repo.operation(), Some(since))?.iter().rev() {
        let now = value(op)?;
        let mut kept = false;
        for parent in op
            .parents()
            .block_on()
            .or_failed("read jj's operation log")?
        {
            kept |= value(&parent)? == now;
        }
        if !kept {
            return Ok(Some(Later::of(op)));
        }
    }
    Ok(None)
}

/// What `reads` gives once `undone` is undone, `None` where none of them
/// changed it. The view must still hold what each left, or what it found.
fn undoing<T: PartialEq>(
    repo: &ReadonlyRepo,
    undone: &[Undone],
    reads: impl Fn(&View) -> T,
    refused: impl Fn(Option<Later>) -> Refused,
) -> Result<Option<T>, NotReverted> {
    let mut at = reads(repo.view());
    let mut changed = false;
    for u in undone {
        let (before, after) = (reads(u.before.view()), reads(u.after.view()));
        if before == after {
            continue;
        }
        changed = true;
        if at != after && at != before {
            return Err(refused(later(repo, u.op.as_ref(), &reads)?).into());
        }
        at = before;
    }
    Ok(changed.then_some(at))
}

fn one(target: &RefTarget) -> Option<CommitId> {
    target.as_normal().map(rwv_id)
}

fn branch_moves(repo: &ReadonlyRepo, undone: &[Undone]) -> Result<Vec<RefMove>, NotReverted> {
    let names: BTreeSet<&str> = undone
        .iter()
        .flat_map(|u| [u.before.view(), u.after.view()])
        .flat_map(View::local_bookmarks)
        .map(|(name, _)| name.as_str())
        .collect();
    let mut moves = Vec::new();
    for name in names {
        let tip = |view: &View| view.get_local_bookmark(RefName::new(name)).clone();
        let branch = RawRefName::new(name);
        let refused = |by| Refused::BranchBuiltOn {
            branch: branch.clone(),
            by,
        };
        let from = tip(repo.view());
        match undoing(repo, undone, tip, refused)? {
            Some(to) if to != from => {
                let (from, to) = (one(&from), one(&to));
                moves.push(RefMove::branch(&branch, from.as_ref(), to.as_ref()));
            }
            _ => {}
        }
    }
    Ok(moves)
}

/// The checkouts `undone` removed that jj's view is to hold again.
fn checkouts_gone(
    repo: &ReadonlyRepo,
    undone: &[Undone],
    dirs: &BTreeMap<WorkspaceNameBuf, PathBuf>,
) -> Result<Vec<CheckoutGone>, NotReverted> {
    let mut gone = Vec::new();
    for u in undone {
        let files = |view: &View, name: &WorkspaceName| view.get_wc_commit_id(name).cloned();
        for name in u.after.view().wc_commit_ids().keys() {
            let made = files(u.before.view(), name).is_none();
            if let (true, Some(dir)) = (made, dirs.get(name)) {
                return Err(Refused::CheckoutMade { dir: dir.clone() }.into());
            }
        }
        for (name, held) in u.before.view().wc_commit_ids() {
            if files(u.after.view(), name).is_some() {
                continue;
            }
            match files(repo.view(), name) {
                Some(now) if now == *held => {}
                Some(_) => {
                    let name = name.as_str().to_owned();
                    return Err(Refused::CheckoutRemade { name }.into());
                }
                None => gone.push(CheckoutGone {
                    name: name.as_str().to_owned(),
                    stood_on: one(u.before.view().git_head(name)),
                    files: rwv_id(held),
                }),
            }
        }
    }
    Ok(gone)
}

fn reachable(
    repo: &ReadonlyRepo,
    from: &[JjId],
    but_from: &[JjId],
) -> Result<Vec<Commit>, VcsError> {
    revset::walk_revs(repo, from, but_from)
        .or_failed("read the commits")?
        .stream()
        .commits(repo.store())
        .try_collect()
        .block_on()
        .or_failed("read the commits")
}

fn heads(view: &View) -> Vec<JjId> {
    view.heads().iter().cloned().collect()
}

fn descends(repo: &ReadonlyRepo, from: &JjId, at: &JjId) -> Result<bool, VcsError> {
    const WHAT: &str = "read the commits";
    Ok(repo.index().has_id(at).block_on().or_failed(WHAT)?
        && repo
            .index()
            .is_ancestor(from, at)
            .block_on()
            .or_failed(WHAT)?)
}

/// Refuse where anything but `leaving`, the branches and checkouts the revert
/// moves, stands on a commit `undone` made: jj would rewrite it under them.
fn refuse_built_on(
    repo: &ReadonlyRepo,
    undone: &[Undone],
    moves: &[RefMove],
    staying: &[(PathBuf, On)],
) -> Result<(), NotReverted> {
    let mut made = HashSet::new();
    for u in undone {
        let added = reachable(repo, &heads(u.after.view()), &heads(u.before.view()))?;
        made.extend(added.iter().map(|c| c.id().clone()));
    }
    let files: HashSet<&JjId> = repo.view().wc_commit_ids().values().collect();
    let mut first = None;
    if !made.is_empty() {
        let oldest = undone.last().expect("made by one").before.view();
        let mut on_top = made.clone();
        for c in reachable(repo, &heads(repo.view()), &heads(oldest))?
            .iter()
            .rev()
        {
            if made.contains(c.id()) || !c.parent_ids().iter().any(|p| on_top.contains(p)) {
                continue;
            }
            on_top.insert(c.id().clone());
            if !files.contains(c.id()) && first.is_none() {
                first = Some(c.id().clone());
            }
        }
    }
    let stands_on = |at: &JjId| -> Result<Option<CommitId>, VcsError> {
        Ok(match &first {
            Some(first) => descends(repo, first, at)?.then(|| rwv_id(first)),
            None => made.contains(at).then(|| rwv_id(at)),
        })
    };
    for (dir, on) in staying {
        if let Some(commit) = on
            .commit()
            .map(jj_id)
            .map_or(Ok(None), |at| stands_on(&at))?
        {
            let by = Holder::Checkout(dir.clone());
            return Err(Refused::BuiltOn { commit, by }.into());
        }
    }
    for (name, target) in repo.view().local_bookmarks() {
        let name = name.as_str();
        if moves
            .iter()
            .any(|m| m.name.strip_prefix(HEADS) == Some(name))
        {
            continue;
        }
        if let Some(commit) = target.as_normal().map_or(Ok(None), stands_on)? {
            let by = Holder::Branch(RawRefName::new(name));
            return Err(Refused::BuiltOn { commit, by }.into());
        }
    }
    match first {
        Some(commit) => Err(Refused::BuiltOn {
            commit: rwv_id(&commit),
            by: Holder::Nothing,
        }
        .into()),
        None => Ok(()),
    }
}

/// The commits `moves` takes branches off that a checkout staying where it is
/// took in only after `undone`.
fn still_held(
    repo: &ReadonlyRepo,
    undone: &[Undone],
    moves: &[RefMove],
    staying: &[(PathBuf, On)],
    names: &BTreeMap<WorkspaceNameBuf, PathBuf>,
) -> Result<Vec<StillHeld>, VcsError> {
    let oldest = undone.last().map(|u| u.before.view());
    let mut found = Vec::new();
    for (dir, on) in staying {
        let Some(now) = on.commit().map(jj_id) else {
            continue;
        };
        let was = names
            .iter()
            .find(|(_, at)| *at == dir)
            .and_then(|(name, _)| oldest?.git_head(name).as_normal());
        let mut commits = Vec::new();
        for m in moves {
            let Some(from) = &m.from else { continue };
            let to: Vec<JjId> = m.to.iter().map(jj_id).collect();
            for c in reachable(repo, &[jj_id(from)], &to)? {
                let had = match was {
                    Some(was) => descends(repo, c.id(), was)?,
                    None => false,
                };
                let id = rwv_id(c.id());
                if !had && descends(repo, c.id(), &now)? && !commits.contains(&id) {
                    commits.push(id);
                }
            }
        }
        if !commits.is_empty() {
            let dir = dir.clone();
            found.push(StillHeld { dir, commits });
        }
    }
    Ok(found)
}

/// Where the checkout at `dir` goes, `None` where the revert leaves it.
fn goes_to(
    git: &gix::Repository,
    dir: &Path,
    moves: &[RefMove],
    before: Option<Option<CommitId>>,
) -> Result<Option<(On, Option<RefMove>)>, NotReverted> {
    let switched = || {
        Err(NotReverted::from(Refused::Switched {
            dir: dir.to_path_buf(),
        }))
    };
    match head::on(git)? {
        On::Branch { name, tip } => {
            let own = moves.iter().find(|m| m.name == format!("{HEADS}{name}"));
            let to = own.map_or(&tip, |m| &m.to);
            if own.is_some() && to.is_none() {
                let dir = dir.to_path_buf();
                return Err(Refused::BranchHeld { branch: name, dir }.into());
            }
            if before.is_some_and(|before| before != *to) {
                return switched();
            }
            let to = to.clone();
            Ok(own.map(|m| (On::Branch { name, tip: to }, Some(m.clone()))))
        }
        On::Detached { at } => match before {
            None => Ok(None),
            Some(Some(before)) if before == at => Ok(None),
            Some(Some(before)) if head::detached_since(git.git_dir(), &before) => {
                Ok(Some((On::Detached { at: before }, None)))
            }
            Some(_) => switched(),
        },
    }
}

/// The files of `session`'s checkout brought from `was` to `to` with its edits
/// on them, or what stands in the way.
///
/// Trees and commits come through `home`: jj refuses to compare what two
/// stores read, and each session opens its own.
fn files_brought(
    home: &Session,
    session: &Session,
    dir: &Path,
    was: &On,
    to: &On,
) -> Result<MergedTree, NotReverted> {
    let refused = |held| {
        NotReverted::from(Refused::EditsHeld {
            dir: dir.to_path_buf(),
            held,
        })
    };
    let git = gix_at(dir)?;
    if git.git_dir().join("index.lock").exists() {
        return Err(VcsError::refused(dir, Why::Busy(BusyBy::VcsMark)).into());
    }
    let left = index_entries(&git, was.commit())?;
    let writes = index::differing(&left, &index_entries(&git, to.commit())?);
    let state = index::open(&git)?;
    config::refuse_unhonoured_attributes(&git, &state, &writes)?;
    let staged = index::staged(&state);
    let edited = |path: String| Held {
        path,
        why: HeldWhy::EditedAndMoved,
    };
    let staged_there: Vec<Held> = writes
        .iter()
        .filter(|path| staged.get(*path) != left.get(*path))
        .cloned()
        .map(edited)
        .collect();
    if !staged_there.is_empty() {
        return Err(refused(staged_there));
    }
    let in_the_way = session.in_the_way(&was.commit().cloned(), &engine::Settle::at(to.clone()))?;
    if !in_the_way.is_empty() {
        return Err(refused(in_the_way));
    }
    let tree = |on: &On| -> Result<MergedTree, VcsError> {
        match on.commit() {
            Some(at) => Ok(home.commit(at)?.tree()),
            None => Ok(home.repo.store().empty_merged_tree()),
        }
    };
    if let Some(files) = engine::carry(&files_of(home, session)?.tree(), &tree(was)?, &tree(to)?)? {
        return Ok(files);
    }
    let mut overlapping = Vec::new();
    for path in writes {
        if index::stored(&git, &state, &path)?.as_ref() != left.get(&path) {
            overlapping.push(edited(path));
        }
    }
    Err(refused(overlapping))
}

/// jj's commit of the files of `session`'s checkout, read through `home`.
fn files_of(home: &Session, session: &Session) -> Result<Commit, VcsError> {
    let name = session.ws.workspace_name();
    let id = home
        .repo
        .view()
        .get_wc_commit_id(name)
        .ok_or_else(|| failed("read jj's working copy", "the workspace has none"))?;
    home.commit(&rwv_id(id))
}

fn plan(store: &dyn StoreOps, undone: &[Undone]) -> Result<Plan, NotReverted> {
    let common_dir = store.shared_dir().to_path_buf();
    let mut home = at_home(store)?;

    let mut open = Vec::new();
    let mut staying = Vec::new();
    let mut dirs = BTreeMap::new();
    for reg in registered(&gix_at(&common_dir)?)? {
        if reg.gone {
            continue;
        }
        let git = gix_at(&reg.dir)?;
        let name = workspace_name(&git);
        dirs.insert(name.clone(), reg.dir.clone());
        let on = head::on(&git)?;
        let touched = undone.iter().any(|u| {
            let (before, after) = (u.before.view(), u.after.view());
            let branch_moved = reg.holds.as_ref().is_some_and(|b| {
                let b = RefName::new(b.as_str());
                before.get_local_bookmark(b) != after.get_local_bookmark(b)
            });
            branch_moved || before.git_head(&name) != after.git_head(&name)
        });
        let unread = one(home.repo.view().git_head(&name)).as_ref() != on.commit();
        if touched {
            open.push((name, reg.dir.clone(), Session::open(&reg.dir)?));
        } else {
            if unread {
                Session::open(&reg.dir)?;
            }
            staying.push((reg.dir, on));
        }
    }
    home.repo = home
        .repo
        .reload_at_head(None)
        .block_on()
        .or_failed("open jj's store")?;
    let repo = home.repo.clone();

    let gone = checkouts_gone(&repo, undone, &dirs)?;
    let moves = branch_moves(&repo, undone)?;
    let mut bring = Vec::new();
    for (name, dir, session) in open {
        let git = gix_at(&dir)?;
        let moved_since = |by| Refused::CheckoutMoved {
            dir: dir.clone(),
            by,
        };
        let before = undoing(&repo, undone, |view| one(view.git_head(&name)), moved_since)?;
        if stops::kind(git.git_dir()).is_some() {
            return Err(Refused::Stopped { dir }.into());
        }
        let on = head::on(&git)?;
        let Some((to, moved)) = goes_to(&git, &dir, &moves, before)? else {
            staying.push((dir, on));
            continue;
        };
        let was = match on {
            On::Branch { name, tip } => On::Branch {
                name,
                tip: head::last_brought_to(git.git_dir()).or(tip),
            },
            detached => detached,
        };
        let files = files_brought(&home, &session, &dir, &was, &to)?;
        bring.push(Bring {
            session,
            dir,
            was,
            to,
            moved,
            files,
        });
    }
    if moves.is_empty() && bring.is_empty() && gone.is_empty() {
        return Err(Refused::AlreadyUndone.into());
    }
    refuse_built_on(&repo, undone, &moves, &staying)?;
    let changes = Changes {
        still_held: still_held(&repo, undone, &moves, &staying, &dirs)?,
        brought: bring.iter().map(|b| b.dir.clone()).collect(),
        checkouts_gone: gone,
        moved: moves,
    };
    let (tx, files) = merged(&home, undone, &bring, &changes)?;
    let named: Vec<String> = undone
        .iter()
        .map(|u| match &u.op {
            Some(op) => format!("{:.12}", op.id().hex()),
            None => "an operation no longer held".to_owned(),
        })
        .collect();
    Ok(Plan {
        common_dir,
        tx,
        what: format!("rwv: revert {}", named.join(", ")),
        bring,
        files,
        changes,
    })
}

/// The revert in jj's view, unpublished, with each brought checkout's new
/// working-copy commit.
fn merged(
    home: &Session,
    undone: &[Undone],
    bring: &[Bring],
    changes: &Changes,
) -> Result<(Transaction, Vec<Commit>), VcsError> {
    const WHAT: &str = "undo an operation in jj's view";
    let mut tx = home.repo.start_transaction();
    let repo = tx.repo_mut();
    let mut files = Vec::new();
    for b in bring {
        let name = b.session.ws.workspace_name().to_owned();
        let onto = home.commit(b.to.commit().expect("a checkout is brought to a commit"))?;
        let before = files_of(home, &b.session)?;
        let wc = if b.files.tree_ids() == onto.tree_ids() {
            repo.check_out(name.clone(), &onto)
                .block_on()
                .or_failed(WHAT)?
        } else {
            let wc = repo
                .new_commit(vec![onto.id().clone()], b.files.clone())
                .set_change_id(before.change_id().clone())
                .set_predecessors(vec![before.id().clone()])
                .write()
                .block_on()
                .or_failed(WHAT)?;
            repo.set_wc_commit(name.clone(), wc.id().clone())
                .or_failed(WHAT)?;
            wc
        };
        repo.record_abandoned_commit(&before);
        repo.set_git_head_target(&name, RefTarget::normal(onto.id().clone()));
        files.push(wc);
    }
    repo.rebase_descendants().block_on().or_failed(WHAT)?;
    // The merge takes back jj's record of git's refs too, and an export then
    // finds nothing to do while git's refs stand where they were.
    let git_refs = repo.view().git_refs().clone();
    let git_heads = repo.view().all_git_heads().clone();
    for u in undone {
        repo.merge(&u.after, &u.before).block_on().or_failed(WHAT)?;
        let mut view = repo.view().store_view().clone();
        view.git_refs = git_refs.clone();
        view.git_heads = git_heads.clone();
        repo.set_view(view);
        repo.rebase_descendants().block_on().or_failed(WHAT)?;
    }
    for m in &changes.moved {
        home.tell_jj(repo, m)?;
    }
    for b in bring {
        let name = b.session.ws.workspace_name();
        for u in undone {
            if let Some(left) = u.before.view().get_wc_commit_id(name) {
                engine::hide(repo, left);
            }
        }
    }
    repo.rebase_descendants().block_on().or_failed(WHAT)?;
    refuse_strays(home.repo.view(), repo.view(), bring, changes)?;
    Ok((tx, files))
}

/// Whether the merge moved a branch or a checkout that nothing planned to.
fn refuse_strays(
    now: &View,
    then: &View,
    bring: &[Bring],
    changes: &Changes,
) -> Result<(), VcsError> {
    let branches = |view: &View| -> BTreeMap<String, RefTarget> {
        view.local_bookmarks()
            .map(|(name, target)| (format!("{HEADS}{}", name.as_str()), target.clone()))
            .collect()
    };
    let mut expected = branches(now);
    for m in &changes.moved {
        match &m.to {
            Some(to) => expected.insert(m.name.clone(), RefTarget::normal(jj_id(to))),
            None => expected.remove(&m.name),
        };
    }
    let own = |name: &WorkspaceName| {
        bring.iter().any(|b| b.session.ws.workspace_name() == name)
            || changes
                .checkouts_gone
                .iter()
                .any(|c| c.name == name.as_str())
    };
    let checkouts = |view: &View| -> Vec<_> {
        let all = view.wc_commit_ids().iter();
        all.filter(|(name, _)| !own(name))
            .map(|(name, at)| (name.clone(), at.clone()))
            .collect()
    };
    match branches(then) == expected && checkouts(now) == checkouts(then) {
        true => Ok(()),
        false => Err(failed(
            "undo an operation in jj's view",
            "it would move a branch or a checkout the operation did not",
        )),
    }
}

impl Plan {
    /// Refs, then jj's operation, then each checkout's files and index. A
    /// failure once the refs moved leaves the note, so the rest is finished as
    /// after a kill.
    fn run(self) -> Result<Reverted, VcsError> {
        self.write_down()?;
        if let Err(e) = self.move_refs() {
            pending::end_revert(&self.common_dir);
            return Err(e);
        }
        let Self {
            common_dir,
            tx,
            what,
            mut bring,
            files,
            changes,
        } = self;
        let repo = record(tx, &what)?;
        for (b, wc) in bring.iter_mut().zip(&files) {
            b.write_files(&repo, wc, &what)?;
        }
        pending::end_revert(&common_dir);
        Ok(Reverted {
            op: repo.op_id().hex(),
            changes,
        })
    }

    fn write_down(&self) -> Result<(), VcsError> {
        let checkouts: Vec<_> = self
            .bring
            .iter()
            .map(|b| pending::Bringing {
                git_dir: b.session.git.git_dir(),
                was: &b.was,
                to: &b.to,
                moved: b.moved.as_ref(),
            })
            .collect();
        pending::begin_revert(&self.common_dir, &self.changes.moved, &checkouts)
    }

    fn move_refs(&self) -> Result<(), VcsError> {
        head::move_refs(&self.common_dir, &self.changes.moved, &self.what)
    }
}

fn record(tx: Transaction, what: &str) -> Result<Arc<ReadonlyRepo>, VcsError> {
    tx.commit(what)
        .block_on()
        .or_failed("commit jj's operation")
}

impl Bring {
    fn write_files(
        &mut self,
        repo: &Arc<ReadonlyRepo>,
        wc: &Commit,
        what: &str,
    ) -> Result<(), VcsError> {
        let git = gix_at(&self.dir)?;
        if let On::Detached { .. } = &self.to {
            head::attach(&git, &self.was, &self.to, None)?;
        }
        let wc = self.session.commit(&rwv_id(wc.id()))?;
        let stats = self
            .session
            .ws
            .check_out(repo.op_id().clone(), None, &wc)
            .block_on()
            .or_failed("write the files")?;
        if stats.skipped_files > 0 {
            return Err(failed(
                "write the files",
                format!("{} files stand in the way", stats.skipped_files),
            ));
        }
        let entries = |on: &On| index_entries(&git, on.commit());
        index::bring(&git, &entries(&self.was)?, &entries(&self.to)?)?;
        if head::last_brought_to(git.git_dir()).as_ref() != self.to.commit() {
            head::log_head(&git, self.was.commit(), self.to.commit(), what)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jj::engine::Settle;

    struct Fixture {
        _root: tempfile::TempDir,
        home: PathBuf,
        base: CommitId,
        next: CommitId,
        unseen: CommitId,
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = crate::test_env::command("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git starts");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout)
            .expect("git prints text")
            .trim_end()
            .to_owned()
    }

    fn id(dir: &Path, name: &str) -> CommitId {
        CommitId::parse(&git(dir, &["rev-parse", name])).expect("a commit id")
    }

    fn write(dir: &Path, path: &str, text: &str) {
        std::fs::write(dir.join(path), text).expect("write a file");
    }

    fn read(dir: &Path, path: &str) -> String {
        std::fs::read_to_string(dir.join(path)).expect("read a file")
    }

    /// Commit a new file `path`, as a git user does.
    fn commit(dir: &Path, path: &str) -> CommitId {
        write(dir, path, &format!("{path}\n"));
        git(dir, &["add", path]);
        git(dir, &["commit", "-q", "-m", path]);
        id(dir, "HEAD")
    }

    fn lines(first: &str, last: &str) -> String {
        format!("{first}\n2\n3\n4\n5\n6\n7\n8\n{last}\n")
    }

    impl Fixture {
        /// `main` at `base`; `next`, on branch `source`, changes the first line
        /// of `moved` and adds `added`; `unseen` adds `made` to `base`, on no
        /// branch, so the operation that moves a branch to it brings it in.
        fn new() -> Self {
            let root = crate::tempdir().expect("a fixture root");
            let home = root.path().join("home");
            std::fs::create_dir(&home).expect("make the repo's directory");
            git(&home, &["init", "-q", "-b", "main"]);
            write(&home, "moved", &lines("base", "end"));
            write(&home, "kept", "kept\n");
            git(&home, &["add", "."]);
            git(&home, &["commit", "-q", "-m", "base"]);
            let base = id(&home, "HEAD");
            git(&home, &["checkout", "-q", "-b", "source"]);
            write(&home, "moved", &lines("next", "end"));
            write(&home, "added", "added\n");
            git(&home, &["add", "."]);
            git(&home, &["commit", "-q", "-m", "next"]);
            let next = id(&home, "HEAD");
            git(&home, &["checkout", "-q", "--detach", base.as_str()]);
            let unseen = commit(&home, "made");
            git(&home, &["checkout", "-q", "main"]);
            Self {
                _root: root,
                home,
                base,
                next,
                unseen,
            }
        }

        fn checkout(&self, branch: &str) -> PathBuf {
            let dir = self.home.with_file_name(branch);
            let at = dir.to_str().expect("a fixture path is text");
            git(&self.home, &["worktree", "add", "-q", "-b", branch, at]);
            head_op(&dir);
            dir
        }

        fn store(&self) -> crate::vcs::Store {
            crate::jj::store::open(&self.home).expect("open the store")
        }

        fn undo_all(&self, ops: &[&str]) -> Reverted {
            revert(&*self.store(), ops).unwrap_or_else(|e| panic!("{e:#}"))
        }

        fn undo(&self, op: &str) -> Reverted {
            self.undo_all(&[op])
        }

        /// Why `ops` are refused, by the check and by the revert, neither of
        /// which may write.
        fn refusal(&self, ops: &[&str]) -> Refused {
            let git = gix_at(&self.home).unwrap();
            for reg in registered(&git).unwrap() {
                head_op(&reg.dir);
            }
            let was = self.everything();
            let checked = check(&*self.store(), ops).map(drop);
            assert!(self.everything() == was, "a refused check wrote something");
            let reverted = revert(&*self.store(), ops).map(drop);
            assert!(self.everything() == was, "a refused revert wrote something");
            match (checked, reverted) {
                (Err(NotReverted::Refused(why)), Err(NotReverted::Refused(again))) => {
                    assert_eq!(why, again);
                    why
                }
                other => panic!("not refused: {other:?}"),
            }
        }

        /// Every ref, operation, index, HEAD log and file of the store and its
        /// checkouts.
        fn everything(&self) -> BTreeMap<PathBuf, Vec<u8>> {
            fn walk(dir: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
                for entry in std::fs::read_dir(dir).expect("list a directory") {
                    let at = entry.expect("list a directory").path();
                    let named = at.to_string_lossy().replace('\\', "/");
                    let own_state = named.contains("/.jj/working_copy/")
                        || named.contains("/.jj/repo/index/")
                        || named.contains("/objects/");
                    match at.is_dir() {
                        true => walk(&at, found),
                        false if own_state => {}
                        false => {
                            found.insert(at.clone(), std::fs::read(&at).expect("read a file"));
                        }
                    }
                }
            }
            let mut found = BTreeMap::new();
            walk(self.home.parent().expect("the root"), &mut found);
            found
        }
    }

    /// The operation the store is at once jj took in all that `dir` holds.
    fn head_op(dir: &Path) -> String {
        Session::open(dir)
            .expect("open a session")
            .repo
            .op_id()
            .hex()
    }

    fn on(branch: &str, tip: &CommitId) -> On {
        On::Branch {
            name: RawRefName::new(branch),
            tip: Some(tip.clone()),
        }
    }

    /// Move `branch`, and the checkout `dir` on it, as a verb does.
    fn advance(dir: &Path, branch: &str, to: &CommitId) -> String {
        let mut session = Session::open(dir).expect("open a session");
        let from = id(dir, "HEAD");
        let tx = session.transaction();
        let settle = Settle {
            moves: vec![RefMove::branch(
                &RawRefName::new(branch),
                Some(&from),
                Some(to),
            )],
            ..Settle::at(on(branch, to))
        };
        session
            .settle(tx, "rwv: advance", settle, None)
            .expect("advance");
        pending::end(session.git.git_dir());
        session.repo.op_id().hex()
    }

    /// Read by git with an index newer than every file, which then trusts the
    /// stat data the index holds.
    fn stands(dir: &Path, branch: &str, at: &CommitId, status: &str) {
        assert_eq!(git(dir, &["symbolic-ref", "--short", "HEAD"]), branch);
        assert_eq!(id(dir, "HEAD"), *at);
        let index = gix_at(dir).unwrap().index_path();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3);
        let index = std::fs::File::options().write(true).open(index).unwrap();
        index.set_modified(later).unwrap();
        assert_eq!(git(dir, &["status", "--porcelain"]), status);
        assert_eq!(
            head::last_brought_to(gix_at(dir).unwrap().git_dir()).as_ref(),
            Some(at)
        );
    }

    /// jj holds what git and the files do: opening a checkout tells it nothing.
    fn agrees(dirs: &[&Path], op: &str) {
        for dir in dirs {
            assert_eq!(head_op(dir), op, "{} told jj something", dir.display());
        }
    }

    #[test]
    fn a_branch_move_is_undone_and_its_checkout_brought() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let op = advance(&seat, "seat", &f.next);
        assert_eq!(read(&seat, "added"), "added\n");
        let done = f.undo(&op);
        stands(&seat, "seat", &f.base, "");
        assert!(!seat.join("added").exists());
        assert_eq!(read(&seat, "moved"), lines("base", "end"));
        assert_eq!(done.changes.brought, [seat.clone()]);
        assert_ne!(done.op, op);
        agrees(&[&f.home, &seat], &done.op);
    }

    #[test]
    fn a_branch_no_checkout_is_on_is_moved_back() {
        let f = Fixture::new();
        git(&f.home, &["branch", "other"]);
        let mut home = Session::open(&f.home).unwrap();
        let other = RawRefName::new("other");
        home.move_refs(
            "rwv: move a branch",
            &[RefMove::branch(&other, Some(&f.base), Some(&f.next))],
            &[],
        )
        .unwrap();
        let done = f.undo(&home.repo.op_id().hex());
        assert_eq!(id(&f.home, "other"), f.base);
        assert!(done.changes.brought.is_empty());
        agrees(&[&f.home], &done.op);
    }

    #[test]
    fn a_landing_taken_back_does_not_come_back_with_the_next_session() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let op = advance(&f.home, "main", &f.next);
        let done = f.undo(&op);
        agrees(&[&f.home, &seat, &f.home], &done.op);
        stands(&f.home, "main", &f.base, "");
        assert_eq!(id(&f.home, "source"), f.next);
    }

    #[test]
    fn a_siblings_later_commit_survives_and_what_it_still_holds_is_said() {
        let f = Fixture::new();
        let synced = f.checkout("synced");
        let apart = f.checkout("apart");
        let op = advance(&f.home, "main", &f.next);
        git(&synced, &["merge", "-q", "--ff-only", f.next.as_str()]);
        let on_it = commit(&synced, "later");
        let beside = commit(&apart, "later");
        let done = f.undo(&op);
        stands(&f.home, "main", &f.base, "");
        stands(&synced, "synced", &on_it, "");
        stands(&apart, "apart", &beside, "");
        assert_eq!(read(&synced, "later"), "later\n");
        assert_eq!(done.changes.moved.len(), 1);
        assert_eq!(
            done.changes.still_held,
            [StillHeld {
                dir: synced.clone(),
                commits: vec![f.next.clone()]
            }]
        );
        agrees(&[&f.home, &synced, &apart], &done.op);
    }

    #[test]
    fn a_sibling_on_a_commit_the_operation_made_refuses() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let sibling = f.checkout("sibling");
        let op = advance(&seat, "seat", &f.unseen);
        git(&sibling, &["merge", "-q", "--ff-only", f.unseen.as_str()]);
        head_op(&sibling);
        let by = Holder::Checkout(sibling.clone());
        let on_it = Refused::BuiltOn {
            commit: f.unseen.clone(),
            by: by.clone(),
        };
        assert_eq!(f.refusal(&[&op]), on_it);
        let commit = commit(&sibling, "two");
        head_op(&sibling);
        assert_eq!(f.refusal(&[&op]), Refused::BuiltOn { commit, by });
    }

    /// Rewrite `two`, the tip of the checkout `dir`, onto `next`. `message`
    /// keeps two rewrites made in one second apart: jj refuses a commit that
    /// exists.
    fn rebase(f: &Fixture, dir: &Path, two: &CommitId, message: &str) -> String {
        let trees = f.home.with_file_name("trees");
        let at = trees.to_str().unwrap();
        git(
            &f.home,
            &["worktree", "add", "-q", "--detach", at, f.next.as_str()],
        );
        git(&trees, &["cherry-pick", two.as_str()]);
        let tree = gix::ObjectId::from_hex(git(&trees, &["rev-parse", "HEAD^{tree}"]).as_bytes());
        git(&f.home, &["worktree", "remove", "--force", at]);
        let branch = git(dir, &["symbolic-ref", "--short", "HEAD"]);
        let mut session = Session::open(dir).unwrap();
        let old = session.commit(two).unwrap();
        let mut tx = session.transaction();
        let new = tx
            .repo_mut()
            .new_commit(
                vec![jj_id(&f.next)],
                engine::tree_at(&session, tree.unwrap()),
            )
            .set_change_id(old.change_id().clone())
            .set_predecessors(vec![old.id().clone()])
            .set_description(message)
            .write()
            .block_on()
            .unwrap();
        let to = rwv_id(new.id());
        let settle = Settle {
            moves: vec![RefMove::branch(
                &RawRefName::new(&branch),
                Some(two),
                Some(&to),
            )],
            leaves: vec![two.clone()],
            ..Settle::at(on(&branch, &to))
        };
        session.settle(tx, "rwv: replay", settle, None).unwrap();
        pending::end(session.git.git_dir());
        session.repo.op_id().hex()
    }

    #[test]
    fn a_rebase_is_undone_until_a_branch_is_stacked_on_it() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let stacked = f.checkout("stacked");
        let two = commit(&seat, "two");
        let op = rebase(&f, &seat, &two, "once");
        let done = f.undo(&op);
        stands(&seat, "seat", &two, "");
        assert!(!seat.join("added").exists());
        agrees(&[&f.home, &seat, &stacked], &done.op);

        let op = rebase(&f, &seat, &two, "again");
        git(&stacked, &["merge", "-q", "--ff-only", "seat"]);
        let four = commit(&stacked, "four");
        head_op(&stacked);
        let by = Holder::Checkout(stacked);
        assert_eq!(f.refusal(&[&op]), Refused::BuiltOn { commit: four, by });
    }

    #[test]
    fn an_edited_target_goes_back_to_its_own_branch_when_a_landed_rebase_is_undone() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let two = commit(&seat, "two");
        let rebased = rebase(&f, &seat, &two, "once");
        let landed = id(&seat, "HEAD");
        let land = advance(&f.home, "main", &landed);
        write(&f.home, "kept", "edited\n");
        let by = Holder::Checkout(f.home.clone());
        let on_it = Refused::BuiltOn { commit: landed, by };
        assert_eq!(f.refusal(&[&rebased]), on_it);
        let done = f.undo_all(&[&land, &rebased]);
        stands(&f.home, "main", &f.base, " M kept");
        assert_eq!(read(&f.home, "kept"), "edited\n");
        stands(&seat, "seat", &two, "");
        agrees(&[&f.home, &seat], &done.op);
    }

    /// The operation that put the checkout `name` in jj's view.
    fn made_by(f: &Fixture, name: &str) -> String {
        let repo = Session::open(&f.home).unwrap().repo;
        let log = walked(repo.operation(), None).unwrap();
        let holds = |op: &&Operation| {
            let view = op.view().block_on().unwrap();
            view.get_wc_commit_id(WorkspaceName::new(name)).is_some()
        };
        log.iter().take_while(holds).last().unwrap().id().hex()
    }

    #[test]
    fn a_checkout_the_operation_made_refuses_worked_in_or_not() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let op = made_by(&f, "seat");
        assert_eq!(
            f.refusal(&[&op]),
            Refused::CheckoutMade { dir: seat.clone() }
        );
        commit(&seat, "nine");
        write(&seat, "kept", "mine\n");
        head_op(&seat);
        assert_eq!(f.refusal(&[&op]), Refused::CheckoutMade { dir: seat });
    }

    #[test]
    fn a_removed_checkout_is_held_again_unless_its_name_was_made_again() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let at = seat.to_str().unwrap();
        let remove = || {
            Session::open(&seat).unwrap().forget_workspace().unwrap();
            git(&f.home, &["worktree", "remove", "--force", at]);
            let repo = Session::open(&f.home).unwrap().repo;
            let log = walked(repo.operation(), None).unwrap();
            let removed = |op: &&Operation| op.metadata().description == "rwv: remove a checkout";
            log.iter().find(removed).unwrap().id().hex()
        };
        write(&seat, "kept", "mine\n");
        let files = rwv_id(Session::open(&seat).unwrap().wc().unwrap().id());
        let op = remove();
        let done = f.undo(&op);
        let gone = CheckoutGone {
            name: "seat".to_owned(),
            stood_on: Some(f.base.clone()),
            files,
        };
        assert_eq!(done.changes.checkouts_gone, [gone]);
        let view = Session::open(&f.home).unwrap().repo;
        assert!(view
            .view()
            .get_wc_commit_id(WorkspaceName::new("seat"))
            .is_some());

        git(&f.home, &["worktree", "add", "-q", at, "seat"]);
        head_op(&seat);
        let op = remove();
        git(&f.home, &["worktree", "add", "-q", at, "seat"]);
        commit(&seat, "new");
        head_op(&seat);
        let name = "seat".to_owned();
        assert_eq!(f.refusal(&[&op]), Refused::CheckoutRemade { name });
    }

    #[test]
    fn a_later_commit_on_one_of_two_branches_refuses_both() {
        let f = Fixture::new();
        let first = f.checkout("first");
        let second = f.checkout("second");
        let one = advance(&first, "first", &f.next);
        let two = advance(&second, "second", &f.next);
        commit(&second, "later");
        let op = head_op(&second);
        let by = Some(Later {
            op,
            description: engine::TAKE_IN.to_owned(),
        });
        let branch = RawRefName::new("second");
        assert_eq!(
            f.refusal(&[&two, &one]),
            Refused::BranchBuiltOn { branch, by }
        );
    }

    #[test]
    fn an_edit_on_what_the_revert_writes_refuses() {
        let f = Fixture::new();
        let first = f.checkout("first");
        let second = f.checkout("second");
        let one = advance(&first, "first", &f.next);
        let two = advance(&second, "second", &f.next);
        for staged in [false, true] {
            write(
                &second,
                "moved",
                &match staged {
                    false => lines("mine", "end"),
                    true => lines("next", "mine"),
                },
            );
            if staged {
                git(&second, &["add", "moved"]);
            }
            head_op(&second);
            let Refused::EditsHeld { dir, held } = f.refusal(&[&two, &one]) else {
                panic!("an overlapping edit is refused");
            };
            assert_eq!((dir, held[0].path.as_str()), (second.clone(), "moved"));
        }
    }

    #[test]
    fn an_edit_made_after_the_verb_survives_and_staged_parts_stay_staged() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let op = advance(&seat, "seat", &f.next);
        write(&seat, "moved", &lines("next", "mine"));
        write(&seat, "kept", "staged\n");
        write(&seat, "new", "new\n");
        git(&seat, &["add", "kept", "new"]);
        write(&seat, "kept", "staged, then edited\n");
        write(&seat, "untracked", "untracked\n");
        assert_ne!(head_op(&seat), op, "the edit is an operation of its own");
        let done = f.undo(&op);
        stands(
            &seat,
            "seat",
            &f.base,
            "MM kept\n M moved\nA  new\n?? untracked",
        );
        assert_eq!(read(&seat, "moved"), lines("base", "mine"));
        assert_eq!(read(&seat, "kept"), "staged, then edited\n");
        assert_eq!(git(&seat, &["show", ":kept"]), "staged");
        assert_eq!(read(&seat, "untracked"), "untracked\n");
        agrees(&[&seat], &done.op);
    }

    #[test]
    fn a_checkout_switched_since_refuses() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let op = advance(&seat, "seat", &f.next);
        git(
            &seat,
            &["checkout", "-q", "-b", "elsewhere", f.base.as_str()],
        );
        write(&seat, "later", "later\n");
        git(&seat, &["add", "later"]);
        git(&seat, &["commit", "-q", "-m", "later"]);
        let took_in = head_op(&seat);
        let Refused::CheckoutMoved { dir, by } = f.refusal(&[&op]) else {
            panic!("a checkout that moved is refused");
        };
        assert_eq!((dir, by.unwrap().op), (seat, took_in));
    }

    #[test]
    fn a_reverts_revert_gives_the_first_state_back() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let op = advance(&seat, "seat", &f.next);
        write(&seat, "kept", "mine\n");
        let undone = f.undo(&op);
        stands(&seat, "seat", &f.base, " M kept");
        let redone = f.undo(&undone.op);
        stands(&seat, "seat", &f.next, " M kept");
        assert_eq!(read(&seat, "added"), "added\n");
        assert_eq!(read(&seat, "moved"), lines("next", "end"));
        agrees(&[&f.home, &seat], &redone.op);
    }

    #[test]
    fn a_verbs_operations_are_undone_as_one_leaving_a_siblings_between_them() {
        let f = Fixture::new();
        let first = f.checkout("first");
        let second = f.checkout("second");
        let sibling = f.checkout("sibling");
        let before = head_op(&f.home);
        let one = advance(&first, "first", &f.next);
        let theirs = advance(&sibling, "sibling", &f.next);
        commit(&f.home, "by-hand");
        head_op(&f.home);
        let two = advance(&second, "second", &f.next);
        let found = between(&*f.store(), &before, &two).unwrap_or_else(|e| panic!("{e:#}"));
        let found: Vec<_> = found.iter().map(|op| op.op.as_str()).collect();
        assert_eq!(found, [&two, &theirs, &one]);

        let done = f.undo_all(&[&one, &two]);
        stands(&first, "first", &f.base, "");
        stands(&second, "second", &f.base, "");
        stands(&sibling, "sibling", &f.next, "");
        assert!(f.home.join("by-hand").exists());
        let made = operation(&Session::open(&f.home).unwrap().repo, &done.op).unwrap();
        assert_eq!(made.parent_ids()[0].hex(), two);
        agrees(&[&f.home, &first, &second, &sibling], &done.op);
        assert_eq!(f.refusal(&[&one, &two]), Refused::AlreadyUndone);
    }

    /// `jj op abandon` of everything before `from`: `from` and what follows
    /// get new ids, and `from` a parent it never followed.
    fn abandon_before(f: &Fixture, from: &str) {
        let repo = Session::open(&f.home).unwrap().repo;
        let from = operation(&repo, from).unwrap();
        let parents = from.parents().block_on().unwrap();
        let root = repo.loader().root_operation().block_on();
        let head = repo.operation();
        let made = op_walk::reparent_range(
            repo.op_store().as_ref(),
            &parents,
            std::slice::from_ref(head),
            &root,
        )
        .block_on()
        .unwrap();
        repo.loader()
            .op_heads_store()
            .update_op_heads(std::slice::from_ref(head.id()), &made.new_head_ids[0])
            .block_on()
            .unwrap();
    }

    #[test]
    fn an_operation_jj_renamed_when_older_history_was_abandoned_refuses() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let op = advance(&seat, "seat", &f.next);
        abandon_before(&f, &op);
        assert_eq!(f.refusal(&[&op]), Refused::HistoryGone { op: op.clone() });
        stands(&seat, "seat", &f.next, "");
    }

    #[test]
    fn what_only_took_in_a_git_users_commit_is_not_rwvs_to_undo() {
        let f = Fixture::new();
        head_op(&f.home);
        commit(&f.home, "by-hand");
        let op = head_op(&f.home);
        assert!(matches!(f.refusal(&[&op]), Refused::NotRwvs(by) if by.op == op));
    }

    #[test]
    fn a_detached_checkout_goes_back_and_one_taken_off_a_branch_refuses() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let detach = |to: &CommitId| {
            let mut session = Session::open(&seat).unwrap();
            let tx = session.transaction();
            let to = Settle::at(On::Detached { at: to.clone() });
            session.settle(tx, "rwv: detach", to, None).unwrap();
            pending::end(session.git.git_dir());
            session.repo.op_id().hex()
        };
        let off = detach(&f.next);
        assert_eq!(f.refusal(&[&off]), Refused::Switched { dir: seat.clone() });
        let back = detach(&f.base);
        let done = f.undo(&back);
        assert_eq!(id(&seat, "HEAD"), f.next);
        assert_eq!(git(&seat, &["status", "--porcelain"]), "");
        assert_eq!(id(&f.home, "seat"), f.base);
        agrees(&[&seat], &done.op);
    }

    #[test]
    fn what_a_revert_cannot_take_back_is_named() {
        let f = Fixture::new();
        let mut home = Session::open(&f.home).unwrap();
        let made = RawRefName::new("made");
        home.move_refs(
            "rwv: make a branch",
            &[RefMove::branch(&made, None, Some(&f.base))],
            &[],
        )
        .unwrap();
        let op = home.repo.op_id().hex();
        let dir = f.home.with_file_name("made");
        git(
            &f.home,
            &["worktree", "add", "-q", dir.to_str().unwrap(), "made"],
        );
        assert_eq!(f.refusal(&[&op]), Refused::BranchHeld { branch: made, dir });
        let gone = "ab".repeat(op.len() / 2);
        assert_eq!(
            f.refusal(&[&gone]),
            Refused::HistoryGone { op: gone.clone() }
        );
    }

    #[test]
    fn a_checkout_stopped_on_a_conflict_refuses() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let op = advance(&seat, "seat", &f.next);
        let private = gix_at(&seat).unwrap().git_dir().to_path_buf();
        std::fs::write(private.join("MERGE_HEAD"), format!("{}\n", f.base)).unwrap();
        assert_eq!(f.refusal(&[&op]), Refused::Stopped { dir: seat });
    }

    fn die(common_dir: &Path) {
        let mut child = crate::test_env::command("git")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        child.wait().unwrap();
        let note = common_dir.join("rwv-jj-reverting");
        let own = format!("\"pid\":{}", std::process::id());
        let text = std::fs::read_to_string(&note).unwrap();
        assert!(text.contains(&own));
        std::fs::write(
            &note,
            text.replace(&own, &format!("\"pid\":{}", child.id())),
        )
        .unwrap();
    }

    #[test]
    fn a_revert_killed_anywhere_is_finished_by_whoever_opens_each_checkout_next() {
        for killed_after in ["noting", "refs", "operation", "first checkout"] {
            let f = Fixture::new();
            git(&f.home, &["branch", "unheld"]);
            let first = f.checkout("first");
            let second = f.checkout("second");
            let one = advance(&first, "first", &f.next);
            let mut home = Session::open(&f.home).unwrap();
            let unheld = RawRefName::new("unheld");
            home.move_refs(
                "rwv: move a branch",
                &[RefMove::branch(&unheld, Some(&f.base), Some(&f.next))],
                &[],
            )
            .unwrap();
            let held = home.repo.op_id().hex();
            let two = advance(&second, "second", &f.next);
            write(&second, "kept", "mine\n");
            let store = f.store();
            let Plan {
                tx,
                what,
                mut bring,
                files,
                ..
            } = {
                let ops = undone(&at_home(&*store).unwrap().repo, &[&two, &held, &one]);
                let plan = plan(&*store, &ops.unwrap_or_else(|e| panic!("{e:#}")))
                    .unwrap_or_else(|e| panic!("{e:#}"));
                plan.write_down().unwrap();
                if killed_after != "noting" {
                    plan.move_refs().unwrap();
                }
                plan
            };
            if ["operation", "first checkout"].contains(&killed_after) {
                let repo = record(tx, &what).unwrap();
                if killed_after == "first checkout" {
                    bring[0].write_files(&repo, &files[0], &what).unwrap();
                }
            }
            die(store.shared_dir());

            crate::jj::checkout::open(&first).unwrap();
            stands(&first, "first", &f.base, "");
            assert_eq!(id(&f.home, "unheld"), f.base, "after {killed_after}");
            let later = commit(&first, "later");
            crate::jj::checkout::open(&second).unwrap();
            assert_eq!(read(&second, "kept"), "mine\n", "after {killed_after}");
            stands(&second, "second", &f.base, " M kept");
            assert_eq!(read(&second, "kept"), "mine\n");
            crate::jj::checkout::open(&first).unwrap();
            stands(&first, "first", &later, "");
        }
    }

    #[test]
    fn reverting_again_finishes_a_killed_revert_and_says_it_is_undone() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let op = advance(&seat, "seat", &f.next);
        let store = f.store();
        let ops = undone(&at_home(&*store).unwrap().repo, &[&op]);
        let plan = plan(&*store, &ops.unwrap_or_else(|e| panic!("{e:#}")))
            .unwrap_or_else(|e| panic!("{e:#}"));
        plan.write_down().unwrap();
        plan.move_refs().unwrap();
        drop(plan);
        die(store.shared_dir());
        let Err(NotReverted::Refused(Refused::AlreadyUndone)) = revert(&*store, &[&op]) else {
            panic!("the kill left nothing to undo");
        };
        stands(&seat, "seat", &f.base, "");
    }
}
