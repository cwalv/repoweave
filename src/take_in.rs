//! One step of a core operation that takes other work into a checkout: it
//! starts the integration, or resumes the stop that step itself left.

use crate::vcs::{
    CheckoutView, ConflictOp, Integrated, Integration, RecordKey, Resumed, StoppedKind, Vcs,
    VcsError,
};
use std::path::Path;

/// What one integration step left in the checkout.
#[derive(Debug)]
pub(crate) enum Taken {
    Done(CheckoutView),
    /// Stopped on a conflict at each of these paths.
    Stopped(Vec<String>),
    /// Applied clean, left for core to compose and commit.
    Composed(CheckoutView),
}

/// Run `how` in the checkout at `dir`, or resume it where the checkout is
/// stopped under `how`'s own key. A stop under any other key is not this
/// step's, and the backend refuses the integration on it.
pub(crate) fn integrate(vcs: &dyn Vcs, dir: &Path, how: Integration) -> Result<Taken, VcsError> {
    let checkout = vcs.open(dir)?;
    let seen = checkout.view()?;
    let integrated = if stopped_under(&seen, how.key()) {
        match checkout.resume(&seen)? {
            Resumed::Integration(integrated) => integrated,
            Resumed::Carry(_) => {
                return Err(VcsError::unreadable(
                    dir,
                    "a carry's stop holds an integration's key",
                ))
            }
        }
    } else {
        checkout.integrate(&seen, how)?
    };
    Ok(match integrated {
        Integrated::Done { view, .. } => Taken::Done(view),
        Integrated::Composed { view, .. } => Taken::Composed(view),
        Integrated::Stopped { conflicts, .. } => {
            Taken::Stopped(conflicts.into_iter().map(|c| c.path).collect())
        }
    })
}

/// [`integrate`], with a stop on a conflict read as the conflict refusal
/// core's messages are built from, and one with every path merged as a
/// failure.
pub(crate) fn integrate_or_conflict(
    vcs: &dyn Vcs,
    dir: &Path,
    how: Integration,
) -> Result<CheckoutView, VcsError> {
    let op = match &how {
        Integration::Replay { .. } => ConflictOp::Rebase,
        Integration::Merge { .. } => ConflictOp::Merge,
        Integration::Copy { .. } => ConflictOp::CherryPick,
    };
    match integrate(vcs, dir, how)? {
        Taken::Done(view) | Taken::Composed(view) => Ok(view),
        Taken::Stopped(paths) if paths.is_empty() => Err(VcsError::command_failed(
            vec![op.to_string()],
            dir,
            format!("the {op} stopped with every path merged"),
        )),
        Taken::Stopped(_) => Err(VcsError::RebaseConflict {
            repo: dir.to_path_buf(),
            op,
        }),
    }
}

/// Whether `seen` is stopped in the integration keyed `key`.
pub(crate) fn stopped_under(seen: &CheckoutView, key: &RecordKey) -> bool {
    seen.stopped
        .as_ref()
        .is_some_and(|stopped| stopped.record.as_ref() == Some(key))
}

/// Whether `seen` is stopped in an integration of `kind`, whoever keyed it.
pub(crate) fn stopped_in(seen: &CheckoutView, kind: StoppedKind) -> bool {
    seen.stopped
        .as_ref()
        .is_some_and(|stopped| stopped.kind == kind)
}

/// The key of the integration `seen` is stopped in, where a step of the op
/// `op` keyed it.
pub(crate) fn own_stop(seen: &CheckoutView, op: &crate::op_state::OpId) -> Option<RecordKey> {
    match seen.stopped.as_ref()?.record.as_ref()? {
        key @ RecordKey::Op { op: by, .. } if by == op => Some(key.clone()),
        _ => None,
    }
}

/// The tip the integration keyed `key` left and which commit each commit it
/// took in became, once it is done; `None` while it is not, or where no
/// record holds it.
pub(crate) fn integrated(
    vcs: &dyn Vcs,
    dir: &Path,
    key: &RecordKey,
) -> Result<Option<Recorded>, VcsError> {
    Ok(
        match vcs.open_store(dir)?.record(key)?.and_then(|r| r.done) {
            Some(crate::vcs::Outcome::Integrated {
                tip,
                rewrites,
                derived_resolved,
            }) => Some(Recorded {
                tip,
                rewrites,
                derived_resolved,
            }),
            _ => None,
        },
    )
}

/// The commit a keyed commit's record names, `None` where it made none.
pub(crate) fn committed(
    vcs: &dyn Vcs,
    dir: &Path,
    key: &RecordKey,
) -> Result<Option<crate::vcs::CommitId>, VcsError> {
    Ok(
        match vcs.open_store(dir)?.record(key)?.and_then(|r| r.done) {
            Some(crate::vcs::Outcome::Committed { id }) => Some(id),
            _ => None,
        },
    )
}

/// What a done integration's record holds.
#[derive(Debug, Clone)]
pub(crate) struct Recorded {
    pub(crate) tip: crate::vcs::CommitId,
    pub(crate) rewrites: crate::vcs::Rewrites,
    pub(crate) derived_resolved: Vec<String>,
}

/// [`integrated`]'s rewrites.
pub(crate) fn rewrites(
    vcs: &dyn Vcs,
    dir: &Path,
    key: &RecordKey,
) -> Result<Option<crate::vcs::Rewrites>, VcsError> {
    Ok(integrated(vcs, dir, key)?.map(|done| done.rewrites))
}

/// Conclude the result the step keyed `key` left for core in the checkout at
/// `dir`, with what stands in its next-commit record; `None` where that
/// changes nothing and no commit is made.
pub(crate) fn conclude(
    vcs: &dyn Vcs,
    dir: &Path,
    key: &RecordKey,
    message: &str,
    notes: &[crate::vcs::Annotation],
) -> Result<Option<crate::vcs::CommitId>, VcsError> {
    let checkout = vcs.open(dir)?;
    let seen = checkout.view()?;
    Ok(checkout
        .commit(
            &seen,
            crate::vcs::CommitWhat::Composed,
            message,
            notes,
            Some(key),
        )?
        .id)
}

/// A carry its replay composed, at `tip`: what the record of its own step
/// holds, or of the step `record` whose result it takes.
#[derive(Debug, Clone)]
pub(crate) struct Composed {
    pub(crate) carrying: crate::op_state::Carrying,
    pub(crate) step: RecordKey,
    pub(crate) record: RecordKey,
    pub(crate) tip: crate::vcs::CommitId,
}

/// Each carry of the op `owner` records whose replay composed, in the order
/// journaled, read from the stores of `root`'s checkouts. A carry whose
/// record is gone, released or never written is not composed.
pub(crate) fn composed_carries(owner: &crate::op_state::OwnerRecord, root: &Path) -> Vec<Composed> {
    owner
        .keyed_carries()
        .into_iter()
        .filter_map(|crate::op_state::Keyed { intent, key }| {
            let record = match intent.reuses {
                Some(n) => RecordKey::Op {
                    op: owner.id.clone(),
                    n,
                },
                None => key.clone(),
            };
            let vcs = owner.backend(&intent.repo).ok()?;
            let dir = carry_dir(owner, root, &intent.repo);
            let tip = integrated(vcs.as_ref(), &dir, &record).ok()??.tip;
            Some(Composed {
                carrying: intent,
                step: key,
                record,
                tip,
            })
        })
        .collect()
}

/// Each carry of the project's branch the op `owner` journaled whose replay
/// has not composed, in the order journaled.
pub(crate) fn uncomposed_project_carries(
    owner: &crate::op_state::OwnerRecord,
    root: &Path,
) -> Vec<crate::op_state::Carrying> {
    let composed = composed_carries(owner, root);
    owner
        .keyed_carries()
        .into_iter()
        .filter(|carry| {
            carry.intent.repo == crate::manifest::RepoKey::Project
                && !composed.iter().any(|c| c.step == carry.key)
        })
        .map(|carry| carry.intent)
        .collect()
}

fn carry_dir(
    owner: &crate::op_state::OwnerRecord,
    root: &Path,
    repo: &crate::manifest::RepoKey,
) -> std::path::PathBuf {
    match repo {
        crate::manifest::RepoKey::Project => crate::workspace::project_dir(root, &owner.project),
        crate::manifest::RepoKey::Member(path) => root.join(path.as_path()),
    }
}

/// Finish each write of the op `owner` records that a kill left interrupted
/// in a checkout under `root`, as its marker says, so a continue goes on
/// from a checkout the write either completed or put back.
pub(crate) fn recover_interrupted(
    owner: &crate::op_state::OwnerRecord,
    root: &Path,
) -> Result<(), VcsError> {
    let repos = std::iter::once(crate::manifest::RepoKey::Project)
        .chain(owner.backends.keys().cloned())
        .collect::<std::collections::BTreeSet<_>>();
    for repo in repos {
        let dir = carry_dir(owner, root, &repo);
        if !dir.exists() {
            continue;
        }
        let vcs = match &repo {
            crate::manifest::RepoKey::Project => crate::vcs::project_vcs(),
            _ => match owner.backend(&repo) {
                Ok(vcs) => vcs,
                Err(_) => continue,
            },
        };
        let checkout = vcs.open(&dir)?;
        let seen = checkout.view()?;
        if seen.interrupted.as_ref().is_some_and(|interrupted| {
            matches!(&interrupted.key, Some(RecordKey::Op { op, .. }) if *op == owner.id)
        }) {
            checkout.recover(&seen, crate::vcs::RecoverHow::Resolve)?;
        }
    }
    Ok(())
}
