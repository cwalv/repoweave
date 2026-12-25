//! What a write to a store changes, said to the running verb's log entry
//! before it is made, and what a killed verb left settled from its entry.

use super::change::{CheckoutChange, Edits, Stand, Stop, StoreChange};
use super::engine::home_of;
use super::present::head::{self, RefMove, HEADS};
use super::records::own_refs;
use super::revert::checkout_name;
use super::revert::{copied_branch, REMOTES};
use super::store::registered;
use super::undo::{self, Settled};
use super::{gix_at, log_ref, oid, pending, JjVcs, OrFailed};
use crate::git::shared::RWV_REF_ROOT;
use crate::manifest::LockFile;
use crate::oplog::entry::{self, inverse, Bytes, Ends, Entry, OpenEntry, Rewrite, Seen, Stands};
use crate::oplog::running::{self, Goes, Verb};
use crate::oplog::{Change, Log, Writing};
use crate::path_spelling::CanonicalPath;
use crate::refusal::RefusalKind;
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

/// The text of the record of `branch`, whether it reads as one or not.
pub(super) fn record_text(git: &gix::Repository, branch: &str) -> Result<Option<String>, VcsError> {
    let tip = head::tip(git, &records_ref())?;
    Ok(records_at(git, tip.as_ref())?.remove(branch))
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

/// The commits `change` rewrites, moves refs and stands checkouts, as the
/// entry that calls its store `repo` says it.
pub(super) fn changes_of(
    git: &gix::Repository,
    repo: &str,
    change: &StoreChange,
) -> Result<Vec<Change>, VcsError> {
    let mut changes = Vec::new();
    let copies = change.copies.iter();
    let commits: Vec<Rewrite> = copies
        .map(|(was, now)| Rewrite {
            original: Some(was.to_string()),
            copy: text(now),
        })
        .collect();
    if !commits.is_empty() {
        changes.push(Change::Rewritten {
            repo: repo.to_owned(),
            commits,
        });
    }
    for m in &change.refs {
        changes.extend(moved(repo, git, m)?);
    }
    for c in &change.checkouts {
        let checkout = checkout_name(&c.dir)?;
        changes.extend(match (&c.takes, &c.leaves) {
            (Some(found), Some(left)) => Some(Change::EditsMoved {
                repo: repo.to_owned(),
                checkout: checkout.clone(),
                found: found.to_string(),
                left: left.to_string(),
            }),
            (Some(kept), None) => Some(goes(repo, &checkout, kept)),
            (None, _) => None,
        });
        changes.extend(stood(repo, (&checkout, None), &c.from, &c.to));
    }
    Ok(changes)
}

/// A checkout that goes from one stand to another. One that changes branches
/// is two changes: off the one, and onto the other. `dir` is given where it is
/// made or removed.
fn stood(
    repo: &str,
    (checkout, dir): (&str, Option<&Path>),
    from: &Stand,
    to: &Stand,
) -> Vec<Change> {
    let change = |on: &Stand, old: Option<String>, new: Option<String>| Change::Checkout {
        repo: repo.to_owned(),
        checkout: checkout.to_owned(),
        dir: dir.map(|dir| dir.display().to_string()),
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
        or_unsaid(&changes, log_ref::hold_part(common_dir, entry, repo))?;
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
        Some(entry) => log_ref::hold_part(common_dir, &entry, &repo),
        None => Ok(()),
    }
}

/// The `rwv.lock` a checkout's files bring with no commit moved onto. Nothing
/// else says so, and what writes it next would take it for how it was before
/// the verb.
fn lock_brought(git: &gix::Repository, c: &CheckoutChange) -> Result<Option<Change>, VcsError> {
    let (was, now) = (&c.from, &c.to);
    if was.at != now.at || c.edits == Edits::Stay {
        return Ok(None);
    }
    let held = |stand: &Stand| -> Result<Option<Bytes>, VcsError> {
        let Some(of) = stand.files.as_ref().or(stand.at.as_ref()) else {
            return Ok(None);
        };
        let tree = git.find_commit(oid(of)).or_failed(RECORD)?;
        let tree = tree.tree().or_failed(RECORD)?;
        let found = tree.lookup_entry_by_path(LockFile::FILE_NAME);
        let Some(found) = found.or_failed(RECORD)? else {
            return Ok(None);
        };
        let file = found.object().or_failed(RECORD)?;
        Ok(Some(Bytes(file.data.clone())))
    };
    let (old, new) = (held(was)?, held(now)?);
    let path = LockFile::path_in(&c.dir).reported();
    Ok((old != new).then(|| Change::File {
        path: path.to_string_lossy().into_owned(),
        old,
        new,
    }))
}

/// Say that `change` is about to be made to the store at `common_dir`.
pub(super) fn change(common_dir: &Path, change: &StoreChange) -> Result<(), VcsError> {
    if change.unlogged {
        return Ok(());
    }
    let git = gix_at(common_dir)?;
    let repo = named(common_dir)?;
    let known: Vec<Rewrite> = running::entry()
        .map(|entry| of_repo(&entry, &repo))
        .unwrap_or_default()
        .into_iter()
        .flat_map(|c| match c {
            Change::Rewritten { commits, .. } => commits,
            _ => Vec::new(),
        })
        .collect();
    let mut changes = changes_of(&git, &repo, change)?;
    changes.retain_mut(|c| match c {
        Change::Rewritten { commits, .. } => {
            commits.retain(|rewrite| !known.contains(rewrite));
            !commits.is_empty()
        }
        _ => true,
    });
    for c in &change.checkouts {
        changes.extend(lock_brought(&git, c)?);
    }
    let entry = say(common_dir, &repo, changes.clone())?;
    if let (Some(entry), false) = (&entry, change.copies.is_empty()) {
        let branch = change.refs.iter().find_map(|m| {
            let name = m.name.strip_prefix(HEADS)?;
            Some((RawRefName::new(name), m.from.clone()?))
        });
        let mut replays = log_ref::Replays::default();
        replays.add(branch.as_ref().map(|(b, was)| (b, was)), &change.copies);
        let told = log_ref::replayed(common_dir, &entry.head.id, &replays);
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
    let checkout = checkout_name(dir)?;
    checkout_changes(git.common_dir(), (&checkout, None), None, from, to)
}

/// That a checkout's files and index, kept as `kept`, are about to go.
fn goes(repo: &str, checkout: &str, kept: &CommitId) -> Change {
    Change::WorkingCopy {
        repo: repo.to_owned(),
        checkout: checkout.to_owned(),
        old: Some(kept.to_string()),
        new: None,
    }
}

fn checkout_changes(
    common_dir: &Path,
    (checkout, dir): (&str, Option<&Path>),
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
    let mut changes = stood(&repo, (checkout, dir), &from, &to);
    changes.splice(..0, kept.map(|kept| goes(&repo, checkout, kept)));
    say(common_dir, &repo, changes).map(drop)
}

/// The name git gives a checkout it makes at `dir`, where the names in
/// `leaving` come free first and those in `coming` are taken.
pub(super) fn name_for(
    common_dir: &Path,
    dir: &Path,
    leaving: &[String],
    coming: &[String],
) -> String {
    let base = dir.file_name().unwrap_or_default().to_string_lossy();
    let free = |name: &String| {
        let here = common_dir.join("worktrees").join(name).exists();
        (!here || leaving.contains(name)) && !coming.contains(name)
    };
    let numbered = (1..).map(|n| format!("{base}{n}"));
    std::iter::once(base.to_string())
        .chain(numbered)
        .find(free)
        .expect("numbers do not run out")
}

/// Say that `git worktree add` is about to make a checkout at `dir`, detached
/// at `at`, and give the name git will know it by.
pub(super) fn makes_checkout(
    common_dir: &Path,
    dir: &Path,
    at: &CommitId,
) -> Result<String, VcsError> {
    let name = name_for(common_dir, dir, &[], &[]);
    let there = On::Detached { at: at.clone() };
    checkout_changes(common_dir, (&name, Some(dir)), None, None, Some(&there))?;
    Ok(name)
}

/// Say that a checkout [`makes_checkout`] told of was not made, or that git
/// knows it by another name.
pub(super) fn made_instead(
    common_dir: &Path,
    dir: &Path,
    said: &str,
    at: &CommitId,
    known_as: Option<&str>,
) -> Result<(), VcsError> {
    if known_as == Some(said) {
        return Ok(());
    }
    let there = On::Detached { at: at.clone() };
    checkout_changes(common_dir, (said, Some(dir)), None, Some(&there), None)?;
    match known_as {
        Some(name) => checkout_changes(common_dir, (name, Some(dir)), None, None, Some(&there)),
        None => Ok(()),
    }
}

/// Run `remove`, which removes the checkout at `dir`, whose git directory is `private`,
/// all it holds kept as `kept`, and with it the state rwv keeps there.
pub(super) fn removes_checkout(
    common_dir: &Path,
    (dir, private): (&Path, &Path),
    kept: Option<&CommitId>,
    remove: impl FnOnce() -> Result<(), VcsError>,
) -> Result<(), VcsError> {
    let logged = so_far(common_dir)?;
    let name = private.file_name().unwrap_or_default().to_string_lossy();
    let on = head::on(&gix_at(private)?)?;
    checkout_changes(common_dir, (&name, Some(dir)), kept, Some(&on), None)?;
    if running::entry().is_some() {
        if let Some(text) = undo::went_with(dir)? {
            running::note(&named(common_dir)?, &text).or_failed(RECORD)?;
        }
    }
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
        Some(entry) => {
            close(&primary, &entry)?;
            if done.is_ok() && entry.verb == "land" {
                say_brought_back(&primary, &entry)?;
            }
            Ok(())
        }
        None => Ok(()),
    });
    match (done, closed) {
        (Ok(_), Err(e)) => Err(e.context(format!(
            "`rwv {name}` is done, but its entry in the log is not ended"
        ))),
        (done, _) => done,
    }
}

fn say_brought_back(primary: &Path, entry: &Entry) -> anyhow::Result<()> {
    if let Some((by, taken)) = undo::brought_back(primary, entry)? {
        eprintln!(
            "rwv land: this brings back what log entry {by} took out when it undid the landing of \
             {} (log entry {})",
            taken.who.workspace, taken.head.id
        );
    }
    Ok(())
}

/// Drop each entry this release cannot read that counts as open in `workspace`,
/// and have the repos let go of it. What was dropped is said, and each restore
/// point made of what nothing else reached.
pub(crate) fn discard_unreadable(primary: &Path, workspace: &Path) -> anyhow::Result<Vec<String>> {
    let log = Log::in_primary(primary);
    let dropped = log.discard_unreadable(&running::spelled(workspace))?;
    let said = |file: &PathBuf| {
        let file = file.display();
        format!("dropped the log entry {file}; what its verb had done stands")
    };
    let mut lines: Vec<String> = dropped.iter().map(said).collect();
    if lines.is_empty() {
        return Ok(lines);
    }
    let in_log = || log.ids().or_failed("read the log");
    for project in crate::workspace::discover_projects(primary) {
        for dir in dirs_of(primary, Some(&project)) {
            let Ok(git) = gix_at(&dir) else { continue };
            let store = super::store::open(git.common_dir())?;
            for kept in log_ref::let_go(store.as_ref(), &in_log)? {
                lines.push(format!(
                    "{}: what only that entry held is restore point {}",
                    repo_name(primary, git.common_dir())?,
                    kept.name
                ));
            }
        }
    }
    Ok(lines)
}

/// The project's checkout in the workspace at `at`, and its members'.
fn dirs_of(at: &Path, project: Option<&crate::manifest::ProjectName>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(project) = project {
        let dir = crate::workspace::project_dir(at, project);
        if let Ok(project) = crate::manifest::Project::from_dir_skip_lock(&dir, project.clone()) {
            let members = project.manifest.iter_repo_paths();
            dirs.extend(members.map(|repo| at.join(repo.as_str())));
        }
        dirs.push(dir);
    }
    dirs
}

/// Where each repo of the workspace at `at` stands.
fn tips(primary: &Path, at: &Path, project: Option<&crate::manifest::ProjectName>) -> Vec<Seen> {
    let seen = |dir: PathBuf| {
        let git = gix_at(&dir).ok()?;
        let on = head::on(&git).ok()?;
        let mut upstream = BTreeMap::new();
        for (remote, at) in own_refs(&git, REMOTES).ok()? {
            let branch = copied_branch(&remote).and_then(|name| head::tip(&git, &name).ok()?);
            if branch.is_some_and(|tip| tip != at) {
                upstream.insert(remote, at.to_string());
            }
        }
        Some(Seen {
            repo: repo_name(primary, git.common_dir()).ok()?,
            branch: on.branch().map(ToString::to_string),
            tip: on.commit()?.to_string(),
            upstream,
        })
    };
    dirs_of(at, project).into_iter().filter_map(seen).collect()
}

/// The store an entry calls `repo`.
pub(super) fn store_of(primary: &Path, repo: &str) -> Result<PathBuf, VcsError> {
    Ok(gix_at(&primary.join(repo))?.common_dir().to_path_buf())
}

pub(super) fn repos_of(changes: &[Change]) -> Vec<String> {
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
pub(super) fn close(primary: &Path, entry: &Entry) -> Result<(), VcsError> {
    let mut told = false;
    for repo in repos_of(&entry.changes()) {
        let Ok(common_dir) = store_of(primary, &repo) else {
            continue;
        };
        if !told {
            log_ref::hold_part(&common_dir, entry, &repo)?;
            told = true;
        }
        let in_log = || Log::in_primary(primary).ids().or_failed("read the log");
        log_ref::let_go(super::store::open(&common_dir)?.as_ref(), &in_log)?;
    }
    Ok(())
}

/// One thing a change is of.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Thing {
    Ref(String, String),
    Checkout(String, String),
    WorkingCopy(String, String),
    Edits(String, String),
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
            ..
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
        Change::EditsMoved {
            repo,
            checkout,
            found,
            left,
        } => (
            Thing::Edits(repo.clone(), checkout.clone()),
            Some(found.clone().into_bytes()),
            Some(left.clone().into_bytes()),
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
        Change::Rewritten { .. } => return None,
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

/// Whether each thing `changes` name is as it was before the first of them.
pub(super) fn cancel_out(changes: &[Change]) -> bool {
    states_of(changes)
        .values()
        .all(|states| states.first() == states.last())
}

fn stand_text(branch: Option<&str>, at: &str) -> Vec<u8> {
    format!("{} {at}", branch.unwrap_or("-")).into_bytes()
}

/// The checkout of the store at `store` that its entry calls `checkout`.
pub(super) fn checkout_called(
    store: &gix::Repository,
    checkout: &str,
) -> Result<Option<PathBuf>, VcsError> {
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
        Thing::WorkingCopy(repo, checkout) | Thing::Edits(repo, checkout) => {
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
        Thing::Record(repo, branch) => record_text(&at(repo)?, branch)?.map(String::into_bytes),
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
pub(super) fn left_open(log: &Log) -> anyhow::Result<Vec<(Entry, bool)>> {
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

/// Refuse where a killed verb left an entry this release cannot read, and so
/// cannot settle.
fn refuse_unsettled(log: &Log) -> anyhow::Result<()> {
    for open in log.open_entries()? {
        let OpenEntry::Unreadable(left) = open else {
            continue;
        };
        let killed = |head: &entry::Head| {
            head.stands == Stands::Open && log.runs(&head.id) == crate::liveness::Runs::No
        };
        if left.why.head.as_deref().is_none_or(killed) {
            crate::refuse!(RefusalKind::UnreadableLogEntry, "{left}");
        }
    }
    Ok(())
}

/// Settle what a kill left half-written in each store `changes` are of, so
/// that what stands there is what was made.
fn recover_stores(primary: &Path, changes: &[Change]) -> anyhow::Result<()> {
    for repo in repos_of(changes) {
        if let Ok(common_dir) = store_of(primary, &repo) {
            pending::recover(&gix_at(&common_dir)?)?;
        }
    }
    Ok(())
}

/// The entry an open undo takes back, where it can be read off the log and
/// what stands that the undo wrote nothing and cannot go on: another entry
/// took it back since the undo planned, or no thing the undo changes stands
/// as it would have left it and something stands where neither side of its
/// change has it.
fn wrote_nothing_and_cannot_go_on(
    primary: &Path,
    log: &Log,
    entry: &Entry,
) -> anyhow::Result<Option<(String, &'static str)>> {
    let Some(target) = entry
        .head
        .takes_back
        .as_ref()
        .filter(|_| entry.verb == "undo")
    else {
        return Ok(None);
    };
    let states = log.states()?;
    let taken_back = matches!(
        states.get(target),
        Some(crate::oplog::entry::State::TakenBack { by }) if *by != entry.head.id
    );
    if taken_back {
        return Ok(Some((target.clone(), "taken back by another entry")));
    }
    if undo::is_planned(entry) && stands_elsewhere(primary, &entry.changes())? {
        return Ok(Some((
            target.clone(),
            "standing elsewhere than it went from",
        )));
    }
    Ok(None)
}

/// Whether none of `changes` stands as its last state says, and one stands
/// where none of its states has it. Edits a move took along are not asked: one
/// made there since need be none that `changes` touch.
fn stands_elsewhere(primary: &Path, changes: &[Change]) -> Result<bool, VcsError> {
    let mut elsewhere = false;
    for (thing, said) in states_of(changes) {
        if matches!(thing, Thing::Edits(..)) {
            continue;
        }
        let now = now(primary, &thing, &said)?;
        if said.last() == Some(&now) {
            return Ok(false);
        }
        elsewhere |= !said.contains(&now);
    }
    Ok(elsewhere)
}

/// Settle what killed verbs left, say what became of each, and give those that
/// ended with it. An entry that recorded its changes one by one comes to say
/// what stands; with no operation recorded it ends where all it says was made,
/// and is taken back where not. One that was planned whole is finished.
pub(crate) fn settle_killed(primary: &Path) -> anyhow::Result<Vec<Entry>> {
    let log = Log::in_primary(primary);
    refuse_unsettled(&log)?;
    let mut done = Vec::new();
    for (entry, has_op) in left_open(&log)? {
        let recover = || recover_stores(primary, &entry.changes());
        let recovered = match has_op {
            true => recover(),
            false => pending::told_as_a_whole(recover),
        };
        recovered.map_err(|e| running::not_settled(&entry, format!("{e:#}")))?;
        if let Some((target, why)) = wrote_nothing_and_cannot_go_on(primary, &log, &entry)? {
            log.resume(&entry.head.id)?.withdraw()?;
            eprintln!(
                "rwv: {}; it wrote nothing, and what it takes back ({target}) is {why}, so it is \
                 withdrawn",
                pending::cut_short(
                    &entry.who.workspace,
                    &format!("undo (log entry {})", entry.head.id)
                )
            );
            continue;
        }
        let mut writing = log.resume(&entry.head.id)?;
        writing.go_on()?;
        let mut settle = || match undo::is_planned(&entry) {
            true => undo::finish(primary, &mut writing),
            false => settle(primary, &log, &mut writing, has_op),
        };
        let settled = match has_op {
            true => settle(),
            false => pending::told_as_a_whole(settle),
        };
        let settled = settled.map_err(|e| running::not_settled(&entry, format!("{e:#}")))?;
        if has_op {
            continue;
        }
        let of = entry.head.takes_back.iter();
        let of: String = of.map(|of| format!(", which takes back {of}")).collect();
        let what = format!("{} (log entry {}{of})", entry.verb, entry.head.id);
        eprintln!(
            "rwv: {}; {settled}",
            pending::cut_short(&entry.who.workspace, &what)
        );
        done.push(entry);
    }
    Ok(done)
}

fn settle(
    primary: &Path,
    log: &Log,
    writing: &mut Writing,
    has_op: bool,
) -> anyhow::Result<Settled> {
    let entry = writing.entry().clone();
    let changes = entry.changes();
    let not_made = unmade(primary, &changes)?;
    let mut used = Vec::new();
    if !has_op {
        let stays = |t: &Thing| {
            matches!(
                t,
                Thing::Checkout(..) | Thing::WorkingCopy(..) | Thing::Edits(..)
            )
        };
        match &entry.head.takes_back {
            None if !not_made.is_empty() => {
                writing.record(not_made.into_values().flatten().collect())?;
                let entry = writing.entry().clone();
                let used = undo::take_back(primary, &entry, &entry.changes())?;
                return Ok(Settled::TakenBack(used));
            }
            Some(target) if !not_made.keys().all(stays) => {
                used = undo::go_on_taking_back(primary, writing, &log.entry(target)?)?;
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
    Ok(match &entry.head.takes_back {
        Some(_) => Settled::Finished(used),
        None => Settled::Stands,
    })
}
