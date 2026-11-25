//! Abort's `plan_restore` and `restore` on a git store.

use super::bracket::CheckoutHold;
use super::GitVcs;
use crate::op_state::SavepointKey;
use crate::vcs::{
    Attribution, CheckoutRestorePlan, CheckoutView, ConflictOp, Effect, Integrates, LineOutcome,
    RefRestoreOutcome, RefRestorePlan, RestoreConsent, RestoreLine, RestorePlan, RestoreStep,
    RestoreTarget, RestoreWhat, Restored, StoppedKind, Vcs, VcsError, VerifiedRestoreOutcome,
};
use std::path::Path;

fn kind(op: ConflictOp) -> StoppedKind {
    match op {
        ConflictOp::Rebase => StoppedKind::Replay,
        ConflictOp::Merge => StoppedKind::Merge,
        ConflictOp::CherryPick => StoppedKind::Copy,
        ConflictOp::Revert => StoppedKind::Undo,
    }
}

/// The line a checkout's plan reads as; a move back from a tip the
/// operation did not write is foreign.
fn line_of(plan: &CheckoutRestorePlan, target: &RestoreTarget) -> RestoreLine {
    match plan {
        CheckoutRestorePlan::NoSavepoint => RestoreLine::NoSavepoint,
        CheckoutRestorePlan::LeaveStopped { stopped } => RestoreLine::LeaveStopped {
            stopped: kind(*stopped),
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
            stopped: kind(*stopped),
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

/// Whether a line writes nothing.
fn leaves(line: &RestoreLine) -> bool {
    match line {
        RestoreLine::Foreign { .. }
        | RestoreLine::CannotSwitchBack { .. }
        | RestoreLine::Untouched
        | RestoreLine::NoSavepoint
        | RestoreLine::CheckoutGone
        | RestoreLine::LeaveStopped { .. }
        | RestoreLine::Interrupted { .. }
        | RestoreLine::Busy(_) => true,
        RestoreLine::SwitchBack { then, .. } => matches!(**then, RestoreLine::Foreign { .. }),
        RestoreLine::MoveBack { .. } | RestoreLine::Cancel { .. } => false,
    }
}

fn own_stop(
    seen: &CheckoutView,
    target: &RestoreTarget,
    consent: Option<&RestoreConsent>,
    dir: &Path,
) -> bool {
    let named = consent.is_some_and(|c| c.cancel_stopped.iter().any(|d| d == dir));
    named
        || seen
            .stopped
            .as_ref()
            .and_then(|s| s.record.as_ref())
            .is_some_and(|k| target.own_stop.as_ref() == Some(k))
}

pub(super) fn plan(
    run_in: &Path,
    key: &SavepointKey,
    targets: Vec<RestoreTarget>,
) -> Result<RestorePlan, VcsError> {
    let mut lines = Vec::new();
    let mut steps = Vec::new();
    let freed: Vec<std::path::PathBuf> = targets
        .iter()
        .filter_map(|t| match &t.what {
            RestoreWhat::Checkout { checkout, .. } => Some(checkout.dir().to_path_buf()),
            RestoreWhat::Branch(_) => None,
        })
        .collect();
    let ref_savepoints = super::handle::open_store(run_in)?
        .view()?
        .ref_savepoints(key);
    for target in targets {
        let (line, step) = match &target.what {
            RestoreWhat::Checkout { checkout, seen } => {
                let dir = checkout.dir();
                if !dir.exists() {
                    (RestoreLine::CheckoutGone, RestoreStep::Nothing)
                } else if let Some(busy) = &seen.busy {
                    (RestoreLine::Busy(busy.by.clone()), RestoreStep::Nothing)
                } else if let Some(i) = &seen.interrupted {
                    (
                        RestoreLine::Interrupted {
                            operation: i.operation,
                        },
                        RestoreStep::Nothing,
                    )
                } else if seen.stopped.is_some() && !own_stop(seen, &target, None, dir) {
                    let stopped = seen.stopped.as_ref().expect("checked").kind;
                    (RestoreLine::LeaveStopped { stopped }, RestoreStep::Nothing)
                } else {
                    let attribution = Attribution {
                        integrates: Integrates::Yes,
                        own_steps: &[],
                    };
                    let p = GitVcs.plan_checkout_restore(dir, key, &attribution)?;
                    let line = line_of(&p, &target);
                    let step = if leaves(&line) {
                        RestoreStep::Nothing
                    } else {
                        RestoreStep::Checkout(p)
                    };
                    (line, step)
                }
            }
            RestoreWhat::Branch(branch) => {
                match ref_savepoints.iter().find(|s| &s.branch == branch) {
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
                            RefRestorePlan::Blocked { observed, .. } => RestoreLine::Foreign {
                                at: observed.clone(),
                            },
                        };
                        let step = if leaves(&line) {
                            RestoreStep::Nothing
                        } else {
                            RestoreStep::Branch(saved.clone(), p)
                        };
                        (line, step)
                    }
                }
            }
        };
        lines.push((target.what, line));
        steps.push(step);
    }
    Ok(RestorePlan {
        key: key.clone(),
        lines,
        steps,
    })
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
    for ((what, line), step) in plan.lines.into_iter().zip(plan.steps) {
        let outcome = match (&what, step) {
            (_, RestoreStep::Nothing) => LineOutcome::Done(line.clone()),
            (RestoreWhat::Checkout { checkout, seen }, RestoreStep::Checkout(p)) => {
                let dir = checkout.dir();
                let _hold = CheckoutHold::take(dir, checkout.private_dir()?)?;
                let now = checkout.view()?;
                if now.on != seen.on
                    || now.stopped.as_ref().map(|s| s.kind) != seen.stopped.as_ref().map(|s| s.kind)
                {
                    LineOutcome::Changed {
                        now: now.on.commit().cloned(),
                    }
                } else {
                    let done = GitVcs.execute_checkout_restore(dir, &plan.key, &p)?;
                    let o = outcome_of(&line, done, &mut kept);
                    views.push((dir.to_path_buf(), checkout.view()?));
                    o
                }
            }
            (RestoreWhat::Branch(_), RestoreStep::Branch(saved, p)) => {
                match GitVcs.execute_ref_restore(run_in, &plan.key, &saved, &p)? {
                    RefRestoreOutcome::Foreign { observed, .. } => {
                        LineOutcome::Changed { now: observed }
                    }
                    RefRestoreOutcome::Kept { backup, .. } => {
                        kept.push(backup);
                        LineOutcome::Done(line.clone())
                    }
                    RefRestoreOutcome::Untouched | RefRestoreOutcome::Restored => {
                        LineOutcome::Done(line.clone())
                    }
                }
            }
            _ => unreachable!("a step is planned for the target it was planned for"),
        };
        lines.push((what, outcome));
    }
    Ok(Restored {
        lines,
        views,
        effect: Effect::Many(Vec::new()),
        kept,
    })
}
