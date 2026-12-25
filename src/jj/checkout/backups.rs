//! Restore points read, anchored and restored in one checkout, and what holds
//! one.

use super::carry::{merge_onto, read_plan, Between};
use super::unfinished::{stand_whole, Kind, WholeEnd, WholeWrite};
use super::whole::{self, Beside, Whole};
use super::JjCheckout;
use crate::git::shared::checkout_record::{self, StoredHold};
use crate::git::shared::restore_backup::{
    checkouts, chosen_paths, conflicted_refused, known_paths, named_by_record, put,
    sole_home_by_mark, Blob, Rec, State,
};
use crate::git::shared::{backup_named, mark_of_name, BackupRef, RwvRef};
use crate::jj::change::Stand;
use crate::jj::engine::Session;
use crate::jj::present::head::{self, RefMove};
use crate::jj::present::{index, unsettled};
use crate::jj::{failed, gix_at, oid, pending, OrFailed};
use crate::vcs::{
    Backup, BackupGuard, BackupHeld, BackupHistoryEntry, BackupName, BackupPath, BackupRead,
    BackupReading, BackupRestore, BackupSource, BackupVersion, CheckoutView, CommitId, Differs,
    Effect, HeldState, RestorePointMark, RestoredBackup, VcsError, Version, Why,
};
use gix::index::entry::Mode;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

fn ref_of(name: &str) -> String {
    format!("{}{name}", RwvRef::Backup.prefix())
}

/// Whether the ref of `named` is gone while the commit it held is still in the
/// store.
pub(in crate::jj) fn is_unanchored(
    repo: &gix::Repository,
    named: &BackupRef,
) -> Result<bool, VcsError> {
    let Ok(id) = CommitId::parse(&named.commit) else {
        return Ok(false);
    };
    let stands = head::tip(repo, &ref_of(&named.name))?.is_some();
    Ok(!stands && repo.find_commit(oid(&id)).is_ok())
}

/// The restore points the checkout's record, or the note of a write cut short
/// there, names and [`is_unanchored`] finds.
pub(in crate::jj) fn unanchored(repo: &gix::Repository) -> Result<Vec<BackupRef>, VcsError> {
    let record = checkout_record::read(repo.git_dir())?;
    let mut named = record.map_or_else(Vec::new, |record| named_by_record(&record.body));
    if let Some(left) = pending::left(repo.common_dir())? {
        let is_here = left
            .in_checkout(repo.common_dir(), repo.git_dir())
            .is_some();
        named.extend(left.keeps().filter(|_| is_here).cloned());
    }
    let mut gone: Vec<BackupRef> = Vec::new();
    for named in named {
        if !gone.contains(&named) && is_unanchored(repo, &named)? {
            gone.push(named);
        }
    }
    Ok(gone)
}

pub(in crate::jj) const ANCHORED: &str = "rwv: restore point anchored";

/// The move that makes the ref of `named` again.
pub(in crate::jj) fn anchoring(named: &BackupRef) -> Result<RefMove, VcsError> {
    let tip = CommitId::parse(&named.commit)
        .map_err(|_| failed("anchor a restore point", named.commit.as_str()))?;
    Ok(RefMove {
        name: ref_of(&named.name),
        from: None,
        to: Some(tip),
    })
}

/// What names each of `names`, and whether it is the only home of a version
/// rwv set apart.
pub(in crate::jj) fn guard(
    repo: &gix::Repository,
    names: &[BackupName],
) -> Result<Vec<BackupGuard>, VcsError> {
    let mut held: Vec<(String, BackupHeld)> = Vec::new();
    let cut_short = pending::left(repo.common_dir())?;
    for (dir, private_dir) in checkouts(repo.common_dir()) {
        if let Some(left) = &cut_short {
            let there = left.in_checkout(repo.common_dir(), &private_dir).is_some();
            let named = |name: &&BackupName| {
                left.refs().any(|at| at == ref_of(name.as_str()))
                    || left.keeps().is_some_and(|kept| kept.name == name.as_str())
            };
            for name in names.iter().filter(named).filter(|_| there) {
                let state = HeldState::Interrupted(left.operation());
                let by = dir.clone();
                held.push((name.as_str().to_owned(), BackupHeld { by, state }));
            }
        }
        let Some(record) = checkout_record::read(&private_dir)? else {
            continue;
        };
        let Some(stop) = &record.stop else {
            continue;
        };
        for named in named_by_record(&record.body) {
            let state = HeldState::Stopped(stop.hold());
            let by = dir.clone();
            held.push((named.name, BackupHeld { by, state }));
        }
    }
    names
        .iter()
        .map(|name| {
            Ok(BackupGuard {
                name: name.clone(),
                held: held
                    .iter()
                    .find(|(held, _)| held == name.as_str())
                    .map(|(_, by)| by.clone()),
                sole_home: sole_home(repo, name)?,
            })
        })
        .collect()
}

fn sole_home(repo: &gix::Repository, name: &BackupName) -> Result<bool, VcsError> {
    let mark = mark_of_name(name);
    if mark != Some(RestorePointMark::Carry) {
        return Ok(sole_home_by_mark(mark));
    }
    let Some(tip) = head::tip(repo, &ref_of(name.as_str()))? else {
        return Ok(false);
    };
    Ok(match whole::read(repo, &tip)?.plan {
        None => true,
        Some(plan) => read_plan(repo, &plan)?
            .paths
            .iter()
            .any(|path| !path.kept_only_in_backup.is_empty()),
    })
}

fn history(repo: &gix::Repository, name: &BackupName) -> Result<BackupReading, VcsError> {
    whole::backup_tip(repo, name)?;
    let log = repo.common_dir().join("logs").join(ref_of(name.as_str()));
    let text = match std::fs::read_to_string(&log) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(VcsError::io(format!("failed to read {}", log.display()), e)),
    };
    let entry = |line: &str| {
        let (head, wrote) = line.split_once('\t')?;
        let tip = CommitId::parse(head.split(' ').nth(1)?).ok()?;
        let time = gix::date::parse_header(head.rsplit_once("> ")?.1)?;
        let at = time.format(gix::date::time::format::ISO8601_STRICT).ok()?;
        Some(BackupHistoryEntry {
            tip,
            at,
            wrote: wrote.to_owned(),
        })
    };
    let entries = text.lines().rev().filter_map(entry).collect();
    Ok(BackupReading::History(entries))
}

/// The files of the commit a restore point's files stood on.
fn base_files(repo: &gix::Repository, held: &Whole) -> Result<BTreeMap<String, Blob>, VcsError> {
    match &held.files_at {
        Some(at) => Ok(whole::blobs(index::entries_of(repo, at)?)),
        None => Ok(BTreeMap::new()),
    }
}

fn differs(path: &str, held: &State, now: &State) -> Option<Differs> {
    let (file, rec) = (held.files.get(path), held.recs.get(path));
    let (file_now, rec_now) = (now.files.get(path), now.recs.get(path));
    match (
        file.is_some() || rec.is_some(),
        file_now.is_some() || rec_now.is_some(),
    ) {
        (false, false) => None,
        (true, false) => Some(Differs::AbsentHere),
        (false, true) => Some(Differs::AbsentThere),
        (true, true) => match (file != file_now, rec != rec_now) {
            (false, false) => None,
            (true, false) => Some(Differs::Working),
            (false, true) => Some(Differs::NextCommit),
            (true, true) => Some(Differs::Both),
        },
    }
}

impl JjCheckout {
    pub(super) fn read_backup_in(
        &self,
        seen: &CheckoutView,
        name: &BackupName,
        read: BackupRead,
    ) -> Result<BackupReading, VcsError> {
        let repo = gix_at(&self.dir)?;
        let (path, version) = match read {
            BackupRead::History => return history(&repo, name),
            BackupRead::List => {
                let held = whole::read(&repo, &whole::backup_tip(&repo, name)?)?;
                let planned: BTreeSet<String> = match &held.plan {
                    Some(plan) => read_plan(&repo, plan)?
                        .paths
                        .into_iter()
                        .map(|path| path.path)
                        .collect(),
                    None => BTreeSet::new(),
                };
                let now = whole::now(&repo)?;
                let paths = known_paths(&held.state, &base_files(&repo, &held)?)
                    .into_iter()
                    .filter_map(|path| {
                        Some(BackupPath {
                            differs: differs(&path, &held.state, &now)?,
                            planned_by_carry: planned.contains(&path),
                            path,
                        })
                    });
                return Ok(BackupReading::Paths(paths.collect()));
            }
            BackupRead::Version { path, version } => (path, version),
        };
        let held = whole::read(&repo, &whole::backup_tip(&repo, name)?)?;
        let blob = match version {
            BackupVersion::Working => held.state.files.get(&path).cloned(),
            BackupVersion::NextCommit => match held.state.recs.get(&path) {
                Some(Rec::Entry(blob) | Rec::IntentToAdd(blob)) => Some(blob.clone()),
                Some(Rec::Stages(_)) | None => None,
            },
            BackupVersion::Carried => match &held.plan {
                Some(plan) => read_plan(&repo, plan)?.work.remove(&path),
                None => return Err(self.refused(Why::Unsupported, seen)),
            },
        };
        let bytes = blob
            .map(|blob| index::text(&repo, whole::entry(&blob)?.1))
            .transpose()?;
        Ok(BackupReading::Bytes(bytes))
    }

    pub(super) fn anchor(&self) -> Result<Effect, VcsError> {
        let repo = gix_at(&self.dir)?;
        let mut made = Vec::new();
        for named in unanchored(&repo)? {
            let step = anchoring(&named)?;
            let tip = step.to.clone().expect("it makes a ref");
            head::move_refs_marked(repo.common_dir(), &[step], ANCHORED)?;
            let entry = backup_named(&named.name, tip);
            made.push(Effect::Backup { entry, kept: true });
        }
        Ok(Effect::Many(made))
    }

    /// What a restore leaves standing: what stands, with each chosen path's
    /// version replaced.
    fn restored_state(
        &self,
        seen: &CheckoutView,
        what: &BackupRestore,
        held: &Whole,
        now: &State,
    ) -> Result<State, VcsError> {
        let repo = gix_at(&self.dir)?;
        let base = base_files(&repo, held)?;
        let kept = &held.state;
        let mut to = now.clone();
        let BackupRestore::Paths {
            paths,
            version,
            merge,
            ..
        } = what
        else {
            for path in known_paths(kept, &base) {
                put(&mut to.files, &path, kept.files.get(&path));
            }
            for path in made_by_the_carry(&repo, held)? {
                to.files.remove(&path);
            }
            to.recs = kept.recs.clone();
            return Ok(to);
        };
        let chosen = chosen_paths(paths.clone(), *version, kept, &base, now);
        if !merge {
            for path in &chosen {
                match version {
                    Version::Working => put(&mut to.files, path, kept.files.get(path)),
                    Version::NextCommit => put(&mut to.recs, path, kept.recs.get(path)),
                }
            }
            return Ok(to);
        }
        let Some(from) = &held.files_at else {
            return Err(self.refused(Why::Unsupported, seen));
        };
        let files_in = |state: &State| match version {
            Version::Working => state.files.clone(),
            Version::NextCommit => whole::next_commit(state)
                .map(|(path, blob)| (path.clone(), blob.clone()))
                .collect(),
        };
        let (of_kept, mut edits) = (files_in(kept), base.clone());
        for path in &chosen {
            put(&mut edits, path, of_kept.get(path));
        }
        let from_tree = whole::tree_of(&repo, &base)?;
        let session = Session::open(&self.dir)?;
        let between = Between {
            made_on: from,
            stands_on: seen.on.commit(),
            declared_in: from,
        };
        let refused = |at: &CommitId, _: &BTreeSet<String>| {
            unsettled::kept_edits_refused(&repo, &self.dir, (from, at))
        };
        let onto = whole::tree_of(&repo, &files_in(now))?;
        let merged = [from_tree, onto, whole::tree_of(&repo, &edits)?];
        let merged = merge_onto(&session, &between, merged, refused)?;
        let files = gix::ObjectId::from_hex(merged.tree.as_bytes()).or_failed("read a tree")?;
        let files = whole::blobs(index::entries_of_tree(&repo, files)?);
        for path in &chosen {
            let stages = merged.stages.get(path).map(|staged| {
                let mut stages = [None, None, None];
                for side in staged {
                    let blob = (side.entry.mode.clone(), side.entry.oid.clone());
                    stages[usize::from(side.stage) - 1] = Some(blob);
                }
                Rec::Stages(stages)
            });
            match version {
                Version::Working => {
                    put(&mut to.files, path, files.get(path));
                    if let Some(stages) = stages {
                        to.recs.insert(path.clone(), stages);
                    }
                }
                Version::NextCommit => {
                    let rec = stages.or_else(|| files.get(path).cloned().map(Rec::Entry));
                    put(&mut to.recs, path, rec.as_ref());
                }
            }
        }
        Ok(to)
    }

    /// The name set-aside `name` takes where a restore leaving `to` takes back
    /// every edit it holds and no stopped checkout names it.
    fn taken_back_as(
        &self,
        name: &BackupName,
        what: &BackupRestore,
        held: &Whole,
        to: &State,
    ) -> Result<Option<BackupName>, VcsError> {
        let BackupRestore::Paths {
            paths: None,
            version,
            ..
        } = what
        else {
            return Ok(None);
        };
        let Some(renamed) = name.taken_back() else {
            return Ok(None);
        };
        let repo = gix_at(&self.dir)?;
        let other = match version {
            Version::Working => Version::NextCommit,
            Version::NextCommit => Version::Working,
        };
        let base = base_files(&repo, held)?;
        let left = chosen_paths(None, other, &held.state, &base, to);
        let named = guard(&repo, std::slice::from_ref(name))?;
        let free = left.is_empty() && named.iter().all(|guard| guard.held.is_none());
        Ok(free.then_some(renamed))
    }

    pub(super) fn restore_backup_in(
        &self,
        seen: &CheckoutView,
        name: &BackupName,
        what: &BackupRestore,
    ) -> Result<RestoredBackup, VcsError> {
        let at = self.at()?;
        if let Some(busy) = &seen.busy {
            return Err(self.refused(Why::Busy(busy.by.clone()), seen));
        }
        let view = super::read(&self.dir)?;
        if view.on != seen.on {
            return Err(self.refused(Why::Moved, &view));
        }
        let whole = matches!(what, BackupRestore::Whole);
        let set_back = matches!(
            checkout_record::read(at.private_dir)?.and_then(|record| record.stop),
            Some(StoredHold::SetBack { .. })
        );
        if view
            .stopped
            .as_ref()
            .is_some_and(|stopped| stopped.hold.is_none() || whole && !set_back)
        {
            return Err(self.refused(Why::Stopped, &view));
        }
        let repo = gix_at(&self.dir)?;
        let tip = whole::backup_tip(&repo, name).map_err(|gone| {
            if !pending::put_back_in(&self.dir) {
                return gone;
            }
            let edits_back = format!("the edits are in {} again", self.dir.display());
            match gone {
                VcsError::Failed { what, detail, ran } => VcsError::Failed {
                    what,
                    detail: format!("{detail}; {edits_back}"),
                    ran,
                },
                other => failed(
                    format!("read restore point {name}"),
                    format!("{other:#}; {edits_back}"),
                ),
            }
        })?;
        let held = whole::read(&repo, &tip)?;
        let now = whole::now(&repo)?;
        let mut to = self.restored_state(&view, what, &held, &now)?;
        let link = format!("{:06o}", Mode::SYMLINK.bits());
        make_way(&mut to.files, &now.files, |(mode, _)| *mode != link);
        make_way(&mut to.recs, &now.recs, |_| true);
        let mut held_off = conflicted_refused(what, &now, &to);
        whole::refuse_unhonored(&repo, &now, &to)?;
        held_off.extend(whole::in_the_way(&self.dir, &now, &to));
        if !held_off.is_empty() {
            return Err(self.refused(Why::EditsHeld(held_off), &view));
        }
        let end = match (whole, &held.files_at) {
            (false, _) => None,
            (true, None) => return Err(self.refused(Why::Unsupported, &view)),
            (true, Some(files_at)) => Some(WholeEnd {
                was_on: view.on.branch().cloned(),
                detach_at: files_at.clone(),
                set_back: match backup_named(name.as_str(), tip.clone()).source {
                    BackupSource::Branch(branch) => Some(branch),
                    BackupSource::DetachedHead => None,
                },
            }),
        };
        let taken_back = self.taken_back_as(name, what, &held, &to)?;
        let files_at = view.on.commit();
        let target = whole::commit(&repo, files_at, &to, Beside::Nothing)?;
        let source = match view.on.branch() {
            Some(branch) => BackupSource::Branch(branch.clone()),
            None => BackupSource::DetachedHead,
        };
        let (kept, effect) = whole::keep(
            (self.store.id(), &repo),
            &source,
            Some(RestorePointMark::KeptBeforeRestore),
            files_at,
            &now,
            Beside::RestoreTarget(&target),
        )?;
        crate::test_pause::point("restorebackup-kept");
        let write = WholeWrite {
            kept: kept.backup().tip.id().clone(),
            target,
            kind: Kind::Restore,
            point: name.clone(),
            to: Stand {
                files: end.as_ref().map(|end| end.detach_at.clone()),
                ..Stand::of(&view.on)
            },
        };
        let backup = BackupRef {
            name: name.as_str().to_owned(),
            commit: tip.as_str().to_owned(),
        };
        let (out, taken_back) = write
            .run(&at, |out| {
                let taken_back = taken_back.filter(|_| out.left.is_empty());
                let moves = match &taken_back {
                    Some(to)
                        if head::tip(&repo, &ref_of(name.as_str()))?.as_ref() == Some(&tip) =>
                    {
                        let step =
                            |name: &str, from: Option<&CommitId>, to: Option<&CommitId>| RefMove {
                                name: ref_of(name),
                                from: from.cloned(),
                                to: to.cloned(),
                            };
                        vec![
                            step(to.as_str(), None, Some(&tip)),
                            step(name.as_str(), Some(&tip), None),
                        ]
                    }
                    _ => Vec::new(),
                };
                if let Some(end) = &end {
                    stand_whole(&at, &backup, end)?;
                    crate::test_pause::point("restorebackup-recorded");
                }
                Ok((taken_back, moves))
            })?
            .expect("a restore leaves what changed and writes the rest");
        drop(Session::open(&self.dir)?);
        let after = super::read(&self.dir)?;
        let mut effects = vec![effect, self.effect(&view.on, &after.on)];
        if let Some(renamed) = &taken_back {
            let entry = |name: &BackupName| -> Backup { backup_named(name.as_str(), tip.clone()) };
            effects.push(Effect::Backup {
                entry: entry(name),
                kept: false,
            });
            effects.push(Effect::Backup {
                entry: entry(renamed),
                kept: true,
            });
        }
        Ok(RestoredBackup {
            view: after,
            effect: Effect::Many(effects),
            wrote: out.wrote.into_iter().collect(),
            left: out.left.into_iter().collect(),
            kept,
            taken_back,
        })
    }
}

/// Drop from `held` each path of `now` where one restored needs a directory,
/// or below where one goes, if it `gives_way`: the restore keeps what stands
/// first.
fn make_way<V: PartialEq>(
    held: &mut BTreeMap<String, V>,
    now: &BTreeMap<String, V>,
    gives_way: impl Fn(&V) -> bool,
) {
    let restored: Vec<String> = held
        .iter()
        .filter(|(path, version)| now.get(*path) != Some(*version))
        .map(|(path, _)| path.clone())
        .collect();
    for path in restored {
        for (at, _) in path.match_indices('/') {
            if held.get(&path[..at]).is_some_and(&gives_way) {
                held.remove(&path[..at]);
            }
        }
        let below = format!("{path}/");
        let within: Vec<String> = held
            .range(below.clone()..)
            .map(|(other, _)| other.clone())
            .take_while(|other| other.starts_with(&below))
            .collect();
        for other in within {
            held.remove(&other);
        }
    }
}

/// The paths a carry wrote that its restore point does not hold; never one
/// whose name folds, where the checkout folds case, to a path it holds.
fn made_by_the_carry(repo: &gix::Repository, held: &Whole) -> Result<BTreeSet<String>, VcsError> {
    let Some(plan) = &held.plan else {
        return Ok(BTreeSet::new());
    };
    let folds = repo.config_snapshot().boolean("core.ignoreCase") == Some(true);
    let holds = |path: &str| {
        held.state
            .files
            .keys()
            .chain(held.state.recs.keys())
            .any(|kept| kept == path || folds && kept.to_lowercase() == path.to_lowercase())
    };
    let written = read_plan(repo, plan)?.work.into_keys();
    Ok(written.filter(|path| !holds(path)).collect())
}

/// Refuses while a stopped checkout names `name`.
pub(in crate::jj) fn droppable(common_dir: &Path, name: &BackupName) -> Result<(), VcsError> {
    let guard = guard(&gix_at(common_dir)?, std::slice::from_ref(name))?;
    match guard.into_iter().find_map(|guard| guard.held) {
        Some(held) => Err(VcsError::refused(common_dir, Why::HeldBy(held.by))),
        None => Ok(()),
    }
}
