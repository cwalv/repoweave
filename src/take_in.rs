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
    /// Stopped on a conflict at each of these paths, with what the VCS said
    /// beyond that.
    Stopped {
        paths: Vec<String>,
        vcs_said: String,
    },
    /// Applied clean, left for core to compose and commit.
    Composed(CheckoutView),
}

/// Run `how` in the checkout at `dir`, or resume it where the checkout is
/// stopped under `how`'s own key. A stop under any other key is not this
/// step's, and the backend refuses the integration on it.
pub(crate) fn integrate(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    how: Integration,
) -> Result<Taken, VcsError> {
    let seen = views.checkout(vcs, dir)?;
    let integrated = if stopped_under(&seen, how.key()) {
        match views.resume(vcs, dir)? {
            Resumed::Integration(integrated) => integrated,
            Resumed::Carry(_) => {
                return Err(VcsError::unreadable(
                    dir,
                    "a carry's stop holds an integration's key",
                ))
            }
        }
    } else {
        views.integrate(vcs, dir, how)?
    };
    Ok(match integrated {
        Integrated::Done { view, .. } => Taken::Done(view),
        Integrated::Composed { view, .. } => Taken::Composed(view),
        Integrated::Stopped {
            conflicts,
            vcs_said,
            ..
        } => Taken::Stopped {
            paths: conflicts.into_iter().map(|c| c.path).collect(),
            vcs_said,
        },
    })
}

/// [`integrate`], with a stop on a conflict read as the conflict refusal
/// core's messages are built from, and one with every path merged as a
/// failure.
pub(crate) fn integrate_or_conflict(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    how: Integration,
) -> Result<CheckoutView, crate::cause::Cause> {
    let op = match &how {
        Integration::Replay { .. } => ConflictOp::Rebase,
        Integration::Merge { .. } => ConflictOp::Merge,
        Integration::Copy { .. } => ConflictOp::CherryPick,
    };
    match integrate(vcs, views, dir, how)? {
        Taken::Done(view) | Taken::Composed(view) => Ok(view),
        Taken::Stopped { paths, vcs_said } if paths.is_empty() => Err(VcsError::command_failed(
            vec![op.to_string()],
            dir,
            match crate::vcs::said_beside(&vcs_said) {
                Some(said) => {
                    format!("the {op} stopped with every path merged; the VCS said: {said}")
                }
                None => format!("the {op} stopped with every path merged"),
            },
        )
        .into()),
        Taken::Stopped { .. } => Err(crate::cause::Cause::Conflicted {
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
    views: &crate::views::Views,
    dir: &Path,
    key: &RecordKey,
) -> Result<Option<Recorded>, VcsError> {
    Ok(match views.record(vcs, dir, key)?.and_then(|r| r.done) {
        Some(crate::vcs::Outcome::Integrated {
            tip,
            rewrites,
            derived_resolved,
            renamed,
        }) => Some(Recorded {
            tip,
            rewrites,
            derived_resolved,
            renamed,
        }),
        _ => None,
    })
}

/// The commit a keyed commit's record names, `None` where it made none.
pub(crate) fn committed(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    key: &RecordKey,
) -> Result<Option<crate::vcs::CommitId>, VcsError> {
    Ok(match views.record(vcs, dir, key)?.and_then(|r| r.done) {
        Some(crate::vcs::Outcome::Committed { id }) => Some(id),
        _ => None,
    })
}

/// What a done integration's record holds.
#[derive(Debug, Clone)]
pub(crate) struct Recorded {
    pub(crate) tip: crate::vcs::CommitId,
    pub(crate) rewrites: crate::vcs::Rewrites,
    pub(crate) derived_resolved: Vec<String>,
    pub(crate) renamed: Vec<crate::vcs::Renamed>,
}

/// [`integrated`]'s rewrites.
pub(crate) fn rewrites(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    key: &RecordKey,
) -> Result<Option<crate::vcs::Rewrites>, VcsError> {
    Ok(integrated(vcs, views, dir, key)?.map(|done| done.rewrites))
}

/// Conclude the result the step keyed `key` left for core in the checkout at
/// `dir`, with what stands in its next-commit record; `None` where that
/// changes nothing and no commit is made.
pub(crate) fn conclude(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    key: &RecordKey,
    message: &str,
    notes: &[crate::vcs::Annotation],
) -> Result<Option<crate::vcs::CommitId>, VcsError> {
    Ok(views
        .commit(
            vcs,
            dir,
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
pub(crate) fn composed_carries(
    views: &crate::views::Views,
    owner: &crate::op_state::OwnerRecord,
    root: &Path,
) -> Vec<Composed> {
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
            let tip = integrated(vcs.as_ref(), views, &dir, &record).ok()??.tip;
            Some(Composed {
                carrying: intent,
                step: key,
                record,
                tip,
            })
        })
        .collect()
}

/// Each replay the op `owner` journaled, then each carry it composed, with the
/// key of the record holding what it made of each commit.
pub(crate) fn replays(
    views: &crate::views::Views,
    owner: &crate::op_state::OwnerRecord,
    root: &Path,
) -> Vec<(crate::op_state::Rebasing, RecordKey)> {
    let rebases = owner.keyed_rebases().into_iter();
    let carries = composed_carries(views, owner, root).into_iter();
    rebases
        .map(|replay| (replay.intent, replay.key))
        .chain(carries.map(|carry| (carry.carrying.rebasing(), carry.record)))
        .collect()
}

/// Each carry of the project's branch the op `owner` journaled whose replay
/// has not composed, in the order journaled.
pub(crate) fn uncomposed_project_carries(
    views: &crate::views::Views,
    owner: &crate::op_state::OwnerRecord,
    root: &Path,
) -> Vec<crate::op_state::Carrying> {
    let composed = composed_carries(views, owner, root);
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

pub(crate) fn carry_dir(
    owner: &crate::op_state::OwnerRecord,
    root: &Path,
    repo: &crate::manifest::RepoKey,
) -> std::path::PathBuf {
    match repo {
        crate::manifest::RepoKey::Project => crate::workspace::project_dir(root, &owner.project),
        crate::manifest::RepoKey::Member(path) => root.join(path.as_path()),
    }
}
