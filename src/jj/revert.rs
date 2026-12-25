//! One log entry taken back in one store: refs, checkouts, branch records and
//! files put where the entry's inverse says. Nothing else in the store moves,
//! so another checkout that holds what is undone keeps it.

mod moved_edits;
mod recorded;
mod refused;

use super::change::{CheckoutChange, Edits, NotWritten, Stand, Stop, StoreChange};
use super::checkout::whole::{self, Beside};
use super::engine::{self, index_entries, rwv_id, workspace_name, Along, Session};
use super::present::filters::Converter;
use super::present::head::{self, RefMove, HEADS};
use super::present::{index, stops, unsettled};
use super::store::registered;
use super::write::{self, Said};
use super::{
    commit_id, failed, gix_at, integrate, log_ref, long_paths, oid, pending, reach, records,
    OrFailed,
};
use crate::git::shared::restore_backup::State;
use crate::oplog::Change;
use crate::vcs::{
    BackupSource, BusyBy, CommitId, Held, HeldWhy, On, RawRefName, Registered, StoreId, StoreOps,
    VcsError, Why,
};
use jj_lib::commit::Commit;
use jj_lib::merged_tree::MergedTree;
use jj_lib::object_id::ObjectId as _;
use jj_lib::repo::Repo as _;
use moved_edits::{Kept, MovedEdits};
pub(super) use recorded::{commits_of, ways_of};
use recorded::{put_record_back, records_to_put_back, Recorded, Recordings, States};
pub(super) use refused::{NotReverted, Refused};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(super) const REMOTES: &str = "refs/remotes/";

/// What to take back in one store.
#[derive(Debug, Clone, Copy)]
pub(super) struct Undo<'a> {
    /// The entry undone.
    pub(super) of: &'a str,
    /// This store's part of the inverse of `of`, newest first. A checkout is
    /// named as [`checkout_name`] names it. One that changed branches is two
    /// changes: off the one, and onto the other.
    pub(super) changes: &'a [Change],
    /// `of` never finished: some of it may be undone already, and a stop in a
    /// checkout it names is its own, to be canceled.
    pub(super) unfinished: bool,
    /// The checkouts the caller removes before this is written, and those it
    /// makes after.
    pub(super) apart: &'a [String],
    /// The refs a later commit on which goes along, rewritten or not.
    pub(super) own: &'a [String],
    pub(super) published: Published<'a>,
    /// Where remotes' copies of branches here stood when `of` began.
    pub(super) upstream: &'a [(String, CommitId)],
}

/// Whether a commit a remote has is moved off a branch.
#[derive(Debug, Clone, Copy)]
pub(super) enum Published<'a> {
    Moves,
    /// It refuses, but for the remotes' copies of these refs, unless it is
    /// moved off the ref itself.
    RefusesBut(&'a [String]),
}

/// What an undo changes in the store.
#[derive(Debug, Clone, Default)]
pub(super) struct Changes {
    pub(super) moved: Vec<Moved>,
    pub(super) brought: Vec<PathBuf>,
    pub(super) edits_dropped: Vec<EditsDropped>,
    /// The branches whose records go back.
    pub(super) records: Vec<String>,
    /// The branches whose records were in conflict before. No write makes a
    /// record that, so each stays as it is.
    pub(super) records_left: Vec<String>,
    /// The caller's to make, and to fill.
    pub(super) checkouts_gone: Vec<CheckoutGone>,
    pub(super) still_held: Vec<StillHeld>,
    pub(super) still_on: Vec<StillOn>,
    /// What an undo never finished found moved by somebody else since, and
    /// leaves where it stands.
    pub(super) left: Vec<String>,
    /// What a person made between two rounds of the entry, kept first.
    pub(super) made_between: Vec<MadeBetween>,
}

/// Commits made on a branch or a checkout the entry moved in two rounds, after
/// the first and before the second: nobody's but a person's, and not in any
/// branch once the entry is taken back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MadeBetween {
    pub(super) of: String,
    pub(super) tip: CommitId,
    /// Each as `short id subject`, oldest first.
    pub(super) shown: Vec<String>,
    pub(super) point: String,
    pub(super) store: PathBuf,
    pub(super) branch_command: String,
}

/// The commits between the rounds of what `recorded` moved in two.
fn made_between(
    git: &gix::Repository,
    store: &Path,
    recorded: &Recorded,
    moved: &[Move],
) -> Result<Vec<MadeBetween>, VcsError> {
    let on = |on: &Option<On>| on.as_ref().and_then(On::commit).cloned();
    let mut gaps = Vec::new();
    for (name, states) in &recorded.refs {
        gaps.extend(
            states
                .gaps()
                .iter()
                .map(|(b, c)| (name, b.clone(), c.clone())),
        );
    }
    for (name, states) in &recorded.checkouts {
        gaps.extend(states.gaps().iter().map(|(b, c)| (name, on(b), on(c))));
    }
    let mut found: Vec<MadeBetween> = Vec::new();
    for (name, earlier_new, tip) in gaps {
        let Some(tip) = tip else { continue };
        let commits = between(git, &Some(tip.clone()), &earlier_new)?;
        let moved_here = |other: &str| moved.iter().any(|m| m.moved.name == other);
        let held = reached_by(
            git,
            &[HEADS, REMOTES],
            std::slice::from_ref(&tip),
            &None,
            moved_here,
        )?;
        if commits.is_empty() || held.is_some() || found.iter().any(|m| m.tip == tip) {
            continue;
        }
        let mut shown = Vec::new();
        for commit in commits.iter().rev() {
            let found = git.find_commit(oid(commit)).or_failed("read a commit")?;
            let text = found.message_raw_sloppy().to_string();
            let subject = text.lines().next().unwrap_or_default();
            shown.push(format!("{} {subject}", commit.short()));
        }
        let (point, _) = records::point_of(git, &BackupSource::DetachedHead, &tip, None)?;
        found.push(MadeBetween {
            of: name.strip_prefix(HEADS).unwrap_or(name).to_owned(),
            branch_command: head::branch_command(git, store, &tip)?,
            store: store.to_path_buf(),
            shown,
            point: point.to_string(),
            tip,
        });
    }
    Ok(found)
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
    /// Those that leave the branch, and those that come back to it, without
    /// the ones carried.
    pub(super) out: Vec<CommitId>,
    pub(super) back: Vec<CommitId>,
    /// The copies of it on remotes that had some of `out` before the entry
    /// did, and how many.
    pub(super) behind: Vec<(String, usize)>,
}

/// A checkout the entry removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CheckoutGone {
    pub(super) name: String,
    pub(super) on: On,
}

/// Undone commits that the checkout at `dir` holds and will bring with it when
/// it lands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StillHeld {
    pub(super) dir: PathBuf,
    pub(super) commits: Vec<CommitId>,
}

/// Undone commits that a branch no checkout is on holds, and will bring with
/// it when it lands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StillOn {
    pub(super) branch: String,
    pub(super) commits: Vec<CommitId>,
}

/// Edits the entry took along that stand no more and are not put back: `kept`
/// holds them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EditsDropped {
    pub(super) dir: PathBuf,
    pub(super) paths: Vec<String>,
    pub(super) kept: CommitId,
}

#[cfg(test)]
#[derive(Debug)]
pub(super) struct Reverted {
    /// jj's id of the operation; `None` where no ref or checkout moved.
    pub(super) op: Option<String>,
    pub(super) changes: Changes,
}

/// Survey, prepare and make one store's undo, for the entry `by`.
#[cfg(test)]
pub(super) fn revert(
    store: &dyn StoreOps,
    by: &str,
    undo: Undo<'_>,
) -> Result<Reverted, NotReverted> {
    let survey = survey(store, undo)?;
    let changes = survey.changes.clone();
    let op = survey.prepare()?.make(by)?;
    Ok(Reverted { op, changes })
}

/// The name a [`Change`] knows the checkout at `dir` by.
pub(super) fn checkout_name(dir: &Path) -> Result<String, VcsError> {
    Ok(workspace_name(&gix_at(dir)?).as_str().to_owned())
}

/// A session on the store's own checkout, a write a kill cut short in any of
/// its checkouts settled first.
fn at_home(store: &dyn StoreOps) -> Result<Session, VcsError> {
    let home = super::store::home(store)?;
    pending::recover(&gix_at(&home)?)?;
    Session::open(&home)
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
    dir: PathBuf,
    was: On,
    to: On,
    /// The tree of the commit it goes to.
    onto: MergedTree,
    stopped: bool,
    /// What the entry keeps of the edits it took along, its last move first.
    kept: Vec<Kept>,
    /// All the checkout holds and is to hold, where its edits go back whole.
    whole: Option<(State, State)>,
}

/// An undo of one store nothing refuses, not yet written. It holds the store
/// while it stands.
pub(super) struct Survey {
    of: String,
    common_dir: PathBuf,
    home: Session,
    moves: Vec<Move>,
    bring: Vec<Bring>,
    records: Recordings<crate::records::Entry>,
    unfinished: bool,
    /// The commits the entry's changes go from and to.
    named: Vec<CommitId>,
    pub(super) changes: Changes,
}

/// A [`Survey`] with every commit it needs made, which no ref names yet, and
/// the store let go of.
pub(super) struct Prepared {
    of: String,
    common_dir: PathBuf,
    change: StoreChange,
    replays: log_ref::Replays,
    records: Recordings<crate::records::Entry>,
    unfinished: bool,
    named: Vec<CommitId>,
    made_between: Vec<MadeBetween>,
}

/// `found`, or `None` and what refuses it among the `refused`.
fn unless_refused<T>(
    found: Result<T, NotReverted>,
    refused: &mut Vec<Refused>,
) -> Result<Option<T>, NotReverted> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(NotReverted::Refused(why)) => {
            refused.extend(why);
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn unless_any(refused: Vec<Refused>) -> Result<(), NotReverted> {
    match refused.is_empty() {
        true => Ok(()),
        false => Err(NotReverted::Refused(refused)),
    }
}

/// The commits `from` reaches and `but` does not.
pub(super) fn between(
    git: &gix::Repository,
    from: &Option<CommitId>,
    but: &Option<CommitId>,
) -> Result<Vec<CommitId>, VcsError> {
    let Some(from) = from else {
        return Ok(Vec::new());
    };
    reach::beyond(git, [oid(from)], but.iter().map(oid), reach::Parents::All)?
        .map(|info| Ok(commit_id(info?.id)))
        .collect()
}

/// The branch here that the remote-tracking ref `remote` is a copy of.
pub(super) fn copied_branch(remote: &str) -> Option<String> {
    let (_, branch) = remote.strip_prefix(REMOTES)?.split_once('/')?;
    Some(format!("{HEADS}{branch}"))
}

/// Whether `commit` is `of` or below it.
pub(super) fn holds(
    git: &gix::Repository,
    of: &CommitId,
    commit: &CommitId,
) -> Result<bool, VcsError> {
    Ok(between(git, &Some(commit.clone()), &Some(of.clone()))?.is_empty())
}

/// `commits` with the subject of each.
pub(super) fn named(git: &gix::Repository, commits: &[CommitId]) -> Result<Vec<String>, VcsError> {
    let one = |id: &CommitId| {
        let commit = git.find_commit(oid(id)).or_failed("read a commit")?;
        let message = commit.message().or_failed("read a commit")?;
        Ok(format!("{} {}", id.short(), message.summary()))
    };
    commits.iter().map(one).collect()
}

/// A ref below one of `prefixes` that reaches one of `commits`, none of which
/// `to` reaches, and which. A ref that names another one is not asked, and
/// `but` gives the others that are not.
fn reached_by(
    git: &gix::Repository,
    prefixes: &[&str],
    commits: &[CommitId],
    to: &Option<CommitId>,
    but: impl Fn(&str) -> bool,
) -> Result<Option<(String, CommitId)>, VcsError> {
    if commits.is_empty() {
        return Ok(None);
    }
    for prefix in prefixes {
        for (name, at) in records::own_refs(git, prefix)? {
            if but(&name)
                || git
                    .find_reference(&name)
                    .is_ok_and(|r| r.target().try_id().is_none())
            {
                continue;
            }
            let here = between(git, &Some(at), to)?;
            if let Some(commit) = commits.iter().find(|commit| here.contains(commit)) {
                return Ok(Some((name, commit.clone())));
            }
        }
    }
    Ok(None)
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
pub(super) fn carried(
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
        let settled = [&commit.tree(), &parent, &onto].map(|tree| !tree.has_conflict());
        let carried = match settled {
            [true, true, true] => Some(engine::carry(&commit.tree(), &parent, &onto)?),
            _ => None,
        };
        let Some(Along::Made(tree)) = carried else {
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

fn one_move(
    git: &gix::Repository,
    home: &Session,
    recorded: &Recorded,
    undo: Undo<'_>,
    (name, states): (&String, &States<Option<CommitId>>),
) -> Result<Option<Move>, NotReverted> {
    let from = head::tip(git, name)?;
    let to = states.before();
    if from == *to {
        return Ok(None);
    }
    if let Some(commit) = to.as_ref().filter(|to| git.find_commit(oid(to)).is_err()) {
        let commit = commit.clone();
        return Err(Refused::CommitGone { commit }.into());
    }
    let to_undo = states.to_undo(undo.unfinished);
    let later = match (&from, to) {
        _ if to_undo.contains(&from) => Some(Vec::new()),
        (Some(from), Some(to)) if recorded.originals.contains(to) || undo.own.contains(name) => {
            since(git, to_undo, from)?
        }
        _ => None,
    };
    let Some(carries) = later else {
        let name = name.clone();
        if let (Some(at), Some(left), false) = (&from, states.left(), undo.unfinished) {
            if holds(git, at, left)? {
                let commits = named(git, &between(git, &from, states.left())?)?;
                return Err(Refused::BuiltOn { name, commits }.into());
            }
        }
        return Err(Refused::RefMoved { name, at: from }.into());
    };
    if let Some((by, commit)) = reached_by(git, &[HEADS], &carries, to, |other| other == name)? {
        let name = name.clone();
        return Err(Refused::LaterShared { name, commit, by }.into());
    }
    let mut out = between(git, &from, to)?;
    let back = between(git, to, &from)?;
    let (mut its, mut behind) = (out.clone(), Vec::new());
    for (remote, at) in undo.upstream {
        if copied_branch(remote).as_ref() == Some(name) {
            let had = between(git, &Some(at.clone()), to)?;
            its.retain(|commit| !had.contains(commit));
            let had = out.iter().filter(|commit| had.contains(commit)).count();
            behind.extend((had > 0).then(|| (remote.clone(), had)));
        }
    }
    if let (Published::RefusesBut(own), Some(_)) = (undo.published, to) {
        let itself_own = own.contains(name);
        let not_asked = |remote: &str| match copied_branch(remote) {
            Some(copy) if copy == *name => false,
            Some(copy) => itself_own || own.contains(&copy),
            None => true,
        };
        if let Some((remote, commit)) = reached_by(git, &[REMOTES], &its, to, not_asked)? {
            let name = name.clone();
            return Err(Refused::Published {
                name,
                remote,
                commit,
            }
            .into());
        }
    }
    out.retain(|commit| !carries.contains(commit));
    let trees = match to {
        Some(to) => carried(home, name, to, &carries)?,
        None => Vec::new(),
    };
    let moved = Moved {
        name: name.clone(),
        from,
        to: to.clone(),
        carries,
        out,
        back,
        behind,
    };
    Ok(Some(Move { moved, trees }))
}

/// What an undo never finished says of what it leaves where somebody else
/// moved it.
fn left_alone(why: &[Refused]) -> Vec<String> {
    why.iter().map(Refused::left_standing).collect()
}

fn moves(
    git: &gix::Repository,
    home: &Session,
    recorded: &Recorded,
    undo: Undo<'_>,
) -> Result<(Vec<Move>, Vec<String>), NotReverted> {
    let (mut found, mut refused, mut left) = (Vec::new(), Vec::new(), Vec::new());
    for of in &recorded.refs {
        match one_move(git, home, recorded, undo, of) {
            Err(NotReverted::Refused(why))
                if undo.unfinished && why.iter().all(Refused::is_somebody_elses) =>
            {
                left.extend(left_alone(&why));
            }
            one => found.extend(unless_refused(one, &mut refused)?.flatten()),
        }
    }
    unless_any(refused)?;
    Ok((found, left))
}

/// The branches that go back to where they were. One that goes takes no commit
/// off what others hold.
fn brought_back(moves: &[Move]) -> impl Iterator<Item = &Moved> {
    let moved = moves.iter().map(|m| &m.moved);
    moved.filter(|moved| moved.to.is_some())
}

/// The undone commits each checkout of `staying` holds.
fn still_held(
    git: &gix::Repository,
    moves: &[Move],
    staying: &[(PathBuf, On)],
) -> Result<Vec<StillHeld>, VcsError> {
    let mut found = Vec::new();
    for (dir, on) in staying {
        let Some(at) = on.commit() else { continue };
        let mut commits = Vec::new();
        for moved in brought_back(moves) {
            let here = between(git, &Some(at.clone()), &moved.to)?;
            for commit in &moved.out {
                if here.contains(commit) && !commits.contains(commit) {
                    commits.push(commit.clone());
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

/// The undone commits each branch holds that neither moves nor has a checkout
/// of `staying` on it.
fn still_on(
    git: &gix::Repository,
    moves: &[Move],
    staying: &[(PathBuf, On)],
) -> Result<Vec<StillOn>, VcsError> {
    let mut found = Vec::new();
    let checked_out = |name: &str| {
        let on =
            |(_, on): &(PathBuf, On)| on.branch().is_some_and(|b| format!("{HEADS}{b}") == name);
        staying.iter().any(on)
    };
    for (name, at) in records::own_refs(git, HEADS)? {
        let symbolic = git
            .find_reference(&name)
            .is_ok_and(|r| r.target().try_id().is_none());
        if symbolic || checked_out(&name) || moves.iter().any(|m| m.moved.name == name) {
            continue;
        }
        let mut commits = Vec::new();
        for moved in brought_back(moves) {
            let here = between(git, &Some(at.clone()), &moved.to)?;
            for commit in &moved.out {
                if here.contains(commit) && !commits.contains(commit) {
                    commits.push(commit.clone());
                }
            }
        }
        if !commits.is_empty() {
            let branch = name[HEADS.len()..].to_owned();
            found.push(StillOn { branch, commits });
        }
    }
    Ok(found)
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

fn edited_and_moved(path: String) -> Held {
    let why = HeldWhy::EditedAndMoved;
    Held { path, why }
}

/// Find that nothing stands in the way of `b`, and what of its edits goes back
/// whole. Given are those that stand no more.
///
/// Trees and commits come through `home`: jj refuses to compare what two
/// stores read, and each session opens its own.
fn judge_files(home: &Session, b: &mut Bring) -> Result<Vec<EditsDropped>, NotReverted> {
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
    if !b.stopped {
        unsettled::refuse_somebodys(&git, b.was.commit(), b.to.commit())?;
    }
    let left = index_entries(&git, b.was.commit())?;
    let gains = entries_of(&git, &b.onto)?;
    let writes = index::differing(&left, &gains);
    let state = index::open(&git)?;
    let mut converter = Converter::of_files(&git, &left, &gains)?;
    for path in writes.iter().filter(|path| gains.contains_key(*path)) {
        converter.refuse_unhonored(path, gains[path])?;
    }
    long_paths::refuse_move_beyond_git(&b.dir, &b.dir, &left, &gains)?;
    let moved = match b.kept.is_empty() {
        true => None,
        false => Some(MovedEdits::of(&git, &b.kept, &left, &gains)?),
    };
    let goes_back = |path: &String| moved.as_ref().is_some_and(|m| m.back.contains(path));
    let have = match b.stopped {
        true => index::still_indexed(left.clone(), &state),
        false => left.clone(),
    };
    let mut in_the_way = engine::in_the_way(&git, &state, &have, &gains)?;
    in_the_way.retain(|held| !goes_back(&held.path));
    if !in_the_way.is_empty() {
        return Err(refused(in_the_way));
    }
    if b.stopped {
        return Ok(Vec::new());
    }
    let staged = index::staged(&state);
    let staged_there: Vec<Held> = writes
        .iter()
        .filter(|path| staged.get(*path) != left.get(*path) && !goes_back(path))
        .cloned()
        .map(edited_and_moved)
        .collect();
    if !staged_there.is_empty() {
        return Err(refused(staged_there));
    }
    let ends = (b.was.commit(), b.to.commit());
    if let Some(moved) = &moved {
        if let Some(found) = moved.found_again(ends.0, ends.1) {
            b.whole = Some((moved.now.clone(), found));
            return Ok(Vec::new());
        }
    }
    let was = tree_of(home, &b.was)?;
    let mut edited = write::paths_between(&was, &files_of(home, &b.session)?.tree())?;
    edited.retain(|(path, ..)| !goes_back(path));
    let unresolved = edited.iter().filter(|(_, _, value)| !value.is_resolved());
    let unresolved: Vec<Held> = unresolved
        .map(|(path, ..)| Held {
            path: path.clone(),
            why: HeldWhy::Unresolved,
        })
        .collect();
    if !unresolved.is_empty() && was.tree_ids() != b.onto.tree_ids() {
        return Err(refused(unresolved));
    }
    let edits: Vec<String> = edited.iter().map(|(path, ..)| path.clone()).collect();
    let values = edited.into_iter().map(|(path, _, value)| (path, value));
    let files = engine::with_values(&was, values)?;
    match engine::carry(&files, &was, &b.onto)? {
        Along::Made(brought) => {
            let Some((moved, kept)) = moved.zip(b.kept.last()) else {
                return Ok(Vec::new());
            };
            let dropped = EditsDropped {
                dir: b.dir.clone(),
                paths: moved.dropped.clone(),
                kept: kept.before.clone(),
            };
            if !was.has_conflict() && !b.onto.has_conflict() {
                let went = (&entries_of(&git, &files)?, &entries_of(&git, &brought)?);
                let to = moved.brought(went, (&left, &gains));
                b.whole = Some((moved.now, to));
            } else if !moved.back.is_empty() {
                let held = moved.back.into_iter().chain(edits);
                return Err(refused(held.map(edited_and_moved).collect()));
            }
            return Ok(match dropped.paths.is_empty() {
                true => Vec::new(),
                false => vec![dropped],
            });
        }
        Along::Meet(met) => {
            return Err(unsettled::edits_refused(&git, &b.dir, ends, &met).into());
        }
        Along::Clash(_) => {}
    }
    let mut overlapping = Vec::new();
    let mut on_disk = index::Files::of(&git, &state)?;
    for path in writes.into_iter().filter(|path| !goes_back(path)) {
        if on_disk.stored(&path)?.as_ref() != left.get(&path) {
            overlapping.push(edited_and_moved(path));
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

/// The files of `tree` but those in conflict there.
fn entries_of(git: &gix::Repository, tree: &MergedTree) -> Result<index::Entries, VcsError> {
    match engine::tree_id(tree) {
        Some(id) => index::entries_of_tree(git, id),
        None => Ok(engine::split(git, tree)?.0),
    }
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
    home.repo = super::other_versions::load_at_head(home.repo.loader(), None, home.dir())?;
    Ok(())
}

/// The store's checkouts, by what the undo does with each.
#[derive(Default)]
struct Checkouts {
    names: BTreeSet<String>,
    staying: Vec<(PathBuf, On)>,
    going: Vec<Bring>,
    gone: Vec<CheckoutGone>,
    left: Vec<String>,
    /// The branches of the checkouts left, which stay with them.
    left_branches: Vec<String>,
}

/// The branches the checkout `reg` is, or was said to be, on.
fn branches_of(reg: &Registered, recorded: &Recorded) -> Result<Vec<String>, VcsError> {
    let name = workspace_name(&gix_at(&reg.dir)?).as_str().to_owned();
    let said = recorded.checkouts.get(&name);
    let said = said.into_iter().flat_map(|s| [s.left(), s.before()]);
    let on = said.filter_map(|on| on.as_ref()?.branch());
    let held = reg.holds.iter().chain(on);
    Ok(held.map(|b| format!("{HEADS}{b}")).collect())
}

fn checkouts(
    git: &gix::Repository,
    home: &Session,
    recorded: &Recorded,
    moves: &[Move],
    undo: Undo<'_>,
) -> Result<Checkouts, NotReverted> {
    let mut all = Checkouts::default();
    let mut here = Vec::new();
    for reg in registered(git)?.into_iter().filter(|r| !r.gone) {
        if !undo.apart.contains(&checkout_name(&reg.dir)?) {
            here.push(reg);
        }
    }
    let mut refused = Vec::new();
    for reg in &here {
        let one = one_checkout(git, home, (recorded, moves), undo, (reg, &here), &mut all);
        match one {
            Err(NotReverted::Refused(why))
                if undo.unfinished && why.iter().all(Refused::is_somebody_elses) =>
            {
                all.left.extend(left_alone(&why));
                all.left_branches.extend(branches_of(reg, recorded)?);
            }
            one => drop(unless_refused(one, &mut refused)?),
        }
    }
    for (name, states) in &recorded.checkouts {
        if all.names.contains(name) || undo.apart.contains(name) {
            continue;
        }
        let name = name.clone();
        match (states.left(), states.before().clone()) {
            (None, Some(on)) => all.gone.push(CheckoutGone { name, on }),
            (Some(_), Some(on)) if undo.unfinished => all.gone.push(CheckoutGone { name, on }),
            (Some(_), Some(_)) => refused.push(Refused::CheckoutRemoved { name }),
            _ => {}
        }
    }
    unless_any(refused)?;
    Ok(all)
}

/// What the undo does with the checkout `reg`, one of those `here`, said in
/// `all`.
fn one_checkout(
    git: &gix::Repository,
    home: &Session,
    (recorded, moves): (&Recorded, &[Move]),
    undo: Undo<'_>,
    (reg, here): (&Registered, &[Registered]),
    all: &mut Checkouts,
) -> Result<(), NotReverted> {
    let move_of = |branch: Option<&RawRefName>| {
        let branch = branch?.as_str();
        moves.iter().find(|m| m.branch() == Some(branch))
    };
    let dir = || reg.dir.clone();
    let at = gix_at(&reg.dir)?;
    let name = workspace_name(&at).as_str().to_owned();
    all.names.insert(name.clone());
    let on = head::on(&at)?;
    let states = recorded.checkouts.get(&name);
    if states.is_none() && move_of(reg.holds.as_ref()).is_none() {
        all.staying.push((dir(), on));
        return Ok(());
    }
    let stopped = stops::kind(at.git_dir()).is_some();
    if stopped && !(undo.unfinished && states.is_some()) {
        return Err(Refused::Stopped { dir: dir() }.into());
    }
    let Some(to) = goes_to(&reg.dir, &name, &on, states, moves, stopped)? else {
        all.staying.push((dir(), on));
        return Ok(());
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
            if undo.unfinished {
                let (name, at) = (format!("{HEADS}{branch}"), tip);
                return Err(Refused::RefMoved { name, at }.into());
            }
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
        return Ok(());
    }
    let onto = match carried {
        Some(tree) => tree.clone(),
        None => tree_of(home, &to)?,
    };
    all.going.push(Bring {
        session: Session::open(&reg.dir)?,
        dir: dir(),
        was,
        to,
        onto,
        stopped,
        kept: match stopped {
            true => Vec::new(),
            false => recorded.edits.get(&name).cloned().unwrap_or_default(),
        },
        whole: None,
    });
    Ok(())
}

/// Judge all of `undo` before any of it is written. Nothing is moved; jj is
/// told what git and the files hold, as every session tells it.
pub(super) fn survey(store: &dyn StoreOps, undo: Undo<'_>) -> Result<Survey, NotReverted> {
    let common_dir = store.shared_dir().to_path_buf();
    let mut home = at_home(store)?;
    let git = gix_at(&common_dir)?;
    let recorded = Recorded::read(undo.changes)?;
    let (mut moves, mut left) = moves(&git, &home, &recorded, undo)?;
    let checkouts = loop {
        let found = checkouts(&git, &home, &recorded, &moves, undo)?;
        let stays: Vec<String> = moves
            .iter()
            .filter(|m| found.left_branches.contains(&m.moved.name))
            .map(|m| m.moved.name.clone())
            .collect();
        if stays.is_empty() {
            break found;
        }
        moves.retain(|m| !stays.contains(&m.moved.name));
        let said = |n: &String| {
            format!(
                "{} stays where its checkout is",
                n.strip_prefix(HEADS).unwrap_or(n)
            )
        };
        left.extend(stays.iter().map(said));
    };
    left.extend(checkouts.left.iter().cloned());
    reload(&mut home)?;
    let (mut bring, mut refused) = (checkouts.going, Vec::new());
    let mut edits_dropped = Vec::new();
    for b in &mut bring {
        let dropped = unless_refused(judge_files(&home, b), &mut refused)?;
        edits_dropped.extend(dropped.into_iter().flatten());
    }
    let made_between = made_between(&git, &common_dir, &recorded, &moves)?;
    let records = records_to_put_back(top_of(&home), recorded.records, undo.unfinished);
    let records = unless_refused(records, &mut refused)?;
    unless_any(refused)?;
    let (records, records_left) = records.unwrap_or_default();
    let changes = Changes {
        still_held: still_held(&git, &moves, &checkouts.staying)?,
        still_on: still_on(&git, &moves, &checkouts.staying)?,
        moved: moves.iter().map(|m| m.moved.clone()).collect(),
        brought: bring.iter().map(|b| b.dir.clone()).collect(),
        edits_dropped,
        records: records.keys().cloned().collect(),
        records_left,
        checkouts_gone: checkouts.gone,
        left,
        made_between,
    };
    let gone = !changes.checkouts_gone.is_empty();
    if moves.is_empty()
        && bring.is_empty()
        && !gone
        && records.is_empty()
        && changes.left.is_empty()
    {
        return Err(Refused::AlreadyUndone.into());
    }
    Ok(Survey {
        of: undo.of.to_owned(),
        common_dir,
        home,
        moves,
        bring,
        records,
        unfinished: undo.unfinished,
        named: commits_of(undo.changes)?,
        changes,
    })
}

fn top_of(home: &Session) -> &Path {
    home.git.workdir().expect("a checkout has files")
}

impl Prepared {
    /// Each change this makes, as the log is to say it, of the store it calls
    /// `repo`.
    pub(super) fn said(&self, repo: &str) -> Result<Vec<Change>, VcsError> {
        let git = gix_at(&self.common_dir)?;
        let mut all = super::recording::changes_of(&git, repo, &self.change)?;
        let text = |entry: &Option<crate::records::Entry>| {
            let bytes = entry.as_ref().and_then(crate::records::Entry::render);
            bytes.map(|b| String::from_utf8_lossy(&b).into_owned())
        };
        for (branch, states) in &self.records {
            all.push(Change::BranchRecord {
                repo: repo.to_owned(),
                branch: branch.clone(),
                old: super::recording::record_text(&git, branch)?,
                new: text(states.before()),
            });
        }
        Ok(all)
    }

    /// The checkouts whose files this writes.
    pub(super) fn brought(&self) -> Vec<PathBuf> {
        let checkouts = self.change.checkouts.iter();
        checkouts.map(|c| c.dir.clone()).collect()
    }

    #[cfg(test)]
    pub(super) fn make(self, by: &str) -> Result<Option<String>, NotReverted> {
        self.make_noting(by, &mut false)
    }

    /// What is lost sight of is held for the entry `by` first, then all that
    /// moves is written as one change, and last the records. jj's id of the
    /// operation is given where one was made. Where it fails, `wrote` says
    /// whether anything of the store may have been written.
    pub(super) fn make_noting(
        self,
        by: &str,
        wrote: &mut bool,
    ) -> Result<Option<String>, NotReverted> {
        self.hold(by)?;
        let store = super::store::open(&self.common_dir)?;
        let home = super::store::home(store.as_ref())?;
        write::step("undo-held", &home)?;
        let op = match self.change.refs.is_empty() && self.change.checkouts.is_empty() {
            true => None,
            false => {
                let mut session = at_home(store.as_ref())?;
                let what = format!("rwv: undo {}, as {by}", self.of);
                let written = session.write(&self.change, Said::of(&what));
                *wrote = !matches!(
                    &written,
                    Err(NotWritten::Moved { .. } | NotWritten::Held(_) | NotWritten::PutBack(_))
                );
                written.map_err(VcsError::from)?;
                Some(session.repo.op_id().hex())
            }
        };
        *wrote = true;
        write::step("undo-written", &home)?;
        for (branch, states) in &self.records {
            put_record_back(&home, branch, states, self.unfinished)?;
        }
        Ok(op)
    }

    fn hold(&self, by: &str) -> Result<(), VcsError> {
        let git = gix_at(&self.common_dir)?;
        let mut hold = self.named.clone();
        hold.retain(|commit| git.find_commit(oid(commit)).is_ok());
        hold.extend(self.change.refs.iter().filter_map(|m| m.from.clone()));
        hold.extend(
            self.change
                .copies
                .iter()
                .filter_map(|(_, copy)| copy.clone()),
        );
        for c in self
            .change
            .checkouts
            .iter()
            .filter(|c| c.stop == Stop::Ends)
        {
            let seen = super::checkout::read(&c.dir)?;
            hold.extend(c.from.at.clone());
            if seen.reports_edits() {
                hold.push(super::checkout::whole_commit(&c.dir, &seen)?);
            }
        }
        let store = StoreId::of(&self.common_dir)?;
        for made in &self.made_between {
            records::keep(
                &store,
                &self.common_dir,
                &BackupSource::DetachedHead,
                &made.tip,
                None,
            )?;
        }
        log_ref::hold(&self.common_dir, by, &hold)?;
        let before = log_ref::replays_of(&self.common_dir, &self.of)?;
        log_ref::replayed(&self.common_dir, by, &before)?;
        log_ref::replayed(&self.common_dir, by, &self.replays)
    }
}

impl Survey {
    pub(super) fn prepare(self) -> Result<Prepared, VcsError> {
        let (change, replays) = self.change()?;
        Ok(Prepared {
            of: self.of,
            common_dir: self.common_dir,
            change,
            replays,
            records: self.records,
            unfinished: self.unfinished,
            named: self.named,
            made_between: self.changes.made_between,
        })
    }

    /// The undo as a change of the store, the commits it carries along copied.
    fn change(&self) -> Result<(StoreChange, log_ref::Replays), VcsError> {
        let home = &self.home;
        let mut change = StoreChange::default();
        let mut replays = log_ref::Replays::default();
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
            let git = gix_at(&b.dir)?;
            let keep = |at: Option<&CommitId>, state: &State| {
                whole::commit(&git, at, state, Beside::Nothing)
            };
            let (takes, leaves) = match &b.whole {
                Some((now, then)) => (
                    Some(keep(b.was.commit(), now)?),
                    Some(keep(to.at.as_ref(), then)?),
                ),
                None => (None, None),
            };
            change.checkouts.push(CheckoutChange {
                dir: b.dir.clone(),
                from: Stand {
                    files: b.was.commit().cloned(),
                    ..Stand::of(&head::on(&git)?)
                },
                to,
                edits: match (b.stopped, &b.whole) {
                    (true, _) => Edits::Dropped,
                    (false, Some(_)) => Edits::Whole,
                    (false, None) => Edits::Carried,
                },
                stop: match b.stopped {
                    true => Stop::Ends,
                    false => Stop::Stays,
                },
                clears: Vec::new(),
                shows: None,
                takes,
                leaves,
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
    use pollster::FutureExt as _;
    use recorded::{branch_name, from_to};
    use std::cell::Cell;
    use std::collections::BTreeMap;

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
            dir: None,
            branch: branch.map(str::to_owned),
            old: old.map(ToString::to_string),
            new: new.map(ToString::to_string),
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
            crate::git::LineEndings::Verbatim.pin(&home);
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
            log_ref::hold_part(&self.home, &entry.logged(), "r").unwrap();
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
            log_ref::hold_part(&self.home, &by.logged(), "r").unwrap();
            let done = revert(&*self.store(), &by.id, undo(entry, &by))
                .unwrap_or_else(|e| panic!("{e:#}"));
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
            let checked = survey(&*self.store(), undo(entry, &by)).map(drop);
            assert!(self.everything() == was, "a refused check wrote something");
            let reverted = revert(&*self.store(), &by.id, undo(entry, &by)).map(drop);
            assert!(self.everything() == was, "a refused undo wrote something");
            match (checked, reverted) {
                (Err(NotReverted::Refused(why)), Err(NotReverted::Refused(again))) => {
                    assert_eq!(why, again);
                    assert_eq!(why.len(), 1);
                    why.into_iter().next().unwrap()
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
            let tree = engine::carry(&old.tree(), &base.tree(), &next.tree()).unwrap();
            let Along::Made(tree) = tree else {
                panic!("a conflict");
            };
            let to = integrate::write(
                &session,
                integrate::Fresh {
                    tree,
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
            let mut replays = log_ref::Replays::default();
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
            log_ref::replayed(&self.home, &entry.id, &replays).unwrap();
            settle(dir, &branch, two, &to);
            entry
        }
    }

    /// What takes `of` back, said by `by`.
    fn undo<'a>(of: &'a Entry, by: &'a Entry) -> Undo<'a> {
        Undo {
            of: &of.id,
            changes: &by.changes,
            unfinished: false,
            apart: &[],
            own: &[],
            published: Published::Moves,
            upstream: &[],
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
        assert_eq!(done.changes.brought, std::slice::from_ref(&seat));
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
        let held = format!("refs/rwv/log/{}", by.id);
        git(
            &f.home,
            &["merge-base", "--is-ancestor", four.as_str(), &held],
        );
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
        let commits = vec![format!("{} later", commit(&second, "later").short())];
        let name = "refs/heads/second".to_owned();
        assert_eq!(
            f.refusal(&one.and(&two)),
            Refused::BuiltOn { name, commits }
        );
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
    fn an_unfinished_entrys_own_stop_is_canceled_and_its_files_kept() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let (mine, entry) = stopped_and_half_resolved(&f, &seat);
        let by = f.undoing(&entry);
        let undo = Undo {
            unfinished: true,
            ..undo(&entry, &by)
        };
        let done = revert(&*f.store(), &by.id, undo).unwrap_or_else(|e| panic!("{e:#}"));
        stands(&seat, "seat", &mine, "");
        assert_eq!(stops::kind(gix_at(&seat).unwrap().git_dir()), None);
        let held = format!("refs/rwv/log/{}", by.id);
        let held = git(&f.home, &["rev-list", &held]);
        let half = |commit: &str| {
            let files = git(&f.home, &["ls-tree", "--name-only", commit]);
            files.lines().any(|path| path == "moved")
                && git(&f.home, &["show", &format!("{commit}:moved")]).starts_with("half resolved")
        };
        assert!(held.lines().any(half), "the entry holds the files");
        agrees(&[&f.home, &seat], &done);
    }

    #[test]
    fn a_file_put_where_the_stopped_merge_deleted_one_refuses_until_it_is_moved_away() {
        for (ignored, why) in [(true, HeldWhy::IgnoredInTheWay), (false, HeldWhy::InTheWay)] {
            let f = Fixture::new();
            let seat = f.checkout("seat");
            git(&f.home, &["checkout", "-q", "source"]);
            git(&f.home, &["rm", "-q", "kept"]);
            git(&f.home, &["commit", "-q", "-m", "gone"]);
            git(&f.home, &["checkout", "-q", "main"]);
            write(&seat, "moved", &lines("mine", "end"));
            git(&seat, &["commit", "-q", "-a", "-m", "mine"]);
            let mine = id(&seat, "HEAD");
            let entry = f.entry(vec![checkout_change(
                "seat",
                Some("seat"),
                Some(&mine),
                Some(&mine),
            )]);
            let merge = crate::test_env::command("git")
                .args(["merge", "-q", "source"])
                .current_dir(&seat)
                .output()
                .unwrap();
            assert!(!merge.status.success());
            assert!(!seat.join("kept").exists());
            if ignored {
                write(&f.home, ".git/info/exclude", "kept\n");
            }
            write(&seat, "kept", "the user's\n");
            let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
            let put = std::fs::File::options().write(true).open(seat.join("kept"));
            put.unwrap().set_modified(hour_ago).unwrap();
            let by = f.undoing(&entry);
            let undone = || {
                let undo = Undo {
                    unfinished: true,
                    ..undo(&entry, &by)
                };
                revert(&*f.store(), &by.id, undo)
            };
            let refused = match undone() {
                Err(NotReverted::Refused(mut why)) if why.len() == 1 => why.remove(0),
                other => panic!(
                    "ignored: {ignored}; {other:?}; the file holds {:?}, git says {:?}",
                    read(&seat, "kept"),
                    git(&seat, &["status", "--porcelain"])
                ),
            };
            let held = vec![Held {
                path: "kept".to_owned(),
                why,
            }];
            let dir = seat.clone();
            assert_eq!(refused, Refused::EditsHeld { dir, held });
            assert_eq!(read(&seat, "kept"), "the user's\n");
            assert!(gix_at(&seat).unwrap().git_dir().join("MERGE_HEAD").exists());
            std::fs::rename(seat.join("kept"), seat.with_file_name("away")).unwrap();
            undone().unwrap_or_else(|e| panic!("{e:#}"));
            stands(&seat, "seat", &mine, "");
            assert_eq!(read(&seat, "kept"), "kept\n");
        }
    }

    #[test]
    fn a_directory_put_in_place_of_a_file_the_undo_writes_refuses() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let entry = f.advance(&seat, "seat", &f.next);
        std::fs::remove_file(seat.join("moved")).unwrap();
        std::fs::create_dir(seat.join("moved")).unwrap();
        write(&seat, "moved/own", "mine\n");
        let held = vec![Held {
            path: "moved".to_owned(),
            why: HeldWhy::EditedAndMoved,
        }];
        assert_eq!(f.refusal(&entry), Refused::EditsHeld { dir: seat, held });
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
        log_ref::hold_part(&f.home, land.entry(), "r").unwrap();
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
        log_ref::hold_part(&f.home, abort.entry(), "r").unwrap();
        let back = land.inverse();
        let undo = Undo {
            of: &land.head.id,
            changes: &back,
            unfinished: true,
            apart: &[],
            own: &[],
            published: Published::Moves,
            upstream: &[],
        };
        revert(&*f.store(), &by, undo).unwrap_or_else(|e| panic!("{e:#}"));
        abort.end_round(Ends::Whole).unwrap();
        stands(&seat, "seat", &mine, "");
        assert_eq!(state(&land.head.id), State::TakenBack { by });
        assert!(log.open_entries().unwrap().is_empty());
        let parts = log_ref::parts(&f.home).unwrap();
        assert_eq!(parts.len(), 2, "the undo keeps what the entries' refs say");
        assert!(parts.iter().all(|(_, text)| !text.is_empty()));
    }

    #[test]
    fn an_undo_that_brings_a_file_where_an_untracked_one_stands_refuses_ignored_or_not() {
        for rules in ["", "added\n"] {
            let f = Fixture::new();
            write(&f.home, ".git/info/exclude", rules);
            let seat = f.checkout("seat");
            let entry = f.advance(&seat, "seat", &f.next);
            let (by, _) = f.undo(&entry);
            write(&seat, "added", "the user's\n");
            let Refused::EditsHeld { held, .. } = f.refusal(&by) else {
                panic!("an untracked file in the way refuses");
            };
            let why = match rules.is_empty() {
                true => HeldWhy::InTheWay,
                false => HeldWhy::IgnoredInTheWay,
            };
            assert_eq!((held[0].path.as_str(), held[0].why), ("added", why));
            assert_eq!(read(&seat, "added"), "the user's\n");
            assert_eq!(id(&seat, "HEAD"), f.base);
        }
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
        let Err(NotReverted::Failed(_)) = revert(&*f.store(), &by.id, undo(&entry, &by)) else {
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
        let mut ids: Vec<_> = (0..2).map(|_| finished(&log)).collect();
        ids.sort();
        log_ref::hold(&f.home, &ids[0], std::slice::from_ref(&f.unseen)).unwrap();
        log_ref::hold(&f.home, &ids[1], &[f.base.clone(), f.next.clone()]).unwrap();
        let held = |id: &String| git(&f.home, &["rev-parse", &format!("refs/rwv/log/{id}")]);
        let last_copies = [held(&ids[0])];
        let store = f.store();
        let let_go = || {
            let in_log = || log.ids().or_failed("read the log");
            log_ref::let_go(&*store, &in_log).unwrap()
        };
        assert!(let_go().is_empty(), "every entry is in the log yet");
        ids.iter()
            .for_each(|id| age(&dir.join(format!("{id}.json"))));
        let pruned = log.prune(&|_| true).unwrap();
        assert_eq!(BTreeSet::from_iter(&pruned), BTreeSet::from_iter(&ids));
        let mut kept: Vec<_> = let_go().iter().map(|b| b.tip.id().to_string()).collect();
        kept.sort();
        let mut expected = last_copies.to_vec();
        expected.sort();
        assert_eq!(kept, expected);
        assert_eq!(git(&f.home, &["for-each-ref", "refs/rwv/log"]), "");
        git(&f.home, &["reflog", "expire", "--expire=now", "--all"]);
        git(&f.home, &["gc", "-q", "--prune=now"]);
        git(&f.home, &["cat-file", "-e", f.unseen.as_str()]);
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
        let kept = log_ref::let_go(&*store, &in_log).unwrap();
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
        let mut replays = log_ref::Replays::default();
        let map = [(was.clone(), (!dropped).then_some(now))];
        replays.add(Some((&RawRefName::new(branch), &was)), &map);
        log_ref::replayed(&f.home, &entry.id, &replays).unwrap();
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
        log_ref::hold_part(&f.home, &landing.logged(), "r").unwrap();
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
        log_ref::hold_part(&f.home, &landing.logged(), "r").unwrap();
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
        log_ref::hold(&f.home, &landing.id, std::slice::from_ref(&beside)).unwrap();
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
        let Err(NotReverted::Failed(why)) = survey(&*f.store(), undo(&entry, &by)) else {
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
        let mut replays = log_ref::Replays::default();
        let map = [(one, Some(copy)), (two.clone(), None)];
        replays.add(Some((&RawRefName::new("seat"), &two)), &map);
        log_ref::replayed(&f.home, &entry.id, &replays).unwrap();
        let kept = expire(&f, &[&entry]);
        let names: Vec<_> = kept.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names[0], format!("seat/rebased-{}", &two.as_str()[..12]));
        assert!(
            names.len() == 2 && names[1].starts_with("HEAD/"),
            "{names:?}"
        );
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
        let failed = {
            let by = f.undoing(&entry);
            revert(&*f.store(), &by.id, undo(&entry, &by))
        }
        .map(drop);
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

    fn declare(f: &Fixture, attributes: &str) {
        std::fs::create_dir_all(f.home.join(".git/info")).unwrap();
        write(&f.home, ".git/info/attributes", &format!("{attributes}\n"));
    }

    #[test]
    fn an_undo_whose_filter_fails_leaves_refs_index_files_and_records_as_they_were() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        let entry = f.advance(&seat, "seat", &f.next);
        for (key, value) in [("smudge", "exit 1"), ("clean", "cat"), ("required", "true")] {
            git(&f.home, &["config", &format!("filter.odd.{key}"), value]);
        }
        declare(&f, "moved filter=odd");
        for dir in [&f.home, &seat] {
            head_op(dir);
        }
        let by = f.undoing(&entry);
        // What pins the commits of a change nobody sees yet, and the undo's own.
        let held = |path: &PathBuf| {
            let path = crate::path_spelling::wire_path(path);
            let pins = ["/refs/jj/keep/", "/.jj/repo/store/extra/", by.id.as_str()];
            pins.iter().any(|pin| path.contains(pin))
        };
        let all = || {
            let mut all = f.everything();
            all.retain(|path, _| !held(path));
            all
        };
        let was = all();
        let failed = revert(&*f.store(), &by.id, undo(&entry, &by)).map(drop);
        let Err(NotReverted::Failed(why)) = failed else {
            panic!("the filter fails it: {failed:?}");
        };
        assert!(format!("{why:#}").contains("moved"), "{why:#}");
        let now = all();
        let changed: Vec<_> = was
            .keys()
            .chain(now.keys())
            .filter(|path| was.get(*path) != now.get(*path))
            .collect();
        assert!(changed.is_empty(), "{changed:?}");

        git(&f.home, &["config", "filter.odd.smudge", "cat"]);
        f.undo(&entry);
        stands(&seat, "seat", &f.base, "");
    }

    #[test]
    fn an_undo_that_writes_a_file_git_cannot_convert_is_refused_by_name_and_by_the_check() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        f.advance(&seat, "seat", &f.next);
        let entry = f.advance(&seat, "seat", &f.base);
        declare(&f, "added working-tree-encoding=NONSENSE");
        for dir in [&f.home, &seat] {
            head_op(dir);
        }
        let by = f.undoing(&entry);
        let was = f.everything();
        for refused in [
            survey(&*f.store(), undo(&entry, &by)).map(drop),
            revert(&*f.store(), &by.id, undo(&entry, &by)).map(drop),
        ] {
            let Err(NotReverted::Failed(why)) = refused else {
                panic!("not refused: {refused:?}");
            };
            let why = format!("{why:#}");
            assert!(why.contains("added") && why.contains("NONSENSE"), "{why}");
            assert!(f.everything() == was, "a refused undo wrote something");
        }
    }

    #[test]
    fn an_undo_writes_a_file_only_git_converts_as_git_does() {
        let f = Fixture::new();
        let seat = f.checkout("seat");
        git(&f.home, &["checkout", "-q", "--detach"]);
        write(&f.home, "latin", "h\u{e9}\n");
        git(&f.home, &["add", "latin"]);
        git(&f.home, &["commit", "-q", "-m", "latin"]);
        let latin = id(&f.home, "HEAD");
        git(&f.home, &["checkout", "-q", "main"]);
        f.advance(&seat, "seat", &latin);
        let entry = f.advance(&seat, "seat", &f.base);
        declare(&f, "latin working-tree-encoding=ISO-8859-1");
        for dir in [&f.home, &seat] {
            head_op(dir);
        }

        f.undo(&entry);

        assert_eq!(std::fs::read(seat.join("latin")).unwrap(), b"h\xe9\n");
        stands(&seat, "seat", &latin, "");
    }

    /// Do an undo in a process of its own that is killed at `step`.
    fn killed(f: &Fixture, test: &str, by: &Entry, undo: Undo<'_>, step: &str) {
        let part = serde_json::json!({
            "home": f.home,
            "by": by.id,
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
            of: text("of"),
            changes: &changes,
            unfinished: part["unfinished"].as_bool().unwrap(),
            apart: &[],
            own: &[],
            published: Published::Moves,
            upstream: &[],
        };
        let store = crate::jj::store::open(Path::new(text("home"))).unwrap();
        revert(&*store, text("by"), undo).unwrap_or_else(|e| panic!("{e:#}"));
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
            write(&second, "kept", "mine alone\n");
            let entry = one.and(&unheld).and(&two);
            let by = f.undoing(&entry);
            killed(&f, test, &by, undo(&entry, &by), step);

            let at = if finished { &f.base } else { &f.next };
            crate::jj::checkout::open(&first).unwrap();
            assert_eq!(id(&f.home, "unheld"), *at, "after {step}");
            stands(&first, "first", at, "");
            assert_eq!(read(&second, "kept"), "mine alone\n", "after {step}");
            stands(&second, "second", at, " M kept");
            let later = commit(&first, "later");
            crate::jj::checkout::open(&second).unwrap();
            stands(&first, "first", &later, "");
            assert_eq!(read(&second, "kept"), "mine alone\n");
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
                ..undo(&entry, &by)
            };
            killed(&f, test, &by, undo, step);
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
    fn an_undo_killed_and_run_again_is_done_and_then_says_it_is_undone() {
        if is_the_killed_one() {
            return;
        }
        let test = "an_undo_killed_and_run_again_is_done_and_then_says_it_is_undone";
        let steps = STEPS.map(|(step, _)| step);
        for step in steps.into_iter().chain(["undo-written"]) {
            let f = Fixture::new();
            let seat = f.checkout("seat");
            let entry = f.advance(&seat, "seat", &f.next);
            let by = f.undoing(&entry);
            killed(&f, test, &by, undo(&entry, &by), step);
            match revert(&*f.store(), &by.id, undo(&entry, &by)) {
                Ok(_) => {}
                Err(NotReverted::Refused(why)) if why == [Refused::AlreadyUndone] => {}
                Err(e) => panic!("{step}: {e:#}"),
            }
            assert_eq!(id(&seat, "HEAD"), f.base, "after {step}");
            assert_eq!(f.refusal(&entry), Refused::AlreadyUndone);
        }
    }
}
