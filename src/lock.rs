//! Lock logic: record where member checkouts are as `rwv.lock`'s pins.

use crate::alignment::{Accounting, Aligner, Member, Mode, Pin, ProjectStanding, Target};
use crate::diagnosis::{Judged, Report, State};
use crate::manifest::{
    LockEntry, LockFile, Manifest, Project, RepoPath, ResolvedLockEntry, ResolvedLockFile,
};
use crate::repin::{Naming, Repin};
use crate::selector::RepoFilter;
use crate::uncommitted::{Counting, JudgedCheckout};
use crate::vcs::{project_vcs, vcs_for, CommitId, On, Relation, ResolvedRevisionId, Spelled, Vcs};
use crate::whose::parts::ProjectFiles;
use crate::whose::pins::{doubts, Pins};
use crate::whose::{Hold, Verdict};
use crate::workspace::{project_dir, Checkout, WorkspaceContext};
use anyhow::Context;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Build a commit message summarizing which repos' lock entries changed or were dropped,
/// and naming `rwv.toml` when `records_manifest` says it is in the commit.
///
/// When `old_lock` is `None` (fresh lock), all repos appear in the list.
/// Otherwise, only repos whose version changed are listed.
fn build_commit_message(
    new_lock: &LockFile,
    old_lock: Option<&LockFile>,
    records_manifest: bool,
) -> String {
    let changed: Vec<_> = new_lock
        .iter_entries()
        .filter(|(path, new_entry)| {
            old_lock.is_none_or(|old| {
                old.get_entry(path)
                    .is_none_or(|old_entry| old_entry.version != new_entry.version)
            })
        })
        .collect();
    let dropped: Vec<_> = old_lock
        .into_iter()
        .flat_map(|old| old.iter_entries())
        .filter(|(path, _)| new_lock.get_entry(path).is_none())
        .map(|(path, _)| path)
        .collect();

    let n = changed.len();
    let mut summary = Vec::new();
    if n > 0 {
        summary.push(format!(
            "refresh {} repo{}",
            n,
            if n == 1 { "" } else { "s" }
        ));
    }
    match dropped.as_slice() {
        [] => {}
        [only] => summary.push(format!("drop {only}")),
        many => summary.push(format!("drop {} repos", many.len())),
    }
    if records_manifest {
        summary.push(format!("record {}", Manifest::FILE_NAME));
    }
    if summary.is_empty() {
        return "lock: no changes".to_string();
    }

    let mut msg = format!("lock: {}", summary.join(", "));
    msg.push_str("\n\n");
    for (path, entry) in &changed {
        msg.push_str(&format!("  - {}: {}\n", path, entry.version.short()));
    }
    for path in &dropped {
        msg.push_str(&format!("  - {path}: dropped\n"));
    }
    msg.trim_end().to_string()
}

/// Generate a [`ResolvedLockFile`] for a project, resolving HEAD revisions
/// from the workspace (weave or workweave).
///
/// Returns a [`ResolvedLockFile`] (not a raw [`LockFile`]) because each
/// entry's version comes from [`crate::views::Views::named_head`], which
/// already carries the canonical SHA — there is no parse step in this
/// path that could leave the value unresolved.
///
/// When `dirty` is false, each repo is checked for uncommitted tracked changes
/// (untracked files cannot change HEAD) and an error is returned if any are found. When `dirty` is true, the check
/// is skipped.
pub fn generate_lock(
    views: &crate::views::Views,
    manifest: &Manifest,
    workspace_root: &Path,
    workweave_dir: Option<&Path>,
    dirty: bool,
) -> anyhow::Result<ResolvedLockFile> {
    let mut repositories = BTreeMap::new();

    if !dirty {
        let mut report = Report::default();
        for (repo_path, entry) in &manifest.repositories {
            let checkout =
                crate::workspace::member_checkout_dir(repo_path, workspace_root, workweave_dir);
            let vcs = vcs_for(entry.vcs_type);
            let held = JudgedCheckout::here(repo_path, checkout.path()).held_by_edits_alone(
                &*vcs,
                views,
                Counting::Tracked,
            )?;
            report.extend(held.map(|held| held.judge(&*vcs)));
        }
        report.into_result()?;
    }

    for (repo_path, entry) in &manifest.repositories {
        let checkout =
            crate::workspace::member_checkout_dir(repo_path, workspace_root, workweave_dir);
        let repo_dir = checkout.path();

        let vcs = vcs_for(entry.vcs_type);

        // Ask what HEAD *is* before asking what it resolves to.
        //
        // "On no branch" is four situations, not one: detached, unborn,
        // not-a-repo, and an unreadable ref database. The view's `on` is
        // total over the three that are states and returns the two that are
        // errors as errors, so the `Err` arm below must refuse and name the
        // repo. Collapsing it to a `.ok()` would leave an operator whose
        // member directory is not a repo at all indistinguishable from one
        // who detached on purpose.
        //
        // Unborn deliberately warns about nothing: an unborn HEAD cannot be
        // pinned at all, and `named_head` refuses it by name two lines
        // down (that refusal is keyed off this same classification). Warning
        // about the branch first would print advice ahead of the error that
        // says the commit does not exist.
        let detached = match views
            .on(&*vcs, repo_dir)
            .map_err(|e| crate::untokened!(EnvironmentPassthrough, "{}: {:#}", repo_path, e))?
        {
            On::Branch { .. } => None,
            On::Detached { at } => Some(at),
        };

        // Unborn HEAD: `named_head` returns a `CommandFailed` whose stderr
        // contains "unborn HEAD" — return it as-is; the message already names
        // the repo path and the fix.
        let version = views
            .named_head(&*vcs, repo_dir)
            .map_err(|e| crate::untokened!(EnvironmentPassthrough, "{}: {:#}", repo_path, e))?;

        // Detached HEAD: warn but do not refuse. Lock runs inside automation
        // (sync auto-relock) so a hard gate would break legitimate flows.
        // Warning text follows the house refusal pattern: name the state,
        // name the consequence, name the next verb. The SHA comes from the
        // view, which is the value that established the state, rather than
        // from `version` — which may carry a tag as its display form.
        if let Some(d) = detached {
            let short = d.short();
            eprintln!(
                "warning: pinning {short}, a checkout on no branch, in {repo_path}: \
                 no branch names this commit; a later fetch materializes it attached to \
                 a branch at this pin, never detached. \
                 Create/checkout a branch if this is unintended."
            );
        }

        repositories.insert(
            repo_path.clone(),
            ResolvedLockEntry {
                vcs_type: entry.vcs_type,
                url: entry.url.clone(),
                version,
            },
        );
    }

    Ok(ResolvedLockFile { repositories })
}

/// Write a lock file as JSON into `project_dir`.
///
/// Generic over any serializable lock form so callers can write either a
/// raw [`LockFile`] (round-trip) or a [`ResolvedLockFile`] (post-lock
/// generation). Both serialize as the same JSON shape — a single string
/// per `version`.
/// The text of `rwv.lock` holding `lock`.
pub(crate) fn render<L: serde::Serialize>(lock: &L) -> anyhow::Result<String> {
    let mut json = serde_json::to_string_pretty(lock).context("failed to serialize lock file")?;
    json.push('\n');
    Ok(json)
}

/// Write `lock` as `project_dir`'s `rwv.lock`, to be committed with other
/// files or left for the operator, and tell `views` the checkout's files
/// changed. A lock committed alone goes through
/// [`crate::views::Views::write_in_checkout`] instead.
pub fn write_lock_in<L: serde::Serialize>(
    views: &crate::views::Views,
    lock: &L,
    project_dir: &Path,
) -> anyhow::Result<()> {
    let json = render(lock)?;
    let path = LockFile::path_in(project_dir);
    let read = |text: &str| LockFile::from_json_str(text).ok();
    let before = path.read_to_string().ok().and_then(|text| read(&text));
    let written = path
        .publish(json.as_bytes())
        .with_context(|| format!("failed to write {path}"));
    views.wrote_files(project_dir);
    written?;
    let Some(lock) = read(&json) else {
        return Ok(());
    };
    let committed = committed_lock(project_vcs().as_ref(), views, project_dir);
    let (before, committed) = (before.as_ref(), committed.as_ref());
    crate::owned_state::wrote_lock(project_dir, &json, &lock, before, committed)
}

/// Write `lock` as the project checkout's `rwv.lock` and commit it alone with
/// `message` as the operation's step keyed `key`, recording each re-pin
/// `naming` names, then `extra`. `Ok(false)` where the tip already holds
/// that lock: nothing is written or committed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn relock_keyed(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    lock: &LockFile,
    message: &str,
    naming: &Naming,
    extra: Vec<crate::vcs::Annotation>,
    key: &crate::vcs::RecordKey,
) -> anyhow::Result<bool> {
    let rendered = render(lock)?;
    let tip = views.head(vcs, project_dir)?;
    let held = views
        .store_handle(vcs, project_dir)?
        .history()
        .file(tip.id().into(), LockFile::FILE_NAME)?;
    if held.as_deref() == Some(rendered.as_bytes()) {
        return Ok(false);
    }
    let notes = crate::repin::lock_notes(vcs, views, project_dir, Some(lock), naming, extra);
    views
        .write_in_checkout(vcs, project_dir, LockFile::FILE_NAME, rendered.as_bytes())?
        .commit_paths(views, vcs, message, &notes, Some(key))
        .context("failed to commit the lock")?;
    Ok(true)
}

/// Stage `paths` (relative to `project_dir`) and commit from `project_dir`.
///
/// Returns `Ok(false)` when nothing ended up staged, `Ok(true)` when a
/// commit was made. Every path must exist and be committable — callers
/// derive the list from `git status`, which reports neither absent nor
/// ignored files. A refused commit leaves `paths` unstaged again.
fn stage_and_commit(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    paths: &[&str],
    message: &str,
    naming: &Naming,
    extra: Vec<crate::vcs::Annotation>,
) -> anyhow::Result<bool> {
    views
        .stage(vcs, project_dir, crate::vcs::Staging::Add(paths))
        .context("failed to record the paths for the lock commit")?;
    let staged = LockFile::from_state(&LockFile::path_in(project_dir)).ok();

    match crate::repin::commit_annotated(
        vcs,
        views,
        project_dir,
        paths,
        message,
        staged.as_ref(),
        naming,
        extra,
    ) {
        Ok(committed) => Ok(committed),
        Err(refused) => {
            let refused = refused.context("failed to commit the lock");
            Err(match views.stage(vcs, project_dir, crate::vcs::Staging::Unstage(paths)) {
                Ok(()) => refused,
                Err(e) => refused.context(format!(
                    "{} left marked for commit: taking them back out after the refused commit failed ({e:#})",
                    paths.join(", ")
                )),
            })
        }
    }
}

/// What a lock commit is recorded under.
pub enum CommitMessage {
    /// A summary of which repos' lock entries changed.
    Generated,
    Given(String),
}

impl CommitMessage {
    pub fn from_flag(message: Option<String>) -> Self {
        message.map_or(Self::Generated, Self::Given)
    }
}

/// The paths of `dirty`, a status listing, that a commit carries: each one in
/// `authored` (and, with `manifest`, `rwv.lock` and `rwv.toml`), and, for an
/// untracked directory the listing collapses to `dir/`, the authored files
/// under it.
pub(crate) fn authored_among(
    project_dir: &Path,
    dirty: &[String],
    authored: &BTreeSet<String>,
    manifest: bool,
) -> Vec<String> {
    let mut found = Vec::new();
    for path in dirty {
        let own = authored.contains(path.as_str())
            || (manifest && (path == LockFile::FILE_NAME || path == Manifest::FILE_NAME));
        if own {
            found.push(path.clone());
        } else if path.ends_with('/') {
            found.extend(
                authored
                    .iter()
                    .filter(|file| {
                        file.starts_with(path.as_str()) && project_dir.join(file).is_file()
                    })
                    .cloned(),
            );
        }
    }
    found
}

/// The files of the project repo with uncommitted changes, or in no commit,
/// outside `rwv.lock`, `rwv.toml` and `authored`: edits no rwv commit carries.
pub(crate) fn unrelated_edits(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    authored: &BTreeSet<String>,
) -> anyhow::Result<Vec<String>> {
    Ok(views
        .checkout(vcs, project_dir)
        .map(|view| view.reported_paths())
        .context("failed to read project repo status")?
        .into_iter()
        .filter(|path| {
            path.as_str() != LockFile::FILE_NAME
                && path.as_str() != Manifest::FILE_NAME
                && !authored.contains(path.as_str())
        })
        .collect())
}

/// Say which edits a commit of the project repo left as they are.
pub(crate) fn report_left_edits(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &crate::manifest::ProjectName,
    project_dir: &Path,
    authored: &BTreeSet<String>,
) -> anyhow::Result<()> {
    let left = unrelated_edits(vcs, views, project_dir, authored)?;
    if left.is_empty() {
        return Ok(());
    }
    let seen = views
        .checkout(vcs, project_dir)
        .context("failed to read project repo status")?;
    let named: Vec<String> = left
        .iter()
        .map(|path| {
            let edit = seen.edits.iter().filter(|edit| &edit.path == path);
            let staged = edit.clone().any(|edit| edit.next_commit);
            let edited = edit.clone().any(|edit| edit.file);
            if !edit.clone().any(crate::vcs::Edit::is_tracked) {
                return format!("{path} (untracked)");
            }
            let how = match (staged, edited) {
                (true, true) => "marked for commit and edited",
                (true, false) => "marked for commit",
                _ => "edited",
            };
            format!("{path} ({how})")
        })
        .collect();
    eprintln!(
        "{}: uncommitted files left as they are: {}",
        crate::workspace::project_rel_path(project),
        named.join(", ")
    );
    Ok(())
}

/// Commit `rwv.lock` from `project_dir`, together with a dirty `rwv.toml`
/// and whatever of `authored` the run actually rewrote.
///
/// The lock is derived from the manifest and the member tips, so a manifest
/// edit it reflects belongs in the same commit. `authored` is the owned path
/// set of an intent verb that regenerated managed content against the same
/// tips this lock records; the two changes are one change and belong in one
/// commit. It is empty for a verb that authors nothing.
///
/// Changes outside that set are left as they are, staged or not, and named.
fn commit_lock_file(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    pending: &PendingLockCommit,
    authored: &BTreeSet<String>,
) -> anyhow::Result<()> {
    let project_dir = pending.project_dir.as_path();
    views.wrote_files(project_dir);
    // Files omitted from the dirty set — absent, or ignored by operator
    // policy — are omitted from the commit.
    let dirty = views
        .checkout(vcs, project_dir)
        .map(|view| view.reported_paths())
        .context("failed to read project repo status")?;
    let carried: Vec<String> = authored_among(project_dir, &dirty, authored, true)
        .into_iter()
        .filter(|path| path != LockFile::FILE_NAME)
        .collect();
    let mut paths = vec![LockFile::FILE_NAME];
    paths.extend(carried.iter().map(String::as_str));
    keep_staged_alone(vcs, views, pending, &paths)?;
    let committed = committed_lock(vcs, views, project_dir);

    let message = match &pending.message {
        CommitMessage::Generated => build_commit_message(
            &pending.new_lock,
            committed.as_ref(),
            paths.contains(&Manifest::FILE_NAME),
        ),
        CommitMessage::Given(message) => message.clone(),
    };
    if stage_and_commit(
        vcs,
        views,
        project_dir,
        &paths,
        &message,
        &pending.naming,
        decisions(pending, committed.as_ref()),
    )? {
        eprintln!("Committed {}", paths.join(", "));
    } else {
        eprintln!("Lock unchanged, nothing to commit.");
    }
    report_left_edits(vcs, views, &pending.project_name, project_dir, authored)
}

/// Keep what is marked for the next commit of `paths` where neither the commit
/// nor the file has it, before the files take its place.
fn keep_staged_alone(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    pending: &PendingLockCommit,
    paths: &[&str],
) -> anyhow::Result<()> {
    let dir = pending.project_dir.as_path();
    let seen = views.checkout(vcs, dir)?;
    let mut alone = Vec::new();
    for edit in seen
        .edits
        .iter()
        .filter(|edit| edit.next_commit && edit.file)
    {
        if !paths.contains(&edit.path.as_str()) {
            continue;
        }
        let was_the_files = edit.path == LockFile::FILE_NAME
            && views.handle(vcs, dir)?.next_commit_version(&edit.path)? == pending.before;
        if !was_the_files {
            alone.push(edit.path.as_str());
        }
    }
    if alone.is_empty() {
        return Ok(());
    }
    if let Some(kept) = views.keep_edits(vcs, dir)? {
        eprintln!(
            "{}: what was marked for commit of {} is kept as restore point {} \
             (`rwv restore-point list`)",
            crate::workspace::project_rel_path(&pending.project_name),
            alone.join(", "),
            kept.backup().name
        );
    }
    Ok(())
}

/// The record of each pin a person set that `pending` commits with others: what
/// `rwv member pin` would have recorded of it. A pin counts as one where nothing
/// says that rwv took it.
fn decisions(
    pending: &PendingLockCommit,
    committed: Option<&LockFile>,
) -> Vec<crate::vcs::Annotation> {
    let own = crate::owned_state::own_texts(&pending.project_dir).unwrap_or_default();
    let moved = pending
        .new_lock
        .iter_entries()
        .filter_map(|(member, entry)| {
            let from = committed?.get_entry(member)?.version.clone();
            let to = entry.version.clone();
            let followed = own.pins.get(member).is_some_and(|noted| {
                !noted.by_word && (&noted.pin, noted.over.as_ref()) == (&to, Some(&from))
            });
            if from == to || followed || pending.naming.names(member) {
                return None;
            }
            let repin = Repin {
                member: member.clone(),
                from: Some(from),
                to,
                verb: crate::repin::MEMBER_PIN.to_owned(),
            };
            Some(repin.annotation())
        });
    moved.collect()
}

/// Whether committing `new` as the lock of the project at `project_dir` makes
/// a commit: it differs from the lock HEAD holds, or `rwv.toml` has edits that
/// commit carries.
fn commit_pending(
    views: &crate::views::Views,
    project_dir: &Path,
    new: &LockFile,
) -> anyhow::Result<bool> {
    let vcs = project_vcs();
    let committed = committed_lock(vcs.as_ref(), views, project_dir)
        .map(|lock| render(&lock))
        .transpose()?;
    if committed.as_deref() != Some(render(new)?.as_str()) {
        return Ok(true);
    }
    Ok(views
        .checkout(vcs.as_ref(), project_dir)
        .map(|view| view.reported_paths())
        .context("failed to read project repo status")?
        .iter()
        .any(|path| path == Manifest::FILE_NAME))
}

pub(crate) fn committed_lock(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
) -> Option<LockFile> {
    let head = views.head(vcs, project_dir).ok()?;
    let text = views
        .store_handle(vcs, project_dir)
        .ok()?
        .history()
        .text(head.id(), LockFile::FILE_NAME)
        .ok()??;
    LockFile::from_json_str(&text).ok()
}

/// Execute `rwv lock` for the current workspace context.
///
/// Records each member `acting` selects at the commit its checkout is at,
/// moving a pin forward only: a member with no pin keeps none, one whose pin
/// a person set keeps that, and one that is behind or diverged from its pin is
/// refused, `--repo` included.
/// Every member is judged before anything is written.
///
/// When `dirty` is true, the uncommitted-changes check is skipped.
/// When `commit` is set, the lock file is staged and committed after writing.
/// `ctx` is the already-resolved invocation context (with `--project` baked
/// in when passed). Handlers must not re-resolve.
///
/// Pure snapshot: no integration hooks fire here. Install/build hooks are
/// part of activation (`rwv activate`), since the trigger for
/// ecosystem-lockfile refresh is workspace membership change, not
/// cross-repo snapshot.
pub fn lock(
    ctx: &WorkspaceContext,
    acting: &RepoFilter,
    dirty: bool,
    commit: Option<CommitMessage>,
) -> anyhow::Result<()> {
    let views = &crate::views::Views::new();
    crate::branch::require_record(views, ctx)?;
    let (project, _) = scope(ctx)?;
    let project_dir = crate::workspace::project_dir(ctx.active_path(), &project);
    crate::uncommitted::settle_project_drift(views, &project, &project_dir)?;
    if commit.is_some() {
        let vcs = crate::vcs::project_vcs();
        let seen =
            views.finish_own_in(vcs.as_ref(), &project_dir, crate::vcs::Operation::Commit)?;
        crate::vcs::refuse_interrupted(&project_dir, (*seen).clone())?;
        crate::commit_guard::refuse_commit_mid_operation(
            vcs.as_ref(),
            views,
            crate::workspace::project_rel_path(&project),
            &project_dir,
            Some(ctx.active_path()),
        )?;
    }
    crate::member_split_branch::note(ctx, acting, commit.is_some());
    let relocking = Relocking {
        verb: "lock",
        acting,
        dirty,
        first_pins: FirstPins::Withheld,
        unaligned: Unaligned::Refused,
        whole: WholeFile::default(),
        by_name: None,
        moved_as_refs: None,
    };
    if commit.is_some() {
        if let Some(whole) = crate::lock_commit::plan(views, ctx, &relocking)? {
            let left = crate::lock_commit::run(views, ctx, &relocking, whole, commit)?;
            return remainder(&left);
        }
    }
    let relocked = relock(views, ctx, &relocking, commit)?;
    if let Some(pending) = &relocked.pending {
        commit_project_lock(views, pending, &BTreeSet::new())?;
    }
    remainder(&relocked.left)
}

/// A pin a relock left as it was, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PinLeft {
    pub(crate) member: RepoPath,
    pub(crate) pin: CommitId,
    /// The commit that would have been recorded.
    stands: CommitId,
    /// Why nobody can say whether a person set it; `None` where one did.
    pub(crate) unknown: Option<String>,
}

impl PinLeft {
    fn report(&self, verb: &str) {
        let (member, pin) = (&self.member, self.pin.short());
        let why = match &self.unknown {
            None => "it was set by name".to_owned(),
            Some(why) => format!("nobody can say whether it was set by name: {why}"),
        };
        let at = match self.stands == self.pin {
            true => String::new(),
            false => format!("; the checkout is at {}", self.stands.short()),
        };
        eprintln!(
            "rwv {verb}: {member}: stays pinned at {pin}, for {why}{at}\n  \
             pin what is checked out, and follow it from there on\n    {}",
            follow_the_checkout(member)
        );
    }
}

/// The line that pins `member` at what is checked out, and lets the pin go on
/// with it.
pub(crate) fn follow_the_checkout(member: &RepoPath) -> String {
    let named = crate::workspace::quoted(&member.as_path());
    crate::workspace::spelled_here(format!("rwv member pin {named} HEAD --commit"))
}

/// How a run ends that left those pins: one whose checkout is elsewhere is not
/// recorded as it stands.
pub(crate) fn remainder(left: &[PinLeft]) -> anyhow::Result<()> {
    match left.iter().any(|left| left.stands != left.pin) {
        true => Err(crate::exit_status::CompletedWithRemainder.into()),
        false => Ok(()),
    }
}

/// What a relock did: the commit still to be made, and the pins it left.
pub(crate) struct Relocked {
    pub(crate) pending: Option<PendingLockCommit>,
    pub(crate) left: Vec<PinLeft>,
}

/// Whether a member with no pin is given one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FirstPins {
    /// It keeps none: only a verb that names a commit gives a first pin.
    Withheld,
    /// It takes the commit its checkout is at.
    Taken,
}

/// What a relock does with a member that is not where its plan puts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unaligned {
    /// The relock is refused.
    Refused,
    /// The run has just placed the member at the commit it records, so it is
    /// judged where that pin puts it; one still off keeps its pin and the
    /// relock reports where it sits.
    Placed,
}

/// One relock: the verb running it, the members it records and the rules it
/// records them under.
pub(crate) struct Relocking<'a> {
    pub(crate) verb: &'static str,
    pub(crate) acting: &'a RepoFilter,
    pub(crate) dirty: bool,
    pub(crate) first_pins: FirstPins,
    pub(crate) unaligned: Unaligned,
    pub(crate) whole: WholeFile<'a>,
    /// Members the verb names to re-pin, backward included.
    pub(crate) by_name: Option<&'a BTreeSet<RepoPath>>,
    /// Members whose branch, checked out nowhere, the verb moved or found
    /// holding its upstream: each pins that branch's tip, wherever its
    /// checkout is.
    pub(crate) moved_as_refs: Option<&'a BTreeMap<RepoPath, ResolvedRevisionId>>,
}

/// What a relock that commits the whole of `rwv.toml` adds to the plain one.
#[derive(Default)]
pub(crate) struct WholeFile<'a> {
    /// Members a setter's step moves first: judged and recorded by it.
    pub(crate) skipping: Option<&'a BTreeSet<RepoPath>>,
    /// Judge, write nothing.
    pub(crate) judge_only: bool,
}

/// How a member's new pin stands to its old one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    First,
    Same,
    Forward,
    ByName,
}

struct Recorded {
    path: RepoPath,
    dir: PathBuf,
    vcs_type: crate::manifest::VcsType,
    was: Option<CommitId>,
    to: ResolvedRevisionId,
    how: How,
}

/// What judging one member of a relock found: the lines to print, and the
/// pin to record, if it records one.
struct Judgment {
    lines: Vec<Judged>,
    record: Option<Recorded>,
    left: Option<PinLeft>,
}

impl Judgment {
    fn kept(lines: Vec<Judged>) -> Self {
        Self {
            lines,
            record: None,
            left: None,
        }
    }
}

/// The line for a pin that would move to a commit not descending from the one
/// it holds.
///
/// `repin` is the revision `rwv member pin` would pin the member at, where it
/// would succeed as printed; with none, no choice is printed.
pub(crate) fn backwards_line(
    repo: &RepoPath,
    dir: &Path,
    subject: impl std::fmt::Display,
    repin: Option<&str>,
) -> crate::diagnosis::Judging {
    let judging = State::PinBackwards
        .of(repo)
        .member()
        .checkout(dir)
        .bind("<m>", repo.as_str())
        .bind("<repo>", repo.as_str())
        .subject(subject);
    match repin {
        Some(rev) => judging.bind("<rev>", rev),
        None => judging.only(&[]),
    }
}

/// How a commit that does not descend from the pin stands to it, in words.
pub(crate) fn backwards_subject(
    what: &str,
    head: &ResolvedRevisionId,
    pin: &ResolvedRevisionId,
    relation: Relation,
) -> String {
    match relation {
        Relation::Behind(by) => {
            format!(
                "{what} {} is {by} commit(s) behind the pin {}",
                head.id().short(),
                pin.id().short()
            )
        }
        _ => format!(
            "{what} {} has diverged from the pin {}",
            head.id().short(),
            pin.id().short()
        ),
    }
}

/// Judge one member of a relock: what its checkout allows, and what it records.
#[allow(clippy::too_many_arguments)]
fn judge_member(
    views: &crate::views::Views,
    relocking: &Relocking<'_>,
    aligner: &Aligner,
    pins: &mut Pins<'_>,
    manifest: &Manifest,
    old: Option<&LockFile>,
    path: &RepoPath,
    entry: &crate::manifest::RepoEntry,
    dir: &Path,
    aligns: bool,
    refusals: &mut Report,
) -> anyhow::Result<Judgment> {
    let vcs = vcs_for(entry.vcs_type);
    let member = Member {
        path,
        entry,
        dir,
        vcs: vcs.as_ref(),
    };
    let plan = aligner
        .plan(views, &member, old)
        .map_err(|e| crate::untokened!(EnvironmentPassthrough, "{path}: {e:#}"))?;
    let mut lines: Vec<Judged> = Vec::new();

    if !relocking.dirty {
        let held =
            JudgedCheckout::here(path, dir).held_by_edits_alone(&*vcs, views, Counting::Tracked)?;
        refusals.extend(held.map(|held| held.member().by_verb(relocking.verb).judge(&*vcs)));
    }

    let branch_tip = relocking.moved_as_refs.and_then(|moved| moved.get(path));
    let placed = match (relocking.unaligned, views.head(&*vcs, dir)) {
        _ if branch_tip.is_some() => None,
        (Unaligned::Placed, Ok(head)) => Some(
            aligner
                .plan(
                    views,
                    &member,
                    Some(&with_pins(manifest, old, [(path, &head)])),
                )
                .map_err(|e| crate::untokened!(EnvironmentPassthrough, "{path}: {e:#}"))?,
        ),
        _ => None,
    };
    if let Some(off) = branch_tip
        .is_none()
        .then(|| aligner.refusal(views, &member, placed.as_ref().unwrap_or(&plan), path))
        .transpose()?
        .flatten()
    {
        match relocking.unaligned {
            Unaligned::Refused => refusals.add(off),
            Unaligned::Placed => {
                lines.push(off);
                return Ok(Judgment::kept(lines));
            }
        }
    }

    let was = old
        .and_then(|lock| lock.get_entry(path))
        .map(|e| e.version.clone());
    if let On::Branch { tip: None, .. } = views.on(&*vcs, dir)? {
        lines.extend(Aligner::pin_note(&member, &plan, path));
        return Ok(Judgment::kept(lines));
    }
    let head = match branch_tip {
        Some(tip) => tip.clone(),
        None => views
            .named_head(&*vcs, dir)
            .map_err(|e| crate::untokened!(EnvironmentPassthrough, "{path}: {e:#}"))?,
    };

    let unknown = match was.as_ref().map(|_| pins.written_over(path)) {
        Some(Verdict::Held { by, .. }) if by.iter().any(|by| matches!(by, Hold::PlaceOf(_))) => {
            return Err(crate::untokened!(
                Owed,
                "{path}: the project's folder leads to one of another workspace, whose lock \
                 is not this one's to write"
            ))
        }
        Some(Verdict::Held { .. }) => Some(None),
        Some(Verdict::Unknown(unknown)) => Some(Some(doubts(&unknown))),
        _ => None,
    };
    if let Some((unknown, pin)) = unknown.zip(was.clone()) {
        let (member, stands) = (path.clone(), head.id().clone());
        return Ok(Judgment {
            left: Some(PinLeft {
                member,
                pin,
                stands,
                unknown,
            }),
            ..Judgment::kept(lines)
        });
    }

    let how = match &plan.pin {
        Pin::None
            if relocking.first_pins == FirstPins::Withheld
                || matches!(plan.target, Target::AsFound) =>
        {
            lines.extend(aligner.status_lines(views, &member, old, path)?);
            lines.extend(Aligner::pin_note(&member, &plan, path));
            return Ok(Judgment::kept(lines));
        }
        Pin::None => How::First,
        Pin::Unreachable | Pin::At(_) => {
            let backwards = match &plan.pin {
                Pin::At(pin) => match views
                    .store_handle(&*vcs, dir)?
                    .history()
                    .relation(head.id(), pin.id())?
                {
                    Relation::Same => None,
                    Relation::Ahead(_) => None,
                    relation @ (Relation::Behind(_)
                    | Relation::Diverged { .. }
                    | Relation::Unrelated) => Some(backwards_subject(
                        "the checkout's commit",
                        &head,
                        pin,
                        relation,
                    )),
                },
                _ => Some(format!(
                    "the pin {} is in no ref here",
                    was.as_ref().map_or("", |v| v.short())
                )),
            };
            match backwards {
                None if matches!(&plan.pin, Pin::At(pin) if *pin == head) => How::Same,
                None => How::Forward,
                Some(_) if relocking.by_name.is_some_and(|named| named.contains(path)) => {
                    How::ByName
                }
                Some(subject) => {
                    let candidate = with_pins(manifest, old, [(path, &head)]);
                    let repin = crate::member_pin::pin_refusals(
                        views, aligner, &member, &candidate, aligns,
                    )?
                    .is_empty()
                    .then_some(head.id().as_str());
                    refusals.add(backwards_line(path, dir, subject, repin).judge(vcs.as_ref()));
                    return Ok(Judgment::kept(lines));
                }
            }
        }
    };
    if how != How::Same {
        if let Some(stopped) = refuse_stand_in(pins, views, vcs.as_ref(), path, dir, &head)? {
            refusals.add(stopped);
            return Ok(Judgment::kept(lines));
        }
    }
    Ok(Judgment {
        left: None,
        lines,
        record: Some(Recorded {
            path: path.clone(),
            dir: dir.to_path_buf(),
            vcs_type: entry.vcs_type,
            was,
            to: head,
            how,
        }),
    })
}

/// Refuse to take a pin from what stands in the place of the member's checkout,
/// or from one in use, which is `Some` where its state has words of its own.
fn refuse_stand_in(
    pins: &mut Pins<'_>,
    views: &crate::views::Views,
    vcs: &dyn Vcs,
    path: &RepoPath,
    dir: &Path,
    head: &ResolvedRevisionId,
) -> anyhow::Result<Option<Judged>> {
    let (held, unknown) = match pins.taken_from(vcs, path, dir) {
        Verdict::Held { by, unknown } => (by.into_iter().next(), unknown),
        Verdict::Unknown(unknown) => (None, unknown),
        _ => return Ok(None),
    };
    if let Some(Hold::Stopped(_)) = held {
        let judged = JudgedCheckout::here(path, dir).held_by_operation(vcs, views)?;
        if let Some(judged) = judged {
            return Ok(Some(judged.member().judge(vcs)));
        }
    }
    let update = "move it away, then run `rwv update`";
    let stands = |what: String, way_out: &str| {
        let lacks = match pins.lacked_by_its_clone(vcs, path, head.id()) {
            true => ", which the weave's own clone lacks",
            false => "",
        };
        let at = head.id().short();
        format!("{what} stands in the place of its checkout, at {at}{lacks}; {way_out}")
    };
    let why = match held {
        Some(Hold::Stopped(_)) => "an operation is stopped in it; `rwv doctor` names it".to_owned(),
        Some(Hold::UsedByAnotherProcess) => "another process is at work in it".to_owned(),
        Some(Hold::Clone(_)) => stands(
            "a full clone".to_owned(),
            "`rwv doctor --fix` puts the checkout there and sets the clone aside",
        ),
        Some(Hold::LinkedElsewhere { store, .. }) => {
            stands(format!("a checkout of the clone {store}"), update)
        }
        Some(Hold::Link { to, .. }) => stands(format!("a link to {}", to.display()), update),
        Some(_) => stands("no checkout of the weave's clone".to_owned(), update),
        None => format!("nobody can say what stands there: {}", doubts(&unknown)),
    };
    Err(crate::untokened!(
        Owed,
        "{path}: no pin is taken from there: {why}"
    ))
}

/// The project the invocation acts on, and the workweave directory when it
/// runs in one.
pub(crate) fn scope(
    ctx: &WorkspaceContext,
) -> anyhow::Result<(crate::manifest::ProjectName, Option<PathBuf>)> {
    Ok(match &ctx.checkout {
        Checkout::Primary { .. } => (ctx.require_active_project_on_disk()?.clone(), None),
        Checkout::Workweave { dir, project, .. } => {
            (project.clone(), Some(dir.as_path().to_path_buf()))
        }
    })
}

/// The lock a verb that keeps the pins it does not touch starts from: `None`
/// where there is none. One that does not parse refuses, as every read that
/// feeds a write does, since what is written would drop the pins it held.
pub(crate) fn read_old_lock(project_dir: &Path) -> anyhow::Result<Option<LockFile>> {
    let path = LockFile::path_in(project_dir);
    let text = match path.read_to_string() {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(anyhow::Error::new(e).context(format!("failed to read {path}"))),
    };
    lock_held(text.as_deref(), project_dir, LockSite::Checkout)
}

/// Where a lock read by [`lock_held`] was found, which says what mends it.
#[derive(Clone, Copy)]
pub(crate) enum LockSite<'a> {
    Checkout,
    Head,
    Commit(&'a crate::vcs::CommitId),
}

/// The lock `text` holds, as a checkout or a commit of the project in
/// `project_dir` holds it: `None` where there is none. A lock that does not
/// parse refuses, a newer rwv's naming the upgrade and any other naming where
/// it is and what mends it, so a lock built from what was read never drops a
/// pin or a field it could not read.
pub(crate) fn lock_held(
    text: Option<&str>,
    project_dir: &Path,
    site: LockSite<'_>,
) -> anyhow::Result<Option<LockFile>> {
    let Some(text) = text else {
        return Ok(None);
    };
    let path = LockFile::path_in(project_dir);
    let place = PathBuf::from(match site {
        LockSite::Checkout => path.to_string(),
        LockSite::Head => format!("{path} (at HEAD)"),
        LockSite::Commit(commit) => format!("{path} (at commit {commit})"),
    });
    let earlier = match site {
        LockSite::Commit(commit) => {
            crate::migrate::earlier_lock_at_commit(text, project_dir, commit)
        }
        LockSite::Checkout | LockSite::Head => crate::migrate::earlier_lock(text, &place),
    };
    if let Some(refusal) = earlier {
        return Err(refusal);
    }
    let e = match LockFile::from_json_str(text) {
        Ok(lock) => return Ok(Some(lock)),
        Err(e) => e,
    };
    let project = crate::manifest::ProjectName::new(
        project_dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
    )?;
    if e.downcast_ref::<crate::manifest::NewerRwvLock>().is_some() {
        return Err(crate::check::UnparseableProjectKind::refusal(
            e.context(format!("rwv.lock at {} does not read", place.display())),
            &project,
            project_vcs().as_ref(),
        ));
    }
    let cause = e.root_cause();
    let said = match site {
        LockSite::Checkout => format!(
            "rwv.lock does not parse: {cause}; {}",
            mends(project_dir, &project)
        ),
        LockSite::Head => format!(
            "rwv.lock at HEAD does not parse: {cause}; {}",
            mends(project_dir, &project)
        ),
        LockSite::Commit(commit) => match checkout_on(project_dir, commit) {
            Some(checkout) => format!(
                "rwv.lock at commit {commit} does not parse: {cause}; the project checkout {} \
                 stands on that commit, and there {}",
                crate::workspace::quoted(&checkout),
                mends(&checkout, &project)
            ),
            None => format!(
                "rwv.lock at commit {commit} does not parse: {cause}; no project checkout \
                 stands on that commit, and no verb rewrites a commit none stands on, so the \
                 operation needs a branch whose commits hold a lock that parses"
            ),
        },
    };
    Err(crate::diagnosis::State::UnparseableProjectMalformed
        .of(crate::workspace::project_rel_path(&project))
        .listing([said.as_str()])
        .judge(project_vcs().as_ref())
        .refused())
}

/// What mends the lock of the project checkout at `project_dir`, by which of
/// its working lock and the lock its HEAD holds parse.
fn mends(project_dir: &Path, project: &crate::manifest::ProjectName) -> String {
    let parses = |text: Option<String>| text.is_some_and(|t| LockFile::from_json_str(&t).is_ok());
    let working = parses(LockFile::path_in(project_dir).read_to_string().ok());
    let committed = parses(head_lock_text(&crate::views::Views::new(), project_dir));
    let workspace = crate::workspace::WorkspaceContext::resolve_unbound(project_dir).map_or_else(
        |_| project_dir.to_path_buf(),
        |ctx| ctx.active_path().to_path_buf(),
    );
    let line = |verb: &str| {
        crate::workspace::rwv_line(&workspace, &format!("{verb} --commit --project {project}"))
    };
    let lock = line("lock");
    match (working, committed) {
        (true, _) => format!("`{lock}` commits the working lock, which parses, keeping its pins"),
        (false, true) => format!(
            "`{}` puts back the lock HEAD holds, keeping its pins",
            crate::vcs::spelled_in(
                project_vcs().as_ref(),
                crate::vcs::Action::PutBackCommitted(&[LockFile::FILE_NAME]),
                project_dir,
            )
        ),
        (false, false) => format!(
            "restore it from an earlier commit, and `{lock}` commits it; where none has one that \
             reads, move rwv.lock out of the folder, and `{}` pins each member again",
            line("member pin <member> HEAD")
        ),
    }
}

/// The checkout of the project repo at `project_dir`'s store that stands on
/// `commit`, where one does.
pub(crate) fn checkout_on(project_dir: &Path, commit: &crate::vcs::CommitId) -> Option<PathBuf> {
    let view = crate::views::Views::new()
        .store(project_vcs().as_ref(), project_dir)
        .ok()?;
    view.checkout_dirs().into_iter().find(|dir| {
        dir.is_dir()
            && view
                .commit_recorded_at(dir)
                .is_some_and(|at| at.id() == commit)
    })
}

fn head_lock_text(views: &crate::views::Views, project_dir: &Path) -> Option<String> {
    let vcs = project_vcs();
    let head = views.head(vcs.as_ref(), project_dir).ok()?;
    views
        .store_handle(vcs.as_ref(), project_dir)
        .ok()?
        .history()
        .text(head.id(), LockFile::FILE_NAME)
        .ok()
        .flatten()
}

/// Refuse, before a verb writes anything, a project lock, working or at HEAD,
/// that does not parse.
pub(crate) fn refuse_unreadable_lock(project_dir: &Path) -> anyhow::Result<()> {
    read_old_lock(project_dir)?;
    refuse_unreadable_committed_lock(&crate::views::Views::new(), project_dir)
}

/// [`refuse_unreadable_lock`] for the lock the project's HEAD holds, which a
/// verb that commits its edit of the lock starts from whatever the working
/// lock says.
pub(crate) fn refuse_unreadable_committed_lock(
    views: &crate::views::Views,
    project_dir: &Path,
) -> anyhow::Result<()> {
    lock_held(
        head_lock_text(views, project_dir).as_deref(),
        project_dir,
        LockSite::Head,
    )
    .map(|_| ())
}

/// Refuse a detached workspace or project repo: there is no branch to record
/// the pins on.
pub(crate) fn refuse_detached(
    views: &crate::views::Views,
    aligner: &Aligner,
    _project: &crate::manifest::ProjectName,
) -> anyhow::Result<()> {
    if aligner.standing != ProjectStanding::Detached && aligner.mode != Mode::Detached {
        return Ok(());
    }
    Err(aligner
        .project_detached(views)?
        .judge(project_vcs().as_ref())
        .refused())
}

/// Record the members `relocking` selects in `rwv.lock`, every other pin as it
/// was. Every member is judged first, and the relock refuses with all that it
/// found before anything is written.
///
/// Returns the pending commit when `commit` is set; the caller finishes with
/// [`commit_project_lock`], after any authoring pass of its own.
pub(crate) fn relock(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    relocking: &Relocking<'_>,
    commit: Option<CommitMessage>,
) -> anyhow::Result<Relocked> {
    let (project_name, workweave_dir) = scope(ctx)?;

    let project_dir = project_dir(ctx.active_path(), &project_name);
    let project = Project::from_dir_skip_lock(&project_dir, project_name.clone())
        .with_context(|| format!("failed to load project '{}'", project_name))?;
    let lock_path = LockFile::path_in(&project_dir);
    let before = lock_path.read_to_string().ok();
    let old = read_old_lock(&project_dir)?;

    let aligner = Aligner::open(
        views,
        ctx.active_path(),
        &project_name,
        Accounting::scan_sharing(views, ctx.primary_path(), ctx.active_path(), &project_name)?,
    )?;
    refuse_detached(views, &aligner, &project_name)?;

    let session = crate::workspace::WorkspaceSession::new(ctx.active_path());
    let (projects, manifest) = (project_vcs(), &project.manifest);
    let files = ProjectFiles::new(
        projects.as_ref(),
        &session,
        &project_name,
        manifest,
        manifest,
    );
    let mut pins = Pins::of(
        projects.as_ref(),
        files,
        ctx.active_path(),
        workweave_dir.is_some().then(|| ctx.primary_path()),
        relocking.by_name.into_iter().flatten(),
    );

    let mut refusals = Report::default();
    let mut failures: Vec<String> = Vec::new();
    let mut left: Vec<PinLeft> = Vec::new();
    let mut recorded: Vec<Recorded> = Vec::new();
    let mut lines: Vec<Judged> = Vec::new();
    let mut acted = 0usize;
    for (path, entry) in project.manifest.iter_entries() {
        if !relocking.acting.matches(path, entry.role) {
            continue;
        }
        acted += 1;
        if relocking
            .whole
            .skipping
            .is_some_and(|skipping| skipping.contains(path))
        {
            continue;
        }
        let checkout = crate::workspace::member_checkout_dir(
            path,
            ctx.primary_path(),
            workweave_dir.as_deref(),
        );
        if !checkout.path().exists() {
            failures.push(format!(
                "{path}: clone missing on disk; run `rwv update` to re-materialize it, then \
                 re-run `rwv {}`",
                relocking.verb
            ));
            continue;
        }
        let aligns = workweave_dir.is_none() || checkout.is_workweave_slot();
        match judge_member(
            views,
            relocking,
            &aligner,
            &mut pins,
            &project.manifest,
            old.as_ref(),
            path,
            entry,
            checkout.path(),
            aligns,
            &mut refusals,
        ) {
            Ok(judgment) => {
                lines.extend(judgment.lines);
                recorded.extend(judgment.record);
                left.extend(judgment.left);
            }
            Err(e) => failures.push(format!("{e:#}")),
        }
    }
    if acted == 0 && !relocking.acting.is_empty() {
        crate::refuse!(
            crate::refusal::RefusalKind::RepoNotInManifest,
            "--repo selects no member of the manifest"
        );
    }
    if !failures.is_empty() {
        if refusals.is_empty() {
            return Err(crate::untokened!(Tally, "{}", failures.join("\n")));
        }
        for failure in &failures {
            refusals.note(failure);
        }
    }
    refusals.into_result()?;
    if relocking.whole.judge_only {
        return Ok(Relocked {
            pending: None,
            left,
        });
    }

    let new = with_pins(
        &project.manifest,
        old.as_ref(),
        recorded.iter().map(|one| (&one.path, &one.to)),
    );
    let text = render(&new)?;
    if commit.is_some() && commit_pending(views, &project_dir, &new)? {
        let vcs = project_vcs();
        crate::commit_identity::require(relocking.verb, [(vcs.as_ref(), project_dir.as_path())])?;
    }
    if before.as_deref() == Some(text.as_str()) {
        eprintln!("{lock_path} is unchanged");
    } else {
        write_lock_in(views, &new, &project_dir)?;
        eprintln!("Wrote {lock_path}");
    }
    report_recorded(views, relocking, ctx, &project_name, &recorded);
    left.iter().for_each(|left| left.report(relocking.verb));
    crate::entry_report::report(
        views,
        relocking.verb,
        ctx,
        &aligner,
        &project_dir,
        &project.manifest,
        false,
    );
    if !lines.is_empty() {
        let mut report = Report::default();
        for line in lines {
            report.add(line);
        }
        eprint!("{}", report.render(relocking.verb));
    }

    let pending = commit.map(|message| PendingLockCommit {
        project_name,
        project_dir,
        before,
        new_lock: new,
        message,
        naming: Naming::Unnamed,
    });
    Ok(Relocked { pending, left })
}

/// `old` restricted to the members of `manifest`, each of `pins` recorded at
/// its commit under the url the manifest gives it.
pub(crate) fn with_pins<'a>(
    manifest: &Manifest,
    old: Option<&LockFile>,
    pins: impl IntoIterator<Item = (&'a RepoPath, &'a ResolvedRevisionId)>,
) -> LockFile {
    let mut new = LockFile {
        repositories: BTreeMap::new(),
    };
    for (path, _) in manifest.iter_entries() {
        if let Some(held) = old.and_then(|lock| lock.get_entry(path)) {
            new.insert_entry(path.clone(), held.clone());
        }
    }
    for (path, to) in pins {
        let entry = manifest
            .get_entry(path)
            .expect("a pinned member is a member of the manifest");
        new.insert_entry(
            path.clone(),
            LockEntry {
                vcs_type: entry.vcs_type,
                url: entry.url.clone(),
                version: to.id().clone(),
            },
        );
    }
    new
}

/// The line for a pin moved by name from `was` to `to`.
fn repinned_line(verb: &str, path: &RepoPath, was: &str, to: &str) -> String {
    format!("rwv {verb}: {path}: re-pinned {was} to {to}, by name")
}

/// Report a pin moved by name from `was` to `to` where `to` does not descend
/// from `was`.
pub(crate) fn report_backward_repin(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    verb: &str,
    path: &RepoPath,
    was: &ResolvedRevisionId,
    to: &ResolvedRevisionId,
) -> anyhow::Result<()> {
    if was != to
        && matches!(
            views
                .store_handle(vcs, dir)?
                .history()
                .relation(to.id(), was.id())?,
            Relation::Behind(_) | Relation::Diverged { .. } | Relation::Unrelated
        )
    {
        eprintln!(
            "{}",
            repinned_line(verb, path, was.id().short(), to.id().short())
        );
    }
    Ok(())
}

/// Say what the relock did that the lock file does not show: a first pin, a
/// pin moved backward by name, and a forward move over commits another
/// project's lock does not pin.
fn report_recorded(
    views: &crate::views::Views,
    relocking: &Relocking<'_>,
    ctx: &WorkspaceContext,
    project: &crate::manifest::ProjectName,
    recorded: &[Recorded],
) {
    let verb = relocking.verb;
    let mut live = None;
    for one in recorded {
        let path = &one.path;
        let to = one.to.id().short();
        match one.how {
            How::Same => {}
            How::First => eprintln!("rwv {verb}: {path}: pinned at {to}; it had no pin"),
            How::ByName => eprintln!(
                "{}",
                repinned_line(
                    verb,
                    path,
                    one.was.as_ref().map_or("", |was| was.short()),
                    to
                )
            ),
            How::Forward => {
                let vcs = vcs_for(one.vcs_type);
                let Some(was) = one.was.as_ref().and_then(|was| {
                    views
                        .handle(&*vcs, &one.dir)
                        .ok()?
                        .resolve_spelled(&Spelled::in_lock(was.as_str()))
                        .ok()?
                }) else {
                    continue;
                };
                let Ok(unpushed) = views.store_handle(&*vcs, &one.dir).and_then(|store| {
                    let range = views
                        .store(&*vcs, &one.dir)?
                        .unpushed_beyond(one.to.id(), was.id());
                    store.history().commits(&range)
                }) else {
                    continue;
                };
                if unpushed.is_empty() {
                    continue;
                }
                let live = live.get_or_insert_with(|| {
                    crate::pins::live_pins_sharing(
                        views,
                        ctx.primary_path(),
                        ctx.active_path(),
                        project,
                    )
                    .unwrap_or_default()
                });
                let others: BTreeSet<String> = live
                    .get(path)
                    .into_iter()
                    .flatten()
                    .filter(|pin| &pin.project != project)
                    .map(|pin| pin.project.to_string())
                    .collect();
                if others.is_empty() {
                    continue;
                }
                eprintln!(
                    "rwv {verb}: {path}: pins {} unpushed commit(s) beyond {}, which the lock \
                     of project {} does not pin: {}",
                    unpushed.len(),
                    was.id().short(),
                    others.into_iter().collect::<Vec<_>>().join(", "),
                    unpushed
                        .iter()
                        .map(|c| c.id.short())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
        }
    }
}

/// A written `rwv.lock` and what committing it needs.
///
/// [`lock`] is the whole of `rwv lock`; a verb that also authors managed
/// content splits it, because the authoring pass has to run between the
/// write and the commit for both changes to land together.
pub(crate) struct PendingLockCommit {
    project_name: crate::manifest::ProjectName,
    project_dir: PathBuf,
    /// The lock as the file had it before the verb.
    before: Option<String>,
    new_lock: LockFile,
    message: CommitMessage,
    naming: Naming,
}

impl PendingLockCommit {
    pub(crate) fn new(
        project_name: crate::manifest::ProjectName,
        project_dir: PathBuf,
        before: Option<String>,
        new_lock: LockFile,
        message: CommitMessage,
    ) -> Self {
        Self {
            project_name,
            project_dir,
            before,
            new_lock,
            message,
            naming: Naming::Unnamed,
        }
    }

    /// The commit re-pins `members` by name, as `verb`.
    pub(crate) fn by_name(
        mut self,
        verb: &'static str,
        members: impl IntoIterator<Item = RepoPath>,
    ) -> Self {
        self.naming = Naming::by_name(verb, members);
        self
    }
}

/// Commit a written `rwv.lock`, carrying whatever of `authored` the caller
/// rewrote against the same tips.
pub(crate) fn commit_project_lock(
    views: &crate::views::Views,
    pending: &PendingLockCommit,
    authored: &BTreeSet<String>,
) -> anyhow::Result<()> {
    commit_lock_file(project_vcs().as_ref(), views, pending, authored)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lock written outside a commit is one the views read again: a view
    /// held from before the write would show the checkout without it.
    #[test]
    fn a_lock_written_for_a_later_commit_is_in_the_next_view() {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path();
        let git = |args: &[&str]| {
            let out = crate::test_env::command("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q", "--initial-branch=main"]);
        std::fs::write(dir.join(LockFile::FILE_NAME), "{}\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "a"]);
        let vcs = project_vcs();
        let views = crate::views::Views::new();
        assert!(views.checkout(vcs.as_ref(), dir).unwrap().edits.is_empty());

        let lock: LockFile = serde_json::from_str("{\"repositories\": {}}").unwrap();
        write_lock_in(&views, &lock, dir).unwrap();

        let edits = views.checkout(vcs.as_ref(), dir).unwrap().edits.clone();
        assert!(
            edits.iter().any(|e| e.path == LockFile::FILE_NAME),
            "{edits:?}"
        );
    }
}
