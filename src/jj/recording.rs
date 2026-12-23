//! What a write to a store changes, said to the running verb's log entry
//! before it is made, and what a killed verb left settled from its entry.

use super::capture::{self, Replays};
use super::change::{Stand, Stop, StoreChange};
use super::engine::home_of;
use super::present::head::{self, RefMove, HEADS};
use super::revert::{self, checkout_name, NotReverted, Refused, Undo};
use super::store::registered;
use super::{failed, gix_at, oid, pending, JjVcs, OrFailed};
use crate::git::shared::RWV_REF_ROOT;
use crate::oplog::entry::{inverse, Bytes, Ends, Entry, OpenEntry, Rewrite, Seen, Who};
use crate::oplog::running::{self, Goes, Verb};
use crate::oplog::{Change, Log, New, Writing};
use crate::path_spelling::CanonicalPath;
use crate::vcs::{CommitId, On, ProjectStore as _, RawRefName, VcsError};
use crate::workspace::WorkspaceContext;
use anyhow::Context as _;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const RECORD: &str = "record a change in the log";

/// What an entry calls the store at `common_dir`: where it stands below the
/// primary, or its whole path outside it.
fn repo_name(primary: &Path, common_dir: &Path) -> Result<String, VcsError> {
    let home = home_of(&gix_at(common_dir)?).unwrap_or_else(|_| common_dir.to_path_buf());
    let home = CanonicalPath::of(&home);
    let primary = CanonicalPath::of(primary);
    Ok(match home.as_path().strip_prefix(primary.as_path()) {
        Ok(below) => {
            let parts = below.components().map(|c| c.as_os_str().to_string_lossy());
            parts.collect::<Vec<_>>().join("/")
        }
        Err(_) => home.as_path().display().to_string(),
    })
}

/// What the running verb's entry calls the store at `common_dir`.
fn named(common_dir: &Path) -> Result<String, VcsError> {
    match running::primary() {
        Some(primary) => repo_name(&primary, common_dir),
        None => Ok(common_dir.display().to_string()),
    }
}

fn text(id: &Option<CommitId>) -> Option<String> {
    id.as_ref().map(CommitId::to_string)
}

fn records_ref() -> String {
    format!("{HEADS}{}", JjVcs.records_branch())
}

/// Each branch's record in the records commit `at`, by the branch.
fn records_at(
    git: &gix::Repository,
    at: Option<&CommitId>,
) -> Result<BTreeMap<String, String>, VcsError> {
    let mut found = BTreeMap::new();
    let Some(at) = at else {
        return Ok(found);
    };
    let commit = git.find_commit(oid(at)).or_failed(RECORD)?;
    let tree = commit.tree().or_failed(RECORD)?;
    for entry in tree.iter() {
        let entry = entry.or_failed(RECORD)?;
        let Some(branch) = crate::records::entry_name(&entry.filename().to_string()) else {
            continue;
        };
        let held = entry.object().or_failed(RECORD)?;
        found.insert(branch, String::from_utf8_lossy(&held.data).into_owned());
    }
    Ok(found)
}

fn moved(repo: &str, git: &gix::Repository, m: &RefMove) -> Result<Vec<Change>, VcsError> {
    if m.from == m.to || m.name.starts_with(&format!("{RWV_REF_ROOT}/")) {
        return Ok(Vec::new());
    }
    if m.name != records_ref() {
        return Ok(vec![Change::Ref {
            repo: repo.to_owned(),
            name: m.name.clone(),
            old: text(&m.from),
            new: text(&m.to),
        }]);
    }
    let (was, now) = (
        records_at(git, m.from.as_ref())?,
        records_at(git, m.to.as_ref())?,
    );
    let branches: BTreeSet<_> = was.keys().chain(now.keys()).collect();
    let differs = branches.into_iter().filter(|b| was.get(*b) != now.get(*b));
    Ok(differs
        .map(|branch| Change::BranchRecord {
            repo: repo.to_owned(),
            branch: branch.clone(),
            old: was.get(branch).cloned(),
            new: now.get(branch).cloned(),
        })
        .collect())
}

/// A checkout that goes from one stand to another. One that changes branches
/// is two changes: off the one, and onto the other.
fn stood(repo: &str, checkout: &str, from: &Stand, to: &Stand) -> Vec<Change> {
    let change = |on: &Stand, old: Option<String>, new: Option<String>| Change::Checkout {
        repo: repo.to_owned(),
        checkout: checkout.to_owned(),
        branch: on.branch.as_ref().map(ToString::to_string),
        old,
        new,
    };
    let (was, now) = (text(&from.at), text(&to.at));
    let mut all = match from.branch == to.branch {
        true => vec![change(to, was, now)],
        false => vec![change(from, was, None), change(to, None, now)],
    };
    all.retain(|c| !matches!(c, Change::Checkout { old, new, .. } if old == new));
    all
}

/// Say that `changes` of the store at `common_dir` are about to be made, and
/// have the store keep its part of the entry.
fn say(common_dir: &Path, repo: &str, changes: Vec<Change>) -> Result<Option<Entry>, VcsError> {
    let entry = running::record(changes.clone()).or_failed(RECORD)?;
    if let Some(entry) = &entry {
        or_unsaid(&changes, capture::hold_part(common_dir, entry, repo))?;
    }
    Ok(entry)
}

/// `held`, with `changes`, which are not made where it failed, said to be
/// taken back.
fn or_unsaid(changes: &[Change], held: Result<(), VcsError>) -> Result<(), VcsError> {
    if held.is_err() {
        running::record(inverse(changes)).or_failed(RECORD)?;
    }
    held
}

/// How many changes of the store at `common_dir` the entry holds.
pub(super) fn so_far(common_dir: &Path) -> Result<usize, VcsError> {
    let (Some(primary), Some(entry)) = (running::primary(), running::entry()) else {
        return Ok(0);
    };
    Ok(of_repo(&entry, &repo_name(&primary, common_dir)?).len())
}

fn of_repo(entry: &Entry, repo: &str) -> Vec<Change> {
    let mut own = entry.changes();
    own.retain(|c| c.repo() == Some(repo));
    own
}

/// Say of what was recorded of the store after its first `kept` changes that
/// it is taken back.
pub(super) fn take_back(common_dir: &Path, kept: usize) -> Result<(), VcsError> {
    let (Some(primary), Some(entry)) = (running::primary(), running::entry()) else {
        return Ok(());
    };
    let repo = repo_name(&primary, common_dir)?;
    let made = of_repo(&entry, &repo);
    let back = inverse(&made[kept.min(made.len())..]);
    match running::record(back).or_failed(RECORD)? {
        Some(entry) => capture::hold_part(common_dir, &entry, &repo),
        None => Ok(()),
    }
}

/// Say that `change` is about to be made to the store at `common_dir`.
pub(super) fn change(common_dir: &Path, change: &StoreChange) -> Result<(), VcsError> {
    if change.unlogged {
        return Ok(());
    }
    let git = gix_at(common_dir)?;
    let repo = named(common_dir)?;
    let mut changes = Vec::new();
    let known: Vec<Rewrite> = running::entry()
        .map(|entry| of_repo(&entry, &repo))
        .unwrap_or_default()
        .into_iter()
        .flat_map(|c| match c {
            Change::Rewritten { commits, .. } => commits,
            _ => Vec::new(),
        })
        .collect();
    let mut commits: Vec<Rewrite> = change
        .copies
        .iter()
        .map(|(was, now)| Rewrite {
            original: Some(was.to_string()),
            copy: text(now),
        })
        .collect();
    commits.retain(|rewrite| !known.contains(rewrite));
    if !commits.is_empty() {
        changes.push(Change::Rewritten {
            repo: repo.clone(),
            commits,
        });
    }
    for m in &change.refs {
        changes.extend(moved(&repo, &git, m)?);
    }
    for c in &change.checkouts {
        let checkout = checkout_name(&c.dir)?;
        changes.extend(takes(&repo, &checkout, c.takes.as_ref()));
        changes.extend(stood(&repo, &checkout, &c.from, &c.to));
    }
    let entry = say(common_dir, &repo, changes.clone())?;
    if let (Some(entry), false) = (&entry, change.copies.is_empty()) {
        let branch = change.refs.iter().find_map(|m| {
            let name = m.name.strip_prefix(HEADS)?;
            Some((RawRefName::new(name), m.from.clone()?))
        });
        let mut replays = Replays::default();
        replays.add(branch.as_ref().map(|(b, was)| (b, was)), &change.copies);
        let told = capture::replayed(common_dir, &entry.head.id, &replays);
        or_unsaid(&changes, told)?;
    }
    for c in &change.checkouts {
        match c.stop {
            Stop::Begins => running::stop(&c.dir, true),
            Stop::Ends => running::stop(&c.dir, false),
            Stop::Stays => {}
        }
    }
    Ok(())
}

/// Say that HEAD of the checkout at `dir` is about to move, by itself.
pub(super) fn head_moves(dir: &Path, from: &On, to: &On) -> Result<(), VcsError> {
    let git = gix_at(dir)?;
    let (from, to) = (Some(from), Some(to));
    checkout_changes(git.common_dir(), &checkout_name(dir)?, None, from, to)
}

/// That a checkout's files and index are about to go, kept as `commit`.
fn takes(repo: &str, checkout: &str, commit: Option<&CommitId>) -> Option<Change> {
    commit.map(|commit| Change::WorkingCopy {
        repo: repo.to_owned(),
        checkout: checkout.to_owned(),
        old: Some(commit.to_string()),
        new: None,
    })
}

fn checkout_changes(
    common_dir: &Path,
    checkout: &str,
    kept: Option<&CommitId>,
    from: Option<&On>,
    to: Option<&On>,
) -> Result<(), VcsError> {
    let repo = named(common_dir)?;
    let nowhere = |beside: Option<&On>| Stand {
        branch: beside.and_then(On::branch).cloned(),
        at: None,
        files: None,
        unfilled: false,
    };
    let (from, to) = (
        from.map_or_else(|| nowhere(to), Stand::of),
        to.map_or_else(|| nowhere(from), Stand::of),
    );
    let mut changes = stood(&repo, checkout, &from, &to);
    changes.splice(..0, takes(&repo, checkout, kept));
    say(common_dir, &repo, changes).map(drop)
}

/// Say that `git worktree add` is about to make a checkout at `dir`, detached
/// at `at`, and give the name git will know it by.
pub(super) fn makes_checkout(
    common_dir: &Path,
    dir: &Path,
    at: &CommitId,
) -> Result<String, VcsError> {
    let base = dir.file_name().unwrap_or_default().to_string_lossy();
    let taken = |name: &str| common_dir.join("worktrees").join(name).exists();
    let numbered = (1..).map(|n| format!("{base}{n}"));
    let name = std::iter::once(base.to_string())
        .chain(numbered)
        .find(|name| !taken(name))
        .expect("numbers do not run out");
    let there = On::Detached { at: at.clone() };
    checkout_changes(common_dir, &name, None, None, Some(&there))?;
    Ok(name)
}

/// Say that a checkout [`makes_checkout`] told of was not made, or that git
/// knows it by another name.
pub(super) fn made_instead(
    common_dir: &Path,
    said: &str,
    at: &CommitId,
    known_as: Option<&str>,
) -> Result<(), VcsError> {
    if known_as == Some(said) {
        return Ok(());
    }
    let there = On::Detached { at: at.clone() };
    checkout_changes(common_dir, said, None, Some(&there), None)?;
    match known_as {
        Some(name) => checkout_changes(common_dir, name, None, None, Some(&there)),
        None => Ok(()),
    }
}

/// Run `remove`, which removes the checkout whose git directory is `private`,
/// all it holds kept as `kept`, and with it the state rwv keeps there.
pub(super) fn removes_checkout(
    common_dir: &Path,
    private: &Path,
    kept: Option<&CommitId>,
    remove: impl FnOnce() -> Result<(), VcsError>,
) -> Result<(), VcsError> {
    let logged = so_far(common_dir)?;
    let name = private.file_name().unwrap_or_default().to_string_lossy();
    let on = head::on(&gix_at(private)?)?;
    checkout_changes(common_dir, &name, kept, Some(&on), None)?;
    let mut removed = Ok(());
    crate::state_file::StateFile::WorkspaceState
        .in_dir(private)
        .goes_with(|| {
            removed = remove();
            removed.is_ok().then_some(()).context("it stays")
        })
        .or_failed(RECORD)
        .or_else(|e| match &removed {
            Ok(()) => Err(e),
            Err(_) => Ok(()),
        })?;
    if removed.is_err() && private.join("HEAD").exists() {
        take_back(common_dir, logged)?;
    }
    removed
}

/// Whether a verb's writes are logged, and how it stands to an entry that is
/// open where it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Logs {
    Nothing,
    Fresh,
    GoesOn,
    TakesBack,
}

/// Run a verb with what it writes on this engine recorded in one entry of the
/// log.
pub(crate) fn logged<T>(
    ctx: &WorkspaceContext,
    name: &'static str,
    logs: Logs,
    verb: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    if crate::engine::running() != crate::engine::Engine::Jj {
        return verb();
    }
    let goes = match logs {
        Logs::Nothing => {
            running::reads(name);
            return verb();
        }
        Logs::Fresh => Goes::Fresh,
        Logs::GoesOn => Goes::On,
        Logs::TakesBack => Goes::TakesBack,
    };
    let primary = ctx.primary_path().to_path_buf();
    let workspace = ctx.active_path().to_path_buf();
    settle_killed(&primary)?;
    let (at, project) = (workspace.clone(), ctx.active_project().cloned());
    let root = primary.clone();
    running::writes(Verb {
        primary: primary.clone(),
        workspace,
        name,
        goes,
        tips: Box::new(move || tips(&root, &at, project.as_ref())),
    });
    let done = verb();
    let entry = running::returned(done.as_ref().err());
    crate::test_pause::point("log-round-ended");
    let closed = entry.and_then(|entry| match entry {
        Some(entry) => Ok(close(&primary, &entry)?),
        None => Ok(()),
    });
    match (done, closed) {
        (Ok(_), Err(e)) => Err(e.context(format!(
            "`rwv {name}` is done, but its entry in the log is not ended"
        ))),
        (done, _) => done,
    }
}

/// Where each repo of the workspace at `at` stands.
fn tips(primary: &Path, at: &Path, project: Option<&crate::manifest::ProjectName>) -> Vec<Seen> {
    let mut dirs = Vec::new();
    if let Some(project) = project {
        let dir = crate::workspace::project_dir(at, project);
        if let Ok(project) = crate::manifest::Project::from_dir_skip_lock(&dir, project.clone()) {
            let members = project.manifest.iter_repo_paths();
            dirs.extend(members.map(|repo| at.join(repo.as_str())));
        }
        dirs.push(dir);
    }
    let seen = |dir: PathBuf| {
        let git = gix_at(&dir).ok()?;
        Some(Seen {
            repo: repo_name(primary, git.common_dir()).ok()?,
            tip: head::on(&git).ok()?.commit()?.to_string(),
        })
    };
    dirs.into_iter().filter_map(seen).collect()
}

/// The store an entry calls `repo`.
fn store_of(primary: &Path, repo: &str) -> Result<PathBuf, VcsError> {
    Ok(gix_at(&primary.join(repo))?.common_dir().to_path_buf())
}

fn repos_of(changes: &[Change]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for repo in changes.iter().rev().filter_map(Change::repo) {
        if !found.iter().any(|known| known == repo) {
            found.push(repo.to_owned());
        }
    }
    found
}

/// Have a repo of the entry know that its round ended, and each let go of what
/// entries no longer in the log held.
fn close(primary: &Path, entry: &Entry) -> Result<(), VcsError> {
    let mut told = false;
    for repo in repos_of(&entry.changes()) {
        let Ok(common_dir) = store_of(primary, &repo) else {
            continue;
        };
        if !told {
            capture::hold_part(&common_dir, entry, &repo)?;
            told = true;
        }
        let in_log = || Log::in_primary(primary).ids().or_failed("read the log");
        capture::let_go(super::store::open(&common_dir)?.as_ref(), &in_log)?;
    }
    Ok(())
}

/// One thing a change is of.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Thing {
    Ref(String, String),
    Checkout(String, String),
    WorkingCopy(String, String),
    Record(String, String),
    File(String),
}

type State = Option<Vec<u8>>;

/// What `change` is of, and what it says that was and is to be.
fn states(change: &Change) -> Option<(Thing, State, State)> {
    let bytes = |text: &Option<String>| text.clone().map(String::into_bytes);
    Some(match change {
        Change::Ref {
            repo,
            name,
            old,
            new,
        } => (
            Thing::Ref(repo.clone(), name.clone()),
            bytes(old),
            bytes(new),
        ),
        Change::Checkout {
            repo,
            checkout,
            branch,
            old,
            new,
        } => {
            let on = |at: &Option<String>| Some(stand_text(branch.as_deref(), at.as_ref()?));
            let thing = Thing::Checkout(repo.clone(), checkout.clone());
            (thing, on(old), on(new))
        }
        Change::WorkingCopy {
            repo,
            checkout,
            old,
            new,
        } => (
            Thing::WorkingCopy(repo.clone(), checkout.clone()),
            bytes(old),
            bytes(new),
        ),
        Change::BranchRecord {
            repo,
            branch,
            old,
            new,
        } => (
            Thing::Record(repo.clone(), branch.clone()),
            bytes(old),
            bytes(new),
        ),
        Change::File { path, old, new } => {
            let held = |b: &Option<Bytes>| b.as_ref().map(|b| b.0.clone());
            (Thing::File(path.clone()), held(old), held(new))
        }
        Change::Rewritten { .. } | Change::Capture { .. } | Change::PutBack { .. } => return None,
    })
}

/// What `changes` say each thing was, one state after another.
fn states_of(changes: &[Change]) -> BTreeMap<Thing, Vec<State>> {
    let mut all: BTreeMap<Thing, Vec<State>> = BTreeMap::new();
    for (thing, old, new) in changes.iter().filter_map(states) {
        let states = all.entry(thing).or_default();
        if states.last() != Some(&old) {
            states.push(old);
        }
        states.push(new);
    }
    all
}

fn stand_text(branch: Option<&str>, at: &str) -> Vec<u8> {
    format!("{} {at}", branch.unwrap_or("-")).into_bytes()
}

/// The checkout of the store at `store` that its entry calls `checkout`.
fn checkout_called(store: &gix::Repository, checkout: &str) -> Result<Option<PathBuf>, VcsError> {
    for reg in registered(store)?.into_iter().filter(|reg| !reg.gone) {
        if checkout_name(&reg.dir)? == checkout {
            return Ok(Some(reg.dir));
        }
    }
    Ok(None)
}

/// Where `thing` stands, which one of `said` may be. A working copy that is
/// none of those is not there any more, whatever took its place.
fn now(primary: &Path, thing: &Thing, said: &[State]) -> Result<State, VcsError> {
    let at = |repo: &str| gix_at(&primary.join(repo));
    Ok(match thing {
        Thing::Ref(repo, name) => {
            head::tip(&at(repo)?, name)?.map(|tip| tip.to_string().into_bytes())
        }
        Thing::Checkout(repo, checkout) => {
            let Some(dir) = checkout_called(&at(repo)?, checkout)? else {
                return Ok(None);
            };
            let on = head::on(&gix_at(&dir)?)?;
            let branch = on.branch().map(ToString::to_string);
            let at = on.commit().map(ToString::to_string);
            at.map(|at| stand_text(branch.as_deref(), &at))
        }
        Thing::WorkingCopy(repo, checkout) => {
            let Some(dir) = checkout_called(&at(repo)?, checkout)? else {
                return Ok(None);
            };
            for state in said {
                let Some(kept) = state else { continue };
                let kept = CommitId::parse(&String::from_utf8_lossy(kept)).or_failed(RECORD)?;
                if super::checkout::holds(&dir, &kept)? {
                    return Ok(state.clone());
                }
            }
            None
        }
        Thing::Record(repo, branch) => {
            let git = at(repo)?;
            let tip = head::tip(&git, &records_ref())?;
            let mut held = records_at(&git, tip.as_ref())?;
            held.remove(branch).map(String::into_bytes)
        }
        Thing::File(path) => std::fs::read(path).ok(),
    })
}

/// The things of `changes` that stand where they did before the last change of
/// them, each with the changes from what is said of it to where it stands. One
/// that stands elsewhere altogether has been moved since.
fn unmade(primary: &Path, changes: &[Change]) -> Result<BTreeMap<Thing, Vec<Change>>, VcsError> {
    let mut found = BTreeMap::new();
    for (thing, said) in states_of(changes) {
        let now = now(primary, &thing, &said)?;
        let (last, before) = said.split_last().expect("a change gives two states");
        if now == *last || !before.contains(&now) {
            continue;
        }
        let mut back = Vec::new();
        for change in changes.iter().rev() {
            let Some((of, old, _)) = states(change) else {
                continue;
            };
            if of == thing {
                back.push(change.inverted());
                if old == now {
                    break;
                }
            }
        }
        found.insert(thing, back);
    }
    Ok(found)
}

/// Each open entry whose verb runs no more, with whether an operation is
/// recorded to go on with it or take it back.
fn left_open(log: &Log) -> anyhow::Result<Vec<(Entry, bool)>> {
    let mut left = Vec::new();
    for open in log.open_entries()? {
        let OpenEntry::Entry(entry) = open else {
            continue;
        };
        if log.runs(&entry.head.id) == crate::liveness::Runs::No {
            let has_op = running::has_op(Path::new(&entry.head.workspaces[0]));
            left.push((*entry, has_op));
        }
    }
    Ok(left)
}

/// Settle what killed verbs left. Each entry comes to say what stands; one
/// with no operation recorded ends where all it says was made, and is taken
/// back where not.
fn settle_killed(primary: &Path) -> anyhow::Result<()> {
    let log = Log::in_primary(primary);
    for (entry, has_op) in left_open(&log)? {
        let mut writing = log.resume(&entry.head.id)?;
        writing.go_on()?;
        let settled = settle(primary, &log, &mut writing, has_op);
        settled.map_err(|e| running::not_settled(&entry, format!("{e:#}")))?;
    }
    Ok(())
}

fn settle(primary: &Path, log: &Log, writing: &mut Writing, has_op: bool) -> anyhow::Result<()> {
    let entry = writing.entry().clone();
    let changes = entry.changes();
    for repo in repos_of(&changes) {
        if let Ok(common_dir) = store_of(primary, &repo) {
            pending::recover(&gix_at(&common_dir)?)?;
        }
    }
    let not_made = unmade(primary, &changes)?;
    if !has_op {
        let stays = |t: &Thing| matches!(t, Thing::Checkout(..) | Thing::WorkingCopy(..));
        match &entry.head.takes_back {
            None if !not_made.is_empty() => return take_killed_back(primary, log, &entry),
            Some(target) if !not_made.keys().all(stays) => {
                let undone = log.entry(target)?;
                running::settling(primary, &entry, || {
                    put_back(primary, &entry.head.id, &undone)
                })?;
            }
            _ => {}
        }
    }
    let not_made = unmade(primary, &changes)?;
    if !not_made.is_empty() {
        writing.record(not_made.into_values().flatten().collect())?;
    }
    if !has_op {
        writing.end_round(Ends::Whole)?;
        close(primary, writing.entry())?;
    }
    Ok(())
}

fn take_killed_back(primary: &Path, log: &Log, entry: &Entry) -> anyhow::Result<()> {
    each_store(primary, &entry.head.id, entry, |store, undo| {
        revert::check(store, undo).map(drop)
    })?;
    let new = New {
        verb: "abort".to_owned(),
        args: Vec::new(),
        who: Who::this_process(&entry.head.workspaces[0]),
        workspaces: entry.head.workspaces.clone(),
        takes_back: Some(entry.head.id.clone()),
        seen: Vec::new(),
    };
    let mut by = log.begin(new, &|_| true)?;
    let changes = entry.inverse();
    by.record(changes.clone())?;
    for repo in repos_of(&changes) {
        capture::hold_part(&store_of(primary, &repo)?, by.entry(), &repo)?;
    }
    running::settling(primary, by.entry(), || {
        put_back(primary, &by.entry().head.id, entry)
    })?;
    by.end_round(Ends::Whole)?;
    Ok(close(primary, by.entry())?)
}

/// Run `each` on every store `entry` changed, with that store's part of what
/// takes it back.
fn each_store(
    primary: &Path,
    by: &str,
    entry: &Entry,
    each: impl Fn(&dyn crate::vcs::StoreOps, Undo<'_>) -> Result<(), NotReverted>,
) -> Result<(), VcsError> {
    let changes = entry.inverse();
    for repo in repos_of(&changes) {
        let store = super::store::open(&store_of(primary, &repo)?)?;
        let own: Vec<Change> = changes
            .iter()
            .filter(|c| c.repo() == Some(repo.as_str()))
            .filter(|c| !matches!(c, Change::WorkingCopy { .. }))
            .cloned()
            .collect();
        let undo = Undo {
            by,
            of: &entry.head.id,
            changes: &own,
            unfinished: true,
        };
        match each(store.as_ref(), undo) {
            Ok(()) | Err(NotReverted::Refused(Refused::AlreadyUndone)) => {}
            Err(e) => return Err(failed(format!("take back {repo}"), e)),
        }
    }
    Ok(())
}

/// Put back what `entry` changed, for the entry `by`: each file that is as the
/// entry left it, and each store.
fn put_back(primary: &Path, by: &str, entry: &Entry) -> Result<(), VcsError> {
    each_store(primary, by, entry, |store, undo| {
        revert::revert(store, undo).map(drop)
    })?;
    for change in entry.inverse() {
        let Change::File { path, old, new } = change else {
            continue;
        };
        let at = Path::new(&path);
        if std::fs::read(at).ok() != old.map(|b| b.0) {
            continue;
        }
        let what = format!("put {path} back");
        match new {
            Some(new) => crate::durable_file::replace(at, &new.0).or_failed(&what)?,
            None => crate::durable_file::remove_named(at).or_failed(&what)?,
        }
    }
    Ok(())
}
