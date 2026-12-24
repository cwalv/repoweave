//! A checkout that waits on a conflict. Each commit of its branch is copied
//! already, those in conflict too. The branch stays where it was, and the
//! checkout stands on the first copy in conflict until that is fixed; jj then
//! moves the copies above onto the fix, and the next in conflict shows or the
//! branch goes to the last.

use super::change::{Edits, Stop, StoreChange};
use super::engine::{jj_id, rwv_id, JjId, Session, Settle};
use super::integrate::{self, Fresh};
use super::moved_elsewhere::conflicts_of;
use super::present::head::RefMove;
use super::present::second_opinion::{self, First};
use super::present::{config, waits};
use super::write::Said;
use super::{checkout, failed, records, restore, OrFailed};
use crate::state_file::StateFile;
use crate::vcs::{
    BackupSource, BackupWitness, CommitId, EditKind, Held, HeldWhy, On, RawRefName,
    RestorePointMark, StoreId, VcsError, Why,
};
use futures::StreamExt as _;
use jj_lib::commit::Commit;
use jj_lib::evolution::walk_predecessors;
use jj_lib::index::ResolvedChangeTargets;
use jj_lib::merge::Merge;
use jj_lib::merged_tree::MergedTree;
use jj_lib::ref_name::RefName;
use jj_lib::repo::Repo as _;
use jj_lib::repo_path::RepoPathBuf;
use jj_lib::revset::RevsetExpression;
use jj_lib::rewrite::{rebase_commit, RebaseOptions, RebasedCommit};
use pollster::FutureExt as _;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

const READ: &str = "read the copies that wait";

/// The commits of a branch as copied onto a newer base.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Copied {
    pub(super) branch: RawRefName,
    /// Where the branch stands.
    pub(super) was: CommitId,
    /// What the copies stand on, by first parents.
    pub(super) onto: CommitId,
    /// The last of them.
    pub(super) tip: CommitId,
    /// Each commit with its copy, the oldest first; `None` where it has none.
    /// Empty for a merge, whose one commit above `onto` copies none.
    pub(super) copies: Vec<(CommitId, Option<CommitId>)>,
}

/// What a checkout that waits keeps beside itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Waiting {
    pub(super) copied: Copied,
    /// The copy in conflict its files show.
    pub(super) at: CommitId,
}

/// What a person says of a fix beside what their files do.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Word {
    /// The files are the fix as they stand, whether git was told or not.
    pub(super) resolved: bool,
}

#[derive(Debug)]
pub(super) enum Taken {
    /// No copy is in conflict any more, and the branch is at the last.
    Done(Copied, Option<Told>),
    /// The next copy in conflict shows.
    Waits(Waiting, Option<Told>),
    /// Nothing was written.
    Not(NotTaken),
}

/// What a person is to hear of a fix that was taken.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Told {
    /// It holds nothing of the commit of the branch it is the fix of.
    LeftOut { commit: CommitId, subject: String },
    /// Files that were in conflict, each with its lines that look like those a
    /// conflict leaves.
    Markers(Vec<(String, Vec<u32>)>),
}

impl std::fmt::Display for Told {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LeftOut { commit, subject } => write!(
                f,
                "\"{subject}\" ({}) is left out: the files where it conflicted hold nothing of it",
                commit.short()
            ),
            Self::Markers(found) => {
                let lines = found.iter().flat_map(|(path, lines)| {
                    lines.iter().map(move |line| format!("{path}:{line}"))
                });
                let lines: Vec<_> = lines.collect();
                write!(
                    f,
                    "the fix is taken with lines that look like conflict markers in it: {}",
                    lines.join(", ")
                )
            }
        }
    }
}

/// Why what stands in a checkout is not taken as a fix.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum NotTaken {
    /// Nobody has said these are resolved.
    Unresolved(Vec<String>),
    /// Edited since git was told of them.
    Unstaged(Vec<String>),
    /// In no commit, beside commits that are the fix.
    Uncommitted(Vec<String>),
    /// These hold one side, as they were left, and only jj was used since.
    OneSided(Vec<String>),
    /// The files still hold a conflict there, whatever was said of them.
    HoldsConflict(Vec<String>),
    /// The fix is a commit still in conflict there.
    InConflict(CommitId, Vec<String>),
    /// HEAD is neither where it was left nor on commits made there.
    Elsewhere(On),
    /// The branch is not where it was left.
    BranchMoved,
    /// jj does not list the copies above as they were left.
    CopiesGone,
}

impl NotTaken {
    /// Whether the way on is to put the checkout back: the others say what to
    /// do there first.
    pub(super) fn is_past_fixing(&self) -> bool {
        matches!(
            self,
            Self::Elsewhere(_) | Self::BranchMoved | Self::CopiesGone
        )
    }
}

impl std::fmt::Display for NotTaken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let all = |paths: &[String]| paths.join(", ");
        match self {
            Self::Unresolved(paths) => {
                write!(f, "nobody has said that {} is resolved", all(paths))
            }
            Self::Unstaged(paths) => {
                write!(f, "{} was edited after `git add`", all(paths))
            }
            Self::Uncommitted(paths) => {
                write!(f, "no commit holds the edits of {}", all(paths))
            }
            Self::OneSided(paths) => write!(
                f,
                "{} still holds one side of the conflict, and nobody has said that is the fix",
                all(paths)
            ),
            Self::HoldsConflict(paths) => write!(f, "{} still holds a conflict", all(paths)),
            Self::InConflict(commit, paths) => write!(
                f,
                "{} is still in conflict in {}; edit the files, and put them into it with \
                 `jj squash`",
                commit.short(),
                all(paths)
            ),
            Self::Elsewhere(On::Branch { name, .. }) => {
                write!(f, "the checkout was switched to {name}")
            }
            Self::Elsewhere(On::Detached { at }) => write!(
                f,
                "HEAD was moved to {}, which is not above where the conflict was left",
                at.short()
            ),
            Self::BranchMoved => f.write_str("its branch was moved meanwhile"),
            Self::CopiesGone => {
                f.write_str("the commits above the conflict were taken away or reordered with jj")
            }
        }
    }
}

/// What a checkout put back held, and where its branch stands.
#[derive(Debug)]
pub(super) struct PutBack {
    pub(super) tip: CommitId,
    pub(super) kept: Vec<BackupWitness>,
}

/// The record of the checkout whose private directory is given; `None` where
/// none waits.
pub(super) fn read(private_dir: &Path) -> Result<Option<Waiting>, VcsError> {
    let at = StateFile::Waits.in_dir(private_dir);
    match at.read_to_string() {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .or_failed(&format!("read {at}, which a conflict that waits left")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).or_failed(&format!("read {at}")),
    }
}

/// The branch a checkout that waits goes back on.
pub(super) fn branch_of(private_dir: &Path) -> Option<RawRefName> {
    let waiting = read(private_dir).ok().flatten()?;
    Some(waiting.copied.branch)
}

pub(super) fn forget(private_dir: &Path) -> Result<(), VcsError> {
    match StateFile::Waits.in_dir(private_dir).remove() {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).or_failed("forget a conflict that waited")
        }
        _ => Ok(()),
    }
}

/// Have the checkout at `dir` wait at the first commit in conflict of
/// `copied`. One that waits already, untouched, waits at that one instead.
pub(super) fn put(dir: &Path, copied: Copied) -> Result<Waiting, VcsError> {
    let mut session = Session::open(dir)?;
    let seen = checkout::read(dir)?;
    if seen.stopped.is_some() {
        return Err(VcsError::refused(dir, Why::Stopped));
    }
    let chain = chain(&session, &copied.onto, &copied.tip)?;
    let at = chain.as_deref().and_then(first_in_conflict);
    let at = at.ok_or_else(|| failed("have a conflict wait", "no copy is in conflict"))?;
    let waiting = Waiting {
        at: rwv_id(at.id()),
        copied,
    };
    if tip_of(&session, &waiting.copied.branch).as_ref() != Some(&waiting.copied.was) {
        return Err(VcsError::refused(dir, Why::Moved));
    }
    let before = read(session.git.git_dir())?;
    let leaves = match &before {
        None => {
            let from = On::Branch {
                name: waiting.copied.branch.clone(),
                tip: Some(waiting.copied.was.clone()),
            };
            if session.on() != Some(&from) {
                return Err(VcsError::refused(dir, Why::Moved));
            }
            let held: Vec<Held> = seen
                .edits
                .iter()
                .filter(|edit| edit.kind != EditKind::Untracked)
                .map(|edit| Held {
                    path: edit.path.clone(),
                    why: HeldWhy::EditedAndMoved,
                })
                .collect();
            if !held.is_empty() {
                return Err(VcsError::refused(dir, Why::EditsHeld(held)));
            }
            Vec::new()
        }
        Some(before) => {
            if before.is_begun(&session)? {
                return Err(VcsError::refused(dir, Why::Stopped));
            }
            before.listed_tip(&session)?.into_iter().collect()
        }
    };
    let edits = match before {
        None => Edits::Carried,
        Some(_) => Edits::Dropped,
    };
    waiting.stand(&mut session, edits, leaves)?;
    Ok(waiting)
}

/// Take what stands in the checkout at `dir` as the fix of the commit it waits
/// at, and go on with the copies above it.
pub(super) fn take(dir: &Path, first: First, word: Word) -> Result<Taken, VcsError> {
    let mut session = Session::open(dir)?;
    let waiting = of(&session)?;
    if checkout::read(dir)?.stopped.is_some() {
        return Err(VcsError::refused(dir, Why::Stopped));
    }
    let Some(above) = waiting.above(&session)? else {
        return Ok(Taken::Not(NotTaken::CopiesGone));
    };
    // From here on: what jj has merged until now it merged alone.
    second_opinion::ask(session.repo.store(), &session.git, first)?;
    let fix = match waiting.fix(&session, word)? {
        Ok(fix) => fix,
        Err(why) => return Ok(Taken::Not(why)),
    };
    let mut leaves: Vec<CommitId> = waiting.listed_tip(&session)?.into_iter().collect();
    leaves.extend(fix.stands_at.clone().filter(|at| *at != fix.top));
    waiting.go_on(&mut session, fix, above, leaves)
}

/// Give up the copies the checkout at `dir` waits with and stand it on its
/// branch again, what its files and HEAD held kept in restore points.
pub(super) fn put_back(dir: &Path) -> Result<PutBack, VcsError> {
    let mut session = Session::open(dir)?;
    let waiting = of(&session)?;
    let seen = checkout::read(dir)?;
    if seen.stopped.is_some() {
        return Err(VcsError::refused(dir, Why::Stopped));
    }
    let Copied { branch, was, .. } = &waiting.copied;
    let stands = tip_of(&session, branch);
    let tip = stands.clone().unwrap_or_else(|| was.clone());
    let stays = seen.on.branch() == Some(branch);
    let mut kept = Vec::new();
    let mut clears = Vec::new();
    let mut takes = None;
    if !stays {
        let mark = Some(RestorePointMark::AbortedWorkingCopy);
        let store = StoreId::of(session.git.common_dir())?;
        clears = restore::in_the_way(&session.git, seen.on.commit(), &tip)?;
        if let Some((witness, _)) = records::keep_files(&store, dir, &seen, mark, &clears)? {
            takes = Some(witness.backup().tip.id().clone());
            kept.push(witness);
        }
        let made = match &seen.on {
            On::Detached { at } if *at != waiting.below(&session)? => Some(at),
            _ => None,
        };
        if let Some(at) = made.filter(|_| kept.is_empty()) {
            if records::unreached(&session.git, at)? {
                let source = BackupSource::DetachedHead;
                let common_dir = session.git.common_dir().to_path_buf();
                kept.push(records::keep(&store, &common_dir, &source, at, mark)?.0);
            }
        }
    }
    let mut leaves: Vec<CommitId> = waiting.listed_tip(&session)?.into_iter().collect();
    leaves.extend(seen.on.commit().filter(|_| !stays).cloned());
    let mut moves = vec![waits::hold(&session, None)?];
    if stands.is_none() {
        moves.push(RefMove::branch(branch, None, Some(&tip)));
    }
    let settle = Settle {
        moves,
        leaves,
        clears,
        takes,
        edits: match stays {
            true => Edits::Carried,
            false => Edits::Dropped,
        },
        stop: Stop::Ends,
        ..Settle::at(On::Branch {
            name: branch.clone(),
            tip: Some(tip.clone()),
        })
    };
    session.settle(settle, Said::of("rwv: put back a conflict that waited"))?;
    Ok(PutBack { tip, kept })
}

/// What takes the copies of the checkout of `session` out of the store, for
/// when the checkout itself is gone.
pub(super) fn let_go(session: &Session) -> Result<Option<StoreChange>, VcsError> {
    let Some(waiting) = read(session.git.git_dir())? else {
        return Ok(None);
    };
    let hides: Vec<CommitId> = waiting.listed_tip(session)?.into_iter().collect();
    let hold = waits::hold(session, None)?;
    Ok(Some(StoreChange::of_refs(&[hold], &hides)))
}

fn of(session: &Session) -> Result<Waiting, VcsError> {
    let none = || {
        failed(
            format!("take the fix in {}", session.dir().display()),
            "no conflict waits there",
        )
    };
    read(session.git.git_dir())?.ok_or_else(none)
}

fn tip_of(session: &Session, branch: &RawRefName) -> Option<CommitId> {
    let target = session
        .repo
        .view()
        .get_local_bookmark(RefName::new(branch.as_str()));
    target.as_normal().map(rwv_id)
}

/// The commits above `below` up to `top`, the oldest first, by first parents;
/// `None` where they do not lead there.
fn chain(
    session: &Session,
    below: &CommitId,
    top: &CommitId,
) -> Result<Option<Vec<Commit>>, VcsError> {
    let (below, root) = (jj_id(below), session.repo.store().root_commit_id());
    let mut found = Vec::new();
    let mut at = jj_id(top);
    while at != below {
        if at == *root {
            return Ok(None);
        }
        let commit = session.commit_by(session.repo.as_ref(), &at)?;
        at = commit.parent_ids()[0].clone();
        found.push(commit);
    }
    found.reverse();
    Ok(Some(found))
}

fn first_in_conflict(chain: &[Commit]) -> Option<&Commit> {
    chain.iter().find(|commit| commit.has_conflict())
}

/// Whether jj's operations made `commit` of `earlier`.
fn came_of(session: &Session, commit: &JjId, earlier: &JjId) -> Result<bool, VcsError> {
    let mut steps = std::pin::pin!(walk_predecessors(
        &session.repo,
        std::slice::from_ref(commit)
    ));
    while let Some(step) = steps.next().block_on() {
        if step.or_failed(READ)?.predecessor_ids().contains(earlier) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The commit jj lists now for `copy`; `None` for none, or for several.
fn listed_now(session: &Session, copy: &CommitId) -> Result<Option<Commit>, VcsError> {
    let copy = session.commit(copy)?;
    let listed = session.repo.resolve_change_id(copy.change_id());
    let listed = listed.block_on().or_failed(READ)?;
    let listed = listed.and_then(ResolvedChangeTargets::into_visible);
    let listed = listed.unwrap_or_default();
    if listed.contains(copy.id()) {
        return Ok(Some(copy));
    }
    let mut own = Vec::new();
    for id in &listed {
        if came_of(session, id, copy.id())? {
            own.push(id);
        }
    }
    match own.as_slice() {
        [one] => session.commit_by(session.repo.as_ref(), one).map(Some),
        _ => Ok(None),
    }
}

/// Whether `now` is `copy` as jj moves it along with what is below it.
fn is_only_moved(session: &Session, copy: &Commit, now: &Commit) -> Result<bool, VcsError> {
    if copy.id() == now.id() {
        return Ok(true);
    }
    if copy.description() != now.description() || copy.author() != now.author() {
        return Ok(false);
    }
    let below = |commit: &Commit| -> Result<MergedTree, VcsError> {
        let parent = &commit.parent_ids()[0];
        Ok(session.commit_by(session.repo.as_ref(), parent)?.tree())
    };
    let terms = [below(now)?, below(copy)?, copy.tree()];
    let moved = MergedTree::merge(Merge::from_vec(
        terms.map(|tree| (tree, String::new())).to_vec(),
    ));
    Ok(moved.block_on().or_failed(READ)?.tree_ids() == now.tree_ids())
}

/// The copies above the one that waits.
struct Above {
    commits: Vec<Commit>,
    /// Which of `commits` each of the record's copies there is.
    places: Vec<usize>,
    /// Changed with jj, not only moved along.
    changed: bool,
}

/// The fix of a commit in conflict.
struct Fix {
    /// The last commit of it, or the one below the conflict.
    top: CommitId,
    left_out: bool,
    /// The lines in it like those a conflict leaves, by file.
    markers: Vec<(String, Vec<u32>)>,
    /// Where it stands with the files at it already.
    stands_at: Option<CommitId>,
}

impl Waiting {
    /// Where the commit that waits is in the list, which a merge is not in.
    fn place(&self) -> Option<usize> {
        let mut copies = self.copied.copies.iter();
        copies.position(|(_, copy)| copy.as_ref() == Some(&self.at))
    }

    fn first_above(&self) -> usize {
        self.place()
            .map_or(self.copied.copies.len(), |place| place + 1)
    }

    /// The clean commit HEAD was left at.
    fn below(&self, session: &Session) -> Result<CommitId, VcsError> {
        Ok(rwv_id(&session.commit(&self.at)?.parent_ids()[0]))
    }

    /// The last of the copies as jj lists it.
    fn listed_tip(&self, session: &Session) -> Result<Option<CommitId>, VcsError> {
        let tip = listed_now(session, &self.copied.tip)?;
        Ok(tip.map(|tip| rwv_id(tip.id())))
    }

    /// The copies above as they are to be moved: as they were made, which no
    /// merge jj made alone since is part of, unless somebody changed one.
    fn above(&self, session: &Session) -> Result<Option<Above>, VcsError> {
        let recorded: Vec<&CommitId> = self.copied.copies[self.first_above()..]
            .iter()
            .filter_map(|(_, copy)| copy.as_ref())
            .collect();
        let mut made = Vec::new();
        let mut now = Vec::new();
        let mut changed = false;
        for id in recorded {
            let copy = session.commit(id)?;
            let Some(listed) = listed_now(session, id)? else {
                return Ok(None);
            };
            changed |= !is_only_moved(session, &copy, &listed)?;
            made.push(copy);
            now.push(listed);
        }
        let (Some(first), Some(last)) = (now.first(), now.last()) else {
            return Ok(Some(Above {
                commits: made,
                places: Vec::new(),
                changed,
            }));
        };
        let below = rwv_id(&first.parent_ids()[0]);
        let Some(all) = chain(session, &below, &rwv_id(last.id()))? else {
            return Ok(None);
        };
        let place = |commit: &Commit| all.iter().position(|c| c.id() == commit.id());
        let Some(places) = now.iter().map(place).collect::<Option<Vec<usize>>>() else {
            return Ok(None);
        };
        changed |= all.len() != made.len();
        Ok(Some(match changed {
            true => Above {
                commits: all,
                places,
                changed,
            },
            false => Above {
                places: (0..made.len()).collect(),
                commits: made,
                changed,
            },
        }))
    }

    /// Whether somebody has worked on it since it was put there.
    pub(super) fn is_begun(&self, session: &Session) -> Result<bool, VcsError> {
        let at = session.commit(&self.at)?;
        let below = self.below(session)?;
        if session.on() != Some(&On::Detached { at: below }) {
            return Ok(true);
        }
        let shows = waits::show(session, &at)?;
        let files = session.wc()?;
        if files.description() != at.description()
            || files.tree_ids() != shows.files.tree_ids()
            || waits::said(session)?.unresolved != conflicts_of(&at.tree())
        {
            return Ok(true);
        }
        Ok(self.above(session)?.is_none_or(|above| above.changed))
    }

    /// What was made of the conflict, written as the commits that take its
    /// place.
    fn fix(&self, session: &Session, word: Word) -> Result<Result<Fix, NotTaken>, VcsError> {
        if tip_of(session, &self.copied.branch).as_ref() != Some(&self.copied.was) {
            return Ok(Err(NotTaken::BranchMoved));
        }
        let at = session.commit(&self.at)?;
        let below = self.below(session)?;
        let on = session.on().cloned();
        let on = on.ok_or_else(|| failed(READ, "the checkout stands nowhere"))?;
        let made = match &on {
            On::Detached { at } => self.made_up_to(session, &below, at)?,
            On::Branch { .. } => None,
        };
        let Some(made) = made else {
            return Ok(Err(NotTaken::Elsewhere(on)));
        };
        if let Some(commit) = first_in_conflict(&made) {
            let paths = conflicts_of(&commit.tree());
            return Ok(Err(NotTaken::InConflict(rwv_id(commit.id()), paths)));
        }
        let said = waits::said(session)?;
        if !word.resolved {
            if !said.unresolved.is_empty() {
                return Ok(Err(NotTaken::Unresolved(said.unresolved)));
            }
            if !said.unstaged.is_empty() {
                return Ok(Err(NotTaken::Unstaged(said.unstaged)));
            }
        }
        let content = match made.last() {
            Some(last) => {
                let mut edited = said.uncommitted;
                edited.extend(said.unstaged);
                edited.extend(said.unresolved);
                if !edited.is_empty() {
                    edited.sort();
                    edited.dedup();
                    return Ok(Err(NotTaken::Uncommitted(edited)));
                }
                last.tree()
            }
            None if word.resolved => session.wc()?.tree(),
            None => said.content,
        };
        if content.has_conflict() {
            return Ok(Err(NotTaken::HoldsConflict(conflicts_of(&content))));
        }
        let conflicted = conflicts_of(&at.tree());
        let below_it = session.commit(&below)?;
        let markers = waits::markers(session, &below_it, &content, &conflicted)?;
        let by_jj = made.iter().any(|made| made.change_id() == at.change_id());
        if by_jj && !word.resolved {
            let unsure = one_sided(&waits::show(session, &at)?, &content)?;
            if !unsure.is_empty() {
                return Ok(Err(NotTaken::OneSided(unsure)));
            }
        }
        let is_merge = at.parent_ids().len() > 1;
        if made.is_empty() && !is_merge && content.tree_ids() == below_it.tree_ids() {
            return Ok(Ok(Fix {
                top: below,
                left_out: true,
                markers,
                stands_at: None,
            }));
        }
        let stands_at = made.last().map(|last| rwv_id(last.id()));
        let top = match made.is_empty() {
            true => self.written(session, &at, content)?,
            false => in_its_place(session, &at, made, by_jj)?,
        };
        Ok(Ok(Fix {
            top,
            left_out: false,
            markers,
            stands_at,
        }))
    }

    /// The commits made in the checkout, up to where HEAD stands.
    fn made_up_to(
        &self,
        session: &Session,
        below: &CommitId,
        head: &CommitId,
    ) -> Result<Option<Vec<Commit>>, VcsError> {
        let (from, to) = (jj_id(below), jj_id(head));
        let is_above = session.repo.index().is_ancestor(&from, &to);
        match is_above.block_on().or_failed(READ)? {
            true => chain(session, below, head),
            false => Ok(None),
        }
    }

    /// The commit `at` with `content` in place of its conflict.
    fn written(
        &self,
        session: &Session,
        at: &Commit,
        content: MergedTree,
    ) -> Result<CommitId, VcsError> {
        let files = session.wc()?;
        let of = match files.change_id() == at.change_id() {
            true => &files,
            false => at,
        };
        integrate::write(
            session,
            Fresh {
                tree: content,
                parents: at.parent_ids().iter().map(rwv_id).collect(),
                message: of.description().to_owned(),
                like: Some(rwv_id(of.id())),
                author: Some(rwv_id(of.id())),
            },
        )
    }

    /// Move the copies above onto `fix`, and show the next in conflict or have
    /// the branch go to the last.
    fn go_on(
        &self,
        session: &mut Session,
        fix: Fix,
        above: Above,
        mut leaves: Vec<CommitId>,
    ) -> Result<Taken, VcsError> {
        let mut copied = self.copied.clone();
        let told = match self.place().filter(|_| fix.left_out) {
            Some(place) => {
                let was = &copied.copies[place].0;
                let old = session.commit(was)?;
                let subject = old.description().lines().next().unwrap_or_default();
                Some(Told::LeftOut {
                    commit: was.clone(),
                    subject: subject.to_owned(),
                })
            }
            None => (!fix.markers.is_empty()).then_some(Told::Markers(fix.markers)),
        };
        if let Some(place) = self.place() {
            copied.copies[place].1 = (!fix.left_out).then(|| fix.top.clone());
        }
        let moved = moved_onto(session, &above.commits, &fix.top)?;
        let mut places = above.places.iter();
        for (_, copy) in &mut copied.copies[self.first_above()..] {
            if copy.is_some() {
                let at = places.next().expect("each copy above has its place");
                *copy = Some(rwv_id(moved[*at].id()));
            }
        }
        copied.tip = moved
            .last()
            .map_or_else(|| fix.top.clone(), |last| rwv_id(last.id()));
        if let Some(next) = first_in_conflict(&moved) {
            let now = Self {
                at: rwv_id(next.id()),
                copied,
            };
            now.stand(session, Edits::Dropped, leaves)?;
            return Ok(Taken::Waits(now, told));
        }
        if config::signs(&session.git)? {
            copied.sign(session)?;
        }
        let Copied {
            branch, was, tip, ..
        } = &copied;
        leaves.push(was.clone());
        let settle = Settle {
            moves: vec![
                RefMove::branch(branch, Some(was), Some(tip)),
                waits::hold(session, None)?,
            ],
            leaves,
            copies: copied.copies.clone(),
            // What stands above commits made there may be described with jj.
            edits: match &fix.stands_at {
                Some(_) => Edits::Carried,
                None => Edits::Dropped,
            },
            files_at: fix.stands_at,
            stop: Stop::Ends,
            ..Settle::at(On::Branch {
                name: branch.clone(),
                tip: Some(tip.clone()),
            })
        };
        session.settle(settle, Said::of("rwv: take in the fix of a conflict"))?;
        Ok(Taken::Done(copied, told))
    }

    /// Stand the checkout at the copy in conflict.
    fn stand(
        &self,
        session: &mut Session,
        edits: Edits,
        leaves: Vec<CommitId>,
    ) -> Result<(), VcsError> {
        let shows = waits::show(session, &session.commit(&self.at)?)?;
        let record = serde_json::to_vec(self).expect("a record serializes");
        let message = shows.message;
        let settle = Settle {
            moves: vec![waits::hold(session, Some(&self.copied.tip))?],
            files: Some(self.at.clone()),
            shows: shows.conflict,
            leaves,
            lists: vec![self.copied.tip.clone()],
            edits,
            stop: Stop::Begins,
            ..Settle::at(shows.on)
        };
        let said = Said {
            then: Some(Box::new(move |session: &Session| {
                StateFile::Waits
                    .in_dir(session.git.git_dir())
                    .publish(&record)
                    .or_failed("record a conflict that waits")?;
                message(session)
            })),
            ..Said::of("rwv: wait on a conflict")
        };
        session.settle(settle, said)
    }
}

impl Copied {
    /// Sign each copy as git would have where it had made them.
    fn sign(&mut self, session: &Session) -> Result<(), VcsError> {
        let chain = chain(session, &self.onto, &self.tip)?;
        let chain = chain.ok_or_else(|| failed(READ, "they do not stand on their base"))?;
        let unsigned: Vec<CommitId> = chain.iter().map(|c| rwv_id(c.id())).collect();
        let signed = integrate::signed(session, unsigned.clone())?;
        let became: HashMap<_, _> = unsigned.into_iter().zip(signed).collect();
        let copies = self.copies.iter_mut().filter_map(|(_, copy)| copy.as_mut());
        for id in copies.chain([&mut self.tip]) {
            if let Some(signed) = became.get(id) {
                id.clone_from(signed);
            }
        }
        Ok(())
    }
}

/// The paths of `shows` that hold one side and that `content` has the same.
fn one_sided(shows: &waits::Shows, content: &MergedTree) -> Result<Vec<String>, VcsError> {
    let mut found = Vec::new();
    for path in &shows.one_sided {
        let at = RepoPathBuf::from_internal_string(path.as_str()).or_failed(READ)?;
        let has = |tree: &MergedTree| tree.path_value(&at).block_on().or_failed(READ);
        if has(&shows.files)? == has(content)? {
            found.push(path.clone());
        }
    }
    Ok(found)
}

/// The last of `made`, commits that take the place of `at`: one alone is its
/// change, and the first has whatever parents it had.
fn in_its_place(
    session: &Session,
    at: &Commit,
    made: Vec<Commit>,
    by_jj: bool,
) -> Result<CommitId, VcsError> {
    let mut top = rwv_id(made[made.len() - 1].id());
    let merges = at.parent_ids().len() > 1;
    if by_jj || (made.len() > 1 && !merges) {
        return Ok(top);
    }
    let alone = made.len() == 1;
    for (n, commit) in made.iter().enumerate() {
        let id = rwv_id(commit.id());
        // Git writes one signature twice where nobody named an author.
        let named_nobody = commit.author() == commit.committer();
        let author = match alone && named_nobody {
            true => rwv_id(at.id()),
            false => id.clone(),
        };
        top = integrate::write(
            session,
            Fresh {
                tree: commit.tree(),
                parents: match n {
                    0 => at.parent_ids().iter().map(rwv_id).collect(),
                    _ => vec![top],
                },
                message: commit.description().to_owned(),
                like: Some(match alone {
                    true => rwv_id(at.id()),
                    false => id,
                }),
                author: Some(author),
            },
        )?;
    }
    Ok(top)
}

/// `above` as jj rebases them, the first onto `onto` and the others with it.
/// Nothing sees them yet.
fn moved_onto(
    session: &Session,
    above: &[Commit],
    onto: &CommitId,
) -> Result<Vec<Commit>, VcsError> {
    const WHAT: &str = "move the copies onto the fix";
    let (Some(first), Some(last)) = (above.first(), above.last()) else {
        return Ok(Vec::new());
    };
    if first.parent_ids() == [jj_id(onto)] {
        return Ok(above.to_vec());
    }
    let mut tx = session.transaction();
    let repo = tx.repo_mut();
    let heads = [last.clone(), session.commit(onto)?];
    repo.add_heads(&heads).block_on().or_failed(WHAT)?;
    let moved = rebase_commit(repo, first.clone(), vec![jj_id(onto)]);
    let moved = moved.block_on().or_failed(WHAT)?;
    let mut became = HashMap::from([(first.id().clone(), moved)]);
    repo.rebase_descendants_with_options(
        &RevsetExpression::none(),
        &RebaseOptions::default(),
        |old, new| {
            if let RebasedCommit::Rewritten(new) = new {
                became.insert(old.id().clone(), new);
            }
        },
    )
    .block_on()
    .or_failed(WHAT)?;
    let moved = above.iter().map(|commit| became.remove(commit.id()));
    let moved: Option<Vec<Commit>> = moved.collect();
    moved.ok_or_else(|| failed(WHAT, "jj moved only some of them"))
}
