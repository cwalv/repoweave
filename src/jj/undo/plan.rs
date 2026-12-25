//! What an undo is to do, judged whole before any of it is done.

use super::files::{self, FileGoes};
use super::Slot;
use crate::jj::log_ref;
use crate::jj::making::{self, Making};
use crate::jj::present::head::{self, HEADS};
use crate::jj::present::{index, status, stops};
use crate::jj::recording::{name_for, store_of};
use crate::jj::revert::{self, checkout_name, NotReverted, Prepared, Published, Refused, Undo};
use crate::jj::store::registered;
use crate::jj::{checkout, failed, gix_at, long_paths, JjVcs, OrFailed};
use crate::oplog::entry::{Entry, Seen};
use crate::oplog::Change;
use crate::path_spelling::CanonicalPath;
use crate::vcs::{CommitId, On, RawRefName, Registered, VcsError};
use std::path::{Path, PathBuf};

/// How the entry whose changes are planned stands, which decides what may be
/// found where they say.
pub(crate) enum Judged {
    /// It ended. What it left stands as it left it, but for commits made since
    /// in the workspace it ran in.
    Ended {
        workspace: PathBuf,
        /// What it moved came from a remote.
        fetched: bool,
        seen: Vec<Seen>,
    },
    /// It never ended, and any of it may be made or not.
    Unfinished,
    /// The changes are those of the undo itself, cut short: what is not made
    /// is to be.
    Itself,
}

impl Judged {
    fn unfinished(&self) -> bool {
        !matches!(self, Self::Ended { .. })
    }
}

pub(crate) struct RepoPlan {
    pub(super) name: String,
    pub(super) changes: revert::Changes,
    /// `None` where it is only to be told.
    pub(super) prepared: Option<Prepared>,
    /// The commits a rewrite went from and to, the other way round.
    pub(super) rewritten: Vec<Change>,
}

/// All an undo does, in the order it does it.
#[derive(Default)]
pub(crate) struct Plan {
    pub(super) leaving: Vec<Slot>,
    pub(super) repos: Vec<RepoPlan>,
    pub(super) coming: Vec<Slot>,
    pub(super) files: Vec<FileGoes>,
    pub(super) edits_left: Vec<EditsLeft>,
}

/// Edits a checkout held when it was removed, which are not put back: one was
/// made in its place since.
pub(super) struct EditsLeft {
    pub(super) repo: String,
    pub(super) dir: PathBuf,
    pub(super) kept: CommitId,
    pub(super) restore_point: Option<String>,
}

impl Plan {
    /// Everything the plan says it does, as the plan keeps it: each slot,
    /// each repo's changes, and each file with what it holds now and is to
    /// hold. The commits that making a plan writes are no part of it, so that
    /// a plan made and one only told compare.
    pub(crate) fn said(&self) -> String {
        let repos: Vec<_> = self
            .repos
            .iter()
            .map(|r| (&r.name, &r.changes, &r.rewritten))
            .collect();
        format!(
            "{:?}\n{repos:?}\n{:?}\n{:?}",
            self.leaving, self.coming, self.files
        )
    }

    /// What the plan leaves where somebody else moved it, by repo.
    pub(crate) fn left_to_others(&self) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        for repo in &self.repos {
            for line in &repo.changes.left {
                let line = format!("{}: {line}", repo.name);
                if !lines.contains(&line) {
                    lines.push(line);
                }
            }
        }
        lines
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.leaving.is_empty()
            && self.repos.is_empty()
            && self.coming.is_empty()
            && self.files.is_empty()
    }
}

/// One thing that keeps an entry from being taken back.
#[derive(Debug)]
pub(crate) enum Obstacle {
    RepoGone {
        repo: String,
    },
    /// The repo keeps no part of the entry, as one that left rwv does not.
    RepoLeft {
        repo: String,
    },
    InRepo {
        repo: String,
        why: Refused,
    },
    DirTaken {
        dir: PathBuf,
    },
    FileChanged {
        path: PathBuf,
    },
    Nested {
        why: String,
    },
}

impl std::fmt::Display for Obstacle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RepoGone { repo } => write!(f, "{repo}: the clone is not here any more"),
            Self::RepoLeft { repo } => write!(
                f,
                "{repo}: keeps nothing of this entry any more, as a repo that has left rwv does. \
                 Its restore points are listed by `rwv restore-point list`"
            ),
            Self::InRepo { repo, why } => write!(f, "{repo}: {why}"),
            Self::DirTaken { dir } => write!(
                f,
                "{} is there again, where a checkout is to be made",
                dir.display()
            ),
            Self::FileChanged { path } => write!(f, "{} was changed since", path.display()),
            Self::Nested { why } => f.write_str(why),
        }
    }
}

impl Obstacle {
    /// Whether others have what the entry made, or built on it.
    pub(crate) fn is_others_work(&self) -> bool {
        let Self::InRepo { why, .. } = self else {
            return false;
        };
        matches!(why, Refused::Published { .. } | Refused::BuiltOn { .. })
    }

    /// Whether a verb run since may have put it there.
    pub(crate) fn is_of_a_later_verb(&self) -> bool {
        match self {
            Self::InRepo { why, .. } => why.is_somebody_elses() || why.is_built_since(),
            Self::DirTaken { .. } | Self::FileChanged { .. } | Self::RepoGone { .. } => true,
            Self::RepoLeft { .. } | Self::Nested { .. } => false,
        }
    }

    /// Whether `entry` changed the repo, the file or the checkout it is of.
    pub(crate) fn is_of_what_changed_in(&self, entry: &Entry) -> bool {
        let is_it = |a: &Path, b: &str| CanonicalPath::of(a) == CanonicalPath::of(Path::new(b));
        entry.changes().iter().any(|change| match self {
            Self::InRepo { repo, .. } | Self::RepoGone { repo } | Self::RepoLeft { repo } => {
                change.repo() == Some(repo)
            }
            Self::FileChanged { path: file } => {
                matches!(change, Change::File { path, .. } if is_it(file, path))
            }
            Self::DirTaken { dir: taken } => {
                matches!(change, Change::Checkout { dir: Some(dir), .. } if is_it(taken, dir))
            }
            Self::Nested { .. } => false,
        })
    }

    /// What clears it.
    pub(crate) fn way(&self) -> Option<String> {
        match self {
            Self::InRepo { why, .. } => why.way(),
            Self::DirTaken { .. } => Some("move that directory away".to_owned()),
            Self::FileChanged { .. } => Some(
                "undo first what changed it: `rwv undo --list` names each verb that has an entry"
                    .to_owned(),
            ),
            Self::RepoGone { .. } | Self::RepoLeft { .. } | Self::Nested { .. } => None,
        }
    }
}

/// `obstacles` as one error, for an undo no person asked for.
pub(super) fn all(obstacles: Vec<Obstacle>) -> VcsError {
    let all: Vec<_> = obstacles.iter().map(Obstacle::to_string).collect();
    failed("take it back", all.join("; "))
}

/// Whether the making of the checkout was cut short.
pub(super) fn is_half_made(reg: &Registered) -> bool {
    half_made(reg).is_some()
}

/// The making of `reg`, where that was cut short, and its registration.
pub(super) fn half_made(reg: &Registered) -> Option<(&Path, Making)> {
    let private = reg.private_dir.as_deref().filter(|_| !reg.gone)?;
    Some((private, making::cut_short(&reg.dir, private)?))
}

/// What an entry's changes say of one checkout: where it stood after them,
/// and where before.
struct Said {
    name: String,
    dir: Option<PathBuf>,
    left: Option<On>,
    before: Option<On>,
    /// The commits that keep what it held where that goes, and where it comes.
    takes: Option<CommitId>,
    puts: Option<CommitId>,
}

fn commit(id: &str) -> Result<CommitId, VcsError> {
    CommitId::parse(id).or_failed("read a log entry")
}

/// Each checkout `changes` name, in their order.
fn said(changes: &[Change]) -> Result<Vec<Said>, VcsError> {
    let mut all: Vec<Said> = Vec::new();
    fn of<'a>(all: &'a mut Vec<Said>, name: &str, left: Option<On>) -> &'a mut Said {
        let at = all.iter().position(|s| s.name == name).unwrap_or_else(|| {
            all.push(Said {
                name: name.to_owned(),
                dir: None,
                before: left.clone(),
                left,
                takes: None,
                puts: None,
            });
            all.len() - 1
        });
        &mut all[at]
    }
    let mut kept = Vec::new();
    for change in changes {
        match change {
            Change::Checkout {
                checkout,
                dir,
                branch,
                old,
                new,
                ..
            } => {
                let on = |id: &Option<String>| -> Result<Option<On>, VcsError> {
                    let at = id.as_deref().map(commit).transpose()?;
                    Ok(at.map(|at| match branch {
                        Some(name) => On::Branch {
                            name: RawRefName::new(name),
                            tip: Some(at),
                        },
                        None => On::Detached { at },
                    }))
                };
                let one = of(&mut all, checkout, on(old)?);
                one.before = on(new)?;
                if let Some(dir) = dir {
                    one.dir = Some(PathBuf::from(dir));
                }
            }
            Change::WorkingCopy {
                checkout, old, new, ..
            } => kept.push((checkout, old.as_ref(), new.as_ref())),
            Change::EditsMoved {
                checkout,
                found,
                left,
                ..
            } => kept.push((checkout, Some(found), Some(left))),
            _ => {}
        }
    }
    for (checkout, old, new) in kept {
        let Some(one) = all.iter_mut().find(|s| s.name == *checkout) else {
            return Err(failed(
                "read a log entry",
                format!("it holds what {checkout} held, and moves no such checkout"),
            ));
        };
        if let Some(old) = old {
            one.takes = Some(commit(old)?);
        }
        if let Some(new) = new {
            one.puts = Some(commit(new)?);
        }
    }
    Ok(all)
}

/// The checkouts of one repo that go and that come.
#[derive(Default)]
struct Slots {
    leaving: Vec<Slot>,
    coming: Vec<Slot>,
    /// The names no survey of the repo is to look at.
    apart: Vec<String>,
    /// Each checkout that comes under another name than it had.
    renamed: Vec<(String, String)>,
    edits_left: Vec<EditsLeft>,
}

/// The entry an undo takes back, and the primary whose log has it.
#[derive(Clone, Copy)]
struct Undone<'a> {
    primary: &'a Path,
    entry: &'a str,
}

/// Whether the checkout `reg` may go, the repositories in it aside; or why it
/// cannot. Gives whether it holds any to judge.
fn may_go(
    repo: &str,
    reg: &Registered,
    said: &Said,
    judged: &Judged,
) -> Result<Result<bool, Obstacle>, VcsError> {
    let dir = reg.dir.clone();
    let in_repo = |why| {
        let repo = repo.to_owned();
        Ok(Err(Obstacle::InRepo { repo, why }))
    };
    if let Some((_, making)) = half_made(reg) {
        let paths = making::put_in(&dir)?;
        if !paths.is_empty() {
            return in_repo(Refused::NotFinished { dir, paths });
        }
        return match making.is_as_registered(&dir)? {
            true => Ok(Ok(false)),
            false => in_repo(Refused::CheckoutMoved { dir }),
        };
    }
    let git = gix_at(&dir)?;
    if stops::kind(git.git_dir()).is_some() {
        return in_repo(Refused::Stopped { dir });
    }
    let seen = checkout::read(&dir)?;
    let stands = match (&said.left, &seen.on) {
        (Some(On::Branch { name, .. }), On::Branch { name: here, .. }) => name == here,
        (Some(left), here) => left == here,
        (None, _) => true,
    };
    if !stands && !judged.unfinished() {
        return in_repo(Refused::CheckoutMoved { dir });
    }
    let as_kept = match &said.takes {
        Some(kept) => checkout::holds(&dir, kept)?,
        None => false,
    };
    if seen.reports_edits() && !as_kept {
        let paths = seen.reported().map(|edit| edit.path.clone()).collect();
        return in_repo(Refused::HoldsEdits { dir, paths });
    }
    // An undo that ended said what it takes away; this one is taken back unasked.
    if matches!(judged, Judged::Unfinished) {
        let paths = status::ignored(&git)?;
        if !paths.is_empty() {
            return in_repo(Refused::NotFinished { dir, paths });
        }
    }
    Ok(Ok(true))
}

/// Judge what the repositories in the checkouts `leaving` hold, all of them
/// listed first: one may be the only remote of another. Gives each checkout
/// what may go with it, or adds why it cannot go.
fn judge_nested(leaving: &mut [Slot], undone: Undone, obstacles: &mut Vec<Obstacle>) {
    use crate::sync::{Leaving, RemovalCause, RemovalRun, Removing, StoresRemoved};
    let views = crate::views::Views::new();
    let by = Removing {
        cause: RemovalCause::Undo {
            entry: undone.entry,
        },
        workspace: undone.primary,
        discard: None,
    };
    let nested = |e| Obstacle::Nested {
        why: format!("{e:#}"),
    };
    let whole = |slot: &&mut Slot| slot.is_whole;
    let judged: Vec<_> = {
        let mut listed = Vec::new();
        let mut unlisted = Vec::new();
        for slot in leaving.iter().filter(|slot| slot.is_whole) {
            let stores = StoresRemoved::Nested;
            match Leaving::standing(&JjVcs, &views, &slot.dir, stores, &slot.repo, by) {
                Ok(one) => listed.push(one),
                Err(e) => unlisted.push(nested(e)),
            }
        }
        if !unlisted.is_empty() {
            obstacles.extend(unlisted);
            return;
        }
        let beside = leaving.iter().filter(|slot| !slot.is_whole);
        let beside: Vec<PathBuf> = beside
            .flat_map(|slot| {
                let kept_for_it = slot.common_dir.join("worktrees").join(&slot.name);
                [slot.dir.clone(), kept_for_it]
            })
            .collect();
        let beside: Vec<&Path> = beside.iter().map(PathBuf::as_path).collect();
        let run = RemovalRun::of(listed, &beside);
        let judged = run.judged(&views, by);
        judged.collect()
    };
    for (slot, judged) in leaving.iter_mut().filter(whole).zip(judged) {
        match judged {
            Ok(let_go) => slot.let_go = let_go,
            Err(e) => obstacles.push(nested(e)),
        }
    }
}

/// Where the checkout `reg` stands, or stood where it is gone.
fn stood(git: &gix::Repository, reg: &Registered) -> Result<Option<On>, VcsError> {
    Ok(match (&reg.holds, &reg.at) {
        (Some(name), _) => Some(On::Branch {
            name: name.clone(),
            tip: head::tip(git, &format!("{HEADS}{name}"))?,
        }),
        (None, Some(at)) => Some(On::Detached { at: at.clone() }),
        (None, None) => None,
    })
}

fn is_empty_or_absent(dir: &Path) -> bool {
    std::fs::read_dir(dir).map_or(true, |mut entries| entries.next().is_none())
        && !dir.is_file()
        && !dir.is_symlink()
}

/// Whether a kill came between the making of the checkout at `dir`, which
/// stands whole, and the writing of the edits it held.
fn lacks_what_it_held(dir: &Path, said: &Said, judged: &Judged) -> Result<bool, VcsError> {
    match &said.puts {
        Some(puts) if judged.unfinished() => Ok(!checkout::holds(dir, puts)?),
        _ => Ok(false),
    }
}

fn slots(
    repo: &str,
    common_dir: &Path,
    changes: &[Change],
    judged: &Judged,
    obstacles: &mut Vec<Obstacle>,
) -> Result<Slots, VcsError> {
    let git = gix_at(common_dir)?;
    let mut here = Vec::new();
    for reg in registered(&git)? {
        let private = reg.private_dir.as_ref().and_then(|p| p.file_name());
        let name = match reg.gone {
            true => private.map(|name| name.to_string_lossy().into_owned()),
            false => Some(checkout_name(&reg.dir)?),
        };
        here.extend(name.map(|name| (name, reg)));
    }
    let mut found = Slots::default();
    let slot = |name: &str, dir: &Path, on: &On, held: &Option<CommitId>| Slot {
        repo: repo.to_owned(),
        common_dir: common_dir.to_path_buf(),
        name: name.to_owned(),
        dir: dir.to_path_buf(),
        on: on.clone(),
        held: held.clone(),
        is_whole: false,
        let_go: Vec::new(),
    };
    let all = said(changes)?;
    for one in &all {
        let Some(dir) = &one.dir else { continue };
        let stands = here.iter().find(|(_, reg)| {
            CanonicalPath::of(&reg.dir) == CanonicalPath::of(dir) && (reg.gone || reg.dir.exists())
        });
        let named = stands.filter(|(name, _)| *name == one.name);
        match (&one.left, &one.before) {
            (None, None) if !judged.unfinished() => {}
            (_, None) => {
                let Some((name, reg)) = named else { continue };
                let Some(on) = stood(&git, reg)? else {
                    let what = format!("remove the checkout at {}", dir.display());
                    return Err(failed(what, "its HEAD names nothing"));
                };
                found.apart.push(name.clone());
                let mut leaves = slot(name, dir, &on, &one.takes);
                if !reg.gone {
                    match may_go(repo, reg, one, judged)? {
                        Ok(is_whole) => leaves.is_whole = is_whole,
                        Err(obstacle) => obstacles.push(obstacle),
                    }
                }
                found.leaving.push(leaves);
            }
            (_, Some(_)) => {
                let whole = named.filter(|(_, reg)| !reg.gone && !is_half_made(reg));
                if let Some((name, _)) = whole {
                    if lacks_what_it_held(dir, one, judged)? {
                        found.apart.push(name.clone());
                    }
                    continue;
                }
                match stands {
                    // What a kill left of it goes first.
                    Some((name, reg)) if reg.gone || is_half_made(reg) => {
                        let is_new = !judged.unfinished() && !reg.gone;
                        if is_new && !making::put_in(&reg.dir)?.is_empty() {
                            let dir = dir.clone();
                            obstacles.push(Obstacle::DirTaken { dir });
                        }
                        found.apart.push(name.clone());
                    }
                    _ if !is_empty_or_absent(dir) => {
                        let dir = dir.clone();
                        obstacles.push(Obstacle::DirTaken { dir });
                    }
                    _ => {}
                }
            }
        }
    }
    let leaving = found.apart.clone();
    let mut coming: Vec<String> = Vec::new();
    for one in &all {
        let (Some(dir), Some(on)) = (&one.dir, &one.before) else {
            continue;
        };
        let stands = here.iter().any(|(name, reg)| {
            *name == one.name
                && !reg.gone
                && !is_half_made(reg)
                && CanonicalPath::of(&reg.dir) == CanonicalPath::of(dir)
        });
        if stands {
            if lacks_what_it_held(dir, one, judged)? {
                coming.push(one.name.clone());
                found.coming.push(slot(&one.name, dir, on, &one.puts));
            }
            if let (Some(kept), false) = (&one.puts, judged.unfinished()) {
                if !checkout::holds(dir, kept)? {
                    found.edits_left.push(EditsLeft {
                        repo: repo.to_owned(),
                        dir: dir.clone(),
                        restore_point: super::restore_point_of(&git, kept)?,
                        kept: kept.clone(),
                    });
                }
            }
            continue;
        }
        if let Some(at) = on.commit() {
            let files = index::entries_of(&git, at)?;
            let none = index::Entries::new();
            long_paths::refuse_move_beyond_git(common_dir, dir, &none, &files)?;
        }
        let name = name_for(common_dir, dir, &leaving, &coming);
        if name != one.name {
            if matches!(judged, Judged::Itself) {
                obstacles.push(Obstacle::InRepo {
                    repo: repo.to_owned(),
                    why: Refused::CheckoutRemade {
                        name: one.name.clone(),
                    },
                });
            }
            found.renamed.push((one.name.clone(), name.clone()));
        }
        coming.push(name.clone());
        found.apart.push(name.clone());
        found.coming.push(slot(&name, dir, on, &one.puts));
    }
    Ok(found)
}

fn rename(change: &mut Change, renamed: &[(String, String)]) {
    if let Change::Checkout { checkout, .. }
    | Change::WorkingCopy { checkout, .. }
    | Change::EditsMoved { checkout, .. } = change
    {
        if let Some((_, new)) = renamed.iter().find(|(old, _)| old == checkout) {
            checkout.clone_from(new);
        }
    }
}

/// The repos `changes` are of, in their order.
fn repos_in(changes: &[Change]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for repo in changes.iter().filter_map(Change::repo) {
        if !found.iter().any(|known| known == repo) {
            found.push(repo.to_owned());
        }
    }
    found
}

/// The branches the checkouts of `repo` in `workspace` are on, or were when
/// the entry removed them.
fn own_refs(
    git: &gix::Repository,
    repo: &str,
    workspace: &Path,
    changes: &[Change],
) -> Result<Vec<String>, VcsError> {
    let own = CanonicalPath::of(&workspace.join(repo));
    let of = |branch: &str| format!("{HEADS}{branch}");
    let mut found: Vec<String> = registered(git)?
        .into_iter()
        .filter(|reg| CanonicalPath::of(&reg.dir) == own)
        .filter_map(|reg| reg.holds.map(|branch| of(branch.as_str())))
        .collect();
    for change in changes {
        if let Change::Checkout {
            dir: Some(dir),
            branch: Some(branch),
            ..
        } = change
        {
            if CanonicalPath::of(Path::new(dir)) == own {
                found.push(of(branch));
            }
        }
    }
    Ok(found)
}

/// What takes back `changes`, the inverse of the entry `of`, newest first; or
/// all that keeps it from being done. Nothing is changed, and what an undo that
/// `is_made` needs of commits is written.
pub(super) fn plan(
    primary: &Path,
    of: &str,
    changes: &[Change],
    judged: &Judged,
    is_made: bool,
) -> anyhow::Result<Result<Plan, Vec<Obstacle>>> {
    let (mut plan, mut obstacles) = (Plan::default(), Vec::new());
    let undone = Undone { primary, entry: of };
    let mut moved_dirs = Vec::new();
    for repo in repos_in(changes) {
        let Ok(common_dir) = store_of(primary, &repo) else {
            obstacles.push(Obstacle::RepoGone { repo });
            continue;
        };
        if matches!(judged, Judged::Ended { .. }) && !log_ref::keeps(&common_dir, of)? {
            obstacles.push(Obstacle::RepoLeft { repo });
            continue;
        }
        let mut own = changes.to_vec();
        own.retain(|c| c.repo() == Some(&repo));
        let slots = slots(&repo, &common_dir, &own, judged, &mut obstacles)?;
        for (old, new) in &slots.renamed {
            let kept = common_dir.join("worktrees");
            moved_dirs.push((kept.join(old), kept.join(new)));
        }
        let own_refs = match judged {
            Judged::Ended { workspace, .. } => {
                own_refs(&gix_at(&common_dir)?, &repo, workspace, &own)?
            }
            _ => Vec::new(),
        };
        let mut upstream = Vec::new();
        if let Judged::Ended { seen, .. } = judged {
            for seen in seen.iter().filter(|seen| seen.repo == repo) {
                for (remote, at) in &seen.upstream {
                    upstream.push((remote.clone(), commit(at)?));
                }
            }
        }
        own.iter_mut().for_each(|c| rename(c, &slots.renamed));
        let mut rewritten = own.clone();
        rewritten.retain(|c| matches!(c, Change::Rewritten { .. }));
        own.retain(|c| !matches!(c, Change::WorkingCopy { .. }));
        let store = crate::jj::store::open(&common_dir)?;
        let undo = Undo {
            of,
            changes: &own,
            unfinished: judged.unfinished(),
            apart: &slots.apart,
            own: &own_refs,
            published: match judged {
                Judged::Ended { fetched: false, .. } => Published::RefusesBut(&own_refs),
                _ => Published::Moves,
            },
            upstream: &upstream,
        };
        match revert::survey(store.as_ref(), undo) {
            Ok(survey) => plan.repos.push(RepoPlan {
                name: repo.clone(),
                changes: survey.changes.clone(),
                prepared: is_made.then(|| survey.prepare()).transpose()?,
                rewritten,
            }),
            Err(NotReverted::Refused(why)) => {
                let left = why.into_iter().filter(|w| *w != Refused::AlreadyUndone);
                obstacles.extend(left.map(|why| Obstacle::InRepo {
                    repo: repo.clone(),
                    why,
                }));
            }
            Err(NotReverted::Failed(e)) => return Err(e.into()),
        }
        plan.leaving.extend(slots.leaving);
        plan.coming.extend(slots.coming);
        plan.edits_left.extend(slots.edits_left);
    }
    judge_nested(&mut plan.leaving, undone, &mut obstacles);
    plan.files = files::plan(
        primary,
        changes,
        &moved_dirs,
        judged.unfinished(),
        &mut obstacles,
    )?;
    Ok(match obstacles.is_empty() {
        true => Ok(plan),
        false => Err(obstacles),
    })
}

/// What takes back `of`, which has ended, or all that keeps it from being
/// done.
pub(crate) fn ended(
    primary: &Path,
    of: &Entry,
    is_made: bool,
) -> anyhow::Result<Result<Plan, Vec<Obstacle>>> {
    let judged = Judged::Ended {
        workspace: PathBuf::from(&of.who.workspace),
        fetched: matches!(of.verb.as_str(), "pull" | "update"),
        seen: of.seen.clone(),
    };
    plan(primary, &of.head.id, &of.inverse(), &judged, is_made)
}
