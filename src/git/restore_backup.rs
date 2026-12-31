//! Reading and restoring a restore point in a git checkout, and the guards on
//! dropping one.
//!
//! A restore compares, for each path it writes, what stands with what its
//! keep-first restore point recorded: a file or next-commit record changed since is
//! left, never overwritten. What it writes is a whole state of its own, the
//! keep-first restore point's third parent, so a rerun after a kill finishes from
//! the marker by the same compares.

use super::backup::BackupRef;
use super::bracket::{Bracket, Intent, Marker, Standpoint, WholeEnd};
use super::bring::{bracket_failed, effect_between, At};
use super::checkout_record::{self, CheckoutRecord, RecordBody, StoredHold};
use super::nested::{is_repository_folder, repository_in_the_way, writes_a_file};
use super::whole_state::{self, Snapshot};
use super::{GitVcs, Scratch, GITLINK};
use crate::tree_path::TreePath;
use crate::vcs::{
    BackupGuard, BackupHeld, BackupHistoryEntry, BackupName, BackupPath, BackupRead, BackupReading,
    BackupRestore, BackupSource, BackupVersion, BackupWitness, CheckoutView, CommitId, Conflict,
    ConflictKind, DestroyProof, Differs, Effect, Held, HeldState, HeldWhy, LeftWhy, NamedPath,
    OnDisk, Operation, Recovered, Refusal, RestorePointMark, RestoredBackup, Stands, StoreId,
    ToRestore, Tracked, VcsError, Version, Why,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// A file or a next-commit entry: mode and object.
type Blob = (String, String);

/// What the next-commit record holds at a path.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Rec {
    Entry(Blob),
    IntentToAdd(Blob),
    Stages([Option<Blob>; 3]),
}

/// A whole state read into maps: each file of the working copy, and each
/// path's next-commit record.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct State {
    files: BTreeMap<String, Blob>,
    recs: BTreeMap<String, Rec>,
}

fn refused(dir: &Path, why: Why, now: Option<CheckoutView>) -> VcsError {
    VcsError::Refused {
        repo: dir.to_path_buf(),
        refusal: Box::new(Refusal {
            why,
            now: now.map(|v| crate::vcs::Now::Checkout(Box::new(v))),
            effect: None,
        }),
    }
}

/// Each file a tree holds, by path.
fn tree_entries(dir: &Path, tree: &str) -> Result<BTreeMap<String, Blob>, VcsError> {
    Ok(
        super::text_fields(&["ls-tree", "-r", "-z", "--full-tree", tree], dir)?
            .into_iter()
            .filter_map(|record| {
                let (meta, path) = record.split_once('\t')?;
                let mut words = meta.split(' ');
                let mode = words.next()?.to_owned();
                let _kind = words.next()?;
                let oid = words.next()?.to_owned();
                Some((path.to_owned(), (mode, oid)))
            })
            .collect(),
    )
}

fn state_of(
    dir: &Path,
    working: &str,
    next_commit: &str,
    stages: &[Option<String>; 3],
    intent_to_add: &Option<String>,
) -> Result<State, VcsError> {
    let files = tree_entries(dir, working)?;
    let mut recs: BTreeMap<String, Rec> = tree_entries(dir, next_commit)?
        .into_iter()
        .map(|(p, b)| (p, Rec::Entry(b)))
        .collect();
    if let Some(tree) = intent_to_add {
        for (p, b) in tree_entries(dir, tree)? {
            recs.insert(p, Rec::IntentToAdd(b));
        }
    }
    for (n, tree) in stages.iter().enumerate() {
        let Some(tree) = tree else { continue };
        for (p, b) in tree_entries(dir, tree)? {
            let rec = recs
                .entry(p)
                .or_insert_with(|| Rec::Stages([None, None, None]));
            if !matches!(rec, Rec::Stages(_)) {
                *rec = Rec::Stages([None, None, None]);
            }
            if let Rec::Stages(s) = rec {
                s[n] = Some(b);
            }
        }
    }
    Ok(State { files, recs })
}

fn state_of_snapshot(dir: &Path, s: &Snapshot) -> Result<State, VcsError> {
    state_of(dir, &s.working, &s.next_commit, &s.stages, &s.intent_to_add)
}

fn state_of_held(dir: &Path, h: &whole_state::Held) -> Result<State, VcsError> {
    state_of(dir, &h.working, &h.next_commit, &h.stages, &h.intent_to_add)
}

fn state_now(dir: &Path) -> Result<State, VcsError> {
    state_of_snapshot(dir, &whole_state::snapshot(dir, &[])?)
}

/// A tree of exactly `entries`, through a fresh index at `index`.
fn tree_from<'a>(
    dir: &Path,
    index: &str,
    entries: impl Iterator<Item = (&'a String, &'a Blob)>,
) -> Result<String, VcsError> {
    let mut info = Vec::new();
    for (path, (mode, oid)) in entries {
        info.extend_from_slice(format!("{mode} {oid} 0\t{path}\0").as_bytes());
    }
    let env = [("GIT_INDEX_FILE", index)];
    let _ = std::fs::remove_file(index);
    GitVcs::run_bytes_in(&["update-index", "-z", "--index-info"], dir, &info, &env)?;
    let tree = GitVcs::run_bytes_in(&["write-tree"], dir, &[], &env)?;
    Ok(String::from_utf8_lossy(&tree).trim().to_owned())
}

fn entries_of(state: &State) -> impl Iterator<Item = (&String, &Blob)> {
    state.recs.iter().filter_map(|(p, r)| match r {
        Rec::Entry(b) => Some((p, b)),
        Rec::IntentToAdd(_) | Rec::Stages(_) => None,
    })
}

/// `state` as the trees of a whole state.
fn snapshot_of(dir: &Path, scratch: &Scratch, state: &State) -> Result<Snapshot, VcsError> {
    let working = tree_from(dir, &scratch.path("t-working"), state.files.iter())?;
    let next_commit = tree_from(dir, &scratch.path("t-next"), entries_of(state))?;
    let ita: Vec<(&String, &Blob)> = state
        .recs
        .iter()
        .filter_map(|(p, r)| match r {
            Rec::IntentToAdd(b) => Some((p, b)),
            Rec::Entry(_) | Rec::Stages(_) => None,
        })
        .collect();
    let intent_to_add = if ita.is_empty() {
        None
    } else {
        Some(tree_from(dir, &scratch.path("t-ita"), ita.into_iter())?)
    };
    let mut stages = [None, None, None];
    for (n, stage) in stages.iter_mut().enumerate() {
        let of: Vec<(&String, &Blob)> = state
            .recs
            .iter()
            .filter_map(|(p, r)| match r {
                Rec::Stages(s) => s[n].as_ref().map(|b| (p, b)),
                Rec::Entry(_) | Rec::IntentToAdd(_) => None,
            })
            .collect();
        if !of.is_empty() {
            *stage = Some(tree_from(
                dir,
                &scratch.path(&format!("t-stage{}", n + 1)),
                of.into_iter(),
            )?);
        }
    }
    Ok(Snapshot {
        working,
        next_commit,
        stages,
        intent_to_add,
    })
}

fn backup_commit(dir: &Path, name: &BackupName) -> Result<CommitId, VcsError> {
    GitVcs::ref_tip(dir, &super::backup::backup_ref(name))?
        .map(|t| t.id().clone())
        .ok_or_else(|| VcsError::Failed {
            what: format!("reading restore point {name} in {}", dir.display()),
            detail: "the store holds no such restore point".to_owned(),
            ran: false,
        })
}

/// The files of the commit the restore point's files stood on.
fn base_files(dir: &Path, held: &whole_state::Held) -> Result<BTreeMap<String, Blob>, VcsError> {
    match &held.files_at {
        Some(at) => tree_entries(dir, &format!("{}^{{tree}}", at.as_str())),
        None => Ok(BTreeMap::new()),
    }
}

/// The paths a restore point knows: those it holds, and those its base held and it
/// removed.
fn known_paths(b: &State, base: &BTreeMap<String, Blob>) -> BTreeSet<String> {
    b.files
        .keys()
        .chain(b.recs.keys())
        .chain(base.keys())
        .cloned()
        .collect()
}

pub(super) fn keep_edits(
    at: At<'_>,
    seen: &CheckoutView,
) -> Result<Option<(BackupWitness, Effect)>, VcsError> {
    let now = whole_state::snapshot(at.dir, &[])?;
    keep_snapshot(at, seen, &now, None)
}

/// The commit of [`keep_edits`], or of [`keep_generated`] for the paths that are
/// given, with the name it would have, which nothing leads to yet.
pub(super) fn state_aside(
    dir: &Path,
    seen: &CheckoutView,
    generated_only: Option<&[String]>,
) -> Result<Option<(BackupName, CommitId)>, VcsError> {
    let files_at = files_at(seen);
    let now = match generated_only {
        Some(paths) => whole_state::snapshot_of(dir, files_at.as_ref(), paths)?,
        None => whole_state::snapshot(dir, &[])?,
    };
    let mark = generated_only.map(|_| RestorePointMark::Generated);
    snapshot_aside(dir, seen, &now, mark)
}

pub(super) fn snapshot_aside(
    dir: &Path,
    seen: &CheckoutView,
    now: &whole_state::Snapshot,
    mark: Option<RestorePointMark>,
) -> Result<Option<(BackupName, CommitId)>, VcsError> {
    let files_at = files_at(seen);
    if now.is_clean(dir, files_at.as_ref())? {
        return Ok(None);
    }
    let source = source_of(seen);
    if let (Some(mark), Some(files_at)) = (mark, &files_at) {
        let already = whole_state::already_kept(dir, &source, mark, files_at, now)?;
        if let Some((kept, commit)) = already {
            return Ok(Some((kept.name, commit)));
        }
    }
    let kept = whole_state::commit(dir, files_at.as_ref(), now, whole_state::Beside::Nothing)?;
    let (name, _) = GitVcs::name_for(dir, &source, &kept.commit.clone().into(), mark)?;
    Ok(Some((name, kept.commit)))
}

pub(super) fn keep_generated(
    at: At<'_>,
    seen: &CheckoutView,
    paths: &[String],
) -> Result<Option<(BackupWitness, Effect)>, VcsError> {
    let files_at = files_at(seen);
    let now = whole_state::snapshot_of(at.dir, files_at.as_ref(), paths)?;
    let mark = RestorePointMark::Generated;
    if let Some(files_at) = &files_at {
        let source = source_of(seen);
        if let Some((entry, _)) = whole_state::already_kept(at.dir, &source, mark, files_at, &now)?
        {
            let effect = Effect::Backup {
                entry: entry.clone(),
                kept: true,
            };
            let witness = BackupWitness::written(StoreId::of(at.common_dir)?, entry);
            return Ok(Some((witness, effect)));
        }
    }
    keep_snapshot(at, seen, &now, Some(mark))
}

pub(super) fn source_of(seen: &CheckoutView) -> BackupSource {
    match seen.on.branch() {
        Some(b) => BackupSource::Branch(b.clone()),
        None => BackupSource::DetachedHead,
    }
}

/// The commit the files stand on.
fn files_at(seen: &CheckoutView) -> Option<CommitId> {
    match &seen.standing {
        crate::vcs::Standing::Behind { files_at } => Some(files_at.clone()),
        crate::vcs::Standing::Current { .. } | crate::vcs::Standing::Unknown(_) => {
            seen.on.commit().cloned()
        }
    }
}

fn keep_snapshot(
    at: At<'_>,
    seen: &CheckoutView,
    now: &whole_state::Snapshot,
    mark: Option<RestorePointMark>,
) -> Result<Option<(BackupWitness, Effect)>, VcsError> {
    let dir = at.dir;
    let files_at = files_at(seen);
    if now.is_clean(dir, files_at.as_ref())? {
        return Ok(None);
    }
    let kept = whole_state::commit(dir, files_at.as_ref(), now, whole_state::Beside::Nothing)?;
    let backup = GitVcs::write_backup_ref(dir, &source_of(seen), &kept.commit.into(), mark)?;
    let effect = Effect::Backup {
        entry: backup.clone(),
        kept: true,
    };
    Ok(Some((
        BackupWitness::written(StoreId::of(at.common_dir)?, backup),
        effect,
    )))
}

pub(super) fn conflicts(at: At<'_>, seen: &CheckoutView) -> Result<Vec<Conflict>, VcsError> {
    let _ = seen;
    let fields = super::text_fields(&["ls-files", "-u", "-z", "--full-name"], at.dir)?;
    let mut stages: BTreeMap<String, [Option<Blob>; 3]> = BTreeMap::new();
    for record in fields {
        let Some((meta, path)) = record.split_once('\t') else {
            continue;
        };
        let words: Vec<&str> = meta.split(' ').collect();
        let [mode, oid, stage] = words[..] else {
            continue;
        };
        let Ok(n) = stage.parse::<usize>() else {
            continue;
        };
        if (1..=3).contains(&n) {
            stages.entry(path.to_owned()).or_default()[n - 1] =
                Some((mode.to_owned(), oid.to_owned()));
        }
    }
    let replaying = at.private_dir.join("rebase-merge").exists()
        || at.private_dir.join("rebase-apply").exists();
    stages
        .into_iter()
        .map(|(path, [base, two, three])| {
            let (yours, incoming) = if replaying {
                (three, two)
            } else {
                (two, three)
            };
            let nested = [&base, &yours, &incoming]
                .iter()
                .any(|s| s.as_ref().is_some_and(|(m, _)| m == "160000"));
            let kind = match (&base, &yours, &incoming) {
                _ if nested => ConflictKind::Nested,
                (None, Some(_), Some(_)) => ConflictKind::AddedBoth,
                (_, None, Some(_)) => ConflictKind::DeletedByYou,
                (_, Some(_), None) => ConflictKind::DeletedByIncoming,
                _ => ConflictKind::Content,
            };
            let oid = |s: Option<Blob>| s.map(|(_, o)| o);
            GitVcs.conflict_read(at.dir, path, kind, [oid(base), oid(yours), oid(incoming)])
        })
        .collect()
}

fn history(dir: &Path, name: &BackupName) -> Result<BackupReading, VcsError> {
    backup_commit(dir, name)?;
    let log = GitVcs::run(
        [
            "log",
            "-g",
            "--date=iso-strict",
            "--format=%H%x1f%gD%x1f%gs",
            &super::backup::backup_ref(name),
        ],
        dir,
    )?;
    let entries = log
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\u{1f}');
            let (tip, selector, wrote) = (fields.next()?, fields.next()?, fields.next()?);
            let at = selector.split_once("@{")?.1.trim_end_matches('}');
            Some(BackupHistoryEntry {
                tip: CommitId::parse(tip).ok()?,
                at: at.to_owned(),
                wrote: wrote.to_owned(),
            })
        })
        .collect();
    Ok(BackupReading::History(entries))
}

pub(super) fn read_backup(
    at: At<'_>,
    seen: &CheckoutView,
    name: &BackupName,
    read: BackupRead,
) -> Result<BackupReading, VcsError> {
    let _ = seen;
    let dir = at.dir;
    if matches!(read, BackupRead::History) {
        return history(dir, name);
    }
    let held = whole_state::read(dir, &backup_commit(dir, name)?)?;
    let b = state_of_held(dir, &held)?;
    match read {
        BackupRead::History => unreachable!("a history is read before the state"),
        BackupRead::List => {
            let base = base_files(dir, &held)?;
            let now = state_now(dir)?;
            let planned: BTreeSet<String> = match &held.plan {
                Some(plan) => super::carry_plan::read_plan(dir, plan)?
                    .paths
                    .into_iter()
                    .map(|planned| planned.path)
                    .collect(),
                None => BTreeSet::new(),
            };
            let mut out = Vec::new();
            for path in known_paths(&b, &base) {
                let (bf, br) = (b.files.get(&path), b.recs.get(&path));
                let (nf, nr) = (now.files.get(&path), now.recs.get(&path));
                let differs = match (bf.is_some() || br.is_some(), nf.is_some() || nr.is_some()) {
                    (false, false) => continue,
                    (true, false) => Differs::AbsentHere,
                    (false, true) => Differs::AbsentThere,
                    (true, true) => match (bf != nf, br != nr) {
                        (false, false) => continue,
                        (true, false) => Differs::Working,
                        (false, true) => Differs::NextCommit,
                        (true, true) => Differs::Both,
                    },
                };
                out.push(BackupPath {
                    planned_by_carry: planned.contains(&path),
                    path,
                    differs,
                });
            }
            Ok(BackupReading::Paths(out))
        }
        BackupRead::Version { path, version } => {
            let blob = match version {
                BackupVersion::Working => b.files.get(&path).cloned(),
                BackupVersion::NextCommit => match b.recs.get(&path) {
                    Some(Rec::Entry(blob) | Rec::IntentToAdd(blob)) => Some(blob.clone()),
                    Some(Rec::Stages(_)) | None => None,
                },
                BackupVersion::Carried => {
                    let Some(plan) = &held.plan else {
                        return Err(refused(dir, Why::Unsupported, None));
                    };
                    tree_entries(dir, &format!("{}^{{tree}}:work", plan.as_str()))?.remove(&path)
                }
            };
            let Some((_, oid)) = blob else {
                return Ok(BackupReading::Bytes(None));
            };
            let bytes = GitVcs::run_bytes_in(&["cat-file", "blob", &oid], dir, &[], &[])?;
            Ok(BackupReading::Bytes(Some(bytes)))
        }
    }
}

/// Which paths a `Paths` restore names: the given ones, or every path whose
/// version the restore point holds and that differs from what stands, and every
/// path the restore point's base held that the restore point removed.
fn chosen_paths(
    named: Option<&[NamedPath]>,
    version: Version,
    b: &State,
    base: &BTreeMap<String, Blob>,
    now: &State,
) -> BTreeSet<String> {
    let mut every: BTreeSet<String> = match version {
        Version::Working => b
            .files
            .iter()
            .filter(|(p, blob)| now.files.get(*p) != Some(*blob))
            .map(|(p, _)| p.clone())
            .chain(
                base.keys()
                    .filter(|p| !b.files.contains_key(*p) && now.files.contains_key(*p))
                    .cloned(),
            )
            .collect(),
        Version::NextCommit => b
            .recs
            .iter()
            .filter(|(p, r)| now.recs.get(*p) != Some(*r))
            .map(|(p, _)| p.clone())
            .chain(
                base.keys()
                    .filter(|p| !b.recs.contains_key(*p) && now.recs.contains_key(*p))
                    .cloned(),
            )
            .collect(),
    };
    if let Some(named) = named {
        every.retain(|path| named.iter().any(|name| name.covers(path)));
        every.extend(named.iter().filter_map(NamedPath::as_file).cloned());
    }
    every
}

/// Refuse each of `named` that covers none of the `known` paths.
fn refuse_unknown(
    backup: &BackupName,
    (named, typed_in): (&[NamedPath], Option<&str>),
    known: &BTreeSet<String>,
) -> Result<(), VcsError> {
    let is_known = |name: &NamedPath| known.iter().any(|path| name.covers(path));
    let unknown = named.iter().filter(|name| !is_known(name)).map(|name| {
        let meant = typed_in.map(|folder| name.within(folder)).filter(is_known);
        let meant = meant.map(|meant| format!("; did you mean {meant}?"));
        format!(
            "no file or folder {name} is in it or in the repo; paths are from the repo's top{}",
            meant.unwrap_or_default()
        )
    });
    match unknown.collect::<Vec<_>>() {
        unknown if unknown.is_empty() => Ok(()),
        unknown => Err(VcsError::Failed {
            what: format!("restore from {backup}"),
            detail: unknown.join("\n  "),
            ran: false,
        }),
    }
}

fn put<V: Clone>(map: &mut BTreeMap<String, V>, k: &str, v: Option<&V>) {
    match v {
        Some(v) => {
            map.insert(k.to_owned(), v.clone());
        }
        None => {
            map.remove(k);
        }
    }
}

fn commit_of_tree(dir: &Path, tree: &str, parent: &CommitId) -> Result<CommitId, VcsError> {
    let identity: &[(&str, &str)] = if GitVcs::has_identity(dir)? {
        &[]
    } else {
        &super::records::FALLBACK_IDENTITY
    };
    let args = [
        "commit-tree",
        tree,
        "-p",
        parent.as_str(),
        "-m",
        "rwv restore merge side",
    ];
    let out = GitVcs::run_bytes_in(&args, dir, &[], identity)?;
    super::records::commit_id(&String::from_utf8_lossy(&out), &["commit-tree"], dir)
}

type Merge = (BTreeMap<String, Blob>, BTreeMap<String, [Option<Blob>; 3]>);

/// `restore_point`'s tree merged onto `standing`'s with `base` the base, by the
/// carry's engine: for each path, the merged file and, where it conflicts,
/// its stages.
fn merged(dir: &Path, base: &CommitId, standing: &str, backup: &str) -> Result<Merge, VcsError> {
    let onto = commit_of_tree(dir, standing, base)?;
    let edits = commit_of_tree(dir, backup, base)?;
    let m = super::carry_plan::merge(dir, base, &onto, &edits)?;
    let files = tree_entries(dir, &m.tree)?;
    let stages = m
        .stages
        .into_iter()
        .map(|(p, staged)| {
            let mut s: [Option<Blob>; 3] = [None, None, None];
            for st in staged {
                if (1..=3).contains(&st.stage) {
                    s[st.stage as usize - 1] = Some((st.entry.mode, st.entry.oid));
                }
            }
            (p, s)
        })
        .collect();
    Ok((files, stages))
}

/// The paths a carry's plan wrote that the restore point does not hold, by exact
/// name; never one whose name folds, where the checkout folds case, to a path
/// the restore point holds, so a case-only rename does not lose the restored file.
fn created_by_plan(
    dir: &Path,
    held: &whole_state::Held,
    b: &State,
) -> Result<BTreeSet<String>, VcsError> {
    let Some(plan) = &held.plan else {
        return Ok(BTreeSet::new());
    };
    let written = tree_entries(dir, &format!("{}^{{tree}}:work", plan.as_str()))?;
    let folds = GitVcs::run_trimmed(["config", "--bool", "core.ignorecase"], dir)
        .is_ok_and(|v| v == "true");
    let held_folded: BTreeSet<String> = b
        .files
        .keys()
        .chain(b.recs.keys())
        .map(|p| p.to_lowercase())
        .collect();
    Ok(written
        .into_keys()
        .filter(|p| !b.files.contains_key(p) && !b.recs.contains_key(p))
        .filter(|p| !folds || !held_folded.contains(&p.to_lowercase()))
        .collect())
}

/// What the restore leaves standing: what stands, with each chosen path's
/// version replaced as `what` says.
fn target(
    dir: &Path,
    what: &BackupRestore,
    held: &whole_state::Held,
    b: &State,
    base: &BTreeMap<String, Blob>,
    now: &State,
) -> Result<State, VcsError> {
    let mut t = now.clone();
    let (paths, version, merge) = match what {
        BackupRestore::Whole => {
            for p in known_paths(b, base) {
                put(&mut t.files, &p, b.files.get(&p));
            }
            for p in created_by_plan(dir, held, b)? {
                t.files.remove(&p);
                t.recs.remove(&p);
            }
            let every: BTreeSet<String> = b.recs.keys().chain(now.recs.keys()).cloned().collect();
            for p in every {
                put(&mut t.recs, &p, b.recs.get(&p));
            }
            return Ok(t);
        }
        BackupRestore::Paths {
            paths,
            version,
            merge,
            ..
        } => (paths, *version, *merge),
    };
    let chosen = chosen_paths(paths.as_deref(), version, b, base, now);
    if !merge {
        for p in &chosen {
            match version {
                Version::Working => put(&mut t.files, p, b.files.get(p)),
                Version::NextCommit => put(&mut t.recs, p, b.recs.get(p)),
            }
        }
        return Ok(t);
    }
    let Some(from) = &held.files_at else {
        return Err(refused(dir, Why::Unsupported, None));
    };
    let scratch = Scratch::take(dir)?;
    match version {
        Version::Working => {
            let standing = tree_from(dir, &scratch.path("m-now"), now.files.iter())?;
            let (files, stages) = merged(dir, from, &standing, &held.working)?;
            for p in &chosen {
                put(&mut t.files, p, files.get(p));
                if let Some(s) = stages.get(p) {
                    t.recs.insert(p.clone(), Rec::Stages(s.clone()));
                }
            }
        }
        Version::NextCommit => {
            let standing = tree_from(dir, &scratch.path("m-now"), entries_of(now))?;
            let (files, stages) = merged(dir, from, &standing, &held.next_commit)?;
            for p in &chosen {
                match (stages.get(p), files.get(p)) {
                    (Some(s), _) => {
                        t.recs.insert(p.clone(), Rec::Stages(s.clone()));
                    }
                    (None, Some(blob)) => {
                        t.recs.insert(p.clone(), Rec::Entry(blob.clone()));
                    }
                    (None, None) => {
                        t.recs.remove(p);
                    }
                }
            }
        }
    }
    Ok(t)
}

/// The name set-aside backup `name` takes after this restore, where the
/// restore takes back every edit it holds: every path of one version, with
/// nothing in the other version still to take back, and no other checkout's
/// marker or record naming the backup by its present name.
fn takes_back_every_edit(
    dir: &Path,
    name: &BackupName,
    what: &BackupRestore,
    b: &State,
    base: &BTreeMap<String, Blob>,
    t: &State,
) -> Result<Option<BackupName>, VcsError> {
    let BackupRestore::Paths {
        paths: None,
        version,
        ..
    } = what
    else {
        return Ok(None);
    };
    let Some(renamed) = super::backup::taken_back_name(name) else {
        return Ok(None);
    };
    let other = match version {
        Version::Working => Version::NextCommit,
        Version::NextCommit => Version::Working,
    };
    if !chosen_paths(None, other, b, base, t).is_empty() {
        return Ok(None);
    }
    let held = guard_backups(dir, std::slice::from_ref(name))?
        .into_iter()
        .any(|g| g.held.is_some());
    Ok((!held).then_some(renamed))
}

/// The paths standing conflicted that the restore would write where it may
/// not: every `Paths` restore without `resolve`, and every `merge`.
fn conflicted_refused(what: &BackupRestore, now: &State, t: &State) -> Vec<Held> {
    let BackupRestore::Paths { merge, resolve, .. } = what else {
        return Vec::new();
    };
    if *resolve && !*merge {
        return Vec::new();
    }
    now.recs
        .iter()
        .filter(|(p, r)| {
            matches!(r, Rec::Stages(_))
                && (t.recs.get(*p) != Some(*r) || t.files.get(*p) != now.files.get(*p))
        })
        .map(|(p, _)| Held {
            path: p.clone(),
            why: HeldWhy::Unresolved,
        })
        .collect()
}

fn not_compared(dir: &Path, paths: &BTreeSet<String>) -> Result<BTreeSet<String>, VcsError> {
    if paths.is_empty() {
        return Ok(BTreeSet::new());
    }
    let list: Vec<String> = paths.iter().cloned().collect();
    let u = super::carry_edits::uncompared(dir, &list)?;
    Ok(u.assumed.into_iter().chain(u.skipped).collect())
}

/// What one restore's writes did: each path written, each left with why,
/// and the restored backup's name before and after, where it took a new one.
#[derive(Default)]
struct Wrote {
    wrote: BTreeSet<String>,
    left: BTreeMap<String, LeftWhy>,
    renamed: Option<(BackupName, BackupName)>,
}

/// The backup `from` renamed `to` in one ref transaction, from the tip it
/// holds; a rename a kill cut short after its transaction stands as done.
fn rename_taken_back(bracket: &mut Bracket, from: &BackupRef, to: &str) -> Result<(), VcsError> {
    let dir = bracket.dir().to_path_buf();
    let (old, new) = (
        super::backup::backup_ref(&BackupName::new(from.name.as_str())),
        super::backup::backup_ref(&BackupName::new(to)),
    );
    if GitVcs::ref_tip(&dir, &old)?.is_none() {
        return match GitVcs::ref_tip(&dir, &new)? {
            Some(_) => Ok(()),
            None => Err(bracket_failed(
                bracket,
                Vec::new(),
                format!(
                    "restore point {} is gone, and {to} does not stand",
                    from.name
                ),
            )),
        };
    }
    let tip = &from.commit;
    let transaction = format!("start\ncreate {new} {tip}\ndelete {old} {tip}\ncommit\n");
    let done = bracket.git_with_input(["update-ref", "--stdin"], transaction.as_bytes())?;
    if let Err(said) = ran(&done) {
        return Err(bracket_failed(bracket, Vec::new(), said));
    }
    Ok(())
}

fn differing<V: PartialEq>(a: &BTreeMap<String, V>, b: &BTreeMap<String, V>) -> BTreeSet<String> {
    a.keys()
        .chain(b.keys())
        .filter(|p| a.get(*p) != b.get(*p))
        .cloned()
        .collect()
}

/// For each path, whether to write it: at the target it is done, at the
/// keep-first restore point's version it is written, anything else is left.
fn classify<V: PartialEq>(
    paths: &BTreeSet<String>,
    uncompared: &BTreeSet<String>,
    now: &BTreeMap<String, V>,
    kf: &BTreeMap<String, V>,
    t: &BTreeMap<String, V>,
    out: &mut Wrote,
) -> Vec<String> {
    let mut write = Vec::new();
    for p in paths {
        if uncompared.contains(p) {
            out.left.insert(p.clone(), LeftWhy::NotCompared);
        } else if now.get(p) == t.get(p) {
            out.wrote.insert(p.clone());
        } else if now.get(p) == kf.get(p) {
            out.wrote.insert(p.clone());
            write.push(p.clone());
        } else {
            out.left.insert(p.clone(), LeftWhy::ChangedSince);
        }
    }
    write
}

fn ran(out: &std::process::Output) -> Result<(), String> {
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

/// Refuse a restore that takes the files `from` to `to`, those of `named` that
/// `to` has among them, over a repository.
fn out_of_its_way(
    dir: &Path,
    from: &State,
    to: &State,
    named: &[NamedPath],
) -> Result<(), VcsError> {
    let mut written = differing(&from.files, &to.files);
    let named = named.iter().filter_map(NamedPath::as_file);
    written.extend(named.filter(|p| to.files.contains_key(*p)).cloned());
    let mode = |at: &State, path: &String| at.files.get(path).map(|(mode, _)| mode.clone());
    written.retain(|path| writes_a_file(mode(from, path).as_deref(), mode(to, path).as_deref()));
    match repository_in_the_way(dir, &written)? {
        Some(repository) => Err(repository.into()),
        None => Ok(()),
    }
}

/// Each file of `to` that `from` has alike, though a repository stands in its
/// place: a snapshot reads past it, to the file last committed there.
fn covered_by_repositories(dir: &Path, from: &State, to: &State) -> Vec<String> {
    let alike = to.files.iter().filter(|(path, blob)| {
        blob.0 != GITLINK
            && from.files.get(*path) == Some(*blob)
            && is_repository_folder(&dir.join(path))
    });
    alike.map(|(path, _)| path.clone()).collect()
}

/// W1: each file the restore writes, written only where it still holds what
/// the keep-first restore point recorded.
fn write_files(
    bracket: &mut Bracket,
    kf: &State,
    t: &State,
    out: &mut Wrote,
) -> Result<(), VcsError> {
    let dir = bracket.dir().to_path_buf();
    let paths = differing(&kf.files, &t.files);
    if paths.is_empty() {
        return Ok(());
    }
    let uncompared = not_compared(&dir, &paths)?;
    let now = state_now(&dir)?;
    let write = classify(&paths, &uncompared, &now.files, &kf.files, &t.files, out);
    let (present, absent): (Vec<String>, Vec<String>) =
        write.into_iter().partition(|p| t.files.contains_key(p));
    let is_deleted = |p: &String| writes_a_file(kf.files.get(p).map(|(mode, _)| &mode[..]), None);
    for p in absent.into_iter().filter(is_deleted) {
        match std::fs::remove_file(dir.join(&p)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(bracket_failed(bracket, vec![p], format!("{e:#}"))),
        }
        let mut parent = Path::new(&p).parent();
        while let Some(at) = parent.filter(|a| !a.as_os_str().is_empty()) {
            if std::fs::remove_dir(dir.join(at)).is_err() {
                break;
            }
            parent = at.parent();
        }
    }
    if !present.is_empty() {
        let scratch = Scratch::take(&dir)?;
        let index = scratch.path("restore-files");
        let mut info = Vec::new();
        let mut names = Vec::new();
        for p in &present {
            let (mode, oid) = &t.files[p];
            info.extend_from_slice(format!("{mode} {oid} 0\t{p}\0").as_bytes());
            names.extend_from_slice(p.as_bytes());
            names.push(0);
        }
        let mut fill = super::git_command();
        fill.args(["update-index", "-z", "--index-info"])
            .env("GIT_INDEX_FILE", &index)
            .current_dir(&dir);
        let mut write = super::git_command();
        write
            .args(["checkout-index", "-f", "-z", "--stdin"])
            .env("GIT_INDEX_FILE", &index)
            .current_dir(&dir);
        for (command, input) in [(fill, &info), (write, &names)] {
            let done = bracket.run(command, Some(input))?;
            if let Err(said) = ran(&done) {
                return Err(bracket_failed(bracket, present.clone(), said));
            }
        }
    }
    Ok(())
}

/// W2: the next-commit records the restore writes, in one locked write of
/// the index, each written only where it still holds what the keep-first
/// restore point recorded, compared inside the lock.
fn write_records(
    bracket: &mut Bracket,
    kf: &State,
    t: &State,
    out: &mut Wrote,
) -> Result<(), VcsError> {
    let dir = bracket.dir().to_path_buf();
    let paths = differing(&kf.recs, &t.recs);
    if paths.is_empty() {
        return Ok(());
    }
    let uncompared = not_compared(&dir, &paths)?;
    let git_path = |what: &str| -> Result<PathBuf, VcsError> {
        Ok(crate::path_spelling::printed_path(GitVcs::run_trimmed(
            ["rev-parse", "--path-format=absolute", "--git-path", what],
            &dir,
        )?))
    };
    let (index, lock) = (git_path("index")?, git_path("index.lock")?);
    let mut held = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(bracket_failed(
                bracket,
                paths.into_iter().collect(),
                format!("{} exists", lock.display()),
            ));
        }
        Err(source) => {
            return Err(VcsError::io(
                format!("failed to create {}", lock.display()),
                source,
            ))
        }
    };
    let written = locked_write(
        bracket,
        &dir,
        &index,
        &lock,
        &mut held,
        &paths,
        &uncompared,
        kf,
        t,
        out,
    );
    if lock.exists() {
        let _ = std::fs::remove_file(&lock);
    }
    written
}

#[allow(clippy::too_many_arguments)]
fn locked_write(
    bracket: &mut Bracket,
    dir: &Path,
    index: &Path,
    lock: &Path,
    held: &mut std::fs::File,
    paths: &BTreeSet<String>,
    uncompared: &BTreeSet<String>,
    kf: &State,
    t: &State,
    out: &mut Wrote,
) -> Result<(), VcsError> {
    let now = state_now(dir)?;
    let apply = classify(paths, uncompared, &now.recs, &kf.recs, &t.recs, out);
    if apply.is_empty() {
        return Ok(());
    }
    let scratch = Scratch::take(dir)?;
    let copy = scratch.path("restore-index");
    if index.exists() {
        super::scratch::copy_index(index, Path::new(&copy)).map_err(|source| {
            VcsError::io(format!("failed to copy {}", index.display()), source)
        })?;
    }
    let mut names = Vec::new();
    let mut info = Vec::new();
    let mut intent = Vec::new();
    for p in &apply {
        names.extend_from_slice(p.as_bytes());
        names.push(0);
        match t.recs.get(p) {
            Some(Rec::Entry((m, o))) => {
                info.extend_from_slice(format!("{m} {o} 0\t{p}\0").as_bytes())
            }
            Some(Rec::IntentToAdd(_)) => intent.push(p.clone()),
            Some(Rec::Stages(s)) => {
                for (n, b) in s.iter().enumerate() {
                    if let Some((m, o)) = b {
                        info.extend_from_slice(format!("{m} {o} {}\t{p}\0", n + 1).as_bytes());
                    }
                }
            }
            None => {}
        }
    }
    let mut steps: Vec<(Vec<String>, Vec<u8>)> = vec![(
        ["update-index", "--force-remove", "-z", "--stdin"]
            .map(str::to_owned)
            .to_vec(),
        names,
    )];
    if !info.is_empty() {
        steps.push((
            ["update-index", "-z", "--index-info"]
                .map(str::to_owned)
                .to_vec(),
            info,
        ));
    }
    for p in intent.iter().filter(|p| dir.join(p).exists()) {
        steps.push((
            vec![
                "add".to_owned(),
                "-N".to_owned(),
                "--".to_owned(),
                p.clone(),
            ],
            Vec::new(),
        ));
    }
    for (args, input) in steps {
        let mut c = super::git_command();
        c.args(args).env("GIT_INDEX_FILE", &copy).current_dir(dir);
        let done = bracket.run(c, Some(&input))?;
        if let Err(said) = ran(&done) {
            return Err(bracket_failed(bracket, apply.clone(), said));
        }
    }
    let bytes = std::fs::read(&copy)
        .map_err(|source| VcsError::io(format!("failed to read {copy}"), source))?;
    use std::io::Write;
    held.write_all(&bytes)
        .and_then(|()| crate::durable_file::sync_file(held))
        .map_err(|source| VcsError::io(format!("failed to write {}", lock.display()), source))?;
    std::fs::rename(lock, index)
        .map_err(|source| VcsError::io(format!("failed to replace {}", index.display()), source))
}

fn head_now(dir: &Path) -> (Option<crate::vcs::RawRefName>, Option<CommitId>) {
    let on = GitVcs::run_trimmed(["symbolic-ref", "-q", "HEAD"], dir)
        .ok()
        .and_then(|r| {
            r.strip_prefix("refs/heads/")
                .map(crate::vcs::RawRefName::new)
        });
    let tip = GitVcs::run_trimmed(["rev-parse", "--verify", "-q", "HEAD"], dir)
        .ok()
        .and_then(|h| CommitId::parse(&h).ok());
    (on, tip)
}

/// W3: HEAD detached where the restore point was taken, only from where the
/// restore found it.
fn detach(bracket: &mut Bracket, from: &Standpoint, at: &CommitId) -> Result<(), VcsError> {
    let dir = bracket.dir().to_path_buf();
    let (on, tip) = head_now(&dir);
    if on.is_none() && tip.as_ref() == Some(at) {
        return Ok(());
    }
    if on != from.on || tip != from.tip {
        return Err(refused(&dir, Why::Moved, None));
    }
    let old = tip.map(|t| t.as_str().to_owned()).unwrap_or_default();
    let done = bracket.git([
        "update-ref",
        "--no-deref",
        "-m",
        "rwv: restored a restore point whole",
        "HEAD",
        at.as_str(),
        old.as_str(),
    ])?;
    if let Err(said) = ran(&done) {
        return Err(bracket_failed(bracket, Vec::new(), said));
    }
    Ok(())
}

/// W1 to R, then U: run by the restore and by its rerun after a kill alike,
/// every write classified against the marker's keep-first restore point.
fn steps(at: At<'_>, mut bracket: Bracket, marker: &Marker) -> Result<Wrote, VcsError> {
    let Intent::RestoreBackup {
        backup,
        kept,
        target,
        whole,
        taken_back,
        ..
    } = &marker.intent
    else {
        unreachable!("a restore's marker");
    };
    let dir = at.dir;
    let kf = state_of_held(dir, &whole_state::read(dir, kept)?)?;
    let t = state_of_held(dir, &whole_state::read(dir, target)?)?;
    out_of_its_way(dir, &kf, &t, &[])?;
    let mut out = Wrote::default();
    write_files(&mut bracket, &kf, &t, &mut out)?;
    bracket.reached(1)?;
    crate::test_pause::point("restorebackup-files");
    write_records(&mut bracket, &kf, &t, &mut out)?;
    bracket.reached(2)?;
    crate::test_pause::point("restorebackup-index");
    if let (Some(renamed), true) = (taken_back, out.left.is_empty()) {
        rename_taken_back(&mut bracket, backup, renamed)?;
        bracket.reached(3)?;
        crate::test_pause::point("restorebackup-renamed");
        out.renamed = Some((
            BackupName::new(backup.name.as_str()),
            BackupName::new(renamed.as_str()),
        ));
    }
    if let Some(end) = whole {
        detach(&mut bracket, &marker.start, &end.detach_at)?;
        bracket.reached(3)?;
        crate::test_pause::point("restorebackup-head");
        match &end.set_back {
            Some(branch) => checkout_record::write(
                at.private_dir,
                &CheckoutRecord {
                    id: checkout_record::fresh_id(),
                    stop: Some(StoredHold::SetBack {
                        branch: branch.clone(),
                    }),
                    body: RecordBody::RestoredBackup {
                        backup: backup.clone(),
                        at: end.detach_at.clone(),
                        branch: branch.clone(),
                    },
                },
            )?,
            None => {
                if let Some(standing) = checkout_record::read(at.private_dir)? {
                    checkout_record::release(at.private_dir, standing.id)?;
                }
            }
        }
        bracket.reached(4)?;
        crate::test_pause::point("restorebackup-recorded");
    }
    bracket.unmark()?;
    Ok(out)
}

fn kept_witness(at: At<'_>, marker: &Marker) -> Result<BackupWitness, VcsError> {
    let Intent::RestoreBackup {
        keep_first, kept, ..
    } = &marker.intent
    else {
        unreachable!("a restore's marker");
    };
    Ok(BackupWitness::written(
        StoreId::of(at.common_dir)?,
        GitVcs::backup_named(keep_first, kept.clone()),
    ))
}

/// `recover(Resolve)` of an interrupted restore: the same restore again,
/// from the marker.
pub(super) fn resolve(
    at: At<'_>,
    bracket: Bracket,
    marker: &Marker,
) -> Result<Recovered, VcsError> {
    let kept = kept_witness(at, marker)?;
    steps(at, bracket, marker)?;
    Ok(Recovered::Finished {
        view: at.view()?,
        effect: Effect::Many(Vec::new()),
        outcome: None,
        kept: vec![kept],
    })
}

fn restored(
    at: At<'_>,
    seen: &CheckoutView,
    out: Wrote,
    kept: BackupWitness,
) -> Result<RestoredBackup, VcsError> {
    let view = at.view()?;
    let mut effects = vec![
        Effect::Backup {
            entry: kept.backup().clone(),
            kept: true,
        },
        effect_between(at.dir, seen, &view),
    ];
    let mut taken_back = None;
    if let Some((was, renamed)) = &out.renamed {
        let tip = backup_commit(at.dir, renamed)?;
        effects.push(Effect::Backup {
            entry: GitVcs::backup_named(was.as_str(), tip.clone()),
            kept: false,
        });
        let entry = GitVcs::backup_named(renamed.as_str(), tip);
        effects.push(Effect::Backup {
            entry: entry.clone(),
            kept: true,
        });
        taken_back = Some(entry.name);
    }
    Ok(RestoredBackup {
        view,
        effect: Effect::Many(effects),
        wrote: out.wrote.into_iter().collect(),
        left: out.left.into_iter().collect(),
        kept,
        taken_back,
    })
}

pub(super) fn restore_backup(
    at: At<'_>,
    seen: &CheckoutView,
    name: &BackupName,
    what: BackupRestore,
) -> Result<RestoredBackup, VcsError> {
    let dir = at.dir;
    if let Some(interrupted) = seen
        .interrupted
        .as_ref()
        .filter(|i| i.operation == Operation::RestoreBackup)
    {
        if interrupted.restoring.as_ref() != Some(name) {
            return Err(refused(dir, Why::Interrupted, Some(seen.clone())));
        }
        let Some((bracket, marker)) =
            Bracket::take_over(dir, at.private_dir, crate::vcs::RecoverHow::Resolve)?
        else {
            return Err(refused(dir, Why::Moved, Some(at.view()?)));
        };
        let kept = kept_witness(at, &marker)?;
        let out = steps(at, bracket, &marker)?;
        return restored(at, seen, out, kept);
    }
    if seen.stopped.as_ref().is_some_and(|s| s.hold.is_none()) {
        return Err(refused(dir, Why::Stopped, Some(seen.clone())));
    }
    let commit = backup_commit(dir, name)?;
    let held = whole_state::read(dir, &commit)?;
    let whole = matches!(what, BackupRestore::Whole);
    if whole && held.files_at.is_none() {
        return Err(refused(dir, Why::Unsupported, None));
    }
    let walks_away_from_a_carry = whole
        && seen
            .interrupted
            .as_ref()
            .is_some_and(|i| i.operation == Operation::Carry);
    let (mut bracket, now_view) = if walks_away_from_a_carry {
        let Some((bracket, marker)) =
            Bracket::take_over(dir, at.private_dir, crate::vcs::RecoverHow::Abandon)?
        else {
            return Err(refused(dir, Why::Moved, Some(at.view()?)));
        };
        let ours = matches!(&marker.intent, Intent::Carry(c) if c.backup.name == name.as_str());
        let now = at.view()?;
        if !ours {
            drop(bracket);
            return Err(refused(dir, Why::Interrupted, Some(now)));
        }
        (bracket, now)
    } else {
        Bracket::open(
            dir,
            at.private_dir,
            seen,
            || at.view(),
            |seen, now| seen.on == now.on,
        )?
    };
    if now_view.stopped.as_ref().is_some_and(|s| s.hold.is_some()) && whole {
        let over_a_set_back = checkout_record::read(at.private_dir)?
            .is_some_and(|r| matches!(r.stop, Some(StoredHold::SetBack { .. })));
        if !over_a_set_back {
            return Err(bracket.refuse(Why::Stopped, now_view));
        }
    }
    let snap = whole_state::snapshot(dir, &[])?;
    let now = state_of_snapshot(dir, &snap)?;
    let b = state_of_held(dir, &held)?;
    let base = base_files(dir, &held)?;
    let mut named = &[][..];
    if let BackupRestore::Paths {
        paths: Some(paths),
        typed_in,
        ..
    } = &what
    {
        let stands = now.files.keys().chain(now.recs.keys()).cloned();
        let known = known_paths(&b, &base).into_iter().chain(stands).collect();
        refuse_unknown(name, (paths, typed_in.as_deref()), &known)?;
        named = paths;
    }
    let t = target(dir, &what, &held, &b, &base, &now)?;
    let taken_back = takes_back_every_edit(dir, name, &what, &b, &base, &t)?;
    let unresolved = conflicted_refused(&what, &now, &t);
    if !unresolved.is_empty() {
        return Err(bracket.refuse(Why::EditsHeld(unresolved), now_view));
    }
    let files_at = now_view.on.commit().cloned();
    let t_trees = {
        let scratch = Scratch::take(dir)?;
        snapshot_of(dir, &scratch, &t)?
    };
    let t_commit = whole_state::commit(
        dir,
        files_at.as_ref(),
        &t_trees,
        whole_state::Beside::Nothing,
    )?
    .commit;
    let writes_files =
        !matches!(&what, BackupRestore::Paths { version, .. } if *version != Version::Working);
    out_of_its_way(dir, &now, &t, if writes_files { named } else { &[] })?;
    let mut covered = match writes_files {
        true => covered_by_repositories(dir, &now, &t),
        false => Vec::new(),
    };
    covered.retain(|path| named.is_empty() || named.iter().any(|name| name.covers(path)));
    let source = match now_view.on.branch() {
        Some(b) => BackupSource::Branch(b.clone()),
        None => BackupSource::DetachedHead,
    };
    let (kf, kf_kept) = whole_state::keep_whole_state(
        dir,
        &source,
        Some(RestorePointMark::KeptBeforeRestore),
        files_at.as_ref(),
        &snap,
        whole_state::Beside::RestoreTarget(&t_commit),
    )?;
    crate::test_pause::point("restorebackup-kept");
    let kept = BackupWitness::written(StoreId::of(at.common_dir)?, kf.clone());
    let end = match (&what, &held.files_at) {
        (BackupRestore::Whole, Some(detach_at)) => Some(WholeEnd {
            detach_at: detach_at.clone(),
            set_back: match GitVcs::backup_named(name.as_str(), commit.clone()).source {
                BackupSource::Branch(b) => Some(b),
                BackupSource::DetachedHead => None,
            },
        }),
        _ => None,
    };
    let marker = Marker::new(
        Operation::RestoreBackup,
        None,
        Standpoint::of(&now_view),
        Intent::RestoreBackup {
            backup: super::backup::BackupRef {
                name: name.as_str().to_owned(),
                commit: commit.as_str().to_owned(),
            },
            keep_first: kf.name.as_str().to_owned(),
            kept: kf_kept.commit,
            target: t_commit,
            whole: end,
            taken_back: taken_back.map(|n| n.as_str().to_owned()),
        },
    );
    bracket.mark(marker.clone())?;
    crate::test_pause::point("restorebackup-marked");
    let mut out = steps(at, bracket, &marker)?;
    let covered = covered.into_iter().map(|p| (p, LeftWhy::RepositoryThere));
    out.left.extend(covered);
    restored(at, seen, out, kept)
}

/// What a restore of `what` brings where the checkout is as `seen`: what stands is
/// put into the store, and nothing leads to it yet.
pub(super) fn to_restore(
    dir: &Path,
    seen: &CheckoutView,
    (name, tip): (&BackupName, &CommitId),
    what: &BackupRestore,
) -> Result<ToRestore, VcsError> {
    let held = whole_state::read(dir, tip)?;
    let standing = whole_state::snapshot(dir, &[])?;
    let now = state_of_snapshot(dir, &standing)?;
    let b = state_of_held(dir, &held)?;
    let base = base_files(dir, &held)?;
    if let BackupRestore::Paths {
        paths: Some(paths),
        typed_in,
        ..
    } = what
    {
        let stands = now.files.keys().chain(now.recs.keys()).cloned();
        let known = known_paths(&b, &base).into_iter().chain(stands).collect();
        refuse_unknown(name, (paths, typed_in.as_deref()), &known)?;
    }
    let comes = target(dir, what, &held, &b, &base, &now)?;
    let unresolved = conflicted_refused(what, &now, &comes);
    if !unresolved.is_empty() {
        return Err(refused(dir, Why::EditsHeld(unresolved), None));
    }
    let renamed = takes_back_every_edit(dir, name, what, &b, &base, &comes)?;
    let mut changed = differing(&now.files, &comes.files);
    changed.extend(differing(&now.recs, &comes.recs));
    let paths = changed.into_iter().map(|path| {
        let ends = [stands_at(dir, &now, &path)?, stands_at(dir, &comes, &path)?];
        Ok((TreePath::of_text(&path), ends))
    });
    let paths: BTreeMap<_, _> = paths.collect::<Result<_, VcsError>>()?;
    let kept = match paths.is_empty() {
        true => None,
        false => {
            let files_at = files_at(seen);
            let beside = whole_state::Beside::Nothing;
            let kept = whole_state::commit(dir, files_at.as_ref(), &standing, beside)?.commit;
            let mark = Some(RestorePointMark::KeptBeforeRestore);
            let (name, _) = GitVcs::name_for(dir, &source_of(seen), &kept.clone().into(), mark)?;
            Some((name, kept))
        }
    };
    Ok(ToRestore {
        paths,
        kept,
        renamed,
    })
}

fn stands_at(dir: &Path, state: &State, path: &str) -> Result<Stands, VcsError> {
    let tracked = |(mode, id): &Blob| Tracked {
        mode: mode.clone(),
        id: id.clone(),
    };
    let index = match state.recs.get(path) {
        None => None,
        Some(Rec::Entry(blob)) => Some(tracked(blob)),
        Some(Rec::IntentToAdd(_) | Rec::Stages(_)) => {
            return Err(refused(dir, Why::Unsupported, None))
        }
    };
    let file = state.files.get(path).map(tracked).map(OnDisk::Recorded);
    Ok(Stands { index, file })
}

/// The restore points a marker's intent names.
fn named_by_intent(intent: &Intent) -> Vec<BackupRef> {
    match intent {
        Intent::SetAside { backup, .. } => vec![backup.clone()],
        Intent::Restore { kept, .. } => kept.iter().map(|k| k.backup.clone()).collect(),
        Intent::RestoreBackup {
            backup,
            keep_first,
            kept,
            taken_back,
            ..
        } => std::iter::once(backup.clone())
            .chain(taken_back.iter().map(|name| BackupRef {
                name: name.clone(),
                commit: backup.commit.clone(),
            }))
            .chain(std::iter::once(BackupRef {
                name: keep_first.clone(),
                commit: kept.as_str().to_owned(),
            }))
            .collect(),
        Intent::Carry(carry) => std::iter::once(carry.backup.clone())
            .chain(carry.finish_backup.clone())
            .collect(),
        Intent::BringUp { .. }
        | Intent::Advance { .. }
        | Intent::Switch { .. }
        | Intent::Detach { .. }
        | Intent::Commit { .. }
        | Intent::Replay { .. }
        | Intent::Merge { .. }
        | Intent::Copy { .. }
        | Intent::Resume { .. }
        | Intent::CreateCheckout { .. }
        | Intent::RemoveCheckout { .. } => Vec::new(),
    }
}

/// The restore points a checkout record names.
fn named_by_record(body: &RecordBody) -> Vec<BackupRef> {
    match body {
        RecordBody::SetAside { backup, .. } | RecordBody::RestoredBackup { backup, .. } => {
            vec![backup.clone()]
        }
        RecordBody::Carry { carries, .. } => carries
            .iter()
            .flat_map(|c| std::iter::once(c.backup.clone()).chain(c.finish_backup.clone()))
            .collect(),
    }
}

/// The restore points the marker and checkout record in `private_dir` name whose
/// ref is gone while the commit it held is still in the store.
pub(super) fn unanchored(dir: &Path, private_dir: &Path) -> Result<Vec<BackupRef>, VcsError> {
    let mut named = Vec::new();
    let mut renaming = None;
    if let Ok(Some(marker)) = super::bracket::read_marker(private_dir) {
        named.extend(named_by_intent(&marker.intent));
        if let Intent::RestoreBackup {
            backup,
            taken_back: Some(renamed),
            ..
        } = &marker.intent
        {
            renaming = Some((backup.name.clone(), renamed.clone()));
        }
    }
    if let Some(record) = checkout_record::read(private_dir)? {
        named.extend(named_by_record(&record.body));
    }
    let stands = |name: &str| {
        GitVcs::ref_tip(
            dir,
            &format!("{}/{name}", super::RwvRef::Backup.namespace()),
        )
        .map(|tip| tip.is_some())
    };
    let mut gone: Vec<BackupRef> = Vec::new();
    for backup in named {
        if gone.contains(&backup) || stands(&backup.name)? {
            continue;
        }
        if let Some((from, to)) = &renaming {
            let made_only_by_the_rename = backup.name == *to;
            if made_only_by_the_rename || backup.name == *from && stands(to)? {
                continue;
            }
        }
        let commit = format!("{}^{{commit}}", backup.commit);
        if GitVcs::run(["cat-file", "-e", commit.as_str()], dir).is_ok() {
            gone.push(backup);
        }
    }
    Ok(gone)
}

/// Make the ref of each restore point [`unanchored`] finds again, at the commit
/// the marker or record names, only where no ref of that name stands.
pub(super) fn anchor(dir: &Path, private_dir: &Path) -> Result<Vec<crate::vcs::Backup>, VcsError> {
    let mut made = Vec::new();
    for backup in unanchored(dir, private_dir)? {
        let commit = CommitId::parse(&backup.commit).map_err(|_| {
            VcsError::unreadable(
                dir.to_path_buf(),
                format!(
                    "a restore point's recorded commit `{}` is no commit id",
                    backup.commit
                ),
            )
        })?;
        let refname = format!("{}/{}", super::RwvRef::Backup.namespace(), backup.name);
        GitVcs::run_trimmed(["update-ref", refname.as_str(), commit.as_str(), ""], dir)?;
        made.push(GitVcs::backup_named(&backup.name, commit));
    }
    Ok(made)
}

/// Whether the restore point `name` is the only home of a version rwv kept for the
/// operator. A carry's restore point is where its plan names a version kept only
/// there; a carry's finish restore point, which names no plan, holds what the
/// finish replaced.
fn sole_home(store: &Path, name: &BackupName) -> Result<bool, VcsError> {
    if super::backup::mark_of_name(name) != Some(RestorePointMark::Carry) {
        return Ok(sole_home_by_mark(super::backup::mark_of_name(name)));
    }
    let refname = format!("{}/{}", super::RwvRef::Backup.namespace(), name.as_str());
    let Some(tip) = GitVcs::ref_tip(store, &refname)? else {
        return Ok(false);
    };
    match whole_state::read(store, tip.id())?.plan {
        None => Ok(true),
        Some(plan) => Ok(super::carry_plan::read_plan(store, &plan)?
            .paths
            .iter()
            .any(|p| !p.kept_only_in_backup.is_empty())),
    }
}

/// Whether a restore point of `mark` is the only home of a version rwv kept for the
/// operator.
fn sole_home_by_mark(mark: Option<RestorePointMark>) -> bool {
    match mark {
        Some(RestorePointMark::SetAside | RestorePointMark::Carry) => true,
        Some(
            RestorePointMark::Rebased
            | RestorePointMark::Superseded
            | RestorePointMark::Aborted
            | RestorePointMark::AbortedWorkingCopy
            | RestorePointMark::KeptBeforeRestore
            | RestorePointMark::SetAsideTakenBack
            | RestorePointMark::Generated,
        )
        | None => false,
    }
}

/// Every checkout's working directory and private directory: the primary's
/// and each linked one's, read from the store's own registrations, so a
/// checkout whose directory is gone still counts while git registers it.
pub(super) fn checkouts(common_dir: &Path) -> Vec<(PathBuf, PathBuf)> {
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

pub(super) fn guard_backups(
    store: &Path,
    names: &[BackupName],
) -> Result<Vec<BackupGuard>, VcsError> {
    let common = super::topology::of(store)?.common_dir.clone();
    let mut held: Vec<(String, BackupHeld)> = Vec::new();
    for (dir, private) in checkouts(&common) {
        if let Some(marker) = super::bracket::read_marker(&private)? {
            for named in named_by_intent(&marker.intent) {
                held.push((
                    named.name,
                    BackupHeld {
                        by: dir.clone(),
                        state: HeldState::Interrupted(marker.operation),
                    },
                ));
            }
        }
        if let Some(record) = checkout_record::read(&private)? {
            if let Some(stop) = &record.stop {
                for named in named_by_record(&record.body) {
                    held.push((
                        named.name,
                        BackupHeld {
                            by: dir.clone(),
                            state: HeldState::Stopped(stop.hold()),
                        },
                    ));
                }
            }
        }
    }
    names
        .iter()
        .map(|name| {
            Ok(BackupGuard {
                name: name.clone(),
                held: held
                    .iter()
                    .find(|(n, _)| n == name.as_str())
                    .map(|(_, h)| h.clone()),
                sole_home: sole_home(store, name)?,
            })
        })
        .collect()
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
        return Err(VcsError::command_failed(
            vec!["drop_backup".to_owned()],
            store,
            format!(
                "the proof is about {}, not restore point {} of this store",
                proof.describe(),
                w.backup().name
            ),
        ));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::consent::DroppingKeptVersionsConsent;
    use crate::vcs::{BackupKept, RawRefName, Vcs};

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = super::super::git_command_in_test()
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn repo_with(mark: Option<RestorePointMark>) -> (tempfile::TempDir, BackupWitness) {
        let d = crate::tempdir().unwrap();
        let p = d.path();
        git(p, &["init", "-q", "-b", "main"]);
        std::fs::write(p.join("a"), "a\n").unwrap();
        git(p, &["add", "a"]);
        git(p, &["commit", "-qm", "base"]);
        let head = CommitId::parse(&git(p, &["rev-parse", "HEAD"])).unwrap();
        let backup = GitVcs::write_backup_ref(
            p,
            &BackupSource::Branch(RawRefName::new("main")),
            &head.into(),
            mark,
        )
        .unwrap();
        let w = BackupWitness::listed(GitVcs.open_store(p).unwrap().id().clone(), backup);
        (d, w)
    }

    /// Making `sole_home_by_mark` answer false for `SetAside` reddens the
    /// first assertion.
    #[test]
    fn a_set_aside_backup_drops_by_name_only_with_consent_and_never_by_prune() {
        let (d, w) = repo_with(Some(RestorePointMark::SetAside));
        let p = d.path();
        assert_eq!(
            DestroyProof::named_backup(&GitVcs, p, w.clone(), None)
                .unwrap()
                .unwrap_err(),
            BackupKept::SoleHome
        );
        assert_eq!(
            DestroyProof::redundant_backup(
                &GitVcs,
                p,
                &GitVcs::store_view(p).unwrap(),
                w.clone(),
                crate::vcs::RemoteTracking::Counted
            )
            .unwrap()
            .unwrap_err(),
            BackupKept::SoleHome
        );
        let proof = DestroyProof::named_backup(
            &GitVcs,
            p,
            w.clone(),
            Some(DroppingKeptVersionsConsent::granted()),
        )
        .unwrap()
        .unwrap();
        crate::vcs::destroy(&GitVcs, proof).unwrap();
        assert_eq!(git(p, &["for-each-ref", "refs/rwv/backup"]), "");
    }

    /// A marker naming the restore point refuses its drop, with a proof made before
    /// the marker stood, whatever the consent.
    ///
    /// Dropping the `guard_backups` re-check from `drop_backup` reddens the
    /// last assertion; making `named_by_intent` name nothing reddens the
    /// first.
    #[test]
    fn a_backup_a_marker_names_is_not_dropped_whatever_the_proof() {
        let (d, w) = repo_with(None);
        let p = d.path();
        let proof = DestroyProof::named_backup(
            &GitVcs,
            p,
            w.clone(),
            Some(DroppingKeptVersionsConsent::granted()),
        )
        .unwrap()
        .unwrap();
        let head = w.backup().tip.id().clone();
        let marker = Marker::new(
            Operation::RestoreBackup,
            None,
            Standpoint {
                on: Some(RawRefName::new("main")),
                tip: Some(head.clone()),
            },
            Intent::RestoreBackup {
                backup: BackupRef::of(w.backup()),
                keep_first: "main/none".to_owned(),
                kept: head.clone(),
                target: head,
                whole: None,
                taken_back: None,
            },
        );
        std::fs::write(
            p.join(".git").join("rwv-marker"),
            serde_json::to_vec(&marker).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            DestroyProof::named_backup(&GitVcs, p, w.clone(), None).unwrap(),
            Err(BackupKept::Held(_))
        ));
        let refused = GitVcs
            .open_store(p)
            .unwrap()
            .drop_backup(w.clone(), &proof)
            .unwrap_err();
        assert!(
            matches!(&refused, VcsError::Refused { refusal, .. } if matches!(refusal.why, Why::HeldBy(_))),
            "{refused:?}"
        );
    }

    /// A whole restore of a carry's restore point removes what the carry's plan
    /// wrote that the restore point does not hold.
    ///
    /// Making `created_by_plan` name nothing reddens this test.
    #[test]
    fn a_whole_restore_removes_what_a_carrys_plan_created() {
        let d = crate::tempdir().unwrap();
        let p = d.path();
        git(p, &["init", "-q", "-b", "main"]);
        git(p, &["config", "user.email", "t@t"]);
        git(p, &["config", "user.name", "t"]);
        std::fs::write(p.join("a"), "a\n").unwrap();
        git(p, &["add", "a"]);
        git(p, &["commit", "-qm", "base"]);
        let base = CommitId::parse(&git(p, &["rev-parse", "HEAD"])).unwrap();
        std::fs::write(p.join("a"), "edited\n").unwrap();
        let before = whole_state::snapshot(p, &[]).unwrap();
        std::fs::write(p.join("new"), "the branch added it\n").unwrap();
        git(p, &["add", "new"]);
        let carried = git(p, &["write-tree"]);
        let plan_tree = {
            let listing = format!("040000 tree {carried}\twork\n");
            let out = super::super::git_command_in_test()
                .args(["mktree"])
                .current_dir(p)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .and_then(|mut c| {
                    use std::io::Write;
                    c.stdin.take().unwrap().write_all(listing.as_bytes())?;
                    c.wait_with_output()
                })
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        let plan = CommitId::parse(&git(p, &["commit-tree", &plan_tree, "-m", "plan"])).unwrap();
        let (k, _) = whole_state::keep_whole_state(
            p,
            &BackupSource::Branch(RawRefName::new("main")),
            None,
            Some(&base),
            &before,
            whole_state::Beside::Plan(&plan),
        )
        .unwrap();
        let checkout = GitVcs.open(p).unwrap();
        checkout
            .restore_backup(&checkout.view().unwrap(), &k.name, BackupRestore::Whole)
            .unwrap();
        assert!(!p.join("new").exists());
        assert_eq!(git(p, &["ls-files", "new"]), "");
        assert_eq!(std::fs::read_to_string(p.join("a")).unwrap(), "edited\n");
    }

    #[test]
    fn a_point_that_names_a_repository_inside_by_its_commit_is_restored_beside_it() {
        let d = crate::tempdir().unwrap();
        let p = d.path();
        let nest = p.join("nest");
        std::fs::create_dir(&nest).unwrap();
        for at in [p, nest.as_path()] {
            git(at, &["init", "-q", "-b", "main"]);
            git(at, &["config", "user.email", "t@t"]);
            git(at, &["config", "user.name", "t"]);
            git(at, &["config", "core.autocrlf", "false"]);
        }
        std::fs::write(nest.join("z"), "mine\n").unwrap();
        git(&nest, &["add", "z"]);
        git(&nest, &["commit", "-qm", "mine"]);
        std::fs::write(p.join("a"), "a\n").unwrap();
        git(p, &["add", "a"]);
        git(p, &["commit", "-qm", "base"]);
        let head = CommitId::parse(&git(p, &["rev-parse", "HEAD"])).unwrap();
        std::fs::write(p.join("a"), "edited\n").unwrap();
        git(p, &["add", "nest"]);
        let holding_it = whole_state::snapshot(p, &[]).unwrap();
        let source = BackupSource::Branch(RawRefName::new("main"));
        let beside = whole_state::Beside::Nothing;
        let (k, _) =
            whole_state::keep_whole_state(p, &source, None, Some(&head), &holding_it, beside)
                .unwrap();
        git(p, &["reset", "-q", "--hard"]);
        assert!(nest.join("z").exists());

        let checkout = GitVcs.open(p).unwrap();
        checkout
            .restore_backup(&checkout.view().unwrap(), &k.name, BackupRestore::Whole)
            .unwrap();
        assert_eq!(std::fs::read_to_string(p.join("a")).unwrap(), "edited\n");
        assert_eq!(std::fs::read_to_string(nest.join("z")).unwrap(), "mine\n");
    }

    /// Where the checkout folds case, a path the carry's plan wrote whose
    /// name folds to one the restore point holds is that file spelled another way,
    /// so it is not named as created by the plan; where the checkout does not
    /// fold case it is another file, and it is.
    #[test]
    fn a_plan_path_folding_to_a_backup_path_is_not_created_where_the_checkout_folds_case() {
        for folds in [true, false] {
            let d = crate::tempdir().unwrap();
            let p = d.path();
            git(p, &["init", "-q", "-b", "main"]);
            git(p, &["config", "user.email", "t@t"]);
            git(p, &["config", "user.name", "t"]);
            git(p, &["config", "core.ignorecase", &folds.to_string()]);
            std::fs::write(p.join("A"), "the plan wrote it\n").unwrap();
            git(p, &["add", "A"]);
            let work = git(p, &["write-tree"]);
            let plan_tree = {
                let listing = format!("040000 tree {work}\twork\n");
                let out = super::super::git_command_in_test()
                    .args(["mktree"])
                    .current_dir(p)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .spawn()
                    .and_then(|mut c| {
                        use std::io::Write;
                        c.stdin.take().unwrap().write_all(listing.as_bytes())?;
                        c.wait_with_output()
                    })
                    .unwrap();
                String::from_utf8_lossy(&out.stdout).trim().to_owned()
            };
            let plan =
                CommitId::parse(&git(p, &["commit-tree", &plan_tree, "-m", "plan"])).unwrap();
            let held = whole_state::Held {
                files_at: None,
                working: String::new(),
                next_commit: String::new(),
                stages: [None, None, None],
                intent_to_add: None,
                plan: Some(plan),
                restore_target: None,
            };
            let backup = State {
                files: BTreeMap::from([("a".to_owned(), ("100644".to_owned(), "0".repeat(40)))]),
                recs: BTreeMap::new(),
            };

            let created = super::created_by_plan(p, &held, &backup).unwrap();

            assert_eq!(created.contains("A"), !folds, "folds: {folds}");
        }
    }
}
