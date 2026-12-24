//! What an entry changed taken back in every repo and file it changed, as an
//! entry of its own. All of it is planned from where things stand, then
//! written into the log, then made; a plan that is made is made whole or
//! taken back.

mod by_hand;
mod files;
mod plan;
mod told;

use super::log_ref;
pub(crate) use super::recording::{discard_unreadable, settle_killed};
use super::revert::Prepared;
use super::store::registered;
use super::{failed, gix_at, recording, write, JjVcs, OrFailed};
use crate::oplog::entry::{inverse, Entry, How, State, Who};
use crate::oplog::running;
use crate::oplog::{Change, Log, New, Writing};
use crate::vcs::{
    Birth, CheckoutFiles, CommitId, FoundBranch, On, RegistrationRepair, ResolvedRevisionId,
    VcsError,
};
pub(crate) use by_hand::by_hand;
use files::FileGoes;
use plan::plan;
use plan::Judged;
pub(crate) use plan::{ended, Obstacle, Plan};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// A checkout an undo removes, or makes again.
#[derive(Debug, Clone)]
pub(super) struct Slot {
    pub(super) repo: String,
    pub(super) common_dir: PathBuf,
    pub(super) name: String,
    pub(super) dir: PathBuf,
    pub(super) on: On,
    /// The commit all its files and its index are kept as, where they are not
    /// what `on` has.
    pub(super) held: Option<CommitId>,
}

impl Slot {
    /// That it goes, or comes, as the log says it.
    fn said(&self, comes: bool) -> Vec<Change> {
        let sides = |there: Option<String>| match comes {
            true => (None, there),
            false => (there, None),
        };
        let (old, new) = sides(self.on.commit().map(CommitId::to_string));
        let mut all = vec![Change::Checkout {
            repo: self.repo.clone(),
            checkout: self.name.clone(),
            dir: Some(self.dir.display().to_string()),
            branch: self.on.branch().map(ToString::to_string),
            old,
            new,
        }];
        if let Some(held) = &self.held {
            let (old, new) = sides(Some(held.to_string()));
            let at = if comes { 1 } else { 0 };
            all.insert(
                at,
                Change::WorkingCopy {
                    repo: self.repo.clone(),
                    checkout: self.name.clone(),
                    old,
                    new,
                },
            );
        }
        all
    }

    fn is_there(&self) -> bool {
        crate::git::store_path_in(&self.dir).exists()
    }

    /// Drop what a kill left of a checkout being made or removed here.
    fn clear(&self) -> Result<(), VcsError> {
        let git = gix_at(&self.common_dir)?;
        let here = registered(&git)?.into_iter().find(|r| r.dir == self.dir);
        let Some(here) = here.filter(|r| r.gone || plan::is_half_made(r)) else {
            return Ok(());
        };
        if !here.gone {
            crate::trash::move_out_and_delete(&self.dir).or_failed("remove a checkout")?;
        }
        let store = super::store::open(&self.common_dir)?;
        let linked = store
            .linked()
            .ok_or_else(|| failed("remove a checkout", "the store has none"))?;
        let checkout = &self.dir;
        linked
            .repair_registrations(RegistrationRepair::DropGone { checkout })
            .map(drop)
    }

    fn remove(&self) -> Result<(), VcsError> {
        self.clear()?;
        if !self.is_there() {
            return Ok(());
        }
        let store = super::store::open(&self.common_dir)?;
        let linked = store
            .linked()
            .ok_or_else(|| failed("remove a checkout", "the store has none"))?;
        let checkout = super::checkout::open(&self.dir)?;
        let seen = super::checkout::read(&self.dir)?;
        linked.remove_checkout(checkout, &seen, None).map(drop)
    }

    fn make(&self) -> Result<(), VcsError> {
        self.clear()?;
        if !self.is_there() {
            let store = super::store::open(&self.common_dir)?;
            let linked = store
                .linked()
                .ok_or_else(|| failed("make a checkout", "the store takes none"))?;
            let at = self.on.commit().cloned();
            let at = ResolvedRevisionId::from(
                at.ok_or_else(|| failed("make a checkout", "it stood on no commit"))?,
            );
            let found = self.on.branch().map(|branch| {
                FoundBranch::existing(self.common_dir.clone(), branch.clone(), at.clone())
            });
            let birth = match &found {
                Some(found) => Birth::OnBranch(found),
                None => Birth::Detached(&at),
            };
            linked.create_checkout(&self.dir, birth, CheckoutFiles::Written, None)?;
            let known_as = super::revert::checkout_name(&self.dir)?;
            if known_as != self.name {
                let why = format!("git knows it as {known_as}, and not as {}", self.name);
                return Err(failed("make a checkout", why));
            }
        }
        match &self.held {
            Some(held) => super::checkout::put_whole_back(&self.dir, held),
            None => Ok(()),
        }
    }
}

/// One part of an undo: whole, or not made at all but by a kill.
enum Part {
    Leaves(Slot),
    Store(String, Box<Prepared>),
    Comes(Slot),
    File(FileGoes),
}

struct Step {
    part: Part,
    changes: Vec<Change>,
}

/// Why a step failed, and whether it may have written anything before.
struct StepFailed {
    error: anyhow::Error,
    may_have_written: bool,
}

impl Step {
    fn make(self, by: &str) -> Result<(), StepFailed> {
        let may_have_written = |error: anyhow::Error| StepFailed {
            error,
            may_have_written: true,
        };
        match self.part {
            Part::Leaves(slot) => slot.remove().map_err(|e| may_have_written(e.into()))?,
            Part::Store(repo, prepared) => {
                let brought = prepared.brought();
                let mut wrote = false;
                prepared
                    .make_noting(by, &mut wrote)
                    .map_err(|e| StepFailed {
                        error: failed(format!("take back {repo}"), e).into(),
                        may_have_written: wrote,
                    })?;
                brought.iter().for_each(|dir| hold_role(dir));
            }
            Part::Comes(slot) => {
                slot.make().map_err(|e| may_have_written(e.into()))?;
                hold_role(&slot.dir);
            }
            Part::File(file) => file.make().map_err(|e| may_have_written(e.into()))?,
        }
        crate::test_pause::point("undo-part-made");
        Ok(())
    }
}

/// Take the write bits off the files of a member whose role asks that, which
/// were just written with them.
fn hold_role(dir: &Path) {
    if !crate::settle::Listing::of(dir).is_reference() {
        return;
    }
    if let Err(e) = crate::settle::settle(&JjVcs, dir, crate::manifest::Role::Reference) {
        eprintln!("rwv: {}: {e:#}", dir.display());
    }
}

impl Plan {
    /// Make each commit the plan needs, and say its changes in the order they
    /// are made.
    fn steps(self) -> Result<Vec<Step>, VcsError> {
        let mut steps = Vec::new();
        for slot in self.leaving {
            let changes = slot.said(false);
            let part = Part::Leaves(slot);
            steps.push(Step { part, changes });
        }
        for repo in self.repos {
            let Some(prepared) = repo.prepared else {
                return Err(failed("undo", "the plan was made only to be told"));
            };
            let mut changes = repo.rewritten;
            changes.extend(prepared.said(&repo.name)?);
            let part = Part::Store(repo.name, Box::new(prepared));
            steps.push(Step { part, changes });
        }
        for slot in self.coming {
            let changes = slot.said(true);
            let part = Part::Comes(slot);
            steps.push(Step { part, changes });
        }
        for file in self.files {
            let changes = vec![file.said()];
            let part = Part::File(file);
            steps.push(Step { part, changes });
        }
        Ok(steps)
    }
}

/// Make `steps`, which are in `entry` already. The changes of those begun are
/// given with what stopped them.
fn run(
    primary: &Path,
    entry: &Entry,
    steps: Vec<Step>,
) -> Result<(), (anyhow::Error, Vec<Change>)> {
    running::settling(primary, entry, || {
        let mut begun = Vec::new();
        for step in steps {
            let before = begun.len();
            begun.extend(step.changes.iter().cloned());
            if let Err(failed) = step.make(&entry.head.id) {
                if !failed.may_have_written {
                    begun.truncate(before);
                }
                return Err((failed.error, begun));
            }
        }
        Ok(())
    })
}

/// Every change of `steps`, held by each repo it is of before one is made.
fn hold_parts(primary: &Path, entry: &Entry) -> Result<(), VcsError> {
    for repo in recording::repos_of(&entry.changes()) {
        log_ref::hold_part(&recording::store_of(primary, &repo)?, entry, &repo)?;
    }
    Ok(())
}

/// The workspace the checkout at `dir` of the store called `repo` is in.
fn weave_of(repo: &str, dir: &Path) -> Option<PathBuf> {
    let depth = Path::new(repo).components().count();
    dir.ancestors().nth(depth).map(Path::to_path_buf)
}

/// Each workspace a checkout stands in that `changes` move.
fn weaves_of(primary: &Path, changes: &[Change]) -> Result<Vec<String>, VcsError> {
    let mut found = Vec::new();
    for change in changes {
        let Change::Checkout {
            repo,
            checkout,
            dir,
            ..
        } = change
        else {
            continue;
        };
        let dir = match dir {
            Some(dir) => Some(PathBuf::from(dir)),
            None => {
                let git = gix_at(&recording::store_of(primary, repo)?)?;
                recording::checkout_called(&git, checkout)?
            }
        };
        if let Some(weave) = dir.and_then(|dir| weave_of(repo, &dir)) {
            found.push(running::spelled(&weave));
        }
    }
    Ok(found)
}

fn begin(
    primary: &Path,
    verb: (&str, Vec<String>),
    who: Who,
    of: &Entry,
    steps: &[Step],
) -> anyhow::Result<Writing> {
    let mut workspaces = vec![who.workspace.clone()];
    let changes: Vec<_> = steps.iter().flat_map(|s| s.changes.clone()).collect();
    let moves_in = weaves_of(primary, &changes)?;
    let of_entry = std::iter::once(&of.who.workspace).chain(&of.head.workspaces);
    for workspace in of_entry.chain(&moves_in) {
        if !workspaces.contains(workspace) {
            workspaces.push(workspace.clone());
        }
    }
    let new = New {
        verb: verb.0.to_owned(),
        args: verb.1,
        who,
        workspaces,
        takes_back: Some(of.head.id.clone()),
        seen: Vec::new(),
    };
    let writing = Log::in_primary(primary).begin_planned(new, changes)?;
    if let Err(e) = hold_parts(primary, writing.entry()) {
        writing.withdraw()?;
        return Err(e.into());
    }
    write::step("undo-logged", primary)?;
    Ok(writing)
}

fn end(primary: &Path, writing: &mut Writing) -> anyhow::Result<Entry> {
    writing.wrote_round()?;
    crate::test_pause::point("undo-ended");
    recording::close(primary, writing.entry())?;
    Ok(writing.entry().clone())
}

/// The log or the repos changed between an undo's plan and its entry, so that
/// the plan no longer says what taking the entry back is. Nothing was written.
#[derive(Debug)]
pub(crate) struct Stale;

impl std::fmt::Display for Stale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "the log or a repo changed under this undo each time it was planned. Nothing was \
             changed; run it again",
        )
    }
}

impl std::error::Error for Stale {}

/// Whether, with the undo's own entry in the log, `of` still stands as it did
/// when `said` was said of it: ended and not taken back by an entry that
/// ended, and planning it again says the same.
fn plan_stands(primary: &Path, of: &Entry, said: &str) -> anyhow::Result<bool> {
    let states = Log::in_primary(primary).states()?;
    if states.get(&of.head.id) != Some(&State::Ended) {
        return Ok(false);
    }
    Ok(matches!(ended(primary, of, false)?, Ok(again) if again.said() == said))
}

/// Do what `plan` says, in an entry that takes `of` back.
pub(crate) fn undo(
    primary: &Path,
    of: &Entry,
    plan: Plan,
    args: Vec<String>,
    who: Who,
) -> anyhow::Result<Entry> {
    let said = plan.said();
    let steps = plan.steps()?;
    write::step("undo-planned", primary)?;
    let mut writing = begin(primary, ("undo", args), who, of, &steps)?;
    if !plan_stands(primary, of, &said)? {
        writing.withdraw()?;
        return Err(Stale.into());
    }
    match run(primary, writing.entry(), steps) {
        Ok(()) => end(primary, &mut writing),
        Err((failed, begun)) => {
            let undo = writing.entry().clone();
            match take_back(primary, &undo, &begun) {
                Ok(()) => Err(crate::refusal::refusing(
                    crate::refusal::RefusalKind::UndoFailed,
                    failed.context(format!(
                        "log entry {} is not undone, and all is as it was before",
                        of.head.id
                    )),
                )),
                Err(e) => Err(running::not_settled(
                    &undo,
                    format!("it failed ({failed:#}), and {e:#}"),
                )),
            }
        }
    }
}

/// Take back `changes`, which `entry` holds and may have made, and with that
/// the whole of `entry`.
pub(super) fn take_back(primary: &Path, entry: &Entry, changes: &[Change]) -> anyhow::Result<()> {
    let back = inverse(changes);
    let plan =
        plan(primary, &entry.head.id, &back, &Judged::Unfinished, true)?.map_err(plan::all)?;
    plan.left_to_others()
        .iter()
        .for_each(|line| eprintln!("rwv: {line}"));
    let steps = plan.steps()?;
    let who = Who::this_process(&entry.head.workspaces[0]);
    let mut by = begin(primary, ("abort", Vec::new()), who, entry, &steps)?;
    run(primary, by.entry(), steps).map_err(|(e, _)| e)?;
    end(primary, &mut by).map(drop)
}

/// Whether each thing `entry` changed was, when it ended, as it was before.
pub(crate) fn changes_nothing(entry: &Entry) -> bool {
    recording::cancel_out(&entry.changes())
}

/// Whether `entry` moved a checkout below `workspace`, or a branch one of them
/// is on.
pub(crate) fn touches(entry: &Entry, workspace: &Path) -> bool {
    let branch_here = |repo: &str| {
        let on = super::present::head::on(&gix_at(&workspace.join(repo)).ok()?).ok()?;
        on.branch()
            .map(|b| format!("{}{b}", super::present::head::HEADS))
    };
    entry.changes().iter().any(|change| match change {
        Change::Ref { repo, name, .. } => branch_here(repo).as_ref() == Some(name),
        _ => false,
    })
}

/// The working copy an abort took away at a stop.
pub(crate) struct KeptAtAStop {
    pub(crate) repo: String,
    pub(crate) weave: PathBuf,
    pub(crate) commit: CommitId,
    pub(crate) restore_point: Option<String>,
}

pub(crate) fn kept_by(primary: &Path, abort: &Entry) -> anyhow::Result<Vec<KeptAtAStop>> {
    let mut found = Vec::new();
    for change in abort.changes() {
        let Change::WorkingCopy {
            repo,
            checkout,
            old: Some(commit),
            new: None,
        } = change
        else {
            continue;
        };
        let commit = CommitId::parse(&commit).or_failed("read a log entry")?;
        let git = gix_at(&recording::store_of(primary, &repo)?)?;
        let root = crate::git::shared::RwvRef::Backup.prefix();
        let points = super::records::own_refs(&git, &root)?;
        let point = points.into_iter().find(|(_, tip)| *tip == commit);
        let dir = recording::checkout_called(&git, &checkout)?;
        let weave = dir.as_deref().and_then(|dir| weave_of(&repo, dir));
        found.push(KeptAtAStop {
            weave: weave.unwrap_or_else(|| primary.to_path_buf()),
            restore_point: point.map(|(name, _)| name[root.len()..].to_owned()),
            repo,
            commit,
        });
    }
    Ok(found)
}

/// The log entry a landing that `entry` holds brings back what it took out,
/// with the landing it took back.
pub(super) fn brought_back(
    primary: &Path,
    entry: &Entry,
) -> anyhow::Result<Option<(String, Entry)>> {
    let log = Log::in_primary(primary);
    let states = log.states()?;
    let landed = landed(primary, &entry.changes())?;
    let (mut entries, _) = log.entries()?;
    entries.reverse();
    for taken in entries.into_iter().filter(|e| e.verb == "land") {
        let Some(State::TakenBack { by }) = states.get(&taken.head.id) else {
            continue;
        };
        let was = landed_ends(&taken.changes());
        if was.iter().any(|commit| landed.contains(commit)) {
            return Ok(Some((by.clone(), taken)));
        }
    }
    Ok(None)
}

/// Each commit a branch was left at, and each a rewrite went from.
fn landed_ends(changes: &[Change]) -> BTreeSet<(String, String)> {
    let mut found = BTreeSet::new();
    for change in changes {
        match change {
            Change::Ref {
                repo,
                new: Some(new),
                ..
            } => {
                found.insert((repo.clone(), new.clone()));
            }
            Change::Rewritten { repo, commits } => {
                let originals = commits.iter().filter_map(|r| r.original.clone());
                found.extend(originals.map(|commit| (repo.clone(), commit)));
            }
            _ => {}
        }
    }
    found
}

/// Each commit the refs `changes` move came to hold, and each a rewrite went
/// from.
fn landed(primary: &Path, changes: &[Change]) -> Result<BTreeSet<(String, String)>, VcsError> {
    let mut found = landed_ends(changes);
    for change in changes {
        let Change::Ref {
            repo,
            old: Some(old),
            new: Some(new),
            ..
        } = change
        else {
            continue;
        };
        let git = gix_at(&recording::store_of(primary, repo)?)?;
        let parse = |id: &str| CommitId::parse(id).or_failed("read a log entry");
        let (old, new) = (Some(parse(old)?), Some(parse(new)?));
        for commit in super::revert::between(&git, &new, &old)? {
            found.insert((repo.clone(), commit.to_string()));
        }
    }
    Ok(found)
}

/// An entry a killed verb left, which the next one that writes settles.
pub(crate) fn waits_to_be_settled(primary: &Path) -> anyhow::Result<Option<Entry>> {
    let left = recording::left_open(&Log::in_primary(primary))?;
    Ok(left.into_iter().find(|(_, has_op)| !has_op).map(|(e, _)| e))
}

/// What became of a verb a kill cut short.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Settled {
    Finished,
    TakenBack,
    /// Nothing says what it still meant to do.
    Stands,
}

impl std::fmt::Display for Settled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Finished => "it is finished now",
            Self::TakenBack => "what it did is taken back now",
            Self::Stands => "what it had done stands",
        })
    }
}

/// Whether `entry` says all it was to do.
pub(super) fn is_planned(entry: &Entry) -> bool {
    let next = entry.rounds.get(entry.written);
    next.is_some_and(|round| round.how == How::Planned)
}

/// Finish the planned entry of `writing`, or, where something stands in the
/// way of that, take it back.
pub(super) fn finish(primary: &Path, writing: &mut Writing) -> anyhow::Result<Settled> {
    let entry = writing.entry().clone();
    let changes = entry.changes();
    let of = entry.head.takes_back.as_ref().unwrap_or(&entry.head.id);
    if let Ok(plan) = plan(primary, of, &changes, &Judged::Itself, true)? {
        if !plan.left_to_others().is_empty() {
            take_back(primary, &entry, &changes)?;
            return Ok(Settled::TakenBack);
        }
        hold_parts(primary, &entry)?;
        if run(primary, &entry, plan.steps()?).is_ok() {
            end(primary, writing)?;
            return Ok(Settled::Finished);
        }
    }
    take_back(primary, &entry, &changes)?;
    Ok(Settled::TakenBack)
}

/// Go on with what a killed `by`, which recorded its changes one by one, was
/// taking back of `of`.
pub(super) fn go_on_taking_back(primary: &Path, by: &Entry, of: &Entry) -> anyhow::Result<()> {
    let steps = plan(
        primary,
        &of.head.id,
        &of.inverse(),
        &Judged::Unfinished,
        true,
    )?
    .map_err(plan::all)?
    .steps()?;
    run(primary, by, steps).map_err(|(e, _)| e)
}
