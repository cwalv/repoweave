//! One log entry taken back in one store: refs, checkouts, branch records and
//! files put where the entry's inverse says. Nothing else in the store moves,
//! so another checkout that holds what is undone keeps it.

mod recorded;
mod refused;

use super::change::{CheckoutChange, Edits, Stand, Stop, StoreChange};
use super::engine::{self, home_of, index_entries, rwv_id, workspace_name, Session};
use super::present::head::{self, RefMove, HEADS};
use super::present::{config, index, stops};
use super::store::registered;
use super::write::{self, Said};
use super::{capture, commit_id, failed, gix_at, integrate, oid, pending, records, OrFailed};
use crate::oplog::Change;
use crate::vcs::{
    BusyBy, CommitId, Held, HeldWhy, On, RawRefName, Registered, StoreOps, VcsError, Why,
};
use jj_lib::commit::Commit;
use jj_lib::merged_tree::MergedTree;
use jj_lib::object_id::ObjectId as _;
use jj_lib::repo::Repo as _;
use pollster::FutureExt as _;
pub(super) use recorded::{commits_of, ways_of};
use recorded::{put_record_back, records_to_put_back, Recorded, Recordings, States};
pub(super) use refused::{NotReverted, Refused};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What to take back in one store, and for which entry.
#[derive(Debug, Clone, Copy)]
pub(super) struct Undo<'a> {
    /// The entry that undoes. It keeps all that this puts out of reach.
    pub(super) by: &'a str,
    /// The entry undone, whose captures hold the files to put back.
    pub(super) of: &'a str,
    /// This store's part of the inverse of `of`, newest first. A checkout is
    /// named as [`checkout_name`] names it. One that changed branches is two
    /// changes: off the one, and onto the other.
    pub(super) changes: &'a [Change],
    /// `of` never finished: some of it may be undone already, and a stop in a
    /// checkout it names is its own, to be cancelled.
    pub(super) unfinished: bool,
}

/// What an undo changes in the store.
#[derive(Debug, Default)]
pub(super) struct Changes {
    pub(super) moved: Vec<Moved>,
    pub(super) brought: Vec<PathBuf>,
    /// Where files no commit holds are put back.
    pub(super) put_back: Vec<PathBuf>,
    /// Paths that do not go back, which is no refusal: a file the entry made
    /// and the user has changed since, and where an ignored file stood.
    pub(super) left: Vec<LeftIn>,
    /// The branches whose records go back.
    pub(super) records: Vec<String>,
    /// The caller's to make. Its files are put back by undoing again then.
    pub(super) checkouts_gone: Vec<CheckoutGone>,
    pub(super) still_held: Vec<StillHeld>,
    /// The commits only the undoing entry holds from now on.
    pub(super) kept: Vec<Kept>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Moved {
    pub(super) name: String,
    pub(super) from: Option<CommitId>,
    /// Where it was before the entry.
    pub(super) to: Option<CommitId>,
    /// The commits made on it since, oldest first, which go along as copies
    /// on `to`.
    pub(super) carries: Vec<CommitId>,
}

/// A checkout the entry removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CheckoutGone {
    pub(super) name: String,
    pub(super) on: On,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LeftIn {
    pub(super) dir: PathBuf,
    pub(super) left: capture::Left,
}

/// Undone commits that the checkout at `dir` holds and will bring with it when
/// it lands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StillHeld {
    pub(super) dir: PathBuf,
    pub(super) commits: Vec<CommitId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Kept {
    Tip {
        name: String,
        commit: CommitId,
    },
    /// The files of a checkout stopped part way.
    WorkingCopy {
        dir: PathBuf,
        commit: CommitId,
    },
}

#[derive(Debug)]
pub(super) struct Reverted {
    /// jj's id of the operation; `None` where no ref or checkout moved.
    pub(super) op: Option<String>,
    pub(super) changes: Changes,
}

/// Whether `undo` can be done now, and what it would change. Nothing is moved;
/// jj is told what git and the files hold, as every session tells it.
pub(super) fn check(store: &dyn StoreOps, undo: Undo<'_>) -> Result<Changes, NotReverted> {
    Ok(survey(store, undo)?.changes)
}

/// Do `undo`, as one jj operation. It reads the store and checks again itself,
/// so a caller that holds other writers off this store need hold them off only
/// during this call. Called again after a kill, it does what is left.
pub(super) fn revert(store: &dyn StoreOps, undo: Undo<'_>) -> Result<Reverted, NotReverted> {
    survey(store, undo)?.run()
}

/// The name a [`Change`] and a capture know the checkout at `dir` by.
pub(super) fn checkout_name(dir: &Path) -> Result<String, VcsError> {
    Ok(workspace_name(&gix_at(dir)?).as_str().to_owned())
}

/// A session on the store's own checkout, a write a kill cut short in any of
/// its checkouts settled first.
fn at_home(store: &dyn StoreOps) -> Result<Session, VcsError> {
    let store = gix_at(store.shared_dir())?;
    pending::recover(store.common_dir())?;
    Session::open(&home_of(&store)?)
}

/// A ref to move, with the trees of the commits it carries along.
struct Move {
    moved: Moved,
    trees: Vec<MergedTree>,
}

impl Move {
    fn branch(&self) -> Option<&str> {
        self.moved.name.strip_prefix(HEADS)
    }
}

/// A checkout to bring: `was` names the commit its files were last brought
/// to, which is not HEAD's where its branch moved without them.
struct Bring {
    session: Session,
    name: String,
    dir: PathBuf,
    was: On,
    to: On,
    /// The tree of the commit it goes to.
    onto: MergedTree,
    files: MergedTree,
    stopped: bool,
    /// Files the undone entry put where `onto` has one of its own.
    clears: Vec<String>,
}

struct PutBack {
    dir: PathBuf,
    name: String,
    /// The commit the files stand on, and the tree they go to.
    at: Option<CommitId>,
    to: Option<String>,
}

/// An undo nothing refuses, not yet written.
struct Survey<'a> {
    undo: Undo<'a>,
    common_dir: PathBuf,
    home: Session,
    moves: Vec<Move>,
    bring: Vec<Bring>,
    put_back: Vec<PutBack>,
    records: Recordings<crate::records::Entry>,
    changes: Changes,
}

/// The commits on `tip` since one of `states`, oldest first; `None` where it
/// does not come of one, or by way of a merge.
fn since(
    git: &gix::Repository,
    states: &[Option<CommitId>],
    tip: &CommitId,
) -> Result<Option<Vec<CommitId>>, VcsError> {
    let mut found = Vec::new();
    let mut at = tip.clone();
    while !states.contains(&Some(at.clone())) {
        let commit = git.find_commit(oid(&at)).or_failed("read a commit")?;
        let parents: Vec<_> = commit.parent_ids().collect();
        let [parent] = parents.as_slice() else {
            return Ok(None);
        };
        found.push(std::mem::replace(&mut at, commit_id(parent.detach())));
    }
    found.reverse();
    Ok(Some(found))
}

/// `later` as they would be on `to`: each one's change made there again.
fn carried(
    home: &Session,
    name: &str,
    to: &CommitId,
    later: &[CommitId],
) -> Result<Vec<MergedTree>, NotReverted> {
    let mut trees = Vec::new();
    let mut onto = home.commit(to)?.tree();
    for id in later {
        let commit = home.commit(id)?;
        let parent = home.commit(&rwv_id(&commit.parent_ids()[0]))?.tree();
        let Some(tree) = engine::carry(&commit.tree(), &parent, &onto)? else {
            return Err(Refused::LaterOverlaps {
                name: name.to_owned(),
                commit: id.clone(),
            }
            .into());
        };
        trees.push(tree.clone());
        onto = tree;
    }
    Ok(trees)
}

fn moves(
    git: &gix::Repository,
    home: &Session,
    recorded: &Recorded,
    unfinished: bool,
) -> Result<Vec<Move>, NotReverted> {
    let mut found = Vec::new();
    for (name, states) in &recorded.refs {
        let from = head::tip(git, name)?;
        let to = states.before();
        if from == *to {
            continue;
        }
        if let Some(commit) = to.as_ref().filter(|to| git.find_commit(oid(to)).is_err()) {
            let commit = commit.clone();
            return Err(Refused::CommitGone { commit }.into());
        }
        let later = match (&from, to) {
            _ if states.to_undo(unfinished).contains(&from) => Some(Vec::new()),
            (Some(from), Some(to)) if recorded.originals.contains(to) => {
                since(git, states.to_undo(unfinished), from)?
            }
            _ => None,
        };
        let Some(carries) = later else {
            let name = name.clone();
            return Err(Refused::RefMoved { name, at: from }.into());
        };
        let trees = match to {
            Some(to) => carried(home, name, to, &carries)?,
            None => Vec::new(),
        };
        let moved = Moved {
            name: name.clone(),
            from,
            to: to.clone(),
            carries,
        };
        found.push(Move { moved, trees });
    }
    Ok(found)
}

/// The undone commits each checkout of `staying` holds.
fn still_held(
    git: &gix::Repository,
    moves: &[Move],
    staying: &[(PathBuf, On)],
) -> Result<Vec<StillHeld>, VcsError> {
    let reached = |from: &CommitId, but: &Option<CommitId>| -> Result<Vec<CommitId>, VcsError> {
        git.rev_walk([oid(from)])
            .with_hidden(but.iter().map(oid))
            .all()
            .or_failed("walk history")?
            .map(|info| Ok(commit_id(info.or_failed("walk history")?.id)))
            .collect()
    };
    let mut found = Vec::new();
    for (dir, on) in staying {
        let Some(at) = on.commit() else { continue };
        let mut commits = Vec::new();
        for Move { moved, .. } in moves {
            let Some(from) = &moved.from else { continue };
            let here: BTreeSet<_> = reached(at, &moved.to)?.into_iter().collect();
            for commit in reached(from, &moved.to)? {
                if here.contains(&commit) && !commits.contains(&commit) {
                    commits.push(commit);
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

/// The tips `moves` leaves that nothing will reach once all are made.
fn left_unreached(git: &gix::Repository, moves: &[Move]) -> Result<Vec<Kept>, VcsError> {
    let mut holders: Vec<_> = moves
        .iter()
        .filter_map(|m| m.moved.to.as_ref().map(oid))
        .collect();
    for prefix in [HEADS, "refs/remotes/"] {
        for (name, at) in records::own_refs(git, prefix)? {
            if !moves.iter().any(|m| m.moved.name == name) {
                holders.push(oid(&at));
            }
        }
    }
    let mut kept = Vec::new();
    for Move { moved, .. } in moves {
        if let Some(from) = &moved.from {
            if records::none_reaches(git, from, holders.clone())? {
                let (name, commit) = (moved.name.clone(), from.clone());
                kept.push(Kept::Tip { name, commit });
            }
        }
    }
    Ok(kept)
}

/// Where a checkout standing `on` goes, `None` where the undo leaves it.
fn goes_to(
    dir: &Path,
    name: &str,
    on: &On,
    states: Option<&States<Option<On>>>,
    moves: &[Move],
    own_stop: bool,
) -> Result<Option<On>, NotReverted> {
    let dir = || dir.to_path_buf();
    // The refs' own changes judge where a branch is.
    let same = |state: &Option<On>| match (state, on) {
        (Some(On::Branch { name, .. }), On::Branch { name: here, .. }) => name == here,
        (Some(state), _) => state == on,
        (None, _) => false,
    };
    let to = match states {
        None => on,
        Some(states) => {
            let Some(to) = states.before() else {
                return Err(Refused::CheckoutMade { dir: dir() }.into());
            };
            let left = states.left();
            if !own_stop && !same(left) && !same(&Some(to.clone())) {
                return Err(match left {
                    Some(_) => Refused::CheckoutMoved { dir: dir() },
                    None => Refused::CheckoutRemade {
                        name: name.to_owned(),
                    },
                }
                .into());
            }
            to
        }
    };
    let Some(branch) = to.branch() else {
        return Ok(states.map(|_| to.clone()));
    };
    let own = moves.iter().find(|m| m.branch() == Some(branch.as_str()));
    match own {
        Some(own) if own.moved.to.is_none() => Err(Refused::BranchHeld {
            branch: branch.clone(),
            dir: dir(),
        }
        .into()),
        Some(own) => Ok(Some(On::Branch {
            name: branch.clone(),
            tip: own.moved.to.clone(),
        })),
        None => Ok(states.map(|_| to.clone())),
    }
}

/// The files of `b`'s checkout with its edits on them, or what stands in the
/// way.
///
/// Trees and commits come through `home`: jj refuses to compare what two
/// stores read, and each session opens its own.
fn files_brought(home: &Session, b: &Bring) -> Result<MergedTree, NotReverted> {
    let refused = |held| {
        NotReverted::from(Refused::EditsHeld {
            dir: b.dir.clone(),
            held,
        })
    };
    let git = gix_at(&b.dir)?;
    if git.git_dir().join("index.lock").exists() {
        return Err(VcsError::refused(&b.dir, Why::Busy(BusyBy::VcsMark)).into());
    }
    let left = index_entries(&git, b.was.commit())?;
    let gains = entries_of(&git, &b.onto)?;
    let writes = index::differing(&left, &gains);
    let state = index::open(&git)?;
    config::refuse_unhonoured_attributes(&git, &state, &writes)?;
    let mut in_the_way = Vec::new();
    for held in engine::in_the_way(&git, &state, &left, gains)? {
        if !capture::only(&b.dir, &held.path, &b.clears)? {
            in_the_way.push(held);
        }
    }
    if !in_the_way.is_empty() {
        return Err(refused(in_the_way));
    }
    if b.stopped {
        return Ok(b.onto.clone());
    }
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
    let was = tree_of(home, &b.was)?;
    if let Some(files) = engine::carry(&files_of(home, &b.session)?.tree(), &was, &b.onto)? {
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

fn tree_of(home: &Session, on: &On) -> Result<MergedTree, VcsError> {
    match on.commit() {
        Some(at) => Ok(home.commit(at)?.tree()),
        None => Ok(home.repo.store().empty_merged_tree()),
    }
}

fn git_tree(tree: &MergedTree) -> Result<gix::ObjectId, VcsError> {
    engine::tree_id(tree).ok_or_else(|| failed("read a tree", "it is in conflict"))
}

fn entries_of(git: &gix::Repository, tree: &MergedTree) -> Result<index::Entries, VcsError> {
    index::entries_of_tree(git, git_tree(tree)?)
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

fn reload(home: &mut Session) -> Result<(), VcsError> {
    home.repo = home
        .repo
        .reload_at_head(None)
        .block_on()
        .or_failed("open jj's store")?;
    Ok(())
}

fn not_put_back(dir: &Path, e: capture::PutBackError) -> NotReverted {
    match e {
        capture::PutBackError::Changed(changed) => Refused::FilesChanged {
            dir: dir.to_path_buf(),
            paths: changed.into_iter().map(|c| c.path).collect(),
        }
        .into(),
        capture::PutBackError::Vcs(e) => e.into(),
    }
}

/// The store's checkouts, by what the undo does with each.
#[derive(Default)]
struct Checkouts {
    dirs: BTreeMap<String, PathBuf>,
    staying: Vec<(PathBuf, On)>,
    going: Vec<Bring>,
    gone: Vec<CheckoutGone>,
}

fn checkouts(
    git: &gix::Repository,
    home: &Session,
    recorded: &Recorded,
    moves: &[Move],
    unfinished: bool,
) -> Result<Checkouts, NotReverted> {
    let mut all = Checkouts::default();
    let here: Vec<_> = registered(git)?.into_iter().filter(|r| !r.gone).collect();
    let move_of = |branch: Option<&RawRefName>| {
        let branch = branch?.as_str();
        moves.iter().find(|m| m.branch() == Some(branch))
    };
    for reg in &here {
        let dir = || reg.dir.clone();
        let at = gix_at(&reg.dir)?;
        let name = workspace_name(&at).as_str().to_owned();
        all.dirs.insert(name.clone(), dir());
        let on = head::on(&at)?;
        let states = recorded.checkouts.get(&name);
        if states.is_none() && move_of(reg.holds.as_ref()).is_none() {
            all.staying.push((dir(), on));
            continue;
        }
        let stopped = stops::kind(at.git_dir()).is_some();
        if stopped && !(unfinished && states.is_some()) {
            return Err(Refused::Stopped { dir: dir() }.into());
        }
        let Some(to) = goes_to(&reg.dir, &name, &on, states, moves, stopped)? else {
            all.staying.push((dir(), on));
            continue;
        };
        let own = move_of(to.branch());
        if let Some(branch) = to.branch() {
            let holds = |r: &&Registered| r.dir != reg.dir && r.holds.as_ref() == Some(branch);
            if let Some(other) = here.iter().find(holds) {
                let (branch, dir) = (branch.clone(), other.dir.clone());
                return Err(Refused::BranchHeld { branch, dir }.into());
            }
            let tip = head::tip(git, &format!("{HEADS}{branch}"))?;
            if own.is_none() && tip.as_ref() != to.commit() {
                let why = format!("it moves a checkout on {branch}, and not {branch}");
                return Err(failed("read a log entry", why).into());
            }
        }
        let was = match on.clone() {
            On::Branch { name, tip } if !stopped => On::Branch {
                name,
                tip: head::last_brought_to(at.git_dir()).or(tip),
            },
            on => on,
        };
        let carried = own.and_then(|m| m.trees.last());
        if was == to && carried.is_none() && !stopped {
            all.staying.push((dir(), on));
            continue;
        }
        let onto = match carried {
            Some(tree) => tree.clone(),
            None => tree_of(home, &to)?,
        };
        all.going.push(Bring {
            session: Session::open(&reg.dir)?,
            name,
            dir: dir(),
            was,
            to,
            files: onto.clone(),
            onto,
            stopped,
            clears: Vec::new(),
        });
    }
    for (name, states) in &recorded.checkouts {
        if all.dirs.contains_key(name) {
            continue;
        }
        let name = name.clone();
        match (states.left(), states.before().clone()) {
            (None, Some(on)) => all.gone.push(CheckoutGone { name, on }),
            (Some(_), Some(_)) if !unfinished => {
                return Err(Refused::CheckoutRemoved { name }.into());
            }
            _ => {}
        }
    }
    Ok(all)
}

/// The captures to put back and what will not be, with what each checkout
/// brought must clear for its new files first.
fn put_backs(
    undo: Undo<'_>,
    recorded: &Recorded,
    checkouts: &mut Checkouts,
) -> Result<(Vec<PutBack>, Vec<LeftIn>), NotReverted> {
    let (mut found, mut left) = (Vec::new(), Vec::new());
    for (checkout, name) in &recorded.captures {
        let Some(dir) = checkouts.dirs.get(checkout) else {
            continue;
        };
        match capture::holds(dir, name, undo.of)? {
            Some(true) => {}
            None if !undo.unfinished => {
                let entry = undo.of.to_owned();
                return Err(Refused::CaptureGone { entry }.into());
            }
            _ => continue,
        }
        let due = |moved_to| {
            capture::is_due(dir, name, undo.of, moved_to).map_err(|e| not_put_back(dir, e))
        };
        let mut stays = |from: Option<&CommitId>, to: Option<&str>| {
            let from = from.map(CommitId::as_str);
            let named = capture::left(dir, name, undo.of, from, to)?;
            let dir = || dir.clone();
            left.extend(named.into_iter().map(|left| LeftIn { dir: dir(), left }));
            Ok::<_, VcsError>(())
        };
        let (at, to) = match checkouts.going.iter_mut().find(|b| b.name == *checkout) {
            Some(b) => {
                due(None)?;
                let (at, to) = (b.was.commit().cloned(), git_tree(&b.onto)?.to_string());
                let from = at.as_ref().map(CommitId::as_str);
                b.clears = capture::left_in_the_way(dir, name, undo.of, from, Some(&to))?;
                stays(at.as_ref(), Some(&to))?;
                (at, Some(to))
            }
            None => {
                let at = head::on(&gix_at(dir)?)?.commit().cloned();
                stays(at.as_ref(), at.as_ref().map(CommitId::as_str))?;
                if !due(at.as_ref().map(CommitId::as_str))? {
                    continue;
                }
                (at.clone(), at.map(|at| at.to_string()))
            }
        };
        let (dir, name) = (dir.clone(), name.clone());
        found.push(PutBack { dir, name, at, to });
    }
    Ok((found, left))
}

/// Judge all of `undo` before any of it is written.
fn survey<'a>(store: &dyn StoreOps, undo: Undo<'a>) -> Result<Survey<'a>, NotReverted> {
    let common_dir = store.shared_dir().to_path_buf();
    let mut home = at_home(store)?;
    let git = gix_at(&common_dir)?;
    let recorded = Recorded::read(undo.changes)?;
    let moves = moves(&git, &home, &recorded, undo.unfinished)?;
    let mut checkouts = checkouts(&git, &home, &recorded, &moves, undo.unfinished)?;
    reload(&mut home)?;
    let (put_back, left) = put_backs(undo, &recorded, &mut checkouts)?;
    let mut bring = checkouts.going;
    for b in &mut bring {
        b.files = files_brought(&home, b)?;
    }
    let records = records_to_put_back(top_of(&home), recorded.records, undo.unfinished)?;
    let changes = Changes {
        still_held: still_held(&git, &moves, &checkouts.staying)?,
        kept: left_unreached(&git, &moves)?,
        moved: moves.iter().map(|m| m.moved.clone()).collect(),
        brought: bring.iter().map(|b| b.dir.clone()).collect(),
        put_back: put_back.iter().map(|p| p.dir.clone()).collect(),
        left,
        records: records.keys().cloned().collect(),
        checkouts_gone: checkouts.gone,
    };
    let moved = !(moves.is_empty() && bring.is_empty() && put_back.is_empty());
    let changed_since = |l: &LeftIn| l.left.why == capture::WhyLeft::ChangedSince;
    let stands_in_part = changes.left.iter().any(changed_since);
    let gone = !changes.checkouts_gone.is_empty();
    if !moved && !gone && !stands_in_part && records.is_empty() {
        return Err(Refused::AlreadyUndone.into());
    }
    Ok(Survey {
        undo,
        common_dir,
        home,
        moves,
        bring,
        put_back,
        records,
        changes,
    })
}

fn top_of(home: &Session) -> &Path {
    home.git.workdir().expect("a checkout has files")
}

impl Survey<'_> {
    /// What is lost sight of is kept first, then all that moves is written as
    /// one change, and last what no commit holds is put back. Nothing notes
    /// that last part: a kill in it leaves it to this undo run again, which an
    /// entry not yet done asks for, and no open does it alone.
    fn run(mut self) -> Result<Reverted, NotReverted> {
        self.keep()?;
        let op = match self.moves.is_empty() && self.bring.is_empty() {
            true => None,
            false => Some(self.move_all()?),
        };
        write::step("undo-written", self.home.dir())?;
        for p in &self.put_back {
            capture::put_back(&p.dir, &p.name, self.undo.of, p.to.as_deref())
                .map_err(|e| failed("put files back", not_put_back(&p.dir, e)))?;
        }
        write::step("undo-put-back", self.home.dir())?;
        for (branch, states) in &self.records {
            put_record_back(top_of(&self.home), branch, states, self.undo.unfinished)?;
        }
        Ok(Reverted {
            op,
            changes: self.changes,
        })
    }

    /// Have the undoing entry hold all that this takes out of reach, and what
    /// an undo of it goes back to.
    fn keep(&mut self) -> Result<(), VcsError> {
        let git = gix_at(&self.common_dir)?;
        let mut hold = commits_of(self.undo.changes)?;
        hold.retain(|commit| git.find_commit(oid(commit)).is_ok());
        hold.extend(self.moves.iter().filter_map(|m| m.moved.from.clone()));
        for b in self.bring.iter().filter(|b| b.stopped) {
            let seen = super::checkout::read(&b.dir)?;
            hold.extend(b.was.commit().cloned());
            if seen.reports_edits() {
                let commit = super::checkout::whole_commit(&b.dir, &seen)?;
                hold.push(commit.clone());
                let dir = b.dir.clone();
                self.changes.kept.push(Kept::WorkingCopy { dir, commit });
            }
        }
        capture::hold(&self.common_dir, self.undo.by, &hold)?;
        let replays = capture::replays_of(&self.common_dir, self.undo.of)?;
        capture::replayed(&self.common_dir, self.undo.by, &replays)?;
        for p in &self.put_back {
            if capture::holds(&self.common_dir, &p.name, self.undo.by)? == Some(true) {
                continue;
            }
            let (from, to) = (p.at.as_ref().map(CommitId::as_str), p.to.as_deref());
            let after = capture::after_put_back(&p.dir, &p.name, self.undo.of, from, to)?;
            capture::capture(&p.dir, &p.name, p.at.as_ref(), self.undo.by, &after)?;
        }
        Ok(())
    }

    fn move_all(&mut self) -> Result<String, NotReverted> {
        let what = format!("rwv: undo {}, as {}", self.undo.of, self.undo.by);
        let (change, replays) = self.change()?;
        capture::replayed(&self.common_dir, self.undo.by, &replays)?;
        self.home
            .write(&change, Said::of(&what))
            .map_err(VcsError::from)?;
        Ok(self.home.repo.op_id().hex())
    }

    /// The undo as a change of the store, the commits it carries along copied.
    fn change(&mut self) -> Result<(StoreChange, capture::Replays), VcsError> {
        let home = &self.home;
        let mut change = StoreChange::default();
        let mut replays = capture::Replays::default();
        for m in &self.moves {
            let Move { moved, trees } = m;
            let mut to = moved.to.clone();
            let mut copies = Vec::new();
            for (id, tree) in moved.carries.iter().zip(trees) {
                let commit = home.commit(id)?;
                to = Some(integrate::write(
                    home,
                    integrate::Fresh {
                        tree: tree.clone(),
                        parents: to.into_iter().collect(),
                        message: commit.description().to_owned(),
                        like: Some(id.clone()),
                        author: Some(id.clone()),
                    },
                )?);
                copies.push((id.clone(), to.clone()));
            }
            if !copies.is_empty() {
                let branch = m.branch().map(RawRefName::new);
                replays.add(branch.as_ref().zip(moved.from.as_ref()), &copies);
            }
            change.copies.extend(copies);
            change.hides.extend(moved.from.clone());
            change.refs.push(RefMove {
                name: moved.name.clone(),
                from: moved.from.clone(),
                to,
            });
        }
        for b in &self.bring {
            let mut to = Stand::of(&b.to);
            if let Some(name) = &to.branch {
                let name = format!("{HEADS}{name}");
                if let Some(m) = change.refs.iter().find(|m| m.name == name) {
                    to.at.clone_from(&m.to);
                }
            }
            change.hides.extend(b.was.commit().cloned());
            change.checkouts.push(CheckoutChange {
                dir: b.dir.clone(),
                from: Stand {
                    files: b.was.commit().cloned(),
                    ..Stand::of(&head::on(&gix_at(&b.dir)?)?)
                },
                to,
                edits: match b.stopped {
                    true => Edits::Dropped,
                    false => Edits::Carried,
                },
                stop: match b.stopped {
                    true => Stop::Ends,
                    false => Stop::Stays,
                },
                clears: b.clears.clone(),
            });
        }
        Ok((change, replays))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jj::engine::Settle;
    use crate::jj::write_tests::{killed_at, part, STEPS};
    use crate::oplog::entry::{
        inverse, Ends, Head, How, OpenEntry, Rewrite, Round, Stands, State, Who, VERSION,
    };
    use crate::records as branch_records;
    use recorded::{branch_name, from_to};
    use std::cell::Cell;

    struct Fixture {
        _root: tempfile::TempDir,
        home: PathBuf,
        base: CommitId,
        next: CommitId,
        unseen: CommitId,
        entries: Cell<usize>,
    }

    /// One verb's entry, as far as one store sees it.
    #[derive(Clone)]
    struct Entry {
        id: String,
        changes: Vec<Change>,
    }

    impl Entry {
        fn and(&self, later: &Entry) -> Entry {
            let changes = [self.changes.clone(), later.changes.clone()].concat();
            let id = later.id.clone();
            Entry { id, changes }
        }
    }

    impl Entry {
        /// This, ended, as the log has it.
        fn logged(&self) -> crate::oplog::Entry {
            crate::oplog::Entry {
                head: Head {
                    version: VERSION,
                    release: "1.2.3".to_owned(),
                    id: self.id.clone(),
                    created_ms: 1,
                    workspaces: vec!["w".to_owned()],
                    takes_back: None,
                    stands: Stands::Ended,
                },
                verb: "land".to_owned(),
                args: Vec::new(),
                who: Who::this_process("w"),
                seen: Vec::new(),
                rounds: vec![Round {
                    how: How::Recorded,
                    changes: self.changes.clone(),
                    ends: Some(Ends::Whole),
                }],
                written: 1,
                notes: Vec::new(),
            }
        }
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

    fn ref_change(branch: &str, old: Option<&CommitId>, new: Option<&CommitId>) -> Change {
        Change::Ref {
            repo: "r".to_owned(),
            name: format!("{HEADS}{branch}"),
            old: old.map(ToString::to_string),
            new: new.map(ToString::to_string),
        }
    }

    fn checkout_change(
        checkout: &str,
        branch: Option<&str>,
        old: Option<&CommitId>,
        new: Option<&CommitId>,
    ) -> Change {
        Change::Checkout {
            repo: "r".to_owned(),
            checkout: checkout.to_owned(),
            branch: branch.map(str::to_owned),
            old: old.map(ToString::to_string),
            new: new.map(ToString::to_string),
        }
    }

    fn capture_change(checkout: &str) -> Change {
        Change::Capture {
            repo: "r".to_owned(),
            checkout: checkout.to_owned(),
            name: checkout.to_owned(),
        }
    }

    fn record_change(branch: &str, old: Option<&str>, new: Option<&str>) -> Change {
        Change::BranchRecord {
            repo: "r".to_owned(),
            branch: branch.to_owned(),
            old: old.map(str::to_owned),
            new: new.map(str::to_owned),
        }
    }

    impl Fixture {
        /// `main` at `base`; `next`, on branch `source`, changes the first line
        /// of `moved` and adds `added`; `unseen` adds `made` to `base`, on no
        /// branch, so the entry that moves a branch to it brings it in.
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
                entries: Cell::new(0),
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

        /// An entry of `changes`, which holds what it goes back to as a verb
        /// has it do before it makes them.
        fn entry(&self, changes: Vec<Change>) -> Entry {
            self.entries.set(self.entries.get() + 1);
            let id = format!("e{}", self.entries.get());
            let entry = Entry { id, changes };
            capture::hold_part(&self.home, &entry.logged(), "r").unwrap();
            entry
        }

        fn undoing(&self, entry: &Entry) -> Entry {
            self.entries.set(self.entries.get() + 1);
            Entry {
                id: format!("e{}", self.entries.get()),
                changes: inverse(&entry.changes),
            }
        }

        fn undo(&self, entry: &Entry) -> (Entry, Reverted) {
            let by = self.undoing(entry);
            capture::hold_part(&self.home, &by.logged(), "r").unwrap();
            let done = revert(&*self.store(), undo(&by, entry)).unwrap_or_else(|e| panic!("{e:#}"));
            (by, done)
        }

        /// Why `entry` is not undone, by the check and by the undo, neither of
        /// which may write.
        fn refusal(&self, entry: &Entry) -> Refused {
            for reg in registered(&gix_at(&self.home).unwrap()).unwrap() {
                head_op(&reg.dir);
            }
            let by = self.undoing(entry);
            let was = self.everything();
            let checked = check(&*self.store(), undo(&by, entry)).map(drop);
            assert!(self.everything() == was, "a refused check wrote something");
            let reverted = revert(&*self.store(), undo(&by, entry)).map(drop);
            assert!(self.everything() == was, "a refused undo wrote something");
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

        /// Move `branch`, and the checkout `dir` on it, as a verb does.
        fn advance(&self, dir: &Path, branch: &str, to: &CommitId) -> Entry {
            let from = id(dir, "HEAD");
            let entry = self.entry(vec![
                ref_change(branch, Some(&from), Some(to)),
                checkout_change(
                    &checkout_name(dir).unwrap(),
                    Some(branch),
                    Some(&from),
                    Some(to),
                ),
            ]);
            settle(dir, branch, &from, to);
            entry
        }

        /// Rewrite `two`, the tip of the checkout `dir`, onto `next`.
        fn rebase(&self, dir: &Path, two: &CommitId) -> Entry {
            let branch = git(dir, &["symbolic-ref", "--short", "HEAD"]);
            let session = Session::open(dir).unwrap();
            let (old, next) = (
                session.commit(two).unwrap(),
                session.commit(&self.next).unwrap(),
            );
            let base = session.commit(&self.base).unwrap();
            let tree = engine::carry(&old.tree(), &base.tree(), &next.tree());
            let to = integrate::write(
                &session,
                integrate::Fresh {
                    tree: tree.unwrap().expect("no conflict"),
                    parents: vec![self.next.clone()],
                    message: "two\n".to_owned(),
                    like: Some(two.clone()),
                    author: Some(two.clone()),
                },
            )
            .unwrap();
            drop(session);
            let rewrite = Rewrite {
                original: Some(two.to_string()),
                copy: Some(to.to_string()),
            };
            let mut replays = capture::Replays::default();
            replays.add(
                Some((&RawRefName::new(&branch), two)),
                &[(two.clone(), Some(to.clone()))],
            );
            let entry = self.entry(vec![
                Change::Rewritten {
                    repo: "r".to_owned(),
                    commits: vec![rewrite],
                },
                ref_change(&branch, Some(two), Some(&to)),
                checkout_change(
                    &checkout_name(dir).unwrap(),
                    Some(&branch),
                    Some(two),
                    Some(&to),
                ),
            ]);
            capture::replayed(&self.home, &entry.id, &replays).unwrap();
            settle(dir, &branch, two, &to);
            entry
        }
    }

    fn undo<'a>(by: &'a Entry, of: &'a Entry) -> Undo<'a> {
        Undo {
            by: &by.id,
            of: &of.id,
            changes: &by.changes,
            unfinished: false,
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

    fn settle(dir: &Path, branch: &str, from: &CommitId, to: &CommitId) {
        let mut session = Session::open(dir).expect("open a session");
        let name = RawRefName::new(branch);
        let settle = Settle {
            moves: vec![RefMove::branch(&name, Some(from), Some(to))],
            leaves: vec![from.clone()],
            ..Settle::at(on(branch, to))
        };
        session
            .settle(settle, Said::of("rwv: advance"))
            .expect("advance");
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
    fn agrees(dirs: &[&Path], done: &Reverted) {
        for dir in dirs {
            let op = done.op.as_ref().expect("a ref moved");
            assert_eq!(head_op(dir), *op, "{} told jj something", dir.display());
        }
    }

    /// What a checkout is to a user: its branch, tip, index and files.
    fn whole(dir: &Path) -> (String, String, String, BTreeMap<String, Vec<u8>>) {
        let files = git(dir, &["ls-files", "-co"]);
        let read = |path: &str| (path.to_owned(), std::fs::read(dir.join(path)).unwrap());
        (
            std::fs::read_to_string(gix_at(dir).unwrap().git_dir().join("HEAD")).unwrap(),
            git(dir, &["rev-parse", "HEAD"]),
            git(dir, &["ls-files", "-s"]),
            files.lines().map(read).collect(),
        )
    }

    #[test]
    fn a_branch_move_is_undone_and_its_checkout_brought() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let entry = f.advance(&seat, "seat", &f.next);
        assert_eq!(read(&seat, "added"), "added\n");
        let (_, done) = f.undo(&entry);
        stands(&seat, "seat", &f.base, "");
        assert!(!seat.join("added").exists());
        assert_eq!(read(&seat, "moved"), lines("base", "end"));
        assert_eq!(done.changes.brought, [seat.clone()]);
        agrees(&[&f.home, &seat], &done);
    }

    #[test]
    fn a_branch_no_checkout_is_on_is_moved_back() {
        let f = Fixture::new();
        git(&f.home, &["branch", "other", f.next.as_str()]);
        let entry = f.entry(vec![ref_change("other", Some(&f.base), Some(&f.next))]);
        let (_, done) = f.undo(&entry);
        assert_eq!(id(&f.home, "other"), f.base);
        assert!(done.changes.brought.is_empty());
        agrees(&[&f.home], &done);
    }

    #[test]
    fn a_landing_taken_back_does_not_come_back_with_the_next_session() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let entry = f.advance(&f.home, "main", &f.next);
        let (_, done) = f.undo(&entry);
        agrees(&[&f.home, &seat, &f.home], &done);
        stands(&f.home, "main", &f.base, "");
        assert_eq!(id(&f.home, "source"), f.next);
    }

    #[test]
    fn a_siblings_later_commit_survives_and_what_it_still_holds_is_said() {
        let f = Fixture::new();
        let synced = f.checkout("synced");
        let apart = f.checkout("apart");
        let entry = f.advance(&f.home, "main", &f.next);
        git(&synced, &["merge", "-q", "--ff-only", f.next.as_str()]);
        let on_it = commit(&synced, "later");
        let beside = commit(&apart, "later");
        let (_, done) = f.undo(&entry);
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
    }

    #[test]
    fn a_sibling_on_what_the_entry_made_keeps_it_unmoved_and_is_named() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let sibling = f.checkout("sibling");
        let entry = f.advance(&seat, "seat", &f.unseen);
        git(&sibling, &["merge", "-q", "--ff-only", f.unseen.as_str()]);
        let on_it = commit(&sibling, "two");
        write(&sibling, "kept", "the user's\n");
        head_op(&sibling);
        let was = whole(&sibling);
        let (_, done) = f.undo(&entry);
        stands(&seat, "seat", &f.base, "");
        assert_eq!(whole(&sibling), was);
        stands(&sibling, "sibling", &on_it, " M kept");
        let named = StillHeld {
            dir: sibling.clone(),
            commits: vec![f.unseen.clone()],
        };
        assert_eq!(done.changes.still_held, [named]);
        agrees(&[&f.home, &seat, &sibling], &done);
    }

    #[test]
    fn a_rebase_is_undone_under_a_branch_stacked_on_it() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let stacked = f.checkout("stacked");
        let two = commit(&seat, "two");
        let entry = f.rebase(&seat, &two);
        let copy = id(&seat, "HEAD");
        git(&stacked, &["merge", "-q", "--ff-only", "seat"]);
        let four = commit(&stacked, "four");
        head_op(&stacked);
        let was = whole(&stacked);
        let (_, done) = f.undo(&entry);
        stands(&seat, "seat", &two, "");
        assert!(!seat.join("added").exists());
        assert_eq!(whole(&stacked), was);
        stands(&stacked, "stacked", &four, "");
        let named = StillHeld {
            dir: stacked.clone(),
            commits: vec![copy, f.next.clone()],
        };
        assert_eq!(done.changes.still_held, [named]);
        agrees(&[&f.home, &seat, &stacked], &done);
    }

    #[test]
    fn an_edited_target_goes_back_to_its_own_branch_when_a_landed_rebase_is_undone() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let two = commit(&seat, "two");
        let rebased = f.rebase(&seat, &two);
        let land = f.advance(&f.home, "main", &id(&seat, "HEAD"));
        write(&f.home, "kept", "edited\n");
        let (_, done) = f.undo(&rebased.and(&land));
        stands(&f.home, "main", &f.base, " M kept");
        assert_eq!(read(&f.home, "kept"), "edited\n");
        stands(&seat, "seat", &two, "");
        agrees(&[&f.home, &seat], &done);
    }

    #[test]
    fn commits_made_since_on_a_rebased_branch_go_back_with_it() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let two = commit(&seat, "two");
        let entry = f.rebase(&seat, &two);
        let (three, four) = (commit(&seat, "three"), commit(&seat, "four"));
        write(&seat, "kept", "edited\n");
        let (by, done) = f.undo(&entry);
        let tip = id(&seat, "HEAD");
        stands(&seat, "seat", &tip, " M kept");
        assert_eq!(id(&seat, "HEAD~2"), two);
        assert_eq!(git(&seat, &["log", "-2", "--format=%s"]), "four\nthree");
        assert_eq!(read(&seat, "three"), "three\n");
        assert_eq!(read(&seat, "moved"), lines("base", "end"));
        assert_eq!(done.changes.moved[0].carries, [three, four.clone()]);
        let name = "refs/heads/seat".to_owned();
        assert_eq!(done.changes.kept, [Kept::Tip { name, commit: four }]);
        agrees(&[&f.home, &seat], &done);

        let (_, done) = f.undo(&by);
        assert_eq!(id(&seat, "HEAD~3"), f.next);
        assert_eq!(read(&seat, "moved"), lines("next", "end"));
        assert_eq!(read(&seat, "four"), "four\n");
        assert_eq!(read(&seat, "kept"), "edited\n");
        agrees(&[&f.home, &seat], &done);
    }

    #[test]
    fn a_commit_made_since_over_what_the_rebase_brought_refuses() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let two = commit(&seat, "two");
        let entry = f.rebase(&seat, &two);
        write(&seat, "moved", &lines("mine", "end"));
        git(&seat, &["commit", "-q", "-a", "-m", "mine"]);
        let name = "refs/heads/seat".to_owned();
        let commit = id(&seat, "HEAD");
        assert_eq!(f.refusal(&entry), Refused::LaterOverlaps { name, commit });
    }

    #[test]
    fn a_checkout_the_entry_made_refuses() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let entry = f.entry(vec![
            ref_change("seat", None, Some(&f.base)),
            checkout_change("seat", Some("seat"), None, Some(&f.base)),
        ]);
        assert_eq!(
            f.refusal(&entry),
            Refused::CheckoutMade { dir: seat.clone() }
        );
        let at = seat.to_str().unwrap();
        Session::open(&seat).unwrap().forget_workspace().unwrap();
        git(&f.home, &["worktree", "remove", at]);
        f.undo(&entry);
        assert_eq!(git(&f.home, &["branch", "--list", "seat"]), "");
        assert_eq!(f.refusal(&entry), Refused::AlreadyUndone);
    }

    #[test]
    fn a_removed_checkout_is_the_callers_to_make_unless_its_name_was_made_again() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let at = seat.to_str().unwrap();
        let entry = f.entry(vec![
            checkout_change("seat", Some("seat"), Some(&f.base), None),
            ref_change("seat", Some(&f.base), None),
        ]);
        Session::open(&seat).unwrap().forget_workspace().unwrap();
        git(&f.home, &["worktree", "remove", at]);
        git(&f.home, &["branch", "-q", "-d", "seat"]);
        let (_, done) = f.undo(&entry);
        assert_eq!(id(&f.home, "seat"), f.base);
        let gone = CheckoutGone {
            name: "seat".to_owned(),
            on: on("seat", &f.base),
        };
        assert_eq!(done.changes.checkouts_gone, [gone]);
        git(&f.home, &["worktree", "add", "-q", at, "seat"]);
        assert_eq!(f.refusal(&entry), Refused::AlreadyUndone);

        git(&seat, &["checkout", "-q", "-b", "elsewhere"]);
        let name = "seat".to_owned();
        assert_eq!(f.refusal(&entry), Refused::CheckoutRemade { name });
    }

    #[test]
    fn a_later_commit_on_one_of_two_branches_refuses_both() {
        let f = Fixture::new();
        let first = f.checkout("first");
        let second = f.checkout("second");
        let one = f.advance(&first, "first", &f.next);
        let two = f.advance(&second, "second", &f.next);
        let at = Some(commit(&second, "later"));
        let name = "refs/heads/second".to_owned();
        assert_eq!(f.refusal(&one.and(&two)), Refused::RefMoved { name, at });
    }

    #[test]
    fn an_edit_on_what_the_undo_writes_refuses() {
        let f = Fixture::new();
        let first = f.checkout("first");
        let second = f.checkout("second");
        let one = f.advance(&first, "first", &f.next);
        let two = f.advance(&second, "second", &f.next);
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
            let Refused::EditsHeld { dir, held } = f.refusal(&one.and(&two)) else {
                panic!("an overlapping edit is refused");
            };
            assert_eq!((dir, held[0].path.as_str()), (second.clone(), "moved"));
        }
    }

    #[test]
    fn an_edit_made_after_the_verb_survives_and_staged_parts_stay_staged() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let entry = f.advance(&seat, "seat", &f.next);
        write(&seat, "moved", &lines("next", "mine"));
        write(&seat, "kept", "staged\n");
        write(&seat, "new", "new\n");
        git(&seat, &["add", "kept", "new"]);
        write(&seat, "kept", "staged, then edited\n");
        write(&seat, "untracked", "untracked\n");
        let (_, done) = f.undo(&entry);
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
        agrees(&[&seat], &done);
    }

    #[test]
    fn a_checkout_switched_or_removed_since_refuses() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let entry = f.advance(&seat, "seat", &f.next);
        git(
            &seat,
            &["checkout", "-q", "-b", "elsewhere", f.base.as_str()],
        );
        assert_eq!(
            f.refusal(&entry),
            Refused::CheckoutMoved { dir: seat.clone() }
        );
        git(&f.home, &["worktree", "remove", seat.to_str().unwrap()]);
        let name = "seat".to_owned();
        assert_eq!(f.refusal(&entry), Refused::CheckoutRemoved { name });
    }

    #[test]
    fn undone_done_again_and_undone_again_within_a_second() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let entry = f.advance(&seat, "seat", &f.next);
        write(&seat, "kept", "mine\n");
        let (mut last, _) = f.undo(&entry);
        stands(&seat, "seat", &f.base, " M kept");
        for (at, first) in [(&f.next, "next"), (&f.base, "base"), (&f.next, "next")] {
            let (by, done) = f.undo(&last);
            stands(&seat, "seat", at, " M kept");
            assert_eq!(read(&seat, "moved"), lines(first, "end"));
            assert_eq!(seat.join("added").exists(), first == "next");
            agrees(&[&f.home, &seat], &done);
            last = by;
        }
    }

    #[test]
    fn a_verbs_changes_are_undone_as_one_leaving_a_siblings_between_them() {
        let f = Fixture::new();
        let first = f.checkout("first");
        let second = f.checkout("second");
        let sibling = f.checkout("sibling");
        let one = f.advance(&first, "first", &f.next);
        f.advance(&sibling, "sibling", &f.next);
        commit(&f.home, "by-hand");
        let two = f.advance(&second, "second", &f.next);
        let both = one.and(&two);
        let (_, done) = f.undo(&both);
        stands(&first, "first", &f.base, "");
        stands(&second, "second", &f.base, "");
        stands(&sibling, "sibling", &f.next, "");
        assert!(f.home.join("by-hand").exists());
        agrees(&[&f.home, &first, &second, &sibling], &done);
        assert_eq!(f.refusal(&both), Refused::AlreadyUndone);
    }

    /// `jj op abandon` of all but the last operation, then `jj util gc
    /// --expire now`.
    fn abandon_history_and_collect(f: &Fixture) {
        let repo = Session::open(&f.home).unwrap().repo;
        let root = repo.loader().root_operation().block_on();
        let head = repo.operation();
        let parents = head.parents().block_on().unwrap();
        let made = jj_lib::op_walk::reparent_range(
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
        let now = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        let heads = std::slice::from_ref(&made.new_head_ids[0]);
        repo.op_store().gc(heads, now).block_on().unwrap();
        let repo = Session::open(&f.home).unwrap().repo;
        let heads: Vec<_> = repo.index().all_heads_for_gc().unwrap().collect();
        repo.store().backend().gc(&heads, now).block_on().unwrap();
        for dir in registered(&gix_at(&f.home).unwrap()).unwrap() {
            git(&dir.dir, &["reflog", "expire", "--expire=now", "--all"]);
        }
        git(&f.home, &["gc", "-q", "--prune=now"]);
    }

    fn landed_after_a_rebase(f: &Fixture) -> (PathBuf, CommitId, Entry) {
        let seat = f.checkout("seat");
        let two = commit(&seat, "two");
        let rebased = f.rebase(&seat, &two);
        let land = f.advance(&f.home, "main", &id(&seat, "HEAD"));
        let whole = f.entry([rebased.changes, land.changes].concat());
        for part in [&rebased.id, &land.id] {
            git(
                &f.home,
                &["update-ref", "-d", &format!("refs/rwv/log/{part}")],
            );
        }
        (seat, two, whole)
    }

    #[test]
    fn a_landing_is_undone_once_jjs_history_is_abandoned_and_collected() {
        let f = Fixture::new();
        let (seat, two, entry) = landed_after_a_rebase(&f);
        abandon_history_and_collect(&f);
        f.undo(&entry);
        stands(&seat, "seat", &two, "");
        stands(&f.home, "main", &f.base, "");

        let f = Fixture::new();
        let (_, commit, entry) = landed_after_a_rebase(&f);
        let held = format!("refs/rwv/log/{}", entry.id);
        git(&f.home, &["update-ref", "-d", &held]);
        abandon_history_and_collect(&f);
        assert_eq!(f.refusal(&entry), Refused::CommitGone { commit });
    }

    #[test]
    fn a_landing_is_undone_once_jjs_store_is_deleted_and_made_again() {
        let f = Fixture::new();
        let (seat, two, entry) = landed_after_a_rebase(&f);
        for dir in [&f.home, &seat] {
            std::fs::remove_dir_all(dir.join(".jj")).unwrap();
        }
        let keep = git(
            &f.home,
            &["for-each-ref", "--format=%(refname)", "refs/jj/"],
        );
        for name in keep.lines() {
            git(&f.home, &["update-ref", "-d", name]);
        }
        head_op(&seat);
        let (_, done) = f.undo(&entry);
        stands(&seat, "seat", &two, "");
        stands(&f.home, "main", &f.base, "");
        agrees(&[&f.home, &seat], &done);
    }

    fn detach(dir: &Path, to: &CommitId) {
        let mut session = Session::open(dir).unwrap();
        let to = Settle::at(On::Detached { at: to.clone() });
        session.settle(to, Said::of("rwv: detach")).unwrap();
    }

    #[test]
    fn a_detached_checkout_goes_back_and_one_taken_off_a_branch_onto_it() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let off = f.entry(vec![
            checkout_change("seat", Some("seat"), Some(&f.base), None),
            checkout_change("seat", None, None, Some(&f.next)),
        ]);
        detach(&seat, &f.next);
        let on = f.entry(vec![checkout_change(
            "seat",
            None,
            Some(&f.next),
            Some(&f.base),
        )]);
        detach(&seat, &f.base);
        let (_, done) = f.undo(&on);
        assert_eq!(id(&seat, "HEAD"), f.next);
        assert_eq!(git(&seat, &["status", "--porcelain"]), "");
        assert_eq!(id(&f.home, "seat"), f.base);
        agrees(&[&seat], &done);
        let (_, done) = f.undo(&off);
        stands(&seat, "seat", &f.base, "");
        agrees(&[&f.home, &seat], &done);
    }

    #[test]
    fn a_branch_the_entry_made_refuses_while_a_checkout_is_on_it() {
        let f = Fixture::new();
        let entry = f.entry(vec![ref_change("made", None, Some(&f.base))]);
        let dir = f.checkout("made");
        let branch = RawRefName::new("made");
        assert_eq!(f.refusal(&entry), Refused::BranchHeld { branch, dir });
    }

    #[test]
    fn a_checkout_stopped_on_a_conflict_refuses() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let entry = f.advance(&seat, "seat", &f.next);
        let private = gix_at(&seat).unwrap().git_dir().to_path_buf();
        std::fs::write(private.join("MERGE_HEAD"), format!("{}\n", f.base)).unwrap();
        assert_eq!(f.refusal(&entry), Refused::Stopped { dir: seat });
    }

    /// `seat` stopped in a rebase of its one commit, the conflict half resolved
    /// and not staged, with the unfinished entry of the verb that began it.
    fn stopped_and_half_resolved(f: &Fixture, seat: &Path) -> (CommitId, Entry) {
        write(seat, "moved", &lines("mine", "end"));
        git(seat, &["commit", "-q", "-a", "-m", "mine"]);
        let mine = id(seat, "HEAD");
        let entry = f.entry(vec![checkout_change(
            "seat",
            Some("seat"),
            Some(&mine),
            Some(&mine),
        )]);
        let stopped = crate::test_env::command("git")
            .args(["rebase", "-q", f.next.as_str()])
            .current_dir(seat)
            .output()
            .unwrap();
        assert!(!stopped.status.success());
        write(seat, "moved", &lines("half resolved", "end"));
        (mine, entry)
    }

    #[test]
    fn an_unfinished_entrys_own_stop_is_cancelled_and_its_files_kept() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let (mine, entry) = stopped_and_half_resolved(&f, &seat);
        let by = f.undoing(&entry);
        let undo = Undo {
            unfinished: true,
            ..undo(&by, &entry)
        };
        let done = revert(&*f.store(), undo).unwrap_or_else(|e| panic!("{e:#}"));
        stands(&seat, "seat", &mine, "");
        assert_eq!(stops::kind(gix_at(&seat).unwrap().git_dir()), None);
        let [Kept::WorkingCopy { dir, commit }] = done.changes.kept.as_slice() else {
            panic!("the files are kept: {:?}", done.changes.kept);
        };
        assert_eq!(*dir, seat);
        let kept = git(&f.home, &["show", &format!("{commit}:moved")]);
        assert_eq!(kept + "\n", lines("half resolved", "end"));
        let held = format!("refs/rwv/log/{}", by.id);
        git(
            &f.home,
            &["merge-base", "--is-ancestor", commit.as_str(), &held],
        );
        agrees(&[&f.home, &seat], &done);
    }

    #[test]
    fn a_stopped_entry_is_taken_back_by_an_abort_of_its_own() {
        let f = Fixture::new();
        let log = crate::oplog::Log::at(f.home.with_file_name("log"));
        let seat = f.checkout("seat");
        write(&seat, "moved", &lines("mine", "end"));
        git(&seat, &["commit", "-q", "-a", "-m", "mine"]);
        let mine = id(&seat, "HEAD");
        let mut land = begun(&log, None);
        let change = checkout_change("seat", Some("seat"), Some(&mine), Some(&mine));
        land.record(vec![change]).unwrap();
        capture::hold_part(&f.home, land.entry(), "r").unwrap();
        let stopped = crate::test_env::command("git")
            .args(["rebase", "-q", f.next.as_str()])
            .current_dir(&seat)
            .output()
            .unwrap();
        assert!(!stopped.status.success());
        let waits_on = vec!["moved".to_owned()];
        land.end_round(Ends::AtAStop { waits_on }).unwrap();
        let land = land.entry().clone();

        let mut abort = begun(&log, Some(&land.head.id));
        abort.record(land.inverse()).unwrap();
        let state = |id: &str| log.states().unwrap()[id].clone();
        let by = abort.entry().head.id.clone();
        assert_eq!(state(&land.head.id), State::GoingBack { by: by.clone() });
        let open = log.open_entries().unwrap();
        assert!(matches!(open.as_slice(), [OpenEntry::Entry(e)] if e.head.id == by));
        capture::hold_part(&f.home, abort.entry(), "r").unwrap();
        let undo = Undo {
            by: &by,
            of: &land.head.id,
            changes: &land.inverse(),
            unfinished: true,
        };
        revert(&*f.store(), undo).unwrap_or_else(|e| panic!("{e:#}"));
        abort.end_round(Ends::Whole).unwrap();
        stands(&seat, "seat", &mine, "");
        assert_eq!(state(&land.head.id), State::TakenBack { by });
        assert!(log.open_entries().unwrap().is_empty());
        let parts = capture::parts(&f.home).unwrap();
        assert_eq!(parts.len(), 2, "the undo keeps what the entries' refs say");
        assert!(parts.iter().all(|(_, text)| !text.is_empty()));
    }

    fn untracked_file_replaced(f: &Fixture, seat: &Path) -> Entry {
        write(seat, "added", "the user's\n");
        write(seat, "own", "before\n");
        let entry = f.entry(vec![
            capture_change("seat"),
            ref_change("seat", Some(&f.base), Some(&f.next)),
            checkout_change("seat", Some("seat"), Some(&f.base), Some(&f.next)),
        ]);
        let blob = |text: &str| {
            write(seat, "blob", text);
            let id = git(seat, &["hash-object", "-w", "blob"]);
            std::fs::remove_file(seat.join("blob")).unwrap();
            let mode = capture::Mode::Regular;
            capture::Leave::Blob { mode, id }
        };
        let leaves = capture::Expected {
            files: vec![
                ("added".to_owned(), blob("added\n")),
                ("own".to_owned(), blob("after\n")),
            ],
            ..capture::Expected::default()
        };
        capture::capture(seat, "seat", Some(&f.base), &entry.id, &leaves).unwrap();
        std::fs::remove_file(seat.join("added")).unwrap();
        settle(seat, "seat", &f.base, &f.next);
        write(seat, "own", "after\n");
        entry
    }

    #[test]
    fn files_no_commit_holds_come_back_and_go_again() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let entry = untracked_file_replaced(&f, &seat);
        let mut last = entry.clone();
        for undone in [true, false, true, false] {
            let (by, done) = f.undo(&last);
            let (added, own, at) = match undone {
                true => ("the user's\n", "before\n", &f.base),
                false => ("added\n", "after\n", &f.next),
            };
            assert_eq!(
                (read(&seat, "added").as_str(), read(&seat, "own").as_str()),
                (added, own)
            );
            assert_eq!(id(&seat, "HEAD"), *at);
            assert_eq!(done.changes.put_back, [seat.clone()]);
            agrees(&[&f.home, &seat], &done);
            last = by;
        }
    }

    #[test]
    fn a_file_put_back_and_edited_since_refuses() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let entry = untracked_file_replaced(&f, &seat);
        write(&seat, "own", "edited since\n");
        let (dir, paths) = (seat.clone(), vec!["own".to_owned()]);
        assert_eq!(f.refusal(&entry), Refused::FilesChanged { dir, paths });
        write(&seat, "own", "after\n");
        let (by, _) = f.undo(&entry);
        write(&seat, "added", "edited since\n");
        let Refused::EditsHeld { held, .. } = f.refusal(&by) else {
            panic!("an edit in the way is refused");
        };
        assert_eq!(
            (held[0].path.as_str(), held[0].why),
            ("added", HeldWhy::InTheWay)
        );
    }

    fn records_of(f: &Fixture) -> BTreeMap<String, String> {
        let views = crate::views::Views::new();
        let store = branch_records::Store::open(&crate::jj::JjVcs, &views, &f.home).unwrap();
        let view = store.view().unwrap();
        let read = |name: &str| {
            let entry = view.entry(&branch_name(name).unwrap()).unwrap();
            let text = String::from_utf8(entry.render().unwrap()).unwrap();
            (name.to_owned(), text)
        };
        view.names().map(read).collect()
    }

    const DECLARED: &str = "mode = \"declared\"\n";
    const ONTO_MAIN: &str = "mode = \"feature\"\ntarget = \"main\"\nas = \"declared\"\n";

    fn record_becomes(f: &Fixture, branch: &str, old: Option<&str>, new: &str) -> Entry {
        let entry = f.entry(vec![record_change(branch, old, Some(new))]);
        let state = |text: &str| Some(branch_records::Entry::parse(text.as_bytes()));
        let states = from_to(old.and_then(state), state(new));
        put_record_back(&f.home, branch, &states, false).unwrap();
        entry
    }

    #[test]
    fn a_branchs_record_goes_back_and_anothers_later_one_stays() {
        let f = Fixture::new();
        git(&f.home, &["branch", "one"]);
        git(&f.home, &["branch", "two"]);
        record_becomes(&f, "main", None, DECLARED);
        record_becomes(&f, "one", None, DECLARED);
        let entry = record_becomes(&f, "one", Some(DECLARED), ONTO_MAIN);
        let made = record_becomes(&f, "two", None, ONTO_MAIN);
        record_becomes(&f, "two", Some(ONTO_MAIN), DECLARED);
        let (by, done) = f.undo(&entry);
        assert_eq!(done.changes.records, ["one"]);
        let expected = [("main", DECLARED), ("one", DECLARED), ("two", DECLARED)];
        let expected = expected.map(|(name, text)| (name.to_owned(), text.to_owned()));
        assert_eq!(records_of(&f), BTreeMap::from(expected));

        let branch = "two".to_owned();
        assert_eq!(f.refusal(&made), Refused::RecordChanged { branch });
        record_becomes(&f, "two", Some(DECLARED), ONTO_MAIN);
        f.undo(&made);
        f.undo(&by);
        let expected = [("main", DECLARED), ("one", ONTO_MAIN)];
        let expected = expected.map(|(name, text)| (name.to_owned(), text.to_owned()));
        assert_eq!(records_of(&f), BTreeMap::from(expected));
    }

    #[test]
    fn an_entry_that_moves_the_records_branch_is_not_undone() {
        let f = Fixture::new();
        record_becomes(&f, "main", None, DECLARED);
        let at = id(&f.home, "rwv-records");
        let entry = f.entry(vec![ref_change("rwv-records", Some(&f.base), Some(&at))]);
        let by = f.undoing(&entry);
        let Err(NotReverted::Failed(_)) = revert(&*f.store(), undo(&by, &entry)) else {
            panic!("other branches' records are on it");
        };
        assert_eq!(id(&f.home, "rwv-records"), at);
    }

    fn begun(log: &crate::oplog::Log, takes_back: Option<&str>) -> crate::oplog::Writing {
        let new = crate::oplog::New {
            verb: "land".to_owned(),
            args: Vec::new(),
            who: Who::this_process("w"),
            workspaces: vec!["w".to_owned()],
            takes_back: takes_back.map(str::to_owned),
            seen: Vec::new(),
        };
        log.begin(new, &|_| true).unwrap()
    }

    fn finished(log: &crate::oplog::Log) -> String {
        let mut writing = begun(log, None);
        writing.end_round(Ends::Whole).unwrap();
        writing.entry().head.id.clone()
    }

    /// Make an entry older than the log keeps one.
    fn age(file: &Path) {
        let bytes = std::fs::read(file).unwrap();
        let mut entry: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        entry["head"]["created_ms"] = 1.into();
        std::fs::write(file, entry.to_string()).unwrap();
    }

    #[test]
    fn an_expiring_entry_that_holds_a_last_copy_becomes_a_restore_point() {
        let f = Fixture::new();
        let dir = f.home.with_file_name("log");
        let log = crate::oplog::Log::at(dir.clone());
        let ids: Vec<_> = (0..3).map(|_| finished(&log)).collect();
        capture::hold(&f.home, &ids[0], &[f.unseen.clone()]).unwrap();
        capture::hold(&f.home, &ids[1], &[f.base.clone(), f.next.clone()]).unwrap();
        write(&f.home, "own", "the user's\n");
        let leaves = capture::Expected {
            files: vec![("own".to_owned(), capture::Leave::Nothing)],
            ..capture::Expected::default()
        };
        capture::capture(&f.home, "default", Some(&f.base), &ids[2], &leaves).unwrap();
        let held = |id: &String| git(&f.home, &["rev-parse", &format!("refs/rwv/log/{id}")]);
        let last_copies = [held(&ids[0]), held(&ids[2])];
        let store = f.store();
        let let_go = || {
            let in_log = || log.ids().or_failed("read the log");
            capture::let_go(&*store, &in_log).unwrap()
        };
        assert!(let_go().is_empty(), "every entry is in the log yet");
        ids.iter()
            .for_each(|id| age(&dir.join(format!("{id}.json"))));
        assert_eq!(log.prune(&|_| true).unwrap(), ids);
        let mut kept: Vec<_> = let_go().iter().map(|b| b.tip.id().to_string()).collect();
        kept.sort();
        let mut expected = last_copies.to_vec();
        expected.sort();
        assert_eq!(kept, expected);
        assert_eq!(git(&f.home, &["for-each-ref", "refs/rwv/log"]), "");
        git(&f.home, &["reflog", "expire", "--expire=now", "--all"]);
        git(&f.home, &["gc", "-q", "--prune=now"]);
        git(&f.home, &["cat-file", "-e", f.unseen.as_str()]);
        let own = format!("{}:capture/default/files/own", last_copies[1]);
        assert_eq!(git(&f.home, &["show", &own]), "the user's");
        assert!(let_go().is_empty());
    }

    /// Take `gone` out of a log that holds every entry else, and give what
    /// that leaves: each restore point's name, and the commits it holds that
    /// no branch does.
    fn expire(f: &Fixture, gone: &[&Entry]) -> Vec<(String, String)> {
        let store = f.store();
        let refs = "refs/rwv/log/";
        let in_log = || {
            let names = git(&f.home, &["for-each-ref", "--format=%(refname)", refs]);
            let ids = names.lines().map(|name| name[refs.len()..].to_owned());
            Ok(ids.filter(|id| gone.iter().all(|e| e.id != *id)).collect())
        };
        let kept = capture::let_go(&*store, &in_log).unwrap();
        for entry in gone {
            let held = format!("{refs}{}", entry.id);
            assert_eq!(git(&f.home, &["for-each-ref", &held]), "");
        }
        let restore_points = "refs/rwv/backup/";
        let shown = |b: &crate::vcs::Backup| {
            let name = b.name.as_str().to_owned();
            let at = id(&f.home, &format!("{restore_points}{name}"));
            assert_eq!(at, *b.tip.id());
            let format = "--format=%s";
            let holds = git(
                &f.home,
                &["log", format, at.as_str(), "--not", "--branches"],
            );
            (name, holds)
        };
        kept.iter().map(shown).collect()
    }

    #[test]
    fn a_rebase_whose_copies_a_branch_reaches_leaves_no_restore_point() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let two = commit(&seat, "two");
        let entry = f.rebase(&seat, &two);
        commit(&seat, "later");
        assert_eq!(expire(&f, &[&entry]), []);
        assert_eq!(git(&f.home, &["for-each-ref", "refs/rwv/"]), "");
    }

    /// Replay the tip of the checkout `dir` as an amend by a verb does.
    fn amended(f: &Fixture, dir: &Path, branch: &str, dropped: bool) -> Entry {
        let was = id(dir, "HEAD");
        git(dir, &["commit", "-q", "--amend", "-m", "copy"]);
        let now = id(dir, "HEAD");
        let entry = f.entry(vec![ref_change(branch, Some(&was), Some(&now))]);
        let mut replays = capture::Replays::default();
        let map = [(was.clone(), (!dropped).then_some(now))];
        replays.add(Some((&RawRefName::new(branch), &was)), &map);
        capture::replayed(&f.home, &entry.id, &replays).unwrap();
        entry
    }

    #[test]
    fn a_rebase_whose_copy_is_gone_or_never_was_leaves_one_restore_point() {
        for dropped in [false, true] {
            let f = Fixture::new();
            let seat = f.checkout("seat");
            commit(&seat, "two");
            let entry = amended(&f, &seat, "seat", dropped);
            if !dropped {
                git(&seat, &["reset", "-q", "--hard", f.base.as_str()]);
            }
            let kept = expire(&f, &[&entry]);
            let [(name, holds)] = kept.as_slice() else {
                panic!("one is kept, dropped {dropped}: {kept:?}");
            };
            assert!(name.starts_with("HEAD/"), "{name}");
            assert!(holds.lines().any(|line| line == "two"), "{holds}");
        }
    }

    #[test]
    fn a_copy_that_was_copied_in_turn_is_followed_to_the_last() {
        for newest_first in [false, true] {
            let f = Fixture::new();
            let seat = f.checkout("seat");
            commit(&seat, "two");
            let first = amended(&f, &seat, "seat", false);
            write(&seat, "more", "more\n");
            git(&seat, &["add", "more"]);
            let second = amended(&f, &seat, "seat", false);
            let order = match newest_first {
                true => [&second, &first],
                false => [&first, &second],
            };
            if newest_first {
                assert_eq!(expire(&f, &order[..1]), []);
                assert_eq!(expire(&f, &order[1..]).len(), 1, "its copy is gone");
            } else {
                assert_eq!(expire(&f, &order[..1]), []);
                assert_eq!(expire(&f, &order[1..]), []);
            }
        }
    }

    #[test]
    fn an_undone_rebase_leaves_only_the_copy_it_discarded() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let two = commit(&seat, "two");
        let entry = f.rebase(&seat, &two);
        commit(&seat, "three");
        let (by, _) = f.undo(&entry);
        let copy_only = |kept: &[(String, String)]| {
            let [(_, holds)] = kept else {
                panic!("one is kept: {kept:?}");
            };
            assert_eq!(holds.lines().skip(1).collect::<Vec<_>>(), ["three", "two"]);
        };
        assert_eq!(expire(&f, &[&entry]), []);
        copy_only(&expire(&f, &[&by]));

        let f = Fixture::new();
        let seat = f.checkout("seat");
        let two = commit(&seat, "two");
        let entry = f.rebase(&seat, &two);
        let (undone, _) = f.undo(&entry);
        let (again, _) = f.undo(&undone);
        assert_eq!(expire(&f, &[&entry, &undone]), []);
        assert_eq!(
            expire(&f, &[&again]),
            [],
            "it knows what the first replayed"
        );
    }

    #[test]
    fn what_a_landing_made_leaves_a_restore_point_only_where_an_undo_took_it_away() {
        for since in ["nothing", "an amend", "an undo"] {
            let f = Fixture::new();
            let entry = f.advance(&f.home, "main", &f.unseen);
            let mut gone = vec![entry.clone()];
            match since {
                "an amend" => {
                    git(&f.home, &["commit", "-q", "--amend", "-m", "amended"]);
                }
                "an undo" => gone.push(f.undo(&entry).0),
                _ => {}
            }
            let kept = expire(&f, &gone.iter().collect::<Vec<_>>());
            match kept.as_slice() {
                [] => assert_ne!(since, "an undo", "the landing's commit is on no branch"),
                [(_, holds)] => {
                    assert_eq!(since, "an undo", "{holds}");
                    assert!(holds.ends_with("\nmade"), "{holds}");
                }
                more => panic!("one at most: {more:?}"),
            }
        }
    }

    #[test]
    fn a_landing_that_retires_its_branch_took_its_commit_only_once_undone() {
        let f = Fixture::new();
        let made = &f.unseen;
        git(&f.home, &["branch", "seat", made.as_str()]);
        let mut landing = f.advance(&f.home, "main", made);
        landing.changes.push(ref_change("seat", Some(made), None));
        capture::hold_part(&f.home, &landing.logged(), "r").unwrap();
        git(&f.home, &["branch", "-q", "-D", "seat"]);
        git(&f.home, &["commit", "-q", "--amend", "-m", "amended"]);
        assert_eq!(expire(&f, &[&landing]), []);

        let f = Fixture::new();
        let made = &f.unseen;
        let tree = format!("{made}^{{tree}}");
        let base = f.base.as_str();
        let own = git(&f.home, &["commit-tree", &tree, "-p", base, "-m", "own"]);
        let own = CommitId::parse(&own).unwrap();
        let mut landing = f.advance(&f.home, "main", made);
        let pair = Rewrite {
            original: Some(own.to_string()),
            copy: Some(made.to_string()),
        };
        let rebased = [
            Change::Rewritten {
                repo: "r".to_owned(),
                commits: vec![pair],
            },
            ref_change("seat", Some(&own), Some(made)),
        ];
        landing.changes.splice(0..0, rebased);
        landing.changes.push(ref_change("seat", Some(made), None));
        capture::hold_part(&f.home, &landing.logged(), "r").unwrap();
        let (by, _) = f.undo(&landing);
        assert_eq!(id(&f.home, "seat"), own);
        assert_eq!(expire(&f, &[&landing]), []);
        let kept = expire(&f, &[&by]);
        assert!(
            matches!(kept.as_slice(), [(_, holds)] if holds.ends_with("\nmade")),
            "{kept:?}"
        );
    }

    #[test]
    fn an_entry_in_the_log_holds_what_it_made_and_leaves_what_is_held_beside_that() {
        let f = Fixture::new();
        let landing = f.advance(&f.home, "main", &f.unseen);
        let tree = format!("{}^{{tree}}", f.base.as_str());
        let beside = git(&f.home, &["commit-tree", &tree, "-m", "beside"]);
        let beside = CommitId::parse(&beside).unwrap();
        capture::hold(&f.home, &landing.id, std::slice::from_ref(&beside)).unwrap();
        let held = format!("refs/rwv/log/{}", landing.id);
        let made = f.unseen.as_str();
        git(&f.home, &["merge-base", "--is-ancestor", made, &held]);

        assert_eq!(expire(&f, &[&landing]).len(), 1);
        git(&f.home, &["cat-file", "-e", beside.as_str()]);
    }

    #[test]
    fn an_entry_whose_part_cannot_be_read_counts_all_it_holds() {
        let f = Fixture::new();
        for part in ["", "\n{\"head\": 1}"] {
            let entry = f.advance(&f.home, "main", &f.unseen);
            let held = format!("refs/rwv/log/{}", entry.id);
            let tree = format!("{held}^{{tree}}");
            let message = format!("rwv log entry {}\n{part}", entry.id);
            let args = ["commit-tree", &tree, "-p", &held, "-m", &message];
            let commit = git(&f.home, &args);
            git(&f.home, &["update-ref", &held, &commit]);
            git(&f.home, &["reset", "-q", "--hard", f.base.as_str()]);
            assert_eq!(expire(&f, &[&entry]).len(), 1);
            let kept = git(
                &f.home,
                &["for-each-ref", "--format=%(refname)", "refs/rwv/backup"],
            );
            git(&f.home, &["update-ref", "-d", &kept]);
        }
    }

    #[test]
    fn a_dropped_commit_comes_back_with_an_undo_and_goes_again() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let two = commit(&seat, "two");
        let entry = f.entry(vec![
            Change::Rewritten {
                repo: "r".to_owned(),
                commits: vec![Rewrite {
                    original: Some(two.to_string()),
                    copy: None,
                }],
            },
            ref_change("seat", Some(&two), Some(&f.next)),
            checkout_change("seat", Some("seat"), Some(&two), Some(&f.next)),
        ]);
        settle(&seat, "seat", &two, &f.next);
        commit(&seat, "later");
        let mut last = entry;
        for (onto, dropped) in [(&two, false), (&f.next, true), (&two, false)] {
            let (by, done) = f.undo(&last);
            assert_eq!(id(&seat, "HEAD~"), *onto);
            stands(&seat, "seat", &id(&seat, "HEAD"), "");
            assert_eq!(seat.join("two").exists(), !dropped);
            assert_eq!(read(&seat, "later"), "later\n");
            agrees(&[&f.home, &seat], &done);
            last = by;
        }
    }

    #[test]
    fn a_file_in_no_repo_is_not_taken_for_a_stores() {
        let f = Fixture::new();
        let entry = f.entry(vec![Change::File {
            path: "/w/state".to_owned(),
            old: None,
            new: None,
        }]);
        let by = f.undoing(&entry);
        let Err(NotReverted::Failed(why)) = check(&*f.store(), undo(&by, &entry)) else {
            panic!("no store has it");
        };
        assert!(format!("{why:#}").contains("/w/state"), "{why:#}");
    }

    /// A remote that has the branch `seat` of the checkout `seat`.
    fn publish(f: &Fixture, seat: &Path) {
        let remote = f.home.with_file_name("remote.git");
        if !remote.exists() {
            let at = remote.to_str().unwrap();
            git(&f.home, &["init", "-q", "--bare", at]);
            git(&f.home, &["remote", "add", "origin", at]);
        }
        git(seat, &["push", "-q", "--force", "-u", "origin", "seat"]);
    }

    #[test]
    fn a_published_branchs_old_tip_stays_its_rebased_restore_point_until_republished() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let two = commit(&seat, "two");
        publish(&f, &seat);
        let entry = f.rebase(&seat, &two);
        let name = format!("seat/rebased-{}", &two.as_str()[..12]);
        assert_eq!(expire(&f, &[&entry]), [(name, "two".to_owned())]);

        let vcs = crate::jj::JjVcs;
        let views = || crate::views::Views::new();
        let branch = RawRefName::new("seat");
        let leased = || crate::backup::rebased_holding(&vcs, &views(), &f.home, &branch, &two);
        assert!(leased(), "push --overwrite is leased to it");
        publish(&f, &seat);
        crate::backup::drop_republished(&vcs, &views(), &f.home, &branch, &two);
        assert!(!leased());
        assert_eq!(git(&f.home, &["for-each-ref", "refs/rwv/"]), "");
    }

    #[test]
    fn a_published_branch_whose_later_commits_an_undo_carried_waits_too() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let two = commit(&seat, "two");
        let entry = f.rebase(&seat, &two);
        let three = commit(&seat, "three");
        publish(&f, &seat);
        let (by, _) = f.undo(&entry);
        let name = format!("seat/rebased-{}", &three.as_str()[..12]);
        assert_eq!(expire(&f, &[&by]), [(name, "three\ntwo".to_owned())]);
    }

    #[test]
    fn a_published_branch_leaves_none_once_republished_or_where_only_unpublished_work_moved() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let two = commit(&seat, "two");
        publish(&f, &seat);
        let entry = f.rebase(&seat, &two);
        publish(&f, &seat);
        assert_eq!(expire(&f, &[&entry]), []);

        let f = Fixture::new();
        let seat = f.checkout("seat");
        publish(&f, &seat);
        let two = commit(&seat, "two");
        let entry = f.rebase(&seat, &two);
        assert_eq!(expire(&f, &[&entry]), []);
    }

    #[test]
    fn a_published_branch_partly_published_waits_and_keeps_a_dropped_commit_apart() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        commit(&seat, "one");
        publish(&f, &seat);
        commit(&seat, "two");
        let (one, two) = (id(&seat, "HEAD~"), id(&seat, "HEAD"));
        git(&seat, &["reset", "-q", "--hard", f.base.as_str()]);
        let copy = commit(&seat, "copy");
        let entry = f.entry(vec![ref_change("seat", Some(&two), Some(&copy))]);
        let mut replays = capture::Replays::default();
        let map = [(one, Some(copy)), (two.clone(), None)];
        replays.add(Some((&RawRefName::new("seat"), &two)), &map);
        capture::replayed(&f.home, &entry.id, &replays).unwrap();
        let kept = expire(&f, &[&entry]);
        let names: Vec<_> = kept.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names[0], format!("seat/rebased-{}", &two.as_str()[..12]));
        assert!(
            names.len() == 2 && names[1].starts_with("HEAD/"),
            "{names:?}"
        );
    }

    /// `made/new` and the ignored `out.log`, made in `seat` where nothing
    /// stood, and `mine.log` written over an ignored file.
    fn files_made(f: &Fixture, seat: &Path) -> Entry {
        write(&f.home, ".git/info/exclude", "*.log\n");
        write(seat, "mine.log", "the user's\n");
        let entry = f.entry(vec![
            capture_change("seat"),
            ref_change("seat", Some(&f.base), Some(&f.next)),
            checkout_change("seat", Some("seat"), Some(&f.base), Some(&f.next)),
        ]);
        let blob = git(&f.home, &["hash-object", "-w", "added"]);
        let leave = capture::Leave::Blob {
            mode: capture::Mode::Regular,
            id: blob,
        };
        let paths = ["added", "made/new", "mine.log", "out.log"];
        let leaves = capture::Expected {
            files: paths.map(|p| (p.to_owned(), leave.clone())).to_vec(),
            ..capture::Expected::default()
        };
        capture::capture(seat, "seat", Some(&f.base), &entry.id, &leaves).unwrap();
        settle(seat, "seat", &f.base, &f.next);
        std::fs::create_dir(seat.join("made")).unwrap();
        for path in &paths[1..] {
            write(seat, path, "added\n");
        }
        entry
    }

    fn left_in(seat: &Path, path: &str, why: capture::WhyLeft) -> LeftIn {
        let path = path.to_owned();
        let left = capture::Left { path, why };
        let dir = seat.to_path_buf();
        LeftIn { dir, left }
    }

    #[test]
    fn a_file_the_verb_made_goes_and_comes_back_and_an_ignored_one_it_replaced_stays() {
        let f = Fixture::new();
        write(&f.home, "added", "added\n");
        let seat = f.checkout("seat");
        let entry = files_made(&f, &seat);
        std::fs::remove_file(f.home.join("added")).unwrap();
        let not_kept = left_in(&seat, "mine.log", capture::WhyLeft::NotKept);
        let mut last = entry.clone();
        for undone in [true, false, true, false] {
            let (by, done) = f.undo(&last);
            for path in ["made/new", "out.log", "added"] {
                assert_eq!(seat.join(path).exists(), !undone, "{path}");
            }
            assert_eq!(seat.join("made").exists(), !undone);
            if !undone {
                assert_eq!(read(&seat, "made/new"), "added\n");
                assert_eq!(read(&seat, "out.log"), "added\n");
            }
            assert_eq!(read(&seat, "mine.log"), "added\n");
            let first = last.id == entry.id;
            let named: &[LeftIn] = if first {
                std::slice::from_ref(&not_kept)
            } else {
                &[]
            };
            assert_eq!(done.changes.left, named);
            agrees(&[&f.home, &seat], &done);
            last = by;
        }
        f.undo(&last);
        assert_eq!(f.refusal(&last), Refused::AlreadyUndone);
    }

    #[test]
    fn a_file_the_verb_made_and_the_user_edited_stays_and_is_named() {
        let f = Fixture::new();
        write(&f.home, "added", "added\n");
        let seat = f.checkout("seat");
        let entry = files_made(&f, &seat);
        write(&seat, "made/new", "edited\n");
        let by = f.undoing(&entry);
        let named = [
            left_in(&seat, "made/new", capture::WhyLeft::ChangedSince),
            left_in(&seat, "mine.log", capture::WhyLeft::NotKept),
        ];
        let checked = check(&*f.store(), undo(&by, &entry)).unwrap();
        assert_eq!(checked.left, named);
        let done = revert(&*f.store(), undo(&by, &entry)).unwrap();
        assert_eq!(done.changes.left, named);
        stands(&seat, "seat", &f.base, "?? made/");
        assert_eq!(read(&seat, "made/new"), "edited\n");
        assert!(!seat.join("out.log").exists());

        write(&seat, "made/new", "edited again\n");
        let (_, done) = f.undo(&by);
        assert_eq!(done.changes.left, []);
        assert_eq!(id(&seat, "HEAD"), f.next);
        assert_eq!(read(&seat, "made/new"), "edited again\n");
        assert_eq!(read(&seat, "out.log"), "added\n");
    }

    #[cfg(unix)]
    #[test]
    fn an_undo_that_cannot_write_one_file_of_three_leaves_all_as_it_was() {
        use std::os::unix::fs::PermissionsExt as _;
        let f = Fixture::new();
        let seat = f.checkout("seat");
        std::fs::create_dir(seat.join("dir")).unwrap();
        let paths = ["a", "dir/b", "z"];
        let all_say = |text: &str| {
            for path in paths {
                write(&seat, path, text);
            }
            git(&seat, &["add", "."]);
            git(&seat, &["commit", "-q", "-m", "three files"]);
            id(&seat, "HEAD")
        };
        let (one, two) = (all_say("one\n"), all_say("two\n"));
        head_op(&seat);
        let entry = f.entry(vec![
            ref_change("seat", Some(&one), Some(&two)),
            checkout_change("seat", Some("seat"), Some(&one), Some(&two)),
        ]);
        let writable = |mode| {
            let to = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(seat.join("dir"), to).unwrap();
        };
        let but_jjs_own = || {
            let mut all = whole(&seat);
            all.3.retain(|path, _| !path.starts_with(".jj/"));
            all
        };
        writable(0o555);
        let was = but_jjs_own();
        let failed = revert(&*f.store(), undo(&f.undoing(&entry), &entry)).map(drop);
        let after = but_jjs_own();
        crate::jj::checkout::open(&seat).unwrap();
        let after_the_next_open = but_jjs_own();
        writable(0o755);
        assert!(matches!(failed, Err(NotReverted::Failed(_))), "{failed:?}");
        assert_eq!(after, was);
        assert_eq!(after_the_next_open, was);
        git(
            &seat,
            &["commit", "-q", "-a", "--allow-empty", "-m", "mine"],
        );
        assert_eq!(git(&seat, &["diff", two.as_str(), "HEAD"]), "");
        git(&seat, &["reset", "-q", "--soft", two.as_str()]);
        f.undo(&entry);
        assert_eq!(id(&seat, "HEAD"), one);
        assert_eq!(paths.map(|path| read(&seat, path)), ["one\n"; 3]);
    }

    /// Do an undo in a process of its own that is killed at `step`.
    fn killed(f: &Fixture, test: &str, undo: Undo<'_>, step: &str) {
        let part = serde_json::json!({
            "home": f.home,
            "by": undo.by,
            "of": undo.of,
            "changes": undo.changes,
            "unfinished": undo.unfinished,
        });
        killed_at(step, &format!("jj::revert::tests::{test}"), &part);
    }

    /// Whether this process is one [`killed`] started, its undo then done.
    fn is_the_killed_one() -> bool {
        let Some(part) = part() else {
            return false;
        };
        let text = |name: &str| part[name].as_str().unwrap();
        let changes: Vec<Change> = serde_json::from_value(part["changes"].clone()).unwrap();
        let undo = Undo {
            by: text("by"),
            of: text("of"),
            changes: &changes,
            unfinished: part["unfinished"].as_bool().unwrap(),
        };
        let store = crate::jj::store::open(Path::new(text("home"))).unwrap();
        revert(&*store, undo).unwrap_or_else(|e| panic!("{e:#}"));
        true
    }

    #[test]
    fn an_undo_killed_at_any_step_is_put_back_or_finished_whole_by_the_next_open() {
        if is_the_killed_one() {
            return;
        }
        let test = "an_undo_killed_at_any_step_is_put_back_or_finished_whole_by_the_next_open";
        for (step, finished) in STEPS {
            let f = Fixture::new();
            git(&f.home, &["branch", "unheld", f.next.as_str()]);
            let first = f.checkout("first");
            let second = f.checkout("second");
            let one = f.advance(&first, "first", &f.next);
            let unheld = f.entry(vec![ref_change("unheld", Some(&f.base), Some(&f.next))]);
            let two = f.advance(&second, "second", &f.next);
            write(&second, "kept", "mine\n");
            let entry = one.and(&unheld).and(&two);
            let by = f.undoing(&entry);
            killed(&f, test, undo(&by, &entry), step);

            let at = if finished { &f.base } else { &f.next };
            crate::jj::checkout::open(&first).unwrap();
            assert_eq!(id(&f.home, "unheld"), *at, "after {step}");
            stands(&first, "first", at, "");
            assert_eq!(read(&second, "kept"), "mine\n", "after {step}");
            stands(&second, "second", at, " M kept");
            let later = commit(&first, "later");
            crate::jj::checkout::open(&second).unwrap();
            stands(&first, "first", &later, "");
            assert_eq!(read(&second, "kept"), "mine\n");
        }
    }

    #[test]
    fn an_undo_killed_as_it_clears_a_file_of_the_users_loses_it_to_no_open() {
        if is_the_killed_one() {
            return;
        }
        let test = "an_undo_killed_as_it_clears_a_file_of_the_users_loses_it_to_no_open";
        for (step, finished) in STEPS {
            let f = Fixture::new();
            let seat = f.checkout("seat");
            let (by, _) = f.undo(&untracked_file_replaced(&f, &seat));
            assert_eq!(read(&seat, "added"), "the user's\n");
            let again = f.undoing(&by);
            killed(&f, test, undo(&again, &by), step);
            crate::jj::checkout::open(&seat).unwrap();
            let (at, added) = match finished {
                true => (&f.next, "added\n"),
                false => (&f.base, "the user's\n"),
            };
            assert_eq!(id(&seat, "HEAD"), *at, "after {step}");
            assert_eq!(read(&seat, "added"), added, "after {step}");
            let left = if finished {
                "?? own"
            } else {
                "?? added\n?? own"
            };
            stands(&seat, "seat", at, left);
        }
    }

    #[test]
    fn an_undo_killed_as_it_cancels_a_stop_leaves_the_stop_or_none_of_it() {
        if is_the_killed_one() {
            return;
        }
        let test = "an_undo_killed_as_it_cancels_a_stop_leaves_the_stop_or_none_of_it";
        for (step, finished) in STEPS {
            let f = Fixture::new();
            let seat = f.checkout("seat");
            let (mine, entry) = stopped_and_half_resolved(&f, &seat);
            let stop = || stops::kind(gix_at(&seat).unwrap().git_dir());
            let index = || git(&seat, &["ls-files", "-s"]);
            let was = (id(&seat, "HEAD"), index());
            let by = f.undoing(&entry);
            let undo = Undo {
                unfinished: true,
                ..undo(&by, &entry)
            };
            killed(&f, test, undo, step);
            crate::jj::checkout::open(&seat).unwrap();
            if finished {
                stands(&seat, "seat", &mine, "");
                assert_eq!(stop(), None, "after {step}");
            } else {
                let half = lines("half resolved", "end");
                assert_eq!(read(&seat, "moved"), half, "after {step}");
                assert_eq!((id(&seat, "HEAD"), index()), was, "after {step}");
                assert!(stop().is_some(), "after {step}");
            }
        }
    }

    #[test]
    fn an_undo_killed_and_run_again_puts_back_the_files_too_and_then_says_it_is_undone() {
        if is_the_killed_one() {
            return;
        }
        let test =
            "an_undo_killed_and_run_again_puts_back_the_files_too_and_then_says_it_is_undone";
        let steps = STEPS.map(|(step, _)| step);
        for step in steps.into_iter().chain(["undo-written"]) {
            let f = Fixture::new();
            let seat = f.checkout("seat");
            let entry = untracked_file_replaced(&f, &seat);
            let by = f.undoing(&entry);
            killed(&f, test, undo(&by, &entry), step);
            revert(&*f.store(), undo(&by, &entry)).unwrap_or_else(|e| panic!("{step}: {e:#}"));
            assert_eq!(id(&seat, "HEAD"), f.base, "after {step}");
            assert_eq!(read(&seat, "added"), "the user's\n");
            assert_eq!(read(&seat, "own"), "before\n");
            assert_eq!(f.refusal(&entry), Refused::AlreadyUndone);

            let again = f.undoing(&by);
            killed(&f, test, undo(&again, &by), step);
            revert(&*f.store(), undo(&again, &by)).unwrap_or_else(|e| panic!("{step}: {e:#}"));
            assert_eq!(id(&seat, "HEAD"), f.next, "after {step}");
            assert_eq!(read(&seat, "added"), "added\n");
            assert_eq!(read(&seat, "own"), "after\n");
        }
    }
}
