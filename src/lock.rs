//! Lock logic: record where member checkouts are as `rwv.lock`'s pins.

use crate::alignment::{Accounting, Aligner, Member, Mode, Pin, ProjectStanding, Target};
use crate::diagnosis::{ChoiceId, Judged, Report, State};
use crate::integrations::merge::holds_text;
use crate::manifest::{
    LockEntry, LockFile, Manifest, Project, RepoPath, ResolvedLockEntry, ResolvedLockFile,
};
use crate::manifest_commit::{commit_taken, of_tools, own_parts, report_left, Taken};
use crate::pins::{Following, OffPin};
use crate::repin::{pins_of, Naming};
use crate::selector::RepoFilter;
use crate::uncommitted::{Counting, JudgedCheckout};
use crate::vcs::{project_vcs, vcs_for, CommitId, On, Relation, ResolvedRevisionId, Vcs};
use crate::whose::facts::Digest;
use crate::whose::parts::ProjectFiles;
use crate::whose::pins::{doubts, Pins, Whose};
use crate::whose::{Hold, Verdict};
use crate::workspace::{project_dir, Checkout, WorkspaceContext};
use anyhow::Context;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Build a commit message summarizing which repos' lock entries changed or were dropped,
/// and naming the other files it `records`.
///
/// When `old_lock` is `None` (fresh lock), all repos appear in the list.
/// Otherwise, only repos whose version changed are listed.
pub(crate) fn build_commit_message(
    new_lock: &LockFile,
    old_lock: Option<&LockFile>,
    records: &[&str],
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
    if !records.is_empty() {
        summary.push(format!("record {}", records.join(", ")));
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
/// changed. Returns whether it was written: one that stands there already
/// isn't. A lock committed alone goes through
/// [`crate::views::Views::write_in_checkout`] instead.
pub fn write_lock_in<L: serde::Serialize>(
    views: &crate::views::Views,
    lock: &L,
    project_dir: &Path,
) -> anyhow::Result<bool> {
    let (is_written, noted) = put_lock(views, lock, project_dir, Put::Published)?;
    if let Some(noted) = noted {
        crate::owned_state::wrote_lock(
            project_dir,
            &noted.json,
            &noted.lock,
            noted.before.as_ref(),
            noted.committed.as_ref(),
        )?;
    }
    Ok(is_written)
}

/// [`write_lock_in`] into a folder nobody sees yet, flushing nothing, and
/// leaving what rwv notes of the lock to the caller's one write of the ledger.
pub(crate) fn lay_lock_in<L: serde::Serialize>(
    views: &crate::views::Views,
    lock: &L,
    project_dir: &Path,
) -> anyhow::Result<impl FnOnce(&mut crate::owned_state::OwnTexts)> {
    let (_, noted) = put_lock(views, lock, project_dir, Put::Laid)?;
    Ok(move |own: &mut crate::owned_state::OwnTexts| {
        if let Some(noted) = noted {
            own.notes_lock(
                noted.json.as_bytes(),
                &noted.lock,
                noted.before.as_ref(),
                noted.committed.as_ref(),
            );
        }
    })
}

#[derive(Clone, Copy)]
enum Put {
    Published,
    Laid,
}

struct LockPut {
    json: String,
    lock: LockFile,
    before: Option<LockFile>,
    committed: Option<LockFile>,
}

fn put_lock<L: serde::Serialize>(
    views: &crate::views::Views,
    lock: &L,
    project_dir: &Path,
    how: Put,
) -> anyhow::Result<(bool, Option<LockPut>)> {
    let json = render(lock)?;
    let path = LockFile::path_in(project_dir);
    let is_written = !holds(views, project_dir, &json);
    let read = |text: &str| LockFile::from_json_str(text).ok();
    let before = path.read_to_string().ok().and_then(|text| read(&text));
    if is_written {
        let written = match how {
            Put::Published => path.publish(json.as_bytes()),
            Put::Laid => path.lay(json.as_bytes()).map_err(Into::into),
        }
        .with_context(|| format!("failed to write {path}"));
        views.wrote_files(project_dir);
        written?;
    }
    let Some(lock) = read(&json) else {
        return Ok((is_written, None));
    };
    let committed = committed_lock(project_vcs().as_ref(), views, project_dir);
    let put = LockPut {
        json,
        lock,
        before,
        committed,
    };
    Ok((is_written, Some(put)))
}

/// Whether the lock of the project at `project_dir` is `text` already. A
/// checkout that converts line endings holds it with its own, and has the file
/// down as edited once another size stands there.
fn holds(views: &crate::views::Views, project_dir: &Path, text: &str) -> bool {
    let Ok(held) = LockFile::path_in(project_dir).read() else {
        return false;
    };
    let is_edited = || {
        let seen = views.checkout(project_vcs().as_ref(), project_dir);
        seen.is_ok_and(|seen| seen.edits.iter().any(|e| e.path == LockFile::FILE_NAME))
    };
    held == text.as_bytes() || (holds_text(&held, text) && !is_edited())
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

/// Say which edits a commit of the project repo left as they are, but for
/// those of `rwvs_alone`.
pub(crate) fn report_left_edits(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &crate::manifest::ProjectName,
    project_dir: &Path,
    rwvs_alone: &BTreeSet<String>,
) -> anyhow::Result<()> {
    let left = views.checkout(vcs, project_dir);
    let mut left = left
        .map(|view| view.reported_paths())
        .context("failed to read project repo status")?;
    left.retain(|path| !rwvs_alone.contains(path));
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

/// Commit `rwv.lock`, together with a changed `rwv.toml`, for the lock is
/// derived from it, and, where the run `regenerated` them, rwv's part of the
/// files it asks for.
///
/// Changes outside that set are left as they are, staged or not, and named.
fn commit_lock_file(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    pending: &PendingLockCommit,
    made: Option<&BTreeSet<String>>,
) -> anyhow::Result<()> {
    let PendingLockCommit {
        project_name: project,
        project_dir: dir,
        root,
        ..
    } = pending;
    views.wrote_files(dir);
    let on_disk = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
    let session = crate::workspace::WorkspaceSession::new(root);
    let before = crate::manifest_commit::committed_manifest(vcs, views, dir)?;
    let before = before.as_ref().unwrap_or(&on_disk);
    let files = ProjectFiles::new(vcs, &session, project, before, &on_disk);
    let seen = views
        .checkout(vcs, dir)
        .context("failed to read project repo status")?;
    let changed = seen.reported_paths();
    let mut taken = vec![Taken::the_file(vcs, files.at(), LockFile::FILE_NAME)?];
    match changed.iter().any(|path| path == Manifest::FILE_NAME) {
        true => taken.push(Taken::the_file(vcs, files.at(), Manifest::FILE_NAME)?),
        false => taken.extend(Taken::hidden(vcs, views, files.at(), Manifest::FILE_NAME)?),
    }
    keep_marked_alone(vcs, views, pending, &taken)?;
    let mut records = taken.len();
    let own = match made {
        Some(_) => own_parts(vcs, views, dir, &files)?,
        None => parts_brought_along(vcs, views, root, &files, &on_disk)?,
    };
    if made.is_none() {
        records += own.len();
    }
    let made = made.cloned().unwrap_or_default();
    let (of_tools, old_locks) = of_tools(vcs, views, root, &files, &own, &made)?;
    taken.extend(own.into_iter().chain(of_tools));
    let committed = committed_lock(vcs, views, dir);
    let message = match &pending.message {
        CommitMessage::Generated => {
            let records = taken[1..records].iter().map(|taken| taken.path.as_str());
            let records: Vec<&str> = records.collect();
            build_commit_message(&pending.new_lock, committed.as_ref(), &records)
        }
        CommitMessage::Given(message) => message.clone(),
    };
    let (lock, naming) = (Some(&pending.new_lock), &pending.naming);
    if !commit_taken(vcs, views, dir, &taken, &message, lock, naming)? {
        eprintln!("Lock unchanged, nothing to commit.");
    }
    old_locks.report(vcs, root, dir);
    report_left(vcs, views, root, project, &on_disk)
}

/// rwv's part of each file where it isn't the committed one as it stands, made
/// for `manifest` on disk and for the commit.
fn parts_brought_along(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    root: &Path,
    files: &ProjectFiles<'_>,
    manifest: &Manifest,
) -> anyhow::Result<Vec<Taken>> {
    let dir = &files.at().0;
    let differing = files.parts_not_as_committed()?;
    let missing = crate::integration_runner::missing_active_members(root, manifest.iter_entries());
    if differing.is_empty() || !missing.is_empty() {
        return Ok(Vec::new());
    }
    let named = differing.values().copied().collect();
    let written = crate::activate::author_parts(root, files.project(), manifest, &named);
    views.wrote_files(dir);
    let parts = |paths: Vec<&str>| format!("rwv's part of {}", paths.join(", "));
    let own = written.and_then(|written| {
        if !written.is_empty() {
            let written = parts(written.iter().map(String::as_str).collect());
            eprintln!("{written} is written anew, as rwv.toml has it");
        }
        own_parts(vcs, views, dir, files)
    });
    match own {
        Ok(mut own) => {
            own.retain(|own| differing.contains_key(&own.path));
            Ok(own)
        }
        Err(e) => {
            let left = parts(differing.keys().map(String::as_str).collect());
            eprintln!("[warning] core: {left} could not be written anew: {e:#}");
            Ok(Vec::new())
        }
    }
}

/// [`keep_marked`] of those of `taken` where neither the commit nor the file
/// has what is marked.
fn keep_marked_alone(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    pending: &PendingLockCommit,
    taken: &[Taken],
) -> anyhow::Result<()> {
    let seen = views.checkout(vcs, &pending.project_dir)?;
    let before = pending.before.as_deref().map(str::as_bytes).map(Digest::of);
    let alone: Vec<&str> = taken
        .iter()
        .filter(|taken| {
            let mut edits = seen.edits.iter();
            let was_the_files = taken.path == LockFile::FILE_NAME
                && taken.marked.as_deref().map(Digest::of) == before;
            !was_the_files
                && edits.any(|edit| edit.path == taken.path && edit.next_commit && edit.file)
        })
        .map(|taken| taken.path.as_str())
        .collect();
    keep_marked(
        vcs,
        views,
        crate::workspace::project_rel_path(&pending.project_name),
        &pending.project_dir,
        &alone,
    )
}

/// [`keep_marked`] of `path`, where neither the commit nor the file has what is
/// marked.
pub(crate) fn keep_marked_where_alone(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    path: &str,
) -> anyhow::Result<()> {
    let seen = views.checkout(vcs, dir)?;
    let mut edits = seen.edits.iter();
    match edits.any(|edit| edit.path == path && edit.next_commit && edit.file) {
        true => keep_marked(vcs, views, dir.display(), dir, &[path]),
        false => Ok(()),
    }
}

/// Keep what is marked for the next commit of `alone`, before another text
/// takes its place.
pub(crate) fn keep_marked(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: impl std::fmt::Display,
    dir: &Path,
    alone: &[&str],
) -> anyhow::Result<()> {
    if alone.is_empty() {
        return Ok(());
    }
    if let Some(kept) = views.keep_edits(vcs, dir)? {
        eprintln!(
            "{project}: what was marked for commit of {} is kept as restore point {} \
             (`rwv restore-point list`)",
            alone.join(", "),
            kept.backup().name
        );
    }
    Ok(())
}

/// The members whose pins in `lock` aren't those of the `committed` one.
pub(crate) fn uncommitted_pins(
    lock: Option<&LockFile>,
    committed: Option<&LockFile>,
) -> BTreeSet<RepoPath> {
    let committed = pins_of(committed);
    let pins = pins_of(lock).into_iter();
    pins.filter(|(member, pin)| committed.get(member) != Some(pin))
        .map(|(member, _)| member)
        .collect()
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
    let relocking = Relocking {
        verb: "lock",
        acting,
        dirty,
        first_pins: FirstPins::Withheld,
        unaligned: Unaligned::Refused,
        skipping: None,
        by_name: None,
        moved_as_refs: None,
    };
    remainder(&crate::setter::lock(ctx, &relocking, commit.as_ref())?)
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
            "rwv {verb}: {member}: stays pinned at {pin}, for {why}{at}\n  {}\n    {}",
            crate::diagnosis::ChoiceId::FollowCheckout.row().phrase,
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
    /// Members the relock leaves alone, each with its pin as it was: another
    /// step records them, or the verb left them where they stand.
    pub(crate) skipping: Option<&'a BTreeSet<RepoPath>>,
    /// Members the verb names to re-pin, backward included.
    pub(crate) by_name: Option<&'a BTreeSet<RepoPath>>,
    /// Members whose branch, checked out nowhere, the verb moved or found
    /// holding its upstream: each pins that branch's tip, wherever its
    /// checkout is.
    pub(crate) moved_as_refs: Option<&'a BTreeMap<RepoPath, ResolvedRevisionId>>,
}

/// How a member's new pin stands to its old one.
#[derive(Debug, Clone, PartialEq, Eq)]
enum How {
    First,
    Same,
    Forward,
    ByName,
    /// The branch was rewritten off the old one: the line that says so.
    Follows(String),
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
        Some(rev) => judging
            .bind("<rev>", rev)
            .without(&[ChoiceId::BringPinBack, ChoiceId::FollowCheckout]),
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
    following: &Following<'_>,
    pins: &mut Pins<'_>,
    whose: Option<&Whose>,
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
    let is_named = relocking.by_name.is_some_and(|named| named.contains(path));
    let tip = branch_tip.map_or_else(|| views.head(&*vcs, dir), |tip| Ok(tip.clone()));
    let off = match (&plan.pin, &tip, whose) {
        (Pin::At(pin), Ok(tip), Some(Whose::Rwvs) | None) => {
            let store = views.store_handle(&*vcs, dir)?;
            match store.history().is_ancestor(pin.id(), tip.id())? {
                true => None,
                false => Some(following.off_pin(&member, tip, pin, &Whose::Rwvs)?),
            }
        }
        _ => None,
    };
    let follows = matches!(off, Some(OffPin::Follows(_)));
    let placed = match (relocking.unaligned, &tip) {
        _ if branch_tip.is_some() => None,
        (unaligned, Ok(head)) if follows || unaligned == Unaligned::Placed => Some(
            aligner
                .plan(
                    views,
                    &member,
                    Some(&with_pins(manifest, old, [(path, head)])),
                )
                .map_err(|e| crate::untokened!(EnvironmentPassthrough, "{path}: {e:#}"))?,
        ),
        _ => None,
    };
    if let Some(off) = branch_tip
        .is_none()
        .then(|| aligner.stand_in(views, &member))
        .is_some_and(|standing| standing.is_none())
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

    let unknown = match whose {
        Some(Whose::Persons) => Some(None),
        Some(Whose::NobodyCanSay(why)) => Some(Some(why.clone())),
        Some(Whose::Rwvs) | None => None,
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
        Pin::At(pin) if *pin == head => How::Same,
        Pin::At(_) if off.is_none() => How::Forward,
        _ if is_named => How::ByName,
        _ => {
            let off = off.unwrap_or_else(|| {
                let was = was.as_ref().map_or("", |v| v.short());
                let subject = format!("the pin {was} is in no ref here");
                let line = backwards_line(path, dir, subject, Some(head.id().as_str()));
                OffPin::Asks(Box::new(line))
            });
            match off {
                OffPin::Follows(line) => How::Follows(line),
                OffPin::Asks(judging) => {
                    let candidate = with_pins(manifest, old, [(path, &head)]);
                    let runs = crate::member_pin::pin_refusals(
                        views, aligner, &member, &candidate, aligns,
                    )?
                    .is_empty();
                    let judging = match runs {
                        true => *judging,
                        false => judging.without(&[ChoiceId::C25, ChoiceId::FollowCheckout]),
                    };
                    refusals.add(judging.judge(vcs.as_ref()));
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
    let stands = |what: String| {
        let lacks = match pins.lacked_by_its_clone(vcs, path, head.id()) {
            true => ", which the weave's own clone lacks",
            false => "",
        };
        let at = head.id().short();
        format!(
            "{what} stands in the place of its checkout, at {at}{lacks}; move it away, then run \
             `rwv update`"
        )
    };
    let why = match held {
        Some(Hold::Stopped(_)) => "an operation is stopped in it; `rwv doctor` names it".to_owned(),
        Some(Hold::UsedByAnotherProcess) => "another process is at work in it".to_owned(),
        Some(Hold::Clone(_)) => {
            let linked = match crate::workweave::linked_to(vcs, views, dir) {
                Ok(linked) => crate::workweave::links_again(&linked),
                Err(e) => format!("; {e:#}"),
            };
            stands("a full clone".to_owned()) + &linked
        }
        Some(Hold::LinkedElsewhere { store, .. }) => {
            stands(format!("a checkout of the clone {store}"))
        }
        Some(Hold::Link { to, .. }) => stands(format!("a link to {}", to.display())),
        Some(_) => stands("no checkout of the weave's clone".to_owned()),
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

/// A project's `rwv.toml` and `rwv.lock` as a relock finds them.
pub(crate) struct ToRelock<'a> {
    pub(crate) project: &'a crate::manifest::ProjectName,
    pub(crate) manifest: &'a Manifest,
    pub(crate) old: Option<LockFile>,
    pub(crate) committed: Option<LockFile>,
    pub(crate) commits: bool,
    /// Members the commit before doesn't list: each is given its first pin,
    /// but where a person typed one.
    pub(crate) added: &'a [RepoPath],
}

/// What the members were found to be at, before anything is written.
pub(crate) struct Judging {
    pub(crate) aligner: Aligner,
    pub(crate) refusals: Report,
    pub(crate) left: Vec<PinLeft>,
    /// Whose the pins are that were there before.
    pub(crate) whose: BTreeMap<RepoPath, Whose>,
    old: Option<LockFile>,
    failures: Vec<String>,
    recorded: Vec<Recorded>,
    /// What the caller pins elsewhere than where the checkout stands.
    pinned: Vec<(RepoPath, ResolvedRevisionId)>,
    lines: Vec<Judged>,
}

impl Judging {
    /// Refused with all that was found.
    pub(crate) fn settled(&mut self) -> anyhow::Result<()> {
        let mut refusals = std::mem::take(&mut self.refusals);
        if !self.failures.is_empty() {
            if refusals.is_empty() {
                return Err(crate::untokened!(Tally, "{}", self.failures.join("\n")));
            }
            for failure in &self.failures {
                refusals.note(failure);
            }
        }
        refusals.into_result()
    }

    /// Have the run refused, with this line among the others.
    pub(crate) fn lacks(&mut self, line: String) {
        self.failures.push(line);
    }

    /// Have the lock pin `member`, which `skipping` left out, at `pin`.
    pub(crate) fn records(&mut self, member: &RepoPath, pin: ResolvedRevisionId) {
        self.whose.insert(member.clone(), Whose::Rwvs);
        self.pinned.push((member.clone(), pin));
    }

    /// Have the lock leave `member` at `pin`, which rwv didn't set, though its checkout
    /// comes to `stands`.
    pub(crate) fn leaves(&mut self, member: &RepoPath, pin: &CommitId, stands: &CommitId) {
        let unknown = match self.whose.get(member) {
            Some(Whose::NobodyCanSay(why)) => Some(why.clone()),
            _ => None,
        };
        self.left.push(PinLeft {
            member: member.clone(),
            pin: pin.clone(),
            stands: stands.clone(),
            unknown,
        });
    }

    /// The lock as it is to be, for the members of `manifest`.
    pub(crate) fn lock(&self, manifest: &Manifest) -> LockFile {
        let recorded = self.recorded.iter().map(|one| (&one.path, &one.to));
        let pinned = self.pinned.iter().map(|(path, pin)| (path, pin));
        with_pins(manifest, self.old.as_ref(), recorded.chain(pinned))
    }

    /// What a commit of the lock says of its pins.
    pub(crate) fn naming(&self) -> Naming {
        let recorded = self.recorded.iter();
        let followed = recorded.filter(|one| matches!(one.how, How::Follows(_)));
        let followed = followed.map(|one| one.path.clone());
        Naming::of_those_left(&self.whose).and_by_name(crate::remap::REBASE_VERB, followed)
    }

    /// Say what the lock at `path` doesn't show, once it is written.
    pub(crate) fn tell(
        &mut self,
        views: &crate::views::Views,
        ctx: &WorkspaceContext,
        verb: &'static str,
        (project, manifest): (&crate::manifest::ProjectName, &Manifest),
        is_written: bool,
    ) {
        let dir = project_dir(ctx.active_path(), project);
        let path = LockFile::path_in(&dir);
        match is_written {
            true => eprintln!("Wrote {path}"),
            false => eprintln!("{path} is unchanged"),
        }
        report_recorded(views, verb, ctx, project, &self.recorded);
        self.left.iter().for_each(|left| left.report(verb));
        let how = (false, crate::parallel::OutputMode::Text);
        crate::entry_report::report(views, verb, ctx, &self.aligner, &dir, manifest, how);
        let mut report = Report::default();
        let lines = std::mem::take(&mut self.lines);
        if !lines.is_empty() {
            lines.into_iter().for_each(|line| report.add(line));
            eprint!("{}", report.render(verb));
        }
    }
}

/// Judge every member `relocking` selects, and write nothing.
pub(crate) fn judged(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    relocking: &Relocking<'_>,
    of: ToRelock<'_>,
) -> anyhow::Result<Judging> {
    let ToRelock {
        project,
        manifest,
        mut old,
        committed,
        commits,
        added,
    } = of;
    let (_, workweave_dir) = scope(ctx)?;
    let aligner = Aligner::open(
        views,
        ctx.active_path(),
        project,
        Accounting::scan_sharing(views, ctx.primary_path(), ctx.active_path(), project)?,
    )?;
    refuse_detached(views, &aligner, project)?;

    let session = crate::workspace::WorkspaceSession::new(ctx.active_path());
    let projects = project_vcs();
    let files = ProjectFiles::new(projects.as_ref(), &session, project, manifest, manifest);
    let mut pins = Pins::of(
        projects.as_ref(),
        files,
        ctx.active_path(),
        workweave_dir.is_some().then(|| ctx.primary_path()),
        relocking.by_name.into_iter().flatten(),
    );
    let following = Following::of(views, ctx, project, None);
    let uncommitted = uncommitted_pins(old.as_ref(), committed.as_ref());
    let acting = manifest.iter_entries().filter_map(|(path, entry)| {
        let has_pin = old.as_ref()?.get_entry(path).is_some();
        (has_pin && relocking.acting.matches(path, entry.role)).then_some(path)
    });
    let taken_in = uncommitted.iter().filter(|_| commits);
    let has_pin = |path: &&RepoPath| {
        old.as_ref()
            .is_some_and(|old| old.get_entry(path).is_some())
    };
    let left_out = relocking.skipping.into_iter().flatten().filter(has_pin);
    let mut whose = pins.each(acting.chain(taken_in).chain(left_out))?;
    let missing = |path: &RepoPath| {
        format!(
            "{path}: clone missing on disk; run `rwv update` to re-materialize it, then re-run \
             `rwv {}`",
            relocking.verb
        )
    };
    let mut failures: Vec<String> = Vec::new();
    for path in added {
        let entry = manifest.get_entry(path).expect("the manifest lists it");
        let checkout = ctx.checkout_of(path);
        if !checkout.path().exists() {
            let is_judged = relocking.acting.matches(path, entry.role);
            failures.extend((!is_judged).then(|| missing(path)));
            continue;
        }
        if whose.get(path).is_some_and(|whose| *whose != Whose::Rwvs) {
            continue;
        }
        let vcs = vcs_for(entry.vcs_type);
        let first = crate::add_remove::first_pin(vcs.as_ref(), views, checkout.path(), entry)?;
        if let Some(pin) = first {
            old = Some(with_pins(manifest, old.as_ref(), [(path, &pin)]));
            whose.insert(path.clone(), Whose::Rwvs);
        }
    }

    let mut refusals = Report::default();
    let mut left: Vec<PinLeft> = Vec::new();
    let mut recorded: Vec<Recorded> = Vec::new();
    let mut lines: Vec<Judged> = Vec::new();
    let mut acted = 0usize;
    for (path, entry) in manifest.iter_entries() {
        if !relocking.acting.matches(path, entry.role) {
            continue;
        }
        acted += 1;
        if relocking
            .skipping
            .is_some_and(|skipping| skipping.contains(path))
        {
            continue;
        }
        let checkout = ctx.checkout_of(path);
        if !checkout.path().exists() {
            failures.push(missing(path));
            continue;
        }
        let aligns = workweave_dir.is_none() || checkout.is_workweave_slot();
        match judge_member(
            views,
            relocking,
            &aligner,
            &following,
            &mut pins,
            whose.get(path),
            manifest,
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
    Ok(Judging {
        aligner,
        refusals,
        left,
        whose,
        old,
        failures,
        recorded,
        pinned: Vec::new(),
        lines,
    })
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
    let (project_name, _) = scope(ctx)?;
    let project_dir = project_dir(ctx.active_path(), &project_name);
    let project = Project::from_dir_skip_lock(&project_dir, project_name.clone())
        .with_context(|| format!("failed to load project '{}'", project_name))?;
    let before = LockFile::path_in(&project_dir).read_to_string().ok();
    let to_relock = ToRelock {
        project: &project_name,
        manifest: &project.manifest,
        old: read_old_lock(&project_dir)?,
        committed: committed_lock(project_vcs().as_ref(), views, &project_dir),
        commits: commit.is_some(),
        added: &[],
    };
    let mut judging = judged(views, ctx, relocking, to_relock)?;
    judging.settled()?;

    let new = judging.lock(&project.manifest);
    if commit.is_some() && commit_pending(views, &project_dir, &new)? {
        let vcs = project_vcs();
        crate::commit_identity::require(relocking.verb, [(vcs.as_ref(), project_dir.as_path())])?;
    }
    let is_written = write_lock_in(views, &new, &project_dir)?;
    let of = (&project_name, &project.manifest);
    judging.tell(views, ctx, relocking.verb, of, is_written);

    let pending = commit.map(|message| PendingLockCommit {
        root: ctx.active_path().to_path_buf(),
        project_dir,
        before,
        new_lock: new,
        message,
        naming: judging.naming(),
        project_name,
    });
    Ok(Relocked {
        pending,
        left: judging.left,
    })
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

/// The text of a lock with each of `pins` at its commit. The lock pins each of
/// them already.
pub(crate) fn text_with_pins(
    text: &str,
    pins: &[(&RepoPath, &CommitId)],
) -> anyhow::Result<String> {
    let mut lock = LockFile::from_json_str(text)?;
    for (path, to) in pins {
        let mut entry = lock.get_entry(path).cloned();
        let entry = entry
            .as_mut()
            .with_context(|| format!("no pin of {path} is in it"))?;
        entry.version = (*to).clone();
        lock.insert_entry((*path).clone(), entry.clone());
    }
    render(&lock)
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
    verb: &str,
    ctx: &WorkspaceContext,
    project: &crate::manifest::ProjectName,
    recorded: &[Recorded],
) {
    let mut live = None;
    for one in recorded {
        let path = &one.path;
        let to = one.to.id().short();
        match &one.how {
            How::Same => {}
            How::Follows(line) => eprintln!("rwv {verb}: {line}"),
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
                let Some(was) = &one.was else {
                    continue;
                };
                let Ok(unpushed) = views.store_handle(&*vcs, &one.dir).and_then(|store| {
                    let range = views
                        .store(&*vcs, &one.dir)?
                        .unpushed_beyond(one.to.id(), was);
                    store.history().commits(&range)
                }) else {
                    continue;
                };
                if unpushed.is_empty() {
                    continue;
                }
                let live = live.get_or_insert_with(|| {
                    let primary = ctx.primary_path();
                    let mut others = crate::shared_members::projects_sharing(
                        primary,
                        ctx.active_path(),
                        project,
                    );
                    others.retain(|other| other != project);
                    crate::pins::live_pins_of(views, primary, &others).unwrap_or_default()
                });
                let others = live.get(path).into_iter().flatten();
                let others: BTreeSet<String> = others.map(|pin| pin.project.to_string()).collect();
                if others.is_empty() {
                    continue;
                }
                eprintln!(
                    "rwv {verb}: {path}: pins {} unpushed commit(s) beyond {}, which the lock \
                     of project {} does not pin: {}",
                    unpushed.len(),
                    was.short(),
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
    root: PathBuf,
    project_name: crate::manifest::ProjectName,
    project_dir: PathBuf,
    /// The lock as the file had it before the verb.
    before: Option<String>,
    new_lock: LockFile,
    message: CommitMessage,
    naming: Naming,
}

impl PendingLockCommit {
    /// The commit re-pins `members` by name, as `verb`.
    pub(crate) fn by_name(
        mut self,
        verb: &'static str,
        members: impl IntoIterator<Item = RepoPath>,
    ) -> Self {
        self.naming = self.naming.and_by_name(verb, members);
        self
    }
}

/// Commit a written `rwv.lock`; where the caller regenerated the integrations'
/// files against the same tips, with rwv's part of them and what the tools
/// `made`.
pub(crate) fn commit_project_lock(
    views: &crate::views::Views,
    pending: &PendingLockCommit,
    made: Option<&BTreeSet<String>>,
) -> anyhow::Result<()> {
    commit_lock_file(project_vcs().as_ref(), views, pending, made)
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
        assert!(write_lock_in(&views, &lock, dir).unwrap());

        let edits = views.checkout(vcs.as_ref(), dir).unwrap().edits.clone();
        assert!(
            edits.iter().any(|e| e.path == LockFile::FILE_NAME),
            "{edits:?}"
        );

        let noted = || crate::owned_state::own_texts(dir).unwrap().files;
        let written = noted();
        crate::owned_state::edit_own_texts(dir, |own| own.files.clear()).unwrap();
        assert!(!write_lock_in(&views, &lock, dir).unwrap());
        assert_eq!(
            noted(),
            written,
            "a run that was cut short is caught up with"
        );
    }
}
