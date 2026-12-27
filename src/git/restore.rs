//! Abort's `plan_restore` and `restore` on a git store.

use super::bracket::{Bracket, Intent, KeptFirst, Marker, Standpoint};
use super::nested::{repository_in_the_way, written_on_the_way};
use super::{whole_state, GitVcs, RESTORED};
use crate::op_state::SavepointKey;
use crate::vcs::{
    Attribution, CheckoutRestorePlan, CheckoutView, Effect, Integrates, LineOutcome,
    RefRestoreOutcome, RefRestorePlan, RestoreConsent, RestoreLine, RestorePlan, RestoreStep,
    RestoreTarget, RestoreWhat, Restored, VcsError, VerifiedRestoreOutcome,
};
use crate::vcs::{
    BackupSource, BackupWitness, CommitId, Operation, RawRefName, Recovered, RestorePointMark,
    StoreId, Unhidden,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The line a checkout's plan reads as; a move back from a tip the
/// operation did not write is foreign.
fn line_of(plan: &CheckoutRestorePlan, target: &RestoreTarget) -> RestoreLine {
    match plan {
        CheckoutRestorePlan::NoSavepoint => RestoreLine::NoSavepoint,
        CheckoutRestorePlan::LeaveStopped { stopped } => RestoreLine::LeaveStopped {
            stopped: stopped.stopped(),
            at: None,
        },
        CheckoutRestorePlan::Untouched { .. } => RestoreLine::Untouched,
        CheckoutRestorePlan::Reset { from, savepoint } if target.wrote.contains(from) => {
            RestoreLine::MoveBack {
                from: from.clone(),
                to: savepoint.clone(),
            }
        }
        CheckoutRestorePlan::Reset { from, .. } => RestoreLine::Foreign {
            at: Some(from.clone()),
        },
        CheckoutRestorePlan::Cancel { stopped, then, .. } => RestoreLine::Cancel {
            stopped: stopped.stopped(),
            then: Box::new(line_of(then, target)),
        },
        CheckoutRestorePlan::SwitchBack { off, then, .. } => RestoreLine::SwitchBack {
            off: off.clone(),
            then: Box::new(line_of(then, target)),
        },
        CheckoutRestorePlan::Blocked(VerifiedRestoreOutcome::CannotSwitchBack {
            branch,
            held_at,
            ..
        }) => RestoreLine::CannotSwitchBack {
            branch: branch.clone(),
            held_at: held_at.clone(),
        },
        CheckoutRestorePlan::Blocked(_) => RestoreLine::Foreign { at: None },
    }
}

/// `plan`, its cancel landing on a tip the operation did not write left
/// standing there rather than moved back.
fn leaving_foreign_landing(
    plan: CheckoutRestorePlan,
    target: &RestoreTarget,
) -> CheckoutRestorePlan {
    match plan {
        CheckoutRestorePlan::Cancel {
            stopped,
            clear_first,
            then,
        } => CheckoutRestorePlan::Cancel {
            stopped,
            clear_first,
            then: Box::new(match *then {
                CheckoutRestorePlan::Reset { from, .. } if !target.wrote.contains(&from) => {
                    CheckoutRestorePlan::Untouched { at: from }
                }
                then => then,
            }),
        },
        plan => plan,
    }
}

/// Whether a line writes nothing.
fn leaves(line: &RestoreLine) -> bool {
    match line {
        RestoreLine::Foreign { .. }
        | RestoreLine::CannotSwitchBack { .. }
        | RestoreLine::Untouched
        | RestoreLine::NoSavepoint
        | RestoreLine::CheckoutGone
        | RestoreLine::LeaveStopped { .. }
        | RestoreLine::StoppedInTheWay { .. }
        | RestoreLine::RepositoryInTheWay(_)
        | RestoreLine::Interrupted { .. }
        | RestoreLine::Busy(_) => true,
        RestoreLine::SwitchBack { then, .. } => matches!(**then, RestoreLine::Foreign { .. }),
        RestoreLine::MoveBack { .. } | RestoreLine::Cancel { .. } => false,
    }
}

pub(super) fn goes_through(plan: &CheckoutRestorePlan) -> Vec<&CommitId> {
    match plan {
        CheckoutRestorePlan::Cancel { then, .. } | CheckoutRestorePlan::SwitchBack { then, .. } => {
            goes_through(then)
        }
        CheckoutRestorePlan::Reset { from, savepoint } => vec![from, savepoint],
        CheckoutRestorePlan::Untouched { at } => vec![at],
        CheckoutRestorePlan::NoSavepoint
        | CheckoutRestorePlan::LeaveStopped { .. }
        | CheckoutRestorePlan::Blocked(_) => Vec::new(),
    }
}

/// Every path an abort that takes the files of `dir` through `goes` may write
/// or remove: each edit is put back first.
pub(super) fn written_by_abort(
    dir: &Path,
    goes: &[&CommitId],
) -> Result<BTreeSet<String>, VcsError> {
    let head = head_of(dir);
    let mut written = written_on_the_way(dir, head.iter().chain(goes.iter().copied()))?;
    for commit in goes {
        written.extend(GitVcs::untracked_in_the_way(dir, commit)?);
    }
    if GitVcs.mid_op(dir).is_some() {
        let hidden = super::unwatched_entries(dir)?.into_iter();
        written.extend(hidden.filter(|(_, by)| by.assumed).map(|(path, _)| path));
    }
    Ok(written)
}

pub(super) fn in_aborts_way(
    dir: &Path,
    goes: &[&CommitId],
) -> Result<Option<crate::vcs::RepositoryInTheWay>, VcsError> {
    repository_in_the_way(dir, &written_by_abort(dir, goes)?)
}

fn own_stop(
    seen: &CheckoutView,
    target: &RestoreTarget,
    consent: Option<&RestoreConsent>,
    dir: &Path,
) -> bool {
    let named = consent.is_some_and(|c| c.cancel_stopped.iter().any(|d| d == dir));
    named || (seen.stopped.is_some() && target.own_stop.is_some())
}

pub(super) fn plan(run_in: &Path, targets: Vec<RestoreTarget>) -> Result<RestorePlan, VcsError> {
    let mut lines = Vec::new();
    let mut steps = Vec::new();
    let mut freed: Vec<PathBuf> = Vec::new();
    let mut busy: Vec<(PathBuf, crate::vcs::BusyBy)> = Vec::new();
    let view = super::handle::open_store(run_in)?.view()?;
    let (checkouts, branches): (Vec<_>, Vec<_>) = targets
        .into_iter()
        .partition(|t| matches!(t.what, RestoreWhat::Checkout { .. }));
    for target in checkouts.into_iter().chain(branches) {
        let key = &target.key;
        let (line, step) = match &target.what {
            RestoreWhat::Checkout {
                checkout,
                seen,
                left,
            } => {
                let dir = checkout.dir();
                if !dir.exists() {
                    (RestoreLine::CheckoutGone, RestoreStep::Nothing)
                } else if let Some(held) = &seen.busy {
                    busy.push((dir.to_path_buf(), held.by.clone()));
                    (RestoreLine::Busy(held.by.clone()), RestoreStep::Nothing)
                } else if let Some(i) = seen
                    .interrupted
                    .as_ref()
                    .filter(|i| !(i.key.is_none() && i.operation == Operation::BringUp))
                {
                    (
                        RestoreLine::Interrupted {
                            operation: i.operation,
                            key: i.key.clone(),
                        },
                        RestoreStep::Nothing,
                    )
                } else if seen.interrupted.is_some() {
                    let saved = GitVcs.checkout_savepoint(dir, key)?.map(|(_, tip)| tip);
                    let tip = seen.on.commit();
                    let attached = attached_as_left(dir, key, seen, left.as_ref())?;
                    if saved.is_none() {
                        (RestoreLine::NoSavepoint, RestoreStep::Nothing)
                    } else if tip == saved.as_ref() && attached {
                        (RestoreLine::Untouched, RestoreStep::Nothing)
                    } else if !tip.is_some_and(|tip| target.wrote.contains(tip)) {
                        (
                            RestoreLine::Foreign { at: tip.cloned() },
                            RestoreStep::Nothing,
                        )
                    } else {
                        (
                            RestoreLine::Interrupted {
                                operation: Operation::BringUp,
                                key: seen.interrupted.as_ref().and_then(|i| i.key.clone()),
                            },
                            RestoreStep::Nothing,
                        )
                    }
                } else if let Some(stopped) = seen
                    .stopped
                    .as_ref()
                    .filter(|_| !own_stop(seen, &target, None, dir))
                {
                    let in_the_way = seen
                        .on
                        .commit()
                        .is_some_and(|tip| target.wrote.contains(tip));
                    let line = if in_the_way {
                        RestoreLine::StoppedInTheWay {
                            stopped: stopped.kind,
                        }
                    } else {
                        RestoreLine::LeaveStopped {
                            stopped: stopped.kind,
                            at: seen.on.commit().cloned(),
                        }
                    };
                    (line, RestoreStep::Nothing)
                } else if !own_stop(seen, &target, None, dir)
                    && !attached_as_left(dir, key, seen, left.as_ref())?
                {
                    (
                        RestoreLine::Foreign {
                            at: seen.on.commit().cloned(),
                        },
                        RestoreStep::Nothing,
                    )
                } else {
                    let attribution = Attribution {
                        integrates: Integrates::Yes,
                        own_steps: &[],
                    };
                    let p = GitVcs.plan_checkout_restore(dir, key, &attribution)?;
                    let mut line = line_of(&p, &target);
                    if !leaves(&line) {
                        if let Some(repository) = in_aborts_way(dir, &goes_through(&p))? {
                            line = RestoreLine::RepositoryInTheWay(repository);
                        }
                    }
                    let p = leaving_foreign_landing(p, &target);
                    let step = if leaves(&line) {
                        RestoreStep::Nothing
                    } else {
                        if switches_off_a_branch(&p) {
                            freed.push(dir.to_path_buf());
                        }
                        RestoreStep::Checkout {
                            key: key.clone(),
                            plan: p,
                            wrote: target.wrote.clone(),
                        }
                    };
                    (line, step)
                }
            }
            RestoreWhat::Branch(branch) => match &view.saved_ref(key, branch) {
                None => (RestoreLine::NoSavepoint, RestoreStep::Nothing),
                Some(saved) => {
                    let p = GitVcs.plan_ref_restore(run_in, saved, &freed)?;
                    let line = match &p {
                        RefRestorePlan::Untouched => RestoreLine::Untouched,
                        RefRestorePlan::Restore { from } if target.wrote.contains(from) => {
                            RestoreLine::MoveBack {
                                from: from.clone(),
                                to: saved.at.clone(),
                            }
                        }
                        RefRestorePlan::Restore { from } => RestoreLine::Foreign {
                            at: Some(from.clone()),
                        },
                        RefRestorePlan::Blocked { observed, held_at }
                            if observed.as_ref().is_none_or(|o| target.wrote.contains(o)) =>
                        {
                            match held_by_busy(&busy, held_at) {
                                Some(by) => RestoreLine::Busy(by),
                                None => RestoreLine::CannotSwitchBack {
                                    branch: branch.clone(),
                                    held_at: held_at.clone(),
                                },
                            }
                        }
                        RefRestorePlan::Blocked { observed, .. } => RestoreLine::Foreign {
                            at: observed.clone(),
                        },
                    };
                    let step = if leaves(&line) {
                        RestoreStep::Nothing
                    } else {
                        RestoreStep::Branch(key.clone(), saved.clone(), p)
                    };
                    (line, step)
                }
            },
        };
        lines.push((target.what, line));
        steps.push(step);
    }
    Ok(RestorePlan { lines, steps })
}

/// What holds the first of `held_at`, where every one of them is a checkout
/// this plan found busy.
fn held_by_busy(
    busy: &[(std::path::PathBuf, crate::vcs::BusyBy)],
    held_at: &[std::path::PathBuf],
) -> Option<crate::vcs::BusyBy> {
    let by = |dir: &std::path::PathBuf| {
        busy.iter()
            .find(|(at, _)| super::same_location(at, dir))
            .map(|(_, by)| by.clone())
    };
    let first = by(held_at.first()?)?;
    held_at.iter().all(|dir| by(dir).is_some()).then_some(first)
}

/// Whether the checkout is attached as the operation left it: as at its
/// starting state, or as its own recorded move `left` it. Where it has no
/// starting state, nothing says otherwise.
fn attached_as_left(
    dir: &Path,
    key: &SavepointKey,
    seen: &CheckoutView,
    left: Option<&crate::vcs::Attached>,
) -> Result<bool, VcsError> {
    let now = crate::vcs::Attached::of(seen);
    if left == Some(&now) {
        return Ok(true);
    }
    Ok(match GitVcs.checkout_savepoint(dir, key)? {
        None => true,
        Some((super::SavedCheckout::On(branch), _)) => now == crate::vcs::Attached::Branch(branch),
        Some((super::SavedCheckout::Detached, _)) => now == crate::vcs::Attached::Detached,
    })
}

/// Whether the plan leaves the branch the checkout is on.
fn switches_off_a_branch(plan: &CheckoutRestorePlan) -> bool {
    match plan {
        CheckoutRestorePlan::SwitchBack { off, .. } => off.is_some(),
        CheckoutRestorePlan::Cancel { then, .. } => switches_off_a_branch(then),
        _ => false,
    }
}

fn outcome_of(
    line: &RestoreLine,
    outcome: VerifiedRestoreOutcome,
    kept: &mut Vec<crate::vcs::BackupWitness>,
) -> LineOutcome {
    match outcome {
        VerifiedRestoreOutcome::Kept { kept: k, then } => {
            kept.extend(k);
            outcome_of(line, *then, kept)
        }
        VerifiedRestoreOutcome::ForeignTip { observed_tip, .. } => LineOutcome::Changed {
            now: Some(observed_tip),
        },
        VerifiedRestoreOutcome::CancelRefused { why, .. } => LineOutcome::CancelRefused { why },
        VerifiedRestoreOutcome::Canceled { then, .. }
        | VerifiedRestoreOutcome::SwitchedBack { then, .. } => {
            match outcome_of(line, *then, kept) {
                LineOutcome::Done(_) => LineOutcome::Done(line.clone()),
                other => other,
            }
        }
        _ => LineOutcome::Done(line.clone()),
    }
}

pub(super) fn restore(
    run_in: &Path,
    plan: RestorePlan,
    consent: &RestoreConsent,
) -> Result<Restored, VcsError> {
    let _ = consent;
    let mut lines = Vec::new();
    let mut views = Vec::new();
    let mut kept = Vec::new();
    let mut effects = Vec::new();
    let mut keys = Vec::new();
    for ((what, line), step) in plan.lines.into_iter().zip(plan.steps) {
        let outcome = match (&what, step) {
            (_, RestoreStep::Nothing) => LineOutcome::Done(line.clone()),
            (
                RestoreWhat::Checkout { checkout, seen, .. },
                RestoreStep::Checkout {
                    key,
                    plan: p,
                    wrote,
                },
            ) => {
                let dir = checkout.dir();
                let private_dir = checkout.private_dir()?;
                let read = || checkout.view();
                let opened = Bracket::open(dir, private_dir, seen, read, |seen, now| {
                    seen.on == now.on
                        && seen.stopped.as_ref().map(|s| s.kind)
                            == now.stopped.as_ref().map(|s| s.kind)
                });
                match opened {
                    Err(VcsError::Refused { refusal, .. }) => LineOutcome::Changed {
                        now: match refusal.now {
                            Some(crate::vcs::Now::Checkout(v)) => v.on.commit().cloned(),
                            _ => None,
                        },
                    },
                    Err(e) => return Err(e),
                    Ok((mut bracket, now)) => {
                        let done =
                            run_line(dir, &mut bracket, &now, &key, (&p, &wrote), &mut kept)?;
                        handle_restored(dir, &key)?;
                        bracket.unmark()?;
                        let after = checkout.view()?;
                        effects.push(super::bring::effect_between(dir, &now, &after));
                        views.push((dir.to_path_buf(), after));
                        keys.push(key);
                        outcome_of(&line, done, &mut kept)
                    }
                }
            }
            (RestoreWhat::Branch(_), RestoreStep::Branch(key, saved, p)) => {
                let outcome = GitVcs.execute_ref_restore(run_in, &key, &saved, &p)?;
                let moved_back = |from: &CommitId| Effect::Branch {
                    name: saved.branch.clone(),
                    from: Some(from.clone()),
                    to: Some(saved.at.clone()),
                };
                keys.push(key);
                match outcome {
                    RefRestoreOutcome::Foreign { observed, .. } => {
                        LineOutcome::Changed { now: observed }
                    }
                    RefRestoreOutcome::Kept { tip, backup } => {
                        effects.push(moved_back(&tip));
                        kept.push(backup);
                        LineOutcome::Done(line.clone())
                    }
                    RefRestoreOutcome::Restored => {
                        if let RefRestorePlan::Restore { from } = &p {
                            effects.push(moved_back(from));
                        }
                        LineOutcome::Done(line.clone())
                    }
                    RefRestoreOutcome::Untouched => LineOutcome::Done(line.clone()),
                }
            }
            _ => unreachable!("a step is planned for the target it was planned for"),
        };
        lines.push((what, outcome));
    }
    keys.dedup();
    for key in keys {
        let left = GitVcs::entries_under(run_in, &key)?;
        effects.push(Effect::Savepoints {
            key,
            filed: (!left.is_empty()).then_some(left),
        });
    }
    effects.push(super::bring::kept_effect(&kept));
    Ok(Restored {
        lines,
        views,
        effect: Effect::Many(effects),
        kept,
    })
}

fn handle_restored(dir: &Path, key: &SavepointKey) -> Result<(), VcsError> {
    GitVcs::drop_savepoints(dir, key, super::store_view::Dropped::Checkout)?;
    Ok(())
}

fn source_of(dir: &Path) -> Result<BackupSource, VcsError> {
    Ok(match GitVcs::rebasing(dir)? {
        Some(branch) => BackupSource::Branch(branch),
        None => GitVcs.head_backup_source(dir)?,
    })
}

fn head_of(dir: &Path) -> Option<CommitId> {
    GitVcs::run_trimmed(["rev-parse", "--verify", "-q", "HEAD"], dir)
        .ok()
        .and_then(|h| CommitId::parse(&h).ok())
}

/// What an abort that takes the files of `dir` through `goes` writes over and git
/// reports as no edit.
struct Unreported {
    /// Untracked and ignored files where a file goes, those HEAD has and the
    /// next commit drops among them.
    in_the_way: Vec<String>,
    /// Edits of files git is told not to look at.
    hidden: Vec<Unhidden>,
}

impl Unreported {
    fn read(dir: &Path, goes: &[&CommitId]) -> Result<Self, VcsError> {
        let mut in_the_way = Vec::new();
        for commit in goes {
            in_the_way.extend(GitVcs::untracked_in_the_way(dir, commit)?);
        }
        let written = written_by_abort(dir, goes)?;
        let gone = "diff --no-renames --diff-filter=D --name-only -z HEAD";
        let gone = GitVcs::run(gone.split(' ').collect::<Vec<_>>(), dir)?;
        let stands = |path: &&str| std::fs::symlink_metadata(dir.join(path)).is_ok();
        let not_gone = gone.split_terminator('\0').filter(stands);
        in_the_way.extend(not_gone.map(str::to_owned));
        let at = crate::path_spelling::command_word(dir);
        let hidden = super::unwatched_entries(dir)?.into_iter();
        let hidden = hidden.filter(|(path, _)| written.contains(path));
        let hidden = hidden.map(|(path, by)| {
            let named = crate::path_spelling::command_word(Path::new(&path));
            let marks = [
                (by.assumed, "--assume-unchanged"),
                (by.skipped, "--skip-worktree"),
            ];
            let marks = marks.iter().filter(|(has, _)| *has);
            let hides =
                marks.map(|(_, mark)| format!("git -C {at} update-index {mark} -- {named}"));
            Unhidden {
                hides_again: hides.collect(),
                path,
            }
        });
        Ok(Self {
            in_the_way,
            hidden: hidden.collect(),
        })
    }

    fn is_none(&self) -> bool {
        self.in_the_way.is_empty() && self.hidden.is_empty()
    }
}

/// The checkout's whole state kept as one restore point: in the slot that the next
/// abort writes over, or, where that holds what this abort kept `first`, beside
/// it. Where the slot has it already, as after a kill before the marker, no other is
/// written; `None` where `first` is that one.
fn keep_whole(
    dir: &Path,
    unreported: Unreported,
    first: Option<&KeptFirst>,
) -> Result<Option<KeptFirst>, VcsError> {
    let (source, head) = (source_of(dir)?, head_of(dir));
    let hidden: Vec<String> = unreported.hidden.iter().map(|h| h.path.clone()).collect();
    let now = whole_state::snapshot_with(dir, &unreported.in_the_way, &hidden)?;
    let slot = RestorePointMark::AbortedWorkingCopy;
    let there = match &head {
        Some(head) => whole_state::already_kept(dir, &source, slot, head, &now)?,
        None => None,
    };
    let backup = match (there, first) {
        (Some(_), Some(_)) => return Ok(None),
        (Some((backup, _)), None) => backup,
        (None, _) => {
            let mark = first.is_none().then_some(slot);
            let nothing = whole_state::Beside::Nothing;
            whole_state::keep_whole_state(dir, &source, mark, head.as_ref(), &now, nothing)?.0
        }
    };
    Ok(Some(KeptFirst {
        backup: super::backup::BackupRef::of(&backup),
        unhidden: unreported.hidden,
    }))
}

fn witness(dir: &Path, kept: &KeptFirst) -> Result<BackupWitness, VcsError> {
    let store = StoreId::of(&super::bring::common_dir_of(dir)?)?;
    let commit = CommitId::parse(&kept.backup.commit).map_err(|_| {
        VcsError::unreadable(
            dir.to_path_buf(),
            format!(
                "the restore marker names a restore point at {}",
                kept.backup.commit
            ),
        )
    })?;
    let backup = GitVcs::backup_named(&kept.backup.name, commit);
    Ok(BackupWitness::written(store, backup).unhiding(kept.unhidden.clone()))
}

/// Have git look again at every file hidden from it that `kept` holds, as HEAD
/// has it.
fn unhide(dir: &Path, kept: &KeptFirst) -> Result<(), VcsError> {
    let paths: Vec<String> = kept.unhidden.iter().map(|h| h.path.clone()).collect();
    super::watch_again(dir, &paths, &[])?;
    put_back(dir, paths.iter().map(String::as_str).collect())
}

/// Whether an interrupted restore's checkout holds nothing but what it set
/// out from or wrote itself: no edit, or every file and next-commit entry at
/// `to`, the starting state its files were being brought to. The tip it leaves is
/// kept by the move back itself.
fn holds_only_its_own_writes(
    dir: &Path,
    now: &crate::vcs::CheckoutView,
    to: &CommitId,
) -> Result<bool, VcsError> {
    if now.edits.is_empty() {
        return Ok(true);
    }
    let untracked = now
        .edits
        .iter()
        .any(|e| e.kind == crate::vcs::EditKind::Untracked);
    if untracked {
        return Ok(false);
    }
    super::refresh_stat_data(dir);
    Ok(super::changed_against(dir, to.as_str(), false)?.is_empty()
        && super::changed_against(dir, to.as_str(), true)?.is_empty())
}

/// One checkout's line under its bracket: K, M, then W1 (the files, or the
/// VCS's cancel kept first) and W2 (HEAD and the branch back).
fn run_line(
    dir: &Path,
    bracket: &mut Bracket,
    now: &crate::vcs::CheckoutView,
    key: &SavepointKey,
    (plan, wrote): (&CheckoutRestorePlan, &[CommitId]),
    kept: &mut Vec<BackupWitness>,
) -> Result<VerifiedRestoreOutcome, VcsError> {
    let (to, cancel) = savepoint_and_cancel(plan);
    let tip_stays_reached = matches!(plan, CheckoutRestorePlan::SwitchBack { off: Some(_), .. })
        || now.on.commit().is_none_or(|tip| wrote.contains(tip));
    let unreported = Unreported::read(dir, &goes_through(plan))?;
    let discards = !now.edits.is_empty() || !unreported.is_none();
    let lands_at = match cancel {
        true => GitVcs.cancel_lands_at(dir)?,
        false => Some(to.clone()),
    };
    let head_stays =
        head_of(dir).is_none_or(|head| lands_at == Some(head)) || !cancel && tip_stays_reached;
    let first = match discards || !head_stays {
        true => keep_whole(dir, unreported, None)?,
        false => None,
    };
    if let Some(first) = &first {
        kept.push(witness(dir, first)?);
    }
    crate::test_pause::point("restore-backup");
    bracket.mark(Marker::new(
        Operation::Restore,
        Some(crate::vcs::RecordKey::Op {
            op: key.op().clone(),
            n: 0,
        }),
        Standpoint::of(now),
        Intent::Restore {
            branch: GitVcs
                .checkout_savepoint(dir, key)?
                .and_then(|(on, _)| match on {
                    super::SavedCheckout::On(b) => Some(b),
                    super::SavedCheckout::Detached => None,
                }),
            to: to.clone(),
            cancel,
            savepoint: key.to_string(),
            kept: first.clone(),
        },
    ))?;
    crate::test_pause::point("restore-marked");
    if let Some(first) = &first {
        unhide(dir, first)?;
    }
    steps(dir, bracket, key, plan, kept)
}

fn savepoint_and_cancel(plan: &CheckoutRestorePlan) -> (CommitId, bool) {
    match plan {
        CheckoutRestorePlan::Cancel { then, .. } => (savepoint_and_cancel(then).0, true),
        CheckoutRestorePlan::Reset { savepoint, .. }
        | CheckoutRestorePlan::SwitchBack { savepoint, .. } => (savepoint.clone(), false),
        CheckoutRestorePlan::Untouched { at } => (at.clone(), false),
        CheckoutRestorePlan::NoSavepoint
        | CheckoutRestorePlan::LeaveStopped { .. }
        | CheckoutRestorePlan::Blocked(_) => {
            unreachable!("a line that writes nothing has no step")
        }
    }
}

fn steps(
    dir: &Path,
    bracket: &mut Bracket,
    key: &SavepointKey,
    plan: &CheckoutRestorePlan,
    kept: &mut Vec<BackupWitness>,
) -> Result<VerifiedRestoreOutcome, VcsError> {
    match plan {
        CheckoutRestorePlan::Cancel {
            stopped,
            clear_first,
            then,
        } => {
            let lands_at = GitVcs.cancel_lands_at(dir)?;
            if let Some(paths) = clear_first {
                GitVcs::run(["reset", "--hard", "HEAD"], dir)?;
                clear(dir, paths);
            }
            if GitVcs.mid_op(dir).is_some() {
                if let Err(refused) = GitVcs.cancel_stopped(dir, *stopped) {
                    let why = match refused {
                        VcsError::Failed { detail, .. } => detail.trim().to_owned(),
                        other => other.to_string(),
                    };
                    return Ok(VerifiedRestoreOutcome::CancelRefused {
                        stopped: *stopped,
                        why,
                    });
                }
            }
            if let (Some(lands_at), Some(head)) = (&lands_at, head_of(dir)) {
                if head != *lands_at {
                    let back = CheckoutRestorePlan::Reset {
                        from: head,
                        savepoint: lands_at.clone(),
                    };
                    steps(dir, bracket, key, &back, kept)?;
                }
            }
            crate::test_pause::point("restore-files");
            let then = steps(dir, bracket, key, then, kept)?;
            Ok(VerifiedRestoreOutcome::Canceled {
                stopped: *stopped,
                then: Box::new(then),
            })
        }
        CheckoutRestorePlan::Reset { from, savepoint } => {
            if head_of(dir).as_ref() != Some(from) {
                return Ok(VerifiedRestoreOutcome::ForeignTip {
                    observed_tip: head_of(dir).unwrap_or_else(|| from.clone()),
                    savepoint: savepoint.clone(),
                    recorded_converged_tip: None,
                });
            }
            put_back_at_head(dir)?;
            clear(dir, &GitVcs::untracked_in_the_way(dir, savepoint)?);
            let out = bracket.git(["read-tree", "-m", "-u", from.as_str(), savepoint.as_str()])?;
            if !out.status.success() {
                let said = String::from_utf8_lossy(&out.stderr).into_owned();
                return Err(fail(bracket, said));
            }
            crate::test_pause::point("restore-files");
            head_back(dir, bracket, from, savepoint, kept)?;
            Ok(VerifiedRestoreOutcome::Restored)
        }
        CheckoutRestorePlan::Untouched { .. } => {
            crate::test_pause::point("restore-head");
            Ok(VerifiedRestoreOutcome::Untouched)
        }
        CheckoutRestorePlan::SwitchBack {
            off,
            from,
            onto,
            savepoint,
            keep_detached,
            then,
        } => {
            crate::test_pause::point("restore-files");
            if !GitVcs.holds(dir, from, Some(off))? {
                return GitVcs.diverged(dir, key);
            }
            if *keep_detached {
                kept.extend(GitVcs.keep_in_slot(
                    dir,
                    &BackupSource::DetachedHead,
                    from,
                    savepoint,
                )?);
            }
            let switch_back = || match onto {
                Some(branch) => {
                    GitVcs.attach_head_to(dir, &crate::git::LocalRefName::of_branch(branch))
                }
                None => GitVcs.set_detached_head(
                    dir,
                    &crate::vcs::ResolvedRevisionId::from(savepoint.clone()),
                ),
            };
            if let Err(refused) = switch_back() {
                if super::read_now(dir)?.edits.is_empty() {
                    return Err(fail(bracket, format!("{refused:#}")));
                }
                put_back_at_head(dir)?;
                if let Err(refused) = switch_back() {
                    return Err(fail(bracket, format!("{refused:#}")));
                }
            }
            crate::test_pause::point("restore-head");
            let then = steps(dir, bracket, key, then, kept)?;
            Ok(VerifiedRestoreOutcome::SwitchedBack {
                off: off.clone(),
                then: Box::new(then),
            })
        }
        CheckoutRestorePlan::NoSavepoint => Ok(VerifiedRestoreOutcome::NoSavepoint),
        CheckoutRestorePlan::Blocked(outcome) => Ok(outcome.clone()),
        CheckoutRestorePlan::LeaveStopped { stopped } => {
            if GitVcs.mid_op(dir) != Some(*stopped) {
                return GitVcs.diverged(dir, key);
            }
            Ok(VerifiedRestoreOutcome::LeftStopped { stopped: *stopped })
        }
    }
}

/// One checkout's restore by `plan`, as [`restore`] runs a line planned when
/// the checkout read `seen`, whose tip the operation wrote: under its
/// bracket, every step it takes, its starting states dropped once it is done. A
/// checkout that moved since reads as foreign, and nothing is written.
#[cfg(test)]
pub(super) fn restore_one(
    dir: &Path,
    key: &SavepointKey,
    plan: &CheckoutRestorePlan,
    seen: &crate::vcs::CheckoutView,
) -> Result<VerifiedRestoreOutcome, VcsError> {
    let mut kept = Vec::new();
    let done = match plan {
        CheckoutRestorePlan::NoSavepoint
        | CheckoutRestorePlan::LeaveStopped { .. }
        | CheckoutRestorePlan::Blocked(_) => {
            let done = steps_unbracketed(dir, key, plan)?;
            handle_restored(dir, key)?;
            done
        }
        _ => {
            let checkout = super::handle::open(dir)?;
            let private_dir = checkout.private_dir()?;
            let read = || checkout.view();
            let opened = Bracket::open(dir, private_dir, seen, read, |seen, now| {
                seen.on == now.on
                    && seen.stopped.as_ref().map(|s| s.kind) == now.stopped.as_ref().map(|s| s.kind)
            });
            let (mut bracket, now) = match opened {
                Err(VcsError::Refused { .. }) => return GitVcs.diverged(dir, key),
                opened => opened?,
            };
            let wrote: Vec<CommitId> = seen.on.commit().cloned().into_iter().collect();
            let done = run_line(dir, &mut bracket, &now, key, (plan, &wrote), &mut kept)?;
            handle_restored(dir, key)?;
            bracket.unmark()?;
            done
        }
    };
    Ok(match kept.is_empty() {
        true => done,
        false => VerifiedRestoreOutcome::Kept {
            kept,
            then: Box::new(done),
        },
    })
}

/// The lines that write nothing, as [`steps`] runs them.
#[cfg(test)]
fn steps_unbracketed(
    dir: &Path,
    key: &SavepointKey,
    plan: &CheckoutRestorePlan,
) -> Result<VerifiedRestoreOutcome, VcsError> {
    match plan {
        CheckoutRestorePlan::NoSavepoint => Ok(VerifiedRestoreOutcome::NoSavepoint),
        CheckoutRestorePlan::Blocked(outcome) => Ok(outcome.clone()),
        CheckoutRestorePlan::LeaveStopped { stopped } => {
            if GitVcs.mid_op(dir) != Some(*stopped) {
                return GitVcs.diverged(dir, key);
            }
            Ok(VerifiedRestoreOutcome::LeftStopped { stopped: *stopped })
        }
        _ => unreachable!("a line that writes nothing"),
    }
}

/// Every path that differs from HEAD, in its file or in the index, put back as
/// HEAD holds it: a path HEAD lacks, as a restore killed after its files leaves
/// one, is removed, but a folder there only leaves the index.
fn put_back_at_head(dir: &Path) -> Result<(), VcsError> {
    let args = ["diff", "--no-renames", "--name-only", "-z", "HEAD"];
    let edited = GitVcs::run(args, dir)? + &GitVcs::run([&args[..], &["--cached"]].concat(), dir)?;
    put_back(dir, edited.split_terminator('\0').collect())
}

fn put_back(dir: &Path, edited: BTreeSet<&str>) -> Result<(), VcsError> {
    if edited.is_empty() {
        return Ok(());
    }
    let held = GitVcs::run(["ls-tree", "-r", "--name-only", "-z", "HEAD"], dir)?;
    let held: BTreeSet<&str> = held.split_terminator('\0').collect();
    let (at_head, absent): (Vec<&str>, Vec<&str>) =
        edited.into_iter().partition(|path| held.contains(path));
    let (folders, files): (Vec<&str>, Vec<&str>) =
        absent.into_iter().partition(|path| dir.join(path).is_dir());
    let rm = ["rm", "-q", "-f", "--sparse", "--ignore-unmatch"];
    let steps = [
        (&rm[..], files),
        (&[&rm[..], &["--cached"]].concat(), folders),
        (&["checkout", "-q", "HEAD"], at_head),
    ];
    for (how, paths) in steps {
        if !paths.is_empty() {
            let named = ["--pathspec-from-file=-", "--pathspec-file-nul"];
            let args = [&["--literal-pathspecs"], how, &named].concat();
            GitVcs::run_bytes_in(&args, dir, paths.join("\0").as_bytes(), &[])?;
        }
    }
    Ok(())
}

/// Remove each of `paths`, kept first by the caller.
fn clear(dir: &Path, paths: &[String]) {
    for path in paths {
        let path = dir.join(path);
        let _ = std::fs::remove_dir_all(&path).or_else(|_| std::fs::remove_file(&path));
    }
}

fn fail(bracket: &mut Bracket, said: String) -> VcsError {
    let repo = bracket.dir().to_path_buf();
    let _ = bracket.update(|m| {
        m.failed = Some(crate::vcs::StepFailed {
            paths: Vec::new(),
            vcs_said: said.clone(),
        })
    });
    VcsError::command_failed(vec!["read-tree".to_owned()], repo, said)
}

/// W2: the tip left kept where nothing else reaches it, then HEAD's branch
/// (or HEAD, detached) back from `from` to `to` by compare-and-swap.
fn head_back(
    dir: &Path,
    bracket: &mut Bracket,
    from: &CommitId,
    to: &CommitId,
    kept: &mut Vec<BackupWitness>,
) -> Result<(), VcsError> {
    let source = GitVcs.head_backup_source(dir)?;
    kept.extend(GitVcs.keep_in_slot(dir, &source, from, to)?);
    let out = match &source {
        BackupSource::Branch(b) => bracket.git([
            "update-ref",
            "-m",
            RESTORED,
            &format!("refs/heads/{b}"),
            to.as_str(),
            from.as_str(),
        ])?,
        BackupSource::DetachedHead => bracket.git([
            "update-ref",
            "--no-deref",
            "-m",
            RESTORED,
            "HEAD",
            to.as_str(),
            from.as_str(),
        ])?,
    };
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        return Err(fail(bracket, said));
    }
    crate::test_pause::point("restore-head");
    Ok(())
}

/// `recover(Resolve)` of an interrupted restore. What stands and is not in the
/// restore point the interrupted run kept is kept first; then the VCS's cancel is
/// run again where the operation still stands. Done where the checkout stands
/// back at the starting state; planned again from what stands and carried out
/// where it stands where the restore began or part way; `Moved` anywhere else.
pub(super) fn resolve(
    dir: &Path,
    mut bracket: Bracket,
    marker: &Marker,
    (branch, to, savepoint): (Option<&RawRefName>, &CommitId, &str),
    first: Option<&KeptFirst>,
) -> Result<Recovered, VcsError> {
    let key: SavepointKey = savepoint.parse().map_err(|_| {
        VcsError::unreadable(
            dir.to_path_buf(),
            format!("the restore marker names the starting state {savepoint}"),
        )
    })?;
    let stopped = GitVcs.mid_op(dir);
    let lands_at = match stopped {
        Some(_) => GitVcs.cancel_returns_to(dir)?.map(|r| r.id().clone()),
        None => None,
    };
    let goes: Vec<&CommitId> = lands_at.iter().chain([to]).collect();
    if let Some(repository) = in_aborts_way(dir, &goes)? {
        return Err(repository.into());
    }
    let is_back = |now: &CheckoutView| now.on.branch() == branch && now.on.commit() == Some(to);
    let is_known = |now: &CheckoutView| {
        let head = now.on.commit();
        head.is_some() && (head == marker.start.tip.as_ref() || head == Some(to))
    };
    let mut kept: Vec<KeptFirst> = first.cloned().into_iter().collect();
    let now = super::bring::view_of(dir)?;
    if stopped.is_some() || !is_back(&now) && is_known(&now) {
        let unreported = Unreported::read(dir, &goes)?;
        let head_moves = stopped.is_some() && lands_at != head_of(dir);
        if head_moves || !unreported.is_none() || !holds_only_its_own_writes(dir, &now, to)? {
            kept.extend(keep_whole(dir, unreported, first)?);
        }
        for kept in &kept {
            unhide(dir, kept)?;
        }
    }
    let mut kept: Vec<BackupWitness> = kept
        .iter()
        .map(|kept| witness(dir, kept))
        .collect::<Result<_, _>>()?;
    if let Some(op) = stopped {
        GitVcs.cancel_stopped(dir, op)?;
    }
    let now = super::bring::view_of(dir)?;
    if !is_back(&now) {
        if !is_known(&now) {
            return Err(VcsError::Refused {
                repo: dir.to_path_buf(),
                refusal: Box::new(crate::vcs::Refusal {
                    why: crate::vcs::Why::Moved,
                    now: None,
                    effect: None,
                }),
            });
        }
        let attribution = Attribution {
            integrates: Integrates::Yes,
            own_steps: &[],
        };
        let plan = GitVcs.plan_checkout_restore(dir, &key, &attribution)?;
        steps(dir, &mut bracket, &key, &plan, &mut kept)?;
    }
    handle_restored(dir, &key)?;
    bracket.unmark()?;
    let view = super::bring::view_of(dir)?;
    Ok(Recovered::Finished {
        view,
        effect: Effect::Many(Vec::new()),
        outcome: None,
        kept,
    })
}

#[cfg(test)]
mod stat_tests {
    use super::super::git_command_in_test;
    use crate::vcs::CommitId;
    use std::path::Path;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = git_command_in_test()
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    #[test]
    fn a_file_rewritten_with_the_same_content_still_holds_only_the_target() {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("f"), "a\n").unwrap();
        git(dir, &["add", "f"]);
        git(dir, &["commit", "-q", "-m", "a"]);
        std::fs::write(dir.join("f"), "b\n").unwrap();
        git(dir, &["commit", "-q", "-am", "b"]);
        let to = CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap();
        git(dir, &["reset", "-q", "--soft", "HEAD~1"]);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(dir.join("f"), "b\n").unwrap();
        let now = super::super::bring::view_of(dir).unwrap();
        assert!(!now.edits.is_empty());
        assert!(super::holds_only_its_own_writes(dir, &now, &to).unwrap());
    }
}
