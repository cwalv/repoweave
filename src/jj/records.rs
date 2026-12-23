//! What core asks a backend to remember that jj's operation log already does:
//! starting states, restore points, and what each keyed write did. Behind the
//! seam as built each must be a named thing of rwv's own, so they are the git
//! backend's refs under `refs/rwv/`, and one file per keyed write.

use super::present::head::{self, RefMove};
use super::present::index;
use super::{failed, gix_at, OrFailed};
use crate::git::shared::{
    backup_name_for, backup_slot, branch_savepoint_ref, savepoint_ref, RwvRef,
};
use crate::op_state::SavepointKey;
use crate::vcs::{
    Backup, BackupSource, BackupWitness, CheckoutView, CommitId, EditsOutcome, Effect, On,
    OpRecord, Outcome, RecordKey, RecordRelease, RestorePointMark, Rewrites, SavepointDrop,
    SavepointEntry, SavepointFiling, StoppedKind, StoreId, VcsError, VcsStop, Why,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

fn own_refs(repo: &gix::Repository, prefix: &str) -> Result<Vec<(String, CommitId)>, VcsError> {
    let mut found = Vec::new();
    for r in repo
        .references()
        .or_failed("read the refs")?
        .prefixed(prefix)
        .or_failed("read the refs")?
    {
        let mut r = r.or_failed("read a ref")?;
        let name = r.name().as_bstr().to_string();
        if let Ok(id) = r.peel_to_id() {
            found.push((name, super::commit_id(id.detach())));
        }
    }
    Ok(found)
}

pub(super) fn savepoints(
    repo: &gix::Repository,
    key: &SavepointKey,
) -> Result<Vec<(String, SavepointEntry)>, VcsError> {
    let namespace = RwvRef::PreOp.prefix();
    Ok(own_refs(repo, &format!("{namespace}{key}/"))?
        .into_iter()
        .filter_map(|(name, tip)| {
            let below = name.strip_prefix(&namespace)?.to_owned();
            let (_, entry) = crate::git::shared::savepoint_entry(&below, tip)?;
            Some((name, entry))
        })
        .collect())
}

fn filed(repo: &gix::Repository, key: &SavepointKey) -> Result<Effect, VcsError> {
    let left: Vec<SavepointEntry> = savepoints(repo, key)?.into_iter().map(|(_, e)| e).collect();
    Ok(Effect::Savepoints {
        key: key.clone(),
        filed: (!left.is_empty()).then_some(left),
    })
}

fn tip_of(entry: &SavepointEntry) -> &CommitId {
    match entry {
        SavepointEntry::Checkout { tip, .. } | SavepointEntry::Branch { tip, .. } => tip,
    }
}

pub(super) fn file_savepoints(
    common_dir: &Path,
    key: &SavepointKey,
    filing: &[SavepointFiling],
) -> Result<Effect, VcsError> {
    let repo = gix_at(common_dir)?;
    let before = savepoints(&repo, key)?;
    let mut moves: Vec<RefMove> = Vec::new();
    for filing in filing {
        match filing {
            SavepointFiling::Checkout { dir, on, standing } => {
                let view = super::checkout::open(dir)?.view()?;
                if view.on != *on || view.standing != *standing {
                    return Err(VcsError::Refused {
                        repo: dir.clone(),
                        refusal: Box::new(crate::vcs::Refusal {
                            why: Why::Moved,
                            now: Some(crate::vcs::Now::Checkout(Box::new(view))),
                            effect: None,
                        }),
                    });
                }
                let at = view.head(dir)?;
                let branch = match &view.on {
                    On::Branch { name, tip: Some(_) } => Some(name),
                    _ => None,
                };
                let name = savepoint_ref(key, branch);
                let mut from = None;
                for (held, entry) in &before {
                    if !matches!(entry, SavepointEntry::Checkout { .. }) {
                        continue;
                    }
                    match *held == name {
                        true => from = Some(tip_of(entry).clone()),
                        false => moves.push(RefMove {
                            name: held.clone(),
                            from: Some(tip_of(entry).clone()),
                            to: None,
                        }),
                    }
                }
                moves.push(RefMove {
                    name,
                    from,
                    to: Some(at.id().clone()),
                });
            }
            SavepointFiling::Branch { name, tip } => {
                if head::tip(&repo, &format!("{}{name}", head::HEADS))?.as_ref() != Some(tip) {
                    return Err(VcsError::refused(common_dir, Why::Moved));
                }
                let at = branch_savepoint_ref(key, name);
                if before.iter().any(|(held, _)| *held == at) {
                    continue;
                }
                moves.push(RefMove {
                    name: at,
                    from: None,
                    to: Some(tip.clone()),
                });
            }
        }
    }
    head::move_refs_marked(common_dir, &moves, "rwv: starting state")?;
    let entries = savepoints(&repo, key)?
        .into_iter()
        .map(|(_, e)| e)
        .collect();
    Ok(Effect::Savepoints {
        key: key.clone(),
        filed: Some(entries),
    })
}

/// Drop the starting states under `key` that `drops` picks.
pub(super) fn drop_picked(
    common_dir: &Path,
    key: &SavepointKey,
    drops: impl Fn(&SavepointEntry) -> bool,
) -> Result<Effect, VcsError> {
    let repo = gix_at(common_dir)?;
    let moves: Vec<RefMove> = savepoints(&repo, key)?
        .into_iter()
        .filter(|(_, entry)| drops(entry))
        .map(|(name, entry)| RefMove {
            name,
            from: Some(tip_of(&entry).clone()),
            to: None,
        })
        .collect();
    head::move_refs_marked(common_dir, &moves, "rwv: starting state dropped")?;
    filed(&gix_at(common_dir)?, key)
}

/// Whether no branch and no remote's copy of one reaches `tip`.
pub(super) fn unreached(repo: &gix::Repository, tip: &CommitId) -> Result<bool, VcsError> {
    unreached_beside(repo, tip, None, Vec::new())
}

/// [`unreached`], `but` not counted and each of `holders` counted as a branch
/// is.
pub(super) fn unreached_beside(
    repo: &gix::Repository,
    tip: &CommitId,
    but: Option<&str>,
    mut holders: Vec<gix::ObjectId>,
) -> Result<bool, VcsError> {
    for prefix in [head::HEADS, "refs/remotes/"] {
        holders.extend(
            own_refs(repo, prefix)?
                .into_iter()
                .filter(|(name, _)| Some(name.as_str()) != but)
                .map(|(_, id)| super::oid(&id)),
        );
    }
    let mut left = repo
        .rev_walk([super::oid(tip)])
        .with_hidden(holders)
        .all()
        .or_failed("walk history")?;
    Ok(left.next().is_some())
}

pub(super) fn drop_savepoints(
    id: &StoreId,
    common_dir: &Path,
    key: &SavepointKey,
    which: SavepointDrop,
) -> Result<Effect, VcsError> {
    let mut effects = Vec::new();
    if which == SavepointDrop::KeepUnreached {
        let repo = gix_at(common_dir)?;
        for (_, entry) in savepoints(&repo, key)? {
            if unreached(&repo, tip_of(&entry))? {
                let source = match &entry {
                    SavepointEntry::Branch { name, .. } => BackupSource::Branch(name.clone()),
                    SavepointEntry::Checkout { .. } => BackupSource::DetachedHead,
                };
                effects.push(keep(id, common_dir, &source, tip_of(&entry), None)?.1);
            }
        }
    }
    effects.push(drop_picked(common_dir, key, |_| true)?);
    Ok(Effect::Many(effects))
}

pub(super) fn keep(
    id: &StoreId,
    common_dir: &Path,
    source: &BackupSource,
    tip: &CommitId,
    mark: Option<RestorePointMark>,
) -> Result<(BackupWitness, Effect), VcsError> {
    let repo = gix_at(common_dir)?;
    let mut width = 12;
    let (name, from) = loop {
        let name = backup_name_for(source, mark, tip, width);
        let held = head::tip(&repo, &format!("{}{name}", RwvRef::Backup.prefix()))?;
        if backup_slot(mark) || held.is_none() || held.as_ref() == Some(tip) {
            break (name, held);
        }
        width += 1;
        if width > tip.as_str().len() {
            return Err(failed("keep a restore point", "no unused name"));
        }
    };
    let at = format!("{}{name}", RwvRef::Backup.prefix());
    if backup_slot(mark) {
        let log = common_dir.join("logs").join(&at);
        if let Some(parent) = log.parent() {
            std::fs::create_dir_all(parent).or_failed("log a restore point")?;
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .or_failed("log a restore point")?;
    }
    head::move_refs_marked(
        common_dir,
        &[RefMove {
            name: at,
            from,
            to: Some(tip.clone()),
        }],
        "rwv abort",
    )?;
    let entry = Backup {
        name,
        tip: tip.clone().into(),
        mark,
        source: source.clone(),
    };
    let effect = Effect::Backup {
        entry: entry.clone(),
        kept: true,
    };
    Ok((BackupWitness::written(id.clone(), entry), effect))
}

pub(super) fn drop_backup(common_dir: &Path, w: &BackupWitness) -> Result<Effect, VcsError> {
    let entry = w.backup().clone();
    head::move_refs_marked(
        common_dir,
        &[RefMove {
            name: format!("{}{}", RwvRef::Backup.prefix(), entry.name),
            from: Some(entry.tip.id().clone()),
            to: None,
        }],
        "rwv: restore point dropped",
    )?;
    Ok(Effect::Backup { entry, kept: false })
}

/// The files of the checkout `seen` shows, untracked ones included, kept as a
/// commit on the one they stand on.
pub(super) fn keep_files(
    id: &StoreId,
    dir: &Path,
    seen: &CheckoutView,
    mark: Option<RestorePointMark>,
    ignored: &[String],
) -> Result<Option<(BackupWitness, Effect)>, VcsError> {
    let at = seen.on.commit().cloned();
    if !seen.reports_edits() && ignored.is_empty() {
        return Ok(None);
    }
    let repo = gix_at(dir)?;
    let state = index::open(&repo)?;
    let mut entries = index::staged(&state);
    for path in seen
        .reported_paths()
        .into_iter()
        .chain(ignored.iter().cloned())
    {
        match index::stored(&repo, &state, &path)? {
            Some(entry) => entries.insert(path, entry),
            None => entries.remove(&path),
        };
    }
    let tree = index::write_tree(&repo, &entries)?;
    let session = super::engine::Session::open(dir)?;
    let kept = super::integrate::write(
        &session,
        super::integrate::Fresh {
            tree: super::engine::tree_at(&session, tree),
            parents: at.into_iter().collect(),
            message: "rwv: the checkout's files, kept before they were discarded\n".to_owned(),
            like: None,
            author: None,
        },
    )?;
    keep(id, repo.common_dir(), &seen.backup_source(), &kept, mark).map(Some)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum Stored {
    Brought {
        stands_on: CommitId,
        wrote: Vec<String>,
    },
    Committed {
        id: CommitId,
    },
    Integrated {
        tip: CommitId,
        map: Vec<(CommitId, Option<CommitId>)>,
        written: Vec<CommitId>,
        superseded: Vec<CommitId>,
        complete: bool,
        derived_resolved: Vec<String>,
    },
    Stopped {
        kind: StoredKind,
        dir: PathBuf,
    },
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
pub(super) enum StoredKind {
    Replay,
    Merge,
    Copy,
}

const RECORDS_DIR: &str = "rwv-jj-records";

fn record_file(common_dir: &Path, key: &RecordKey) -> Option<PathBuf> {
    match key {
        RecordKey::Op { op, n } => {
            Some(common_dir.join(RECORDS_DIR).join(format!("{op}-{n}.json")))
        }
        RecordKey::Checkout { .. } => None,
    }
}

pub(super) fn write_stored(
    common_dir: &Path,
    key: &RecordKey,
    stored: &Stored,
) -> Result<(), VcsError> {
    let Some(at) = record_file(common_dir, key) else {
        return Ok(());
    };
    std::fs::create_dir_all(common_dir.join(RECORDS_DIR)).or_failed("write a record")?;
    let bytes = serde_json::to_vec(stored).expect("a record serializes");
    crate::durable_file::replace(&at, &bytes).or_failed("write a record")
}

pub(super) fn write_record(
    common_dir: &Path,
    key: &RecordKey,
    outcome: &Outcome,
) -> Result<(), VcsError> {
    write_stored(common_dir, key, &stored(outcome))
}

pub(super) fn stored(outcome: &Outcome) -> Stored {
    match outcome.clone() {
        Outcome::Brought {
            stands_on, wrote, ..
        } => Stored::Brought { stands_on, wrote },
        Outcome::Committed { id } => Stored::Committed { id },
        Outcome::Integrated {
            tip,
            rewrites,
            derived_resolved,
        } => Stored::Integrated {
            tip,
            map: rewrites.map,
            written: rewrites.written,
            superseded: rewrites.superseded,
            complete: rewrites.complete,
            derived_resolved,
        },
    }
}

pub(super) fn write_stop(
    common_dir: &Path,
    key: &RecordKey,
    kind: StoppedKind,
    dir: &Path,
) -> Result<(), VcsError> {
    let kind = match kind {
        StoppedKind::Merge => StoredKind::Merge,
        StoppedKind::Copy => StoredKind::Copy,
        _ => StoredKind::Replay,
    };
    let dir = dir.to_path_buf();
    write_stored(common_dir, key, &Stored::Stopped { kind, dir })
}

pub(super) fn record(common_dir: &Path, key: &RecordKey) -> Result<Option<OpRecord>, VcsError> {
    let Some(at) = record_file(common_dir, key) else {
        return Err(super::not_built("a carry's record"));
    };
    let bytes = match std::fs::read(&at) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(VcsError::io(format!("failed to read {}", at.display()), e)),
    };
    let stored: Stored = serde_json::from_slice(&bytes).or_failed("read a record")?;
    let done = match stored {
        Stored::Brought { stands_on, wrote } => Outcome::Brought {
            stands_on,
            wrote,
            edits: EditsOutcome::None,
        },
        Stored::Committed { id } => Outcome::Committed { id },
        Stored::Integrated {
            tip,
            map,
            written,
            superseded,
            complete,
            derived_resolved,
        } => Outcome::Integrated {
            tip,
            rewrites: Rewrites {
                map,
                written,
                superseded,
                complete,
            },
            derived_resolved,
        },
        Stored::Stopped { kind, dir } => {
            if let Some(done) = super::integrate::finished_outside(&dir)? {
                return Ok(Some(OpRecord {
                    key: key.clone(),
                    done: Some(done),
                    stop: None,
                    vcs_stop: None,
                }));
            }
            return Ok(Some(OpRecord {
                key: key.clone(),
                done: None,
                stop: None,
                vcs_stop: Some(VcsStop {
                    kind: match kind {
                        StoredKind::Replay => StoppedKind::Replay,
                        StoredKind::Merge => StoppedKind::Merge,
                        StoredKind::Copy => StoppedKind::Copy,
                    },
                    cut_short: false,
                }),
            }));
        }
    };
    Ok(Some(OpRecord {
        key: key.clone(),
        done: Some(done),
        stop: None,
        vcs_stop: None,
    }))
}

pub(super) fn keys(common_dir: &Path) -> Vec<RecordKey> {
    let Ok(held) = std::fs::read_dir(common_dir.join(RECORDS_DIR)) else {
        return Vec::new();
    };
    held.flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let (op, n) = name.strip_suffix(".json")?.rsplit_once('-')?;
            Some(RecordKey::Op {
                op: op.parse().ok()?,
                n: n.parse().ok()?,
            })
        })
        .collect()
}

pub(super) fn release(
    id: &StoreId,
    common_dir: &Path,
    key: &RecordKey,
    which: RecordRelease,
) -> Result<Effect, VcsError> {
    let mut effects = Vec::new();
    if which == RecordRelease::KeepUnreached {
        let held: Vec<CommitId> = match record(common_dir, key)?.and_then(|r| r.done) {
            Some(Outcome::Integrated { tip, .. }) => vec![tip],
            Some(Outcome::Committed { id }) => vec![id],
            Some(Outcome::Brought { stands_on, .. }) => vec![stands_on],
            None => Vec::new(),
        };
        let repo = gix_at(common_dir)?;
        for tip in held {
            if unreached(&repo, &tip)? {
                effects.push(keep(id, common_dir, &BackupSource::DetachedHead, &tip, None)?.1);
            }
        }
    }
    if let Some(at) = record_file(common_dir, key) {
        let _ = std::fs::remove_file(at);
    }
    effects.push(Effect::Record {
        key: key.clone(),
        kept: false,
    });
    Ok(Effect::Many(effects))
}

pub(super) fn compose(
    common_dir: &Path,
    key: &RecordKey,
    rewrites: &[(CommitId, Option<CommitId>)],
    tip: &CommitId,
) -> Result<Effect, VcsError> {
    let Some(Outcome::Integrated {
        rewrites: mut held,
        derived_resolved,
        ..
    }) = record(common_dir, key)?.and_then(|r| r.done)
    else {
        return Err(VcsError::refused(common_dir, Why::Moved));
    };
    for (was, now) in rewrites {
        let written = held.written.contains(was);
        let image = held.map.iter().any(|(_, i)| i.as_ref() == Some(was));
        if !written && !image {
            return Err(VcsError::refused(common_dir, Why::Moved));
        }
        if written {
            held.superseded.push(was.clone());
        }
        match now {
            Some(now) => {
                for w in held.written.iter_mut().filter(|w| *w == was) {
                    *w = now.clone();
                }
            }
            None => held.written.retain(|w| w != was),
        }
        for (_, image) in held.map.iter_mut().filter(|(_, i)| i.as_ref() == Some(was)) {
            *image = now.clone();
        }
    }
    let outcome = Outcome::Integrated {
        tip: tip.clone(),
        rewrites: held,
        derived_resolved,
    };
    write_record(common_dir, key, &outcome)?;
    Ok(Effect::Record {
        key: key.clone(),
        kept: true,
    })
}
