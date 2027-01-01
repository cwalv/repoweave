//! Linked checkouts as git keeps them: worktrees of one store. Creating and
//! removing one is bracketed under a hold and marker in the store's shared
//! state, keyed by the worktree's path, since the worktree's own git dir is
//! what the write makes or deletes.

use super::argv::{Argv, GitArg};
use super::bracket::{read_marker, Bracket, CheckoutHold, Intent, Marker, Standpoint};
use super::{same_location, store_path_in, whole_state, GitVcs, WorktreeFiles};
use crate::path_spelling::CanonicalPath;
use crate::vcs::{
    Backup, BackupSource, Birth, Born, Checkout, CheckoutFiles, CheckoutView, CommitId, Edit,
    EditKind, Effect, LinkedRecovered, On, Operation, RawRefName, RecordKey, RecoverHow, Refusal,
    Registered, RegistrationPrune, RegistrationRepair, Removed, Repaired, ResolvedRevisionId,
    RestorePointMark, VcsError, Why,
};
use crate::workweave::{outlasting_child_handles, remove_tree_outlasting_child_handles};
use std::path::{Path, PathBuf};

const LINKED_DIR: &str = "rwv-linked";

/// The directory in the store's shared state holding the hold and marker of
/// a create or remove of the checkout at `dir`.
fn key_dir(common_dir: &Path, dir: &Path) -> Result<PathBuf, VcsError> {
    let spelled = CanonicalPath::of(dir)
        .as_path()
        .to_string_lossy()
        .into_owned();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in spelled.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let leaf = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let key = common_dir
        .join(LINKED_DIR)
        .join(format!("{leaf}-{hash:016x}"));
    std::fs::create_dir_all(&key)
        .map_err(|source| VcsError::io(format!("failed to create {}", key.display()), source))?;
    Ok(key)
}

fn refused(dir: &Path, why: Why) -> VcsError {
    VcsError::Refused {
        repo: dir.to_path_buf(),
        refusal: Box::new(Refusal {
            why,
            now: None,
            effect: None,
        }),
    }
}

fn io(ctx: String) -> impl FnOnce(std::io::Error) -> VcsError {
    move |source| VcsError::io(ctx, source)
}

/// Run `argv` in `dir` as the bracket's led VCS process.
fn led(bracket: &mut Bracket, argv: &Argv, dir: &Path) -> Result<String, VcsError> {
    let mut command = super::git_command();
    command.args(argv).current_dir(dir);
    let out = bracket.run(command, None)?;
    if !out.status.success() {
        return Err(VcsError::command_failed(
            argv.clone().into_words(),
            dir,
            String::from_utf8_lossy(&out.stderr),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn registered(run_in: &Path, dir: &Path) -> Result<Option<super::WorktreeRecord>, VcsError> {
    Ok(GitVcs::worktree_records(run_in)?
        .into_iter()
        .find(|record| same_location(&record.path, dir)))
}

pub(super) fn head_of(dir: &Path) -> Option<CommitId> {
    GitVcs::run_trimmed(["rev-parse", "--verify", "-q", "HEAD^{commit}"], dir)
        .ok()
        .and_then(|h| CommitId::parse(&h).ok())
}

pub(super) fn branch_of(dir: &Path) -> Option<RawRefName> {
    GitVcs::run_trimmed(["symbolic-ref", "-q", "HEAD"], dir)
        .ok()
        .and_then(|r| r.strip_prefix("refs/heads/").map(RawRefName::new))
}

fn holds_nothing(dir: &Path) -> Result<bool, VcsError> {
    match std::fs::read_dir(dir) {
        Ok(mut entries) => Ok(entries.next().is_none()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(io(format!("failed to read {}", dir.display()))(e)),
    }
}

/// Refuse where what stands at `dir` is not the linked checkout registered
/// there: a store's home, another place's checkout, or a link to any.
fn require_registered_at(dir: &Path, common_dir: &Path) -> Result<(), VcsError> {
    crate::vcs::refuse_through_a_link(dir, common_dir)?;
    let recorded = match super::git_dir_link(dir) {
        Some(super::GitDirLink::Linked(private)) => std::fs::read_to_string(private.join("gitdir"))
            .ok()
            .map(|named| private.join(super::printed_path(named.trim()))),
        _ => None,
    };
    match recorded.as_deref().and_then(Path::parent) {
        Some(at) if CanonicalPath::of(at).same_directory(dir) => Ok(()),
        _ => Err(VcsError::Failed {
            what: format!("remove the checkout at {}", dir.display()),
            detail: "what stands there is not the checkout registered there".to_owned(),
            ran: false,
        }),
    }
}

/// Delete everything in `dir` but the link to its store, so a kill leaves a
/// checkout git can still read.
fn delete_all_but_link(dir: &Path, common_dir: &Path) -> Result<(), VcsError> {
    require_registered_at(dir, common_dir)?;
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io(format!("failed to read {}", dir.display()))(e)),
    };
    for entry in entries {
        let entry = entry.map_err(io(format!("failed to read {}", dir.display())))?;
        if entry.file_name() == ".git" {
            continue;
        }
        let path = entry.path();
        let removed = match entry.file_type() {
            Ok(kind) if kind.is_dir() => remove_tree_outlasting_child_handles(&path),
            _ => std::fs::remove_file(&path),
        };
        removed.map_err(io(format!("failed to remove {}", path.display())))?;
    }
    Ok(())
}

/// The paths `now` adds or changes against `base`, both trees.
fn changed(run_in: &Path, base: &str, now: &str) -> Result<bool, VcsError> {
    if base == now {
        return Ok(false);
    }
    let out = GitVcs::run_trimmed(
        [
            "diff-tree",
            "-r",
            "--no-renames",
            "--name-only",
            "--diff-filter=AMT",
            base,
            now,
        ],
        run_in,
    )?;
    Ok(!out.is_empty())
}

/// The paths both trees hold a file at, held differently.
fn modified(run_in: &Path, base: &str, now: &str) -> Result<Vec<String>, VcsError> {
    let out = GitVcs::run(
        [
            "diff-tree",
            "-r",
            "-z",
            "--no-renames",
            "--name-only",
            "--diff-filter=MT",
            base,
            now,
        ],
        run_in,
    )?;
    Ok(out
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect())
}

pub(super) fn source_of(on: Option<&RawRefName>) -> BackupSource {
    match on {
        Some(branch) => BackupSource::Branch(branch.clone()),
        None => BackupSource::DetachedHead,
    }
}

fn registration(dir: &Path, holds: Option<RawRefName>, at: Option<CommitId>) -> Registered {
    Registered {
        dir: dir.to_path_buf(),
        holds,
        at,
        gone: false,
        home: false,
        private_dir: super::git_dir_link(dir).map(|link| link.git_dir().to_path_buf()),
    }
}

/// Every create or remove whose marker stands in the store's shared state.
pub(super) fn writes(common_dir: &Path) -> Result<Vec<crate::vcs::LinkedWrite>, VcsError> {
    let root = common_dir.join(LINKED_DIR);
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io(format!("failed to read {}", root.display()))(e)),
    };
    let mut writes = Vec::new();
    for entry in entries {
        let key = entry
            .map_err(io(format!("failed to read {}", root.display())))?
            .path();
        let Some(marker) = read_marker(&key)? else {
            continue;
        };
        let dir = match marker.intent {
            Intent::CreateCheckout { dir, .. } | Intent::RemoveCheckout { dir, .. } => dir,
            Intent::BringUp { .. }
            | Intent::Advance { .. }
            | Intent::Switch { .. }
            | Intent::Detach { .. }
            | Intent::SetAside { .. }
            | Intent::Commit { .. }
            | Intent::RestoreBackup { .. }
            | Intent::Carry(_)
            | Intent::Replay { .. }
            | Intent::Merge { .. }
            | Intent::Copy { .. }
            | Intent::Resume { .. }
            | Intent::Restore { .. } => continue,
        };
        let (interrupted, busy) = super::bracket::observe(&key);
        writes.push(crate::vcs::LinkedWrite {
            dir,
            interrupted,
            busy,
        });
    }
    writes.sort_by(|a, b| a.dir.cmp(&b.dir));
    Ok(writes)
}

pub(super) fn create(
    git: &GitVcs,
    run_in: &Path,
    common_dir: &Path,
    dir: &Path,
    on: Birth<'_>,
    mut files: CheckoutFiles<'_>,
    step: Option<&RecordKey>,
) -> Result<Born, VcsError> {
    let key = key_dir(common_dir, dir)?;
    let mut bracket = Bracket::open_where_nothing_stands(dir, &key)?;
    let (branch, at) = match on {
        Birth::OnBranch(found) => (Some(found.name().clone()), found.start().id().clone()),
        Birth::Detached(at) => (None, at.id().clone()),
    };
    bracket.mark(Marker::new(
        Operation::CreateCheckout,
        step.cloned(),
        Standpoint {
            on: branch.clone(),
            tip: Some(at.clone()),
        },
        Intent::CreateCheckout {
            dir: dir.to_path_buf(),
            at: at.clone(),
        },
    ))?;
    crate::test_pause::point("create-marked");
    let worktree_files = match files {
        CheckoutFiles::Written => WorktreeFiles::Written,
        CheckoutFiles::Placed(_) => WorktreeFiles::Unwritten,
    };
    let added = {
        let mut run = |argv: &Argv, in_dir: &Path| led(&mut bracket, argv, in_dir);
        match on {
            Birth::OnBranch(found) => git
                .add_worktree(
                    found.store(),
                    dir,
                    found.name(),
                    found.start(),
                    worktree_files,
                    &mut run,
                )
                .map(Some),
            Birth::Detached(at) => git
                .add_detached_worktree(run_in, dir, at, worktree_files, &mut run)
                .map(|()| None),
        }
        .and_then(|ref_origin| {
            if worktree_files == WorktreeFiles::Unwritten {
                run(&Argv::from(["read-tree", "HEAD"]), dir)?;
            }
            Ok(ref_origin)
        })
    };
    let ref_origin = match added {
        Ok(ref_origin) => ref_origin,
        Err(e) if registered(run_in, dir)?.is_none() && holds_nothing(dir)? => {
            bracket.withdraw()?;
            return Err(e);
        }
        Err(e) => {
            return Err(match bracket.failed(Vec::new(), format!("{e:#}")) {
                VcsError::Refused { refusal, .. } if refusal.why == Why::Interrupted => e,
                unrecorded => unrecorded,
            });
        }
    };
    crate::test_pause::point("create-added");
    let placed = match &mut files {
        CheckoutFiles::Written => None,
        CheckoutFiles::Placed(placer) => match GitVcs::populate(
            dir,
            &mut **placer,
            crate::vcs::Placing::IntoEmpty,
            None,
            super::place::Within::Create,
        ) {
            Ok(placed) => Some(placed),
            Err(e) => {
                return Err(match bracket.failed(Vec::new(), format!("{e:#}")) {
                    VcsError::Refused { refusal, .. } if refusal.why == Why::Interrupted => e,
                    unrecorded => unrecorded,
                });
            }
        },
    };
    bracket.unmark()?;
    let mut effects = vec![Effect::Registration {
        reg: registration(dir, branch.clone(), Some(at.clone())),
        present: true,
    }];
    if let Some(entry) = placed.as_ref().and_then(|p| p.backup.clone()) {
        effects.push(Effect::Backup { entry, kept: true });
    }
    if let (Some(crate::vcs::RefOrigin::Authored), Some(name)) = (ref_origin, &branch) {
        effects.push(Effect::Branch {
            name: name.clone(),
            from: None,
            to: Some(at),
        });
    }
    Ok(Born {
        ref_origin,
        effect: Effect::Many(effects),
        placed,
    })
}

fn refuse_locked(dir: &Path, locked: bool) -> Result<(), VcsError> {
    if !locked {
        return Ok(());
    }
    Err(VcsError::Failed {
        what: format!("remove the checkout at {}", dir.display()),
        detail: "git worktree lock holds it".to_owned(),
        ran: false,
    })
}

pub(super) fn remove(
    run_in: &Path,
    common_dir: &Path,
    c: Checkout,
    seen: &CheckoutView,
    nested: Vec<crate::vcs::NestedHolds>,
    mark: Option<RestorePointMark>,
    step: Option<&RecordKey>,
) -> Result<Removed, VcsError> {
    let dir = c.dir().to_path_buf();
    require_registered_at(&dir, common_dir)?;
    let run_in = outside_of(&dir, run_in, common_dir);
    let key = key_dir(common_dir, &dir)?;
    let (mut bracket, now) = Bracket::open(
        &dir,
        &key,
        seen,
        || c.view(),
        |a, b| Standpoint::of(a) == Standpoint::of(b) && a.edits == b.edits,
    )?;
    if now.interrupted.is_some() {
        return Err(bracket.refuse(Why::Interrupted, now));
    }
    refuse_locked(&dir, c.private_dir()?.join("locked").exists())?;
    let own_hold = CheckoutHold::take(&dir, c.private_dir()?)?;
    let head = now.on.commit().cloned();
    let branch = now.on.branch().cloned();
    let unreached = match (&now.on, &head) {
        (On::Detached { .. }, Some(at)) => !crate::vcs::reached_by_no_branch(
            c.store(),
            &c.store().view()?,
            at,
            crate::vcs::RemoteTracking::Counted,
        )?
        .is_empty(),
        _ => false,
    };
    let nothing_to_keep = now.edits.is_empty() && now.stopped.is_none() && !unreached;
    let kept = if nothing_to_keep {
        None
    } else {
        let is_hidden = |edit: &&Edit| matches!(edit.kind, EditKind::NotCompared(_));
        let hidden = now.edits.iter().filter(is_hidden);
        let hidden: Vec<String> = hidden.map(|edit| edit.path.clone()).collect();
        let snapshot = whole_state::snapshot_with(&dir, &[] as &[String], &hidden)?;
        let moved = crate::vcs::Untouched::branch_moved(
            &GitVcs,
            &crate::whose::change::CheckoutAt(dir.clone()),
        )?;
        let files_at = moved.files_go_along().or(head.as_ref());
        if snapshot.is_clean(&dir, files_at)? && !unreached {
            None
        } else {
            let whole =
                whole_state::commit(&dir, files_at, &snapshot, whole_state::Beside::Nothing)?;
            let tip = ResolvedRevisionId::from(whole.commit.clone());
            Some(GitVcs::write_backup_ref(
                &dir,
                &source_of(branch.as_ref()),
                &tip,
                mark.filter(|_| !unreached),
            )?)
        }
    };
    crate::test_pause::point("remove-kept");
    bracket.mark(Marker::new(
        Operation::RemoveCheckout,
        step.cloned(),
        Standpoint::of(&now),
        Intent::RemoveCheckout {
            dir: dir.clone(),
            kept: kept.as_ref().map(|k| k.tip.id().clone()),
            nested: nested.into_iter().map(|n| (n.dir, n.tips)).collect(),
            nested_judged_at: Some(std::time::SystemTime::now()),
        },
    ))?;
    crate::test_pause::point("remove-marked");
    drop(own_hold);
    drop(c);
    delete_all_but_link(&dir, common_dir)?;
    let dir_arg = GitArg::from_path(&dir, "worktree path")?;
    led(
        &mut bracket,
        &Argv::from(["worktree", "remove", "--force"]).path(&dir_arg),
        run_in,
    )?;
    crate::test_pause::point("remove-deleted");
    bracket.unmark()?;
    let mut effects = vec![Effect::Registration {
        reg: registration(&dir, branch, head),
        present: false,
    }];
    if let Some(entry) = &kept {
        effects.push(Effect::Backup {
            entry: entry.clone(),
            kept: true,
        });
    }
    Ok(Removed {
        kept,
        effect: Effect::Many(effects),
    })
}

/// Where git runs to remove `dir`: never inside it, since Windows deletes no
/// directory a process stands in.
fn outside_of<'a>(dir: &Path, run_in: &'a Path, common_dir: &'a Path) -> &'a Path {
    use crate::path_spelling::CanonicalPath;
    match CanonicalPath::of(dir).contains(&CanonicalPath::of(run_in)) {
        true => common_dir,
        false => run_in,
    }
}

pub(super) fn recover(
    run_in: &Path,
    common_dir: &Path,
    dir: &Path,
    how: RecoverHow,
    let_go: &[crate::vcs::NestedHolds],
) -> Result<LinkedRecovered, VcsError> {
    let run_in = outside_of(dir, run_in, common_dir);
    let key = key_dir(common_dir, dir)?;
    if read_marker(&key)?.is_none() {
        return Ok(LinkedRecovered::NothingInterrupted);
    }
    let Some((bracket, marker)) = Bracket::take_over(dir, &key, how)? else {
        return Ok(LinkedRecovered::NothingInterrupted);
    };
    if how == RecoverHow::Abandon {
        bracket.unmark()?;
        return Ok(LinkedRecovered::Abandoned);
    }
    crate::vcs::refuse_through_a_link(dir, common_dir)?;
    match marker.intent.clone() {
        Intent::CreateCheckout { at, .. } => finish_create(run_in, dir, bracket, &marker, &at),
        Intent::RemoveCheckout {
            kept,
            nested,
            nested_judged_at,
            ..
        } => {
            let judge_nested = || {
                let stores = super::nested::removed_with(dir)?;
                crate::vcs::refuse_over_nested_since(
                    &GitVcs,
                    dir,
                    &stores,
                    &nested,
                    nested_judged_at,
                    let_go,
                )
            };
            finish_remove(
                (run_in, common_dir),
                dir,
                bracket,
                &marker,
                kept.as_ref(),
                judge_nested,
            )
        }
        Intent::BringUp { .. }
        | Intent::Advance { .. }
        | Intent::Switch { .. }
        | Intent::Detach { .. }
        | Intent::SetAside { .. }
        | Intent::Commit { .. }
        | Intent::RestoreBackup { .. }
        | Intent::Carry(_)
        | Intent::Replay { .. }
        | Intent::Merge { .. }
        | Intent::Copy { .. }
        | Intent::Resume { .. }
        | Intent::Restore { .. } => Err(refused(dir, Why::Unsupported)),
    }
}

fn finish_create(
    run_in: &Path,
    dir: &Path,
    bracket: Bracket,
    marker: &Marker,
    at: &CommitId,
) -> Result<LinkedRecovered, VcsError> {
    let Some(record) = registered(run_in, dir)? else {
        bracket.unmark()?;
        return Ok(LinkedRecovered::NothingWritten);
    };
    if !store_path_in(dir).exists() {
        let registration =
            GitVcs::registration_dir(run_in, dir)?.ok_or_else(|| refused(dir, Why::Moved))?;
        std::fs::create_dir_all(dir).map_err(io(format!("failed to create {}", dir.display())))?;
        link(&registration, dir)?;
    }
    if head_of(dir).as_ref() != Some(at) || branch_of(dir) != marker.start.on {
        return Err(refused(dir, Why::Moved));
    }
    let snapshot = whole_state::snapshot(dir, &[])?;
    let tree = GitVcs::run_trimmed(["rev-parse", "HEAD^{tree}"], dir)?;
    let edited = changed(run_in, &tree, &snapshot.working)?
        || changed(run_in, &tree, &snapshot.next_commit)?
        || snapshot.stages.iter().any(Option::is_some)
        || snapshot.intent_to_add.is_some();
    let kept = if edited {
        let (backup, _) = whole_state::keep_whole_state(
            dir,
            &source_of(marker.start.on.as_ref()),
            None,
            Some(at),
            &snapshot,
            whole_state::Beside::Nothing,
        )?;
        Some(backup)
    } else {
        None
    };
    GitVcs::run(["read-tree", "HEAD"], dir)?;
    let _ = super::git_command()
        .args(["checkout-index", "-a", "-q"])
        .current_dir(dir)
        .output();
    if kept.is_some() {
        GitVcs::write_again(dir, &modified(run_in, &tree, &snapshot.working)?)?;
    }
    if record.locked {
        let dir_arg = GitArg::from_path(dir, "worktree path")?;
        GitVcs::run(Argv::from(["worktree", "unlock"]).path(&dir_arg), run_in)?;
    }
    bracket.unmark()?;
    Ok(LinkedRecovered::Finished { kept, held: None })
}

fn finish_remove(
    (run_in, common_dir): (&Path, &Path),
    dir: &Path,
    mut bracket: Bracket,
    marker: &Marker,
    k: Option<&CommitId>,
    judge_nested: impl Fn() -> Result<(), VcsError>,
) -> Result<LinkedRecovered, VcsError> {
    let Some(record) = registered(run_in, dir)? else {
        let held = held_by_remove(run_in, marker, k)?;
        bracket.unmark()?;
        return Ok(LinkedRecovered::Finished { kept: None, held });
    };
    refuse_locked(dir, record.locked)?;
    let linked = store_path_in(dir).exists();
    if linked {
        require_registered_at(dir, common_dir)?;
    }
    let mut kept: Option<Backup> = None;
    if linked {
        let head = head_of(dir);
        if head != marker.start.tip || branch_of(dir) != marker.start.on {
            return Err(refused(dir, Why::Moved));
        }
        judge_nested()?;
        let snapshot = whole_state::snapshot(dir, &[])?;
        let (working, next_commit) = match k {
            Some(k) => {
                let held = whole_state::read(run_in, k)?;
                (held.working, held.next_commit)
            }
            None => {
                let tree = GitVcs::run_trimmed(["rev-parse", "HEAD^{tree}"], dir)?;
                (tree.clone(), tree)
            }
        };
        if changed(run_in, &working, &snapshot.working)?
            || changed(run_in, &next_commit, &snapshot.next_commit)?
        {
            let (backup, _) = whole_state::keep_whole_state(
                dir,
                &source_of(marker.start.on.as_ref()),
                None,
                head.as_ref(),
                &snapshot,
                whole_state::Beside::Nothing,
            )?;
            kept = Some(backup);
        }
        delete_all_but_link(dir, common_dir)?;
        let dir_arg = GitArg::from_path(dir, "worktree path")?;
        led(
            &mut bracket,
            &Argv::from(["worktree", "remove", "--force"]).path(&dir_arg),
            run_in,
        )?;
    } else {
        if !holds_nothing(dir)? {
            return Err(VcsError::Failed {
                what: format!("remove the checkout at {}", dir.display()),
                detail: "it stands without the `.git` file that links it to the repo. Move the \
                         directory away to keep its files, then run this again"
                    .to_owned(),
                ran: false,
            });
        }
        if dir.exists() {
            outlasting_child_handles(|| std::fs::remove_dir(dir))
                .map_err(io(format!("failed to remove {}", dir.display())))?;
        }
        let registered_arg = GitArg::from_path(&record.path, "worktree path")?;
        led(
            &mut bracket,
            &Argv::from(["worktree", "remove"]).path(&registered_arg),
            run_in,
        )?;
    }
    let held = held_by_remove(run_in, marker, k)?;
    bracket.unmark()?;
    Ok(LinkedRecovered::Finished { kept, held })
}

/// The restore point the remove `marker` records had made at `k`.
fn held_by_remove(
    run_in: &Path,
    marker: &Marker,
    k: Option<&CommitId>,
) -> Result<Option<Box<Backup>>, VcsError> {
    k.map(|k| {
        GitVcs::write_backup_ref(
            run_in,
            &source_of(marker.start.on.as_ref()),
            &ResolvedRevisionId::from(k.clone()),
            None,
        )
        .map(Box::new)
    })
    .transpose()
}

pub(super) fn repair(run_in: &Path, repair: RegistrationRepair<'_>) -> Result<Repaired, VcsError> {
    match repair {
        RegistrationRepair::DropGone { checkout } => {
            let Some(record) = registered(run_in, checkout)? else {
                return Ok(Repaired::Left(RegistrationPrune::NotRegistered));
            };
            if record.locked {
                return Ok(Repaired::Left(RegistrationPrune::Locked));
            }
            if record.path.symlink_metadata().is_ok() || checkout.symlink_metadata().is_ok() {
                return Ok(Repaired::Left(RegistrationPrune::DirectoryPresent));
            }
            let registered = GitArg::from_path(&record.path, "worktree path")?;
            GitVcs::run_awaiting_peers(
                Argv::from(["worktree", "remove"]).path(&registered),
                run_in,
            )?;
            Ok(Repaired::Done)
        }
        RegistrationRepair::Reattach { checkout } => {
            let registration = match GitVcs::registration_dir(run_in, checkout)? {
                Some(registration) => Some(registration),
                None => GitVcs::registration_named_by_link(run_in, checkout)?,
            };
            let Some(registration) = registration else {
                return Ok(Repaired::NoRecord);
            };
            if checkout.symlink_metadata().is_err() {
                return bring_back(run_in, &registration, checkout);
            }
            link(&registration, checkout)?;
            let checkout_arg = GitArg::from_path(checkout, "worktree path")?;
            GitVcs::run(
                Argv::from(["worktree", "repair"]).path(&checkout_arg),
                run_in,
            )?;
            Ok(Repaired::Done)
        }
        RegistrationRepair::RegisterInPlace {
            checkout,
            branch,
            create_at,
        } => {
            register_in_place(run_in, checkout, branch, create_at)?;
            Ok(Repaired::Done)
        }
        RegistrationRepair::RecordMoved { checkout } => {
            GitVcs::run_awaiting_peers(["worktree", "repair"], checkout)?;
            Ok(Repaired::Done)
        }
        RegistrationRepair::StoreMoved => {
            GitVcs::run_awaiting_peers(["worktree", "repair"], run_in)?;
            Ok(Repaired::Done)
        }
    }
}

/// Keep what [`commit_of_gone`] has; `None` where that is nothing.
pub(super) fn keep_of_gone(store: &Path, checkout: &Path) -> Result<Option<Backup>, VcsError> {
    let Some((source, tip)) = commit_of_gone(store, checkout)? else {
        return Ok(None);
    };
    GitVcs::write_backup_ref(store, &source, &tip, None).map(Some)
}

/// A commit that has what `store`'s record of `checkout`, whose folder is gone, has
/// marked for the next commit or in conflict, and leads to the commit it stood on and
/// to all that only the record leads to. `None` where there is no such thing.
pub(super) fn commit_of_gone(
    store: &Path,
    checkout: &Path,
) -> Result<Option<(BackupSource, ResolvedRevisionId)>, VcsError> {
    let Some(record) = GitVcs::registration_dir(store, checkout)? else {
        return Ok(None);
    };
    let snapshot = whole_state::snapshot_of_record(&record)?;
    let (on, at) = (branch_of(&record), head_of(&record));
    let alone = super::untouched::only_there(&record, store, on.is_none())?;
    if alone.is_empty() && snapshot.is_clean(&record, at.as_ref())? {
        return Ok(None);
    }
    let beside = whole_state::Beside::Commits(&alone);
    let kept = whole_state::commit(&record, at.as_ref(), &snapshot, beside)?;
    Ok(Some((source_of(on.as_ref()), kept.commit.into())))
}

fn link(git_dir: &Path, dir: &Path) -> Result<(), VcsError> {
    let link = store_path_in(dir);
    std::fs::write(&link, format!("gitdir: {}\n", git_dir.display()))
        .map_err(io(format!("failed to write {}", link.display())))
}

/// Make `checkout`, whose directory is gone, again as `registration` records
/// it. It moves into place whole: a kill before leaves only the record.
fn bring_back(run_in: &Path, registration: &Path, checkout: &Path) -> Result<Repaired, VcsError> {
    if registration.join("locked").exists() {
        return Ok(Repaired::Left(RegistrationPrune::Locked));
    }
    let staging = Unfinished(staging_beside(checkout));
    if staging.0.exists() {
        remove_tree_outlasting_child_handles(&staging.0)
            .map_err(io(format!("failed to remove {}", staging.0.display())))?;
    }
    let index = registration.join("index");
    let git = |args: &[&str]| in_store(registration, &index, registration, args);
    let head = git(&["rev-parse", "--verify", "-q", "HEAD^{commit}"]).ok();
    let log = std::fs::read_to_string(registration.join("logs/HEAD")).unwrap_or_default();
    let is_on_branch = git(&["symbolic-ref", "-q", "HEAD"]).is_ok();
    let on_a_tree_passed = || -> Option<String> {
        let copy = copy_of_index(registration).ok()?;
        let tree = in_store(registration, &copy.0, registration, &["write-tree"]).ok()?;
        let passed = git(&["log", "--no-show-signature", "--format=%H %T", "HEAD"]).ok()?;
        let mut passed = passed.lines().filter_map(|line| line.split_once(' '));
        Some(passed.find(|(_, its)| *its == tree)?.0.to_owned())
    };
    // The commit the index was made on, which the branch may have left since: the
    // last one logged, where git writes no new id for a ref it only verified.
    let ids = log.lines().last().map(|line| line.split(' ').take(2));
    let base = ids
        .and_then(|ids| ids.filter(|id| id.bytes().any(|b| b != b'0')).last())
        .filter(|at| git(&["cat-file", "-e", &format!("{at}^{{commit}}")]).is_ok())
        .map(str::to_owned)
        .or_else(|| is_on_branch.then(on_a_tree_passed).flatten());
    let has_index = index.is_file() && git(&["ls-files", "-u"]).is_ok();
    if !has_index || head.is_none() && base.is_none() {
        return Ok(Repaired::NoRecord);
    }
    if let Some(at) = &base.filter(|at| is_on_branch && head.as_ref() != Some(at)) {
        if super::module_stores(&registration.join("modules")).is_empty()
            && git(&["diff-index", "--cached", "--quiet", at]).is_ok()
            && git(&["merge-base", "--is-ancestor", at, "HEAD"]).is_ok()
        {
            return Ok(Repaired::NoRecord);
        }
        git(&["update-ref", "--no-deref", "HEAD", at])?;
    }
    let made = write_out(registration, &CanonicalPath::of(checkout), &staging.0).and_then(|()| {
        outlasting_child_handles(|| std::fs::rename(&staging.0, checkout))
            .map_err(io(format!("failed to create {}", checkout.display())))
    });
    let [store, dir] = [run_in, checkout].map(crate::workspace::quoted);
    made.map(|()| Repaired::Done).map_err(|e| VcsError::Failed {
        what: format!("could not write {dir}"),
        detail: format!(
            "{e:#}\nWhat was staged there is kept. Mend that and run this again, or have the folder \
             with its files deleted: make the folder {at} again, then run `git -C {store} \
             worktree repair`",
            at = checkout.display()
        ),
        ran: false,
    })
}

/// Git works on a copy: a lock a killed git left on the index stops nothing.
fn copy_of_index(git_dir: &Path) -> Result<Unfinished, VcsError> {
    let index = git_dir.join("index");
    let copy = Unfinished(git_dir.join("index.rwv-relink"));
    let _ = std::fs::remove_file(git_dir.join("index.rwv-relink.lock"));
    std::fs::copy(&index, &copy.0).map_err(io(format!("failed to copy {}", index.display())))?;
    Ok(copy)
}

/// A file or directory removed when dropped, unless it moved to its place.
struct Unfinished(PathBuf);

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0)
            .or_else(|_| remove_tree_outlasting_child_handles(&self.0));
    }
}

/// Write into `dir`, which is to stand at `at`, the files `git_dir` has marked
/// for the next commit, and link it; the same for each submodule kept there.
fn write_out(git_dir: &Path, at: &CanonicalPath, dir: &Path) -> Result<(), VcsError> {
    let index = git_dir.join("index");
    if !index.is_file() {
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(io(format!("failed to create {}", dir.display())))?;
    let copy = copy_of_index(git_dir)?;
    let git = |args: &[&str]| in_store(git_dir, &copy.0, dir, args);
    git(&["checkout-index", "--index", "--all", "--force"])?;
    let no_hooks = format!("core.hooksPath={}", git_dir.display());
    for path in git(&["diff", "--name-only", "--diff-filter=U", "-z"])?.split_terminator('\0') {
        let path = format!(":(literal){path}");
        // Git writes no conflict where one side deleted the file.
        let _ = git(&["-c", &no_hooks, "checkout", "--merge", "--", &path]);
    }
    crate::test_pause::point("bring-back-written");
    std::fs::rename(&copy.0, &index).map_err(io(format!("failed to write {}", index.display())))?;
    link(git_dir, dir)?;
    for store in super::module_stores(&git_dir.join("modules")) {
        let files = GitVcs::run_trimmed(["config", "--file", "config", "core.worktree"], &store);
        let stood = CanonicalPath::of(
            &store.join(super::printed_path(files.as_deref().unwrap_or_default())),
        );
        let within = stood.as_path().strip_prefix(at.as_path()).ok();
        let within = within.filter(|w| !w.ancestors().any(|w| dir.join(w).is_symlink()));
        if let Some(dir) = within.map(|w| dir.join(w)).filter(|dir| dir.is_dir()) {
            write_out(&store, &stood, &dir)?;
        }
    }
    Ok(())
}

fn in_store(git_dir: &Path, index: &Path, files: &Path, args: &[&str]) -> Result<String, VcsError> {
    let [dir, index, tree] = [git_dir, index, files].map(Path::to_string_lossy);
    let env = [
        ("GIT_DIR", &*dir),
        ("GIT_INDEX_FILE", &*index),
        ("GIT_WORK_TREE", &*tree),
    ];
    let out = GitVcs::run_bytes_in(args, files, &[], &env)?;
    Ok(String::from_utf8_lossy(&out).trim_end().to_owned())
}

/// Where what then moves to `checkout` is built, on its filesystem.
fn staging_beside(checkout: &Path) -> PathBuf {
    let leaf = checkout.file_name().unwrap_or_default();
    checkout.with_file_name(format!(".{}.rwv-relink", leaf.to_string_lossy()))
}

fn register_in_place(
    store: &Path,
    checkout: &Path,
    branch: &RawRefName,
    create_at: Option<&ResolvedRevisionId>,
) -> Result<(), VcsError> {
    let Some(leaf) = checkout.file_name() else {
        return Err(io(format!("{} names no directory", checkout.display()))(
            std::io::Error::from(std::io::ErrorKind::InvalidInput),
        ));
    };
    // `git worktree add` will not register a directory that already holds
    // files, so the registration is made on an empty sibling under the
    // same leaf name and its link moved into `checkout`.
    let staging = staging_beside(checkout);
    let staged = staging.join(leaf);
    std::fs::create_dir(&staging).map_err(io(format!(
        "failed to create {} to register {}",
        staging.display(),
        checkout.display()
    )))?;
    let staged_arg = GitArg::from_path(&staged, "worktree path")?;
    let add = Argv::from(["worktree", "add", "--no-checkout"]);
    let add = match create_at {
        Some(at) => add
            .text("-b")
            .text(branch.as_str())
            .path(&staged_arg)
            .text(at.id().as_str()),
        None => add.path(&staged_arg).text(branch.as_str()),
    };
    if let Err(e) = GitVcs::add_awaiting_peers(add, store, &staged) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    let link = store_path_in(checkout);
    if std::fs::symlink_metadata(&link).is_ok() {
        std::fs::remove_file(&link).map_err(io(format!("failed to remove {}", link.display())))?;
    }
    std::fs::rename(store_path_in(&staged), &link).map_err(io(format!(
        "failed to move the new link into {}",
        link.display()
    )))?;
    std::fs::remove_dir(&staged)
        .and_then(|()| std::fs::remove_dir(&staging))
        .map_err(io(format!("failed to remove {}", staging.display())))?;
    let checkout_arg = GitArg::from_path(checkout, "worktree path")?;
    GitVcs::run(
        Argv::from(["worktree", "repair"]).path(&checkout_arg),
        store,
    )?;
    GitVcs::run(["reset", "--quiet"], checkout)?;
    Ok(())
}

#[cfg(test)]
mod outside_of_tests {
    use super::outside_of;

    #[test]
    fn a_removal_runs_outside_the_checkout_it_removes() {
        let tmp = crate::tempdir().unwrap();
        let store = tmp.path().join("store");
        let checkout = tmp.path().join("checkout");
        let inner = checkout.join("sub");
        for dir in [&store, &inner] {
            std::fs::create_dir_all(dir).unwrap();
        }
        assert_eq!(outside_of(&checkout, &checkout, &store), store);
        assert_eq!(outside_of(&checkout, &inner, &store), store);
        assert_eq!(
            outside_of(&checkout, &store, &tmp.path().join("other")),
            store
        );
    }
}
