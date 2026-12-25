//! Abort. jj could revert the operation; the seam as built asks for each
//! checkout and branch put back to a starting state, and an account of each.

use super::change::{Edits, Stop};
use super::engine::{index_entries, Session, Settle};
use super::present::head::{self, RefMove};
use super::present::index;
use super::present::names::Names;
use super::present::unsettled::AtOpen;
use super::store::{holders, JjStore};
use super::write::Said;
use super::{failed, gix_at, integrate, long_paths, records};
use crate::op_state::SavepointKey;
use crate::path_spelling::CanonicalPath;
use crate::vcs::{
    Attached, BackupSource, BackupWitness, CheckoutRestorePlan, CheckoutView, CommitId, EditKind,
    Effect, LineOutcome, On, RefRestorePlan, RefSavepoint, RestoreLine, RestorePlan,
    RestorePointMark, RestoreStep, RestoreTarget, RestoreWhat, Restored, SavepointEntry, StoreOps,
    VcsError,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn saved_checkout(repo: &gix::Repository, key: &SavepointKey) -> Result<Option<On>, VcsError> {
    Ok(records::savepoints(repo, key)?
        .into_iter()
        .find_map(|(_, entry)| match entry {
            SavepointEntry::Checkout { on, tip } => Some(match on {
                Some(name) => On::Branch {
                    name,
                    tip: Some(tip),
                },
                None => On::Detached { at: tip },
            }),
            SavepointEntry::Branch { .. } => None,
        }))
}

fn attached(on: &On) -> Attached {
    match on.branch() {
        Some(branch) => Attached::Branch(branch.clone()),
        None => Attached::Detached,
    }
}

/// The line and the step of a checkout nothing holds and nothing but the
/// operation's own stop stands in. A step's plan is only ever `Reset` to the
/// starting state here: what lies between is one jj transaction.
fn checkout_line(
    repo: &gix::Repository,
    dir: &Path,
    seen: &CheckoutView,
    saved: &On,
    target: &RestoreTarget,
    left: Option<&Attached>,
) -> Result<(RestoreLine, bool), VcsError> {
    let to = saved.commit().expect("a starting state names a commit");
    let own_stop = seen.stopped.as_ref().filter(|_| target.own_stop.is_some());
    let foreign = |at: Option<&CommitId>| (RestoreLine::Foreign { at: at.cloned() }, false);
    let stands = match own_stop {
        Some(stop) => match &stop.moves_when_done {
            Some(name) => On::Branch {
                name: name.clone(),
                tip: head::tip(repo, &format!("{}{name}", head::HEADS))?,
            },
            None => match integrate::read_state(repo.git_dir())? {
                Some(state) => On::Detached { at: state.start },
                None => seen.on.clone(),
            },
        },
        None => seen.on.clone(),
    };
    let here = attached(&stands);
    if own_stop.is_none() && here != attached(saved) && left != Some(&here) {
        return Ok(foreign(seen.on.commit()));
    }
    let now = stands.commit();
    let back = |at: Option<&CommitId>| match at {
        Some(at) if at == to => RestoreLine::Untouched,
        Some(at) if !target.wrote.contains(at) => RestoreLine::Foreign {
            at: Some(at.clone()),
        },
        written_or_gone => RestoreLine::MoveBack {
            from: written_or_gone.cloned(),
            to: to.clone(),
        },
    };
    let line = if here == attached(saved) {
        back(now)
    } else if let Some(branch) = saved.branch() {
        let held_at: Vec<PathBuf> = holders(repo, branch)?
            .into_iter()
            .filter(|d| !CanonicalPath::of(d).same_directory(dir))
            .collect();
        let tip = head::tip(repo, &format!("{}{branch}", head::HEADS))?;
        if tip.is_none() || !held_at.is_empty() {
            RestoreLine::CannotSwitchBack {
                branch: branch.clone(),
                held_at,
            }
        } else {
            RestoreLine::SwitchBack {
                off: stands.branch().cloned(),
                then: Box::new(back(tip.as_ref())),
            }
        }
    } else {
        RestoreLine::SwitchBack {
            off: stands.branch().cloned(),
            then: Box::new(RestoreLine::Untouched),
        }
    };
    Ok(match own_stop {
        Some(stop) => (
            RestoreLine::Cancel {
                stopped: stop.kind,
                then: Box::new(line),
            },
            true,
        ),
        None => {
            let writes = matches!(
                line,
                RestoreLine::MoveBack { .. } | RestoreLine::SwitchBack { .. }
            );
            (line, writes)
        }
    })
}

pub(super) fn plan(store: &JjStore, targets: Vec<RestoreTarget>) -> Result<RestorePlan, VcsError> {
    let repo = store.repo()?;
    let mut lines = Vec::new();
    let mut steps = Vec::new();
    let mut freed: Vec<PathBuf> = Vec::new();
    let (checkouts, branches): (Vec<_>, Vec<_>) = targets
        .into_iter()
        .partition(|t| matches!(t.what, RestoreWhat::Checkout { .. }));
    for mut target in checkouts.into_iter().chain(branches) {
        if let (RestoreWhat::Checkout { checkout, .. }, Some(_)) = (&target.what, &target.own_stop)
        {
            let state = match checkout.private_dir() {
                Ok(private_dir) => integrate::read_state(private_dir)?,
                Err(_) => None,
            };
            target.wrote.extend(
                state
                    .iter()
                    .filter(|state| Some(&state.key) == target.own_stop.as_ref())
                    .flat_map(|state| state.made().to_vec()),
            );
        }
        let (line, step) = match &target.what {
            RestoreWhat::Checkout {
                checkout,
                seen,
                left,
            } => {
                let dir = checkout.dir();
                let in_the_way = || {
                    seen.on
                        .commit()
                        .is_some_and(|tip| target.wrote.contains(tip))
                };
                let nothing = |line| (line, RestoreStep::Nothing);
                if !dir.exists() {
                    nothing(RestoreLine::CheckoutGone)
                } else if let Some(busy) = &seen.busy {
                    nothing(RestoreLine::Busy(busy.by.clone()))
                } else if let Some(stopped) =
                    seen.stopped.as_ref().filter(|_| target.own_stop.is_none())
                {
                    nothing(match in_the_way() {
                        true => RestoreLine::StoppedInTheWay {
                            stopped: stopped.kind,
                        },
                        false => RestoreLine::LeaveStopped {
                            stopped: stopped.kind,
                            at: seen.on.commit().cloned(),
                        },
                    })
                } else {
                    let at = gix_at(dir)?;
                    match saved_checkout(&at, &target.key)? {
                        None => nothing(RestoreLine::NoSavepoint),
                        Some(saved) => {
                            let (line, writes) =
                                checkout_line(&at, dir, seen, &saved, &target, left.as_ref())?;
                            if let RestoreLine::SwitchBack { off: Some(_), .. } = &line {
                                freed.push(dir.to_path_buf());
                            }
                            let to = saved.commit().cloned().expect("it names a commit");
                            if writes {
                                let from = index_entries(&at, seen.on.commit())?;
                                let back = index::entries_of(&at, &to)?;
                                long_paths::refuse_move_beyond_git(dir, dir, &from, &back)?;
                            }
                            let step = match writes {
                                true => RestoreStep::Checkout {
                                    key: target.key.clone(),
                                    plan: CheckoutRestorePlan::Untouched { at: to },
                                    wrote: target.wrote.clone(),
                                },
                                false => RestoreStep::Nothing,
                            };
                            (line, step)
                        }
                    }
                }
            }
            RestoreWhat::Branch(branch) => {
                let saved = records::savepoints(&repo, &target.key)?
                    .into_iter()
                    .find_map(|(_, entry)| match entry {
                        SavepointEntry::Branch { name, tip } if name == *branch => Some(tip),
                        _ => None,
                    });
                let now = head::tip(&repo, &format!("{}{branch}", head::HEADS))?;
                let held_at: Vec<PathBuf> = holders(&repo, branch)?
                    .into_iter()
                    .filter(|dir| !freed.contains(dir))
                    .collect();
                let line = match (saved.clone(), now) {
                    (None, _) => RestoreLine::NoSavepoint,
                    (Some(to), Some(from)) if from == to => RestoreLine::Untouched,
                    (Some(_), Some(from)) if !target.wrote.contains(&from) => {
                        RestoreLine::Foreign { at: Some(from) }
                    }
                    (Some(_), None) => RestoreLine::CannotSwitchBack {
                        branch: branch.clone(),
                        held_at,
                    },
                    (Some(_), Some(_)) if !held_at.is_empty() => RestoreLine::CannotSwitchBack {
                        branch: branch.clone(),
                        held_at,
                    },
                    (Some(to), Some(from)) => RestoreLine::MoveBack {
                        from: Some(from),
                        to,
                    },
                };
                let step = match &line {
                    RestoreLine::MoveBack {
                        from: Some(from),
                        to,
                    } => RestoreStep::Branch(
                        target.key.clone(),
                        RefSavepoint {
                            branch: branch.clone(),
                            at: to.clone(),
                        },
                        RefRestorePlan::Restore { from: from.clone() },
                    ),
                    _ => RestoreStep::Nothing,
                };
                (line, step)
            }
        };
        lines.push((target.what, line));
        steps.push(step);
    }
    Ok(RestorePlan { lines, steps })
}

/// What git does not track, ignored or not, in place of a file `to` has and
/// `from` or the index lacks, or of one in conflict in either.
pub(super) fn in_the_way(
    git: &gix::Repository,
    from: Option<&CommitId>,
    to: &CommitId,
) -> Result<Vec<String>, VcsError> {
    let head = match from {
        Some(from) => index::entries_of(git, from)?,
        None => index::Entries::new(),
    };
    let have = index::still_indexed(head, &index::open(git)?);
    let top = git.workdir().expect("a checkout has files");
    let names = Names::new(top, have.keys());
    let added = index::entries_of(git, to)?.into_keys();
    let mut found: BTreeSet<String> = added
        .filter(|path| !have.contains_key(path))
        .flat_map(|path| names.strangers(&path))
        .collect();
    for path in AtOpen::between(git, from, Some(to))?.strangers() {
        let stands = top.join(&path).symlink_metadata();
        let can_be_kept = |kind: std::fs::FileType| kind.is_file() || kind.is_symlink();
        if !stands.is_ok_and(|meta| can_be_kept(meta.file_type())) {
            let why = "it is neither a file nor a link, and no restore point holds it: move it out";
            return Err(failed(format!("keep {}", top.join(&path).display()), why));
        }
        found.insert(path);
    }
    Ok(found.into_iter().collect())
}

/// Put one checkout back in one jj operation, keeping first the edits and the
/// tip that discards.
fn put_back(
    store: &JjStore,
    dir: &Path,
    seen: &CheckoutView,
    key: &SavepointKey,
    wrote: &[CommitId],
    kept: &mut Vec<BackupWitness>,
) -> Result<LineOutcome, VcsError> {
    let mut session = Session::open(dir)?;
    let now = super::checkout::read(dir)?;
    let same_stop = now.stopped.as_ref().map(|s| s.kind) == seen.stopped.as_ref().map(|s| s.kind);
    if now.on != seen.on || !same_stop {
        return Ok(LineOutcome::Changed {
            now: now.on.commit().cloned(),
        });
    }
    let git = gix_at(dir)?;
    let Some(mut saved) = saved_checkout(&git, key)? else {
        return Ok(LineOutcome::Changed { now: None });
    };
    if let On::Branch {
        name,
        tip: Some(tip),
    } = &mut saved
    {
        let stands = head::tip(&git, &format!("{}{name}", head::HEADS))?;
        if let Some(stands) = stands.filter(|at| !wrote.contains(at)) {
            *tip = stands;
        }
    }
    let to = saved.commit().cloned().expect("it names a commit");
    let in_the_way = in_the_way(&git, now.on.commit(), &to)?;
    // jj replaces what its record of the files holds, a stop's own additions
    // too, and would not write such a file back once it is cleared.
    let clears = session.has_no_record_of(&in_the_way)?;
    let mut takes = None;
    if now.edits.iter().any(|e| e.kind != EditKind::Untracked)
        || now.stopped.is_some()
        || !in_the_way.is_empty()
    {
        let mark = Some(RestorePointMark::AbortedWorkingCopy);
        if let Some((witness, _)) = records::keep_files(&store.id, dir, &now, mark, &in_the_way)? {
            takes = Some(witness.backup().tip.id().clone());
            kept.push(witness);
        }
    }
    if let (On::Detached { at }, true) = (&now.on, kept.is_empty() || now.stopped.is_some()) {
        if !wrote.contains(at) && records::unreached(&git, at)? && now.edits.is_empty() {
            let mark = Some(RestorePointMark::AbortedWorkingCopy);
            kept.push(store.keep(&now.backup_source(), at, mark)?.0);
        }
    }
    let moved = saved
        .branch()
        .map(|name| -> Result<Option<RefMove>, VcsError> {
            let tip = head::tip(&git, &format!("{}{name}", head::HEADS))?;
            Ok((tip.as_ref() != Some(&to)).then(|| RefMove::branch(name, tip.as_ref(), Some(&to))))
        })
        .transpose()?
        .flatten();
    let left = moved.as_ref().and_then(|moved| moved.from.clone());
    if let (Some(tip), Some(name)) = (&left, saved.branch()) {
        let mark = Some(RestorePointMark::Aborted);
        let source = BackupSource::Branch(name.clone());
        let own = format!("{}{name}", head::HEADS);
        if records::unreached_beside(&git, tip, Some(&own), vec![super::oid(&to)])? {
            kept.push(store.keep(&source, tip, mark)?.0);
        }
    }
    let stopped_on = match (&now.on, &now.stopped) {
        (On::Detached { at }, Some(_)) => Some(at.clone()),
        _ => None,
    };
    session.settle(
        Settle {
            leaves: left.into_iter().chain(stopped_on).collect(),
            moves: moved.into_iter().collect(),
            message: Some(format!("reset: moving to {to}")),
            edits: Edits::Dropped,
            clears,
            takes,
            stop: Stop::Ends,
            ..Settle::at(saved)
        },
        Said::of("rwv: abort"),
    )?;
    drop(session);
    records::drop_picked(&store.common_dir, key, |e| {
        matches!(e, SavepointEntry::Checkout { .. })
    })?;
    Ok(LineOutcome::Done(RestoreLine::Untouched))
}

pub(super) fn restore(store: &JjStore, plan: RestorePlan) -> Result<Restored, VcsError> {
    let mut lines = Vec::new();
    let mut views = Vec::new();
    let mut kept = Vec::new();
    let mut effects = Vec::new();
    for ((what, line), step) in plan.lines.into_iter().zip(plan.steps) {
        let outcome = match (&what, step) {
            (_, RestoreStep::Nothing) => LineOutcome::Done(line),
            (
                RestoreWhat::Checkout { checkout, seen, .. },
                RestoreStep::Checkout { key, wrote, .. },
            ) => {
                let dir = checkout.dir();
                let done = put_back(store, dir, seen, &key, &wrote, &mut kept)?;
                let after = super::checkout::read(dir)?;
                if let On::Branch { name, tip } = &after.on {
                    effects.push(Effect::Branch {
                        name: name.clone(),
                        from: None,
                        to: tip.clone(),
                    });
                }
                effects.push(Effect::Holds {
                    dir: dir.to_path_buf(),
                    branch: after.on.branch().cloned(),
                });
                effects.push(records::drop_picked(&store.common_dir, &key, |_| false)?);
                views.push((dir.to_path_buf(), after));
                match done {
                    LineOutcome::Done(_) => LineOutcome::Done(line),
                    other => other,
                }
            }
            (RestoreWhat::Branch(name), RestoreStep::Branch(key, saved, plan)) => {
                let RefRestorePlan::Restore { from } = plan else {
                    unreachable!("only a move back is a step");
                };
                let mark = Some(RestorePointMark::Aborted);
                let source = BackupSource::Branch(name.clone());
                let own = format!("{}{name}", head::HEADS);
                let git = store.repo()?;
                let beside = vec![super::oid(&saved.at)];
                let witness = match records::unreached_beside(&git, &from, Some(&own), beside)? {
                    true => Some(store.keep(&source, &from, mark)?.0),
                    false => None,
                };
                let moved = store.session()?.move_refs(
                    "rwv: abort",
                    &[RefMove::branch(name, Some(&from), Some(&saved.at))],
                    std::slice::from_ref(&from),
                );
                match moved {
                    Ok(()) => {
                        kept.extend(witness);
                        effects.push(Effect::Branch {
                            name: name.clone(),
                            from: Some(from),
                            to: Some(saved.at.clone()),
                        });
                        effects.push(records::drop_picked(
                            &store.common_dir,
                            &key,
                            |e| matches!(e, SavepointEntry::Branch { name: n, .. } if n == name),
                        )?);
                        LineOutcome::Done(line)
                    }
                    Err(e) if e.why() == Some(&crate::vcs::Why::Moved) => LineOutcome::Changed {
                        now: head::tip(&store.repo()?, &format!("{}{name}", head::HEADS))?,
                    },
                    Err(e) => return Err(e),
                }
            }
            _ => unreachable!("a step is planned for the target it was planned for"),
        };
        lines.push((what, outcome));
    }
    effects.extend(kept.iter().map(|w| Effect::Backup {
        entry: w.backup().clone(),
        kept: true,
    }));
    Ok(Restored {
        lines,
        views,
        effect: Effect::Many(effects),
        kept,
    })
}
