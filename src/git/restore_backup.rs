//! Reading and restoring a backup in a git checkout, and the guards on
//! dropping one.

use super::bracket::Intent;
use super::bring::At;
use super::checkout_record::{self, RecordBody};
use super::GitVcs;
use crate::vcs::{
    BackupGuard, BackupHeld, BackupMark, BackupName, BackupRead, BackupReading, BackupRestore,
    BackupWitness, CheckoutView, Conflict, DestroyProof, Effect, HeldState, Refusal,
    RestoredBackup, StoreId, VcsError, Why,
};
use std::path::{Path, PathBuf};

pub(super) fn conflicts(at: At<'_>, seen: &CheckoutView) -> Result<Vec<Conflict>, VcsError> {
    let _ = (at, seen);
    todo!("conflicts")
}

pub(super) fn read_backup(
    at: At<'_>,
    seen: &CheckoutView,
    name: &BackupName,
    read: BackupRead,
) -> Result<BackupReading, VcsError> {
    let _ = (at, seen, name, read);
    todo!("read_backup")
}

pub(super) fn restore_backup(
    at: At<'_>,
    seen: &CheckoutView,
    name: &BackupName,
    what: BackupRestore,
) -> Result<RestoredBackup, VcsError> {
    let _ = (at, seen, name, what);
    todo!("restore_backup")
}

/// The backups a marker's intent names.
fn named_by_intent(intent: &Intent) -> Vec<&str> {
    match intent {
        Intent::SetAside { backup, .. } => vec![backup.as_str()],
        Intent::RestoreBackup {
            backup, keep_first, ..
        } => vec![backup.as_str(), keep_first.as_str()],
        Intent::BringUp { .. }
        | Intent::Advance { .. }
        | Intent::Switch { .. }
        | Intent::Detach { .. }
        | Intent::Commit { .. } => Vec::new(),
    }
}

/// The backups a checkout record names.
fn named_by_record(body: &RecordBody) -> Vec<&str> {
    match body {
        RecordBody::SetAside { backup, .. } | RecordBody::RestoredBackup { backup } => {
            vec![backup.as_str()]
        }
    }
}

/// Whether a backup of `mark` is the only home of a version rwv kept for the
/// operator.
fn sole_home_by_mark(mark: Option<BackupMark>) -> bool {
    match mark {
        Some(BackupMark::SetAside) => true,
        Some(
            BackupMark::Rebased
            | BackupMark::Superseded
            | BackupMark::Aborted
            | BackupMark::AbortedWorkingCopy
            | BackupMark::KeptBeforeRestore,
        )
        | None => false,
    }
}

/// Every checkout's working directory and private directory: the primary's
/// and each linked one's, read from the store's own registrations, so a
/// checkout whose directory is gone still counts while git registers it.
fn checkouts(common_dir: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut out = Vec::new();
    let primary = common_dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| common_dir.to_path_buf());
    out.push((primary, common_dir.to_path_buf()));
    if let Ok(entries) = std::fs::read_dir(common_dir.join("worktrees")) {
        for entry in entries.flatten() {
            let private = entry.path();
            let dir = std::fs::read_to_string(private.join("gitdir"))
                .ok()
                .map(|g| crate::path_spelling::printed_path(g.trim()))
                .and_then(|g| g.parent().map(Path::to_path_buf))
                .unwrap_or_else(|| private.clone());
            out.push((dir, private));
        }
    }
    out
}

/// `recover(Resolve)` of an interrupted restore: the same restore again,
/// from the marker.
pub(super) fn resolve(
    at: At<'_>,
    bracket: super::bracket::Bracket,
    marker: &super::bracket::Marker,
) -> Result<crate::vcs::Recovered, VcsError> {
    let _ = (at, bracket, marker);
    todo!("resolve")
}

pub(super) fn guard_backups(
    store: &Path,
    names: &[BackupName],
) -> Result<Vec<BackupGuard>, VcsError> {
    let common = crate::path_spelling::printed_path(GitVcs::run_trimmed(
        ["rev-parse", "--path-format=absolute", "--git-common-dir"],
        store,
    )?);
    let mut held: Vec<(String, BackupHeld)> = Vec::new();
    for (dir, private) in checkouts(&common) {
        if let Some(marker) = super::bracket::read_marker(&private)? {
            for name in named_by_intent(&marker.intent) {
                held.push((
                    name.to_owned(),
                    BackupHeld {
                        by: dir.clone(),
                        state: HeldState::Interrupted(marker.operation),
                    },
                ));
            }
        }
        if let Some(record) = checkout_record::read(&private)? {
            if let Some(stop) = &record.stop {
                for name in named_by_record(&record.body) {
                    held.push((
                        name.to_owned(),
                        BackupHeld {
                            by: dir.clone(),
                            state: HeldState::Stopped(stop.hold()),
                        },
                    ));
                }
            }
        }
    }
    Ok(names
        .iter()
        .map(|name| BackupGuard {
            name: name.clone(),
            held: held
                .iter()
                .find(|(n, _)| n == name.as_str())
                .map(|(_, h)| h.clone()),
            sole_home: sole_home_by_mark(super::backup::mark_of_name(name)),
        })
        .collect())
}

pub(super) fn drop_backup(
    store: &Path,
    id: &StoreId,
    w: BackupWitness,
    proof: &DestroyProof,
) -> Result<Effect, VcsError> {
    let refused = |why: Why| VcsError::Refused {
        repo: store.to_path_buf(),
        refusal: Box::new(Refusal {
            why,
            now: None,
            effect: None,
        }),
    };
    let about = proof.backup_subject();
    let same = about.is_some_and(|b| {
        b.store() == id
            && b.backup().name == w.backup().name
            && b.backup().tip.id() == w.backup().tip.id()
    });
    if !same || w.store() != id {
        return Err(VcsError::CommandFailed {
            args: vec!["update-ref".to_owned(), "-d".to_owned()],
            repo: store.to_path_buf(),
            stderr: format!(
                "the proof is about {}, not backup {} of this store",
                proof.describe(),
                w.backup().name
            ),
        });
    }
    let guard = guard_backups(store, std::slice::from_ref(&w.backup().name))?;
    if let Some(held) = guard.into_iter().next().and_then(|g| g.held) {
        return Err(refused(Why::HeldBy(held.by)));
    }
    GitVcs::drop_backup_ref(store, w.backup())?;
    Ok(Effect::Backup {
        entry: w.backup().clone(),
        kept: false,
    })
}
