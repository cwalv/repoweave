//! Reading and restoring a restore point in a git checkout, and the guards on
//! dropping one.
//!
//! A restore writes nothing here: it's worked out what stands at each path and what
//! is to, and the texts of both are in the store. A plan is made of that.

use super::backup::BackupRef;
use super::bracket::Intent;
use super::bring::At;
use super::checkout_record::{self, CheckoutRecord, RecordBody, StoredHold};
use super::kept_texts::passed_over;
use super::nested::{is_repository_folder, repository_in_the_way, writes_a_file};
use super::whole_state::{self, Snapshot};
use super::{GitVcs, GITLINK};
use crate::tree_path::TreePath;
use crate::vcs::{
    BackupGuard, BackupHeld, BackupHistoryEntry, BackupName, BackupPath, BackupRead, BackupReading,
    BackupRestore, BackupSource, BackupVersion, BackupWitness, CheckoutView, CommitId, Conflict,
    ConflictKind, DestroyProof, Differs, Edit, EditKind, Effect, Held, HeldState, HeldWhy, Hold,
    LeftWhy, NamedPath, NotCompared, OnDisk, Place, ReadsCheckouts, Refusal, RestorePointMark,
    Stands, StoreId, ToRestore, Tracked, VcsError, Version, WholeAt, Why,
};
use crate::whose::change::CheckoutAt;
use crate::workspace::quoted;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// A file or a next-commit entry: mode and object.
type Blob = (String, String);

type Files = BTreeMap<TreePath, Blob>;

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
    files: Files,
    recs: BTreeMap<TreePath, Rec>,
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
fn tree_entries(dir: &Path, tree: &str) -> Result<Files, VcsError> {
    let records = super::listed_fields(&["ls-tree", "-r", "-z", "--full-tree", tree], dir)?;
    let entry = |record: Vec<u8>| {
        let tab = record.iter().position(|b| *b == b'\t')?;
        let mut words = std::str::from_utf8(&record[..tab]).ok()?.split(' ');
        let (mode, _kind, id) = (words.next()?, words.next()?, words.next()?);
        let path = TreePath::of_bytes(&record[tab + 1..]);
        Some((path, (mode.to_owned(), id.to_owned())))
    };
    Ok(records.into_iter().filter_map(entry).collect())
}

fn state_of(
    dir: &Path,
    working: &str,
    next_commit: &str,
    stages: &[Option<String>; 3],
    intent_to_add: &Option<String>,
) -> Result<State, VcsError> {
    let files = tree_entries(dir, working)?;
    let mut recs: BTreeMap<TreePath, Rec> = tree_entries(dir, next_commit)?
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
fn base_files(dir: &Path, held: &whole_state::Held) -> Result<Files, VcsError> {
    match &held.files_at {
        Some(at) => tree_entries(dir, &format!("{}^{{tree}}", at.as_str())),
        None => Ok(BTreeMap::new()),
    }
}

/// The paths a restore point knows: those it holds, and those its base held and it
/// removed.
fn known_paths(b: &State, base: &Files) -> BTreeSet<TreePath> {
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
            let planned: BTreeSet<TreePath> = match &held.plan {
                Some(plan) => super::carry_plan::read_plan(dir, plan)?
                    .paths
                    .into_iter()
                    .map(|planned| TreePath::of_text(&planned.path))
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
                    path: path.to_string(),
                    differs,
                });
            }
            Ok(BackupReading::Paths(out))
        }
        BackupRead::Version { path, version } => {
            let path = TreePath::of_text(&path);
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
    base: &Files,
    now: &State,
) -> BTreeSet<TreePath> {
    let mut every: BTreeSet<TreePath> = match version {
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
        every.retain(|path| is_named(named, path));
        every.extend(files_among(named));
    }
    every
}

/// Refuse each of `named` that covers none of the `known` paths.
fn refuse_unknown(
    backup: &BackupName,
    (named, typed_in): (&[NamedPath], Option<&str>),
    known: &BTreeSet<TreePath>,
) -> Result<(), VcsError> {
    let is_known = |name: &NamedPath| known.iter().any(|path| name.covers(&path.to_lossy()));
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

fn is_named(named: &[NamedPath], path: &TreePath) -> bool {
    named.iter().any(|name| name.covers(&path.to_lossy()))
}

fn files_among(named: &[NamedPath]) -> impl Iterator<Item = TreePath> + '_ {
    let files = named.iter().filter_map(NamedPath::as_file);
    files.map(|path| TreePath::of_text(path))
}

fn put<V: Clone>(map: &mut BTreeMap<TreePath, V>, k: &TreePath, v: Option<&V>) {
    match v {
        Some(v) => {
            map.insert(k.clone(), v.clone());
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

type Merge = (Files, BTreeMap<TreePath, [Option<Blob>; 3]>);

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
            (TreePath::of_text(&p), s)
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
) -> Result<BTreeSet<TreePath>, VcsError> {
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
        .map(|p| p.to_lossy().to_lowercase())
        .collect();
    Ok(written
        .into_keys()
        .filter(|p| !b.files.contains_key(p) && !b.recs.contains_key(p))
        .filter(|p| !folds || !held_folded.contains(&p.to_lossy().to_lowercase()))
        .collect())
}

/// What the restore leaves standing: what stands, with each chosen path's
/// version replaced as `what` says.
fn target(
    dir: &Path,
    what: &BackupRestore,
    held: &whole_state::Held,
    [b, now]: [&State; 2],
    [base, tip]: [&Files; 2],
    standing: &Snapshot,
) -> Result<State, VcsError> {
    let mut t = now.clone();
    let (paths, version, merge) = match what {
        BackupRestore::Whole => {
            let known = known_paths(b, base);
            for p in &known {
                put(&mut t.files, p, b.files.get(p));
            }
            // As in a switch: what a commit brought since goes with it, unedited.
            t.files
                .retain(|p, is| known.contains(p) || tip.get(p) != Some(is));
            for p in created_by_plan(dir, held, b)? {
                t.files.remove(&p);
            }
            t.recs = b.recs.clone();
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
    let (stands, edits) = match version {
        Version::Working => (&standing.working, &held.working),
        Version::NextCommit => (&standing.next_commit, &held.next_commit),
    };
    let (files, stages) = merged(dir, from, stands, edits)?;
    for p in &chosen {
        if let Some(stages) = stages.get(p) {
            t.recs.insert(p.clone(), Rec::Stages(stages.clone()));
        }
        match version {
            Version::Working => put(&mut t.files, p, files.get(p)),
            Version::NextCommit if stages.contains_key(p) => {}
            Version::NextCommit => {
                let entry = files.get(p).cloned().map(Rec::Entry);
                put(&mut t.recs, p, entry.as_ref());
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
    base: &Files,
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
            path: p.to_string(),
            why: HeldWhy::Unresolved,
        })
        .collect()
}

fn differing<V: PartialEq>(
    a: &BTreeMap<TreePath, V>,
    b: &BTreeMap<TreePath, V>,
) -> BTreeSet<TreePath> {
    a.keys()
        .chain(b.keys())
        .filter(|p| a.get(*p) != b.get(*p))
        .cloned()
        .collect()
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
    written.extend(files_among(named).filter(|p| to.files.contains_key(p)));
    let mode = |at: &State, path: &TreePath| at.files.get(path).map(|(mode, _)| mode.clone());
    written.retain(|path| writes_a_file(mode(from, path).as_deref(), mode(to, path).as_deref()));
    let written = written.iter().filter_map(TreePath::as_text);
    match repository_in_the_way(dir, &written.map(str::to_owned).collect())? {
        Some(repository) => Err(repository.into()),
        None => Ok(()),
    }
}

/// Each file of `to` that `from` has alike, though a repository stands in its
/// place: a snapshot reads past it, to the file last committed there.
fn covered_by_repositories(dir: &Path, from: &State, to: &State) -> Vec<TreePath> {
    let alike = to.files.iter().filter(|(path, blob)| {
        blob.0 != GITLINK
            && from.files.get(*path) == Some(*blob)
            && path
                .on_disk()
                .is_ok_and(|path| is_repository_folder(&dir.join(path)))
    });
    alike.map(|(path, _)| path.clone()).collect()
}

/// Refuse a restore of `what` over a checkout that something else holds.
fn refuse_where_held(
    dir: &Path,
    seen: &CheckoutView,
    name: &BackupName,
    what: &BackupRestore,
) -> Result<(), VcsError> {
    let refuse = |why| Err(refused(dir, why, None));
    if let Some(busy) = &seen.busy {
        return refuse(Why::Busy(busy.by.clone()));
    }
    let is_whole = matches!(what, BackupRestore::Whole);
    if seen.interrupted.is_some() && !(is_whole && is_of_a_carry_that_kept(dir, name)?) {
        return refuse(Why::Interrupted);
    }
    match seen.stopped.as_ref().map(|stopped| &stopped.hold) {
        Some(None) => refuse(Why::Stopped),
        Some(Some(hold)) if is_whole && *hold != Hold::SetBack => refuse(Why::Stopped),
        _ => Ok(()),
    }
}

/// Whether what was cut short in the checkout is a carry that kept what stood as
/// `name`.
fn is_of_a_carry_that_kept(dir: &Path, name: &BackupName) -> Result<bool, VcsError> {
    let own = super::topology::of(dir)?;
    let marker = super::bracket::read_marker(&own.git_dir)?;
    let intent = marker.map(|marker| marker.intent);
    Ok(matches!(intent, Some(Intent::Carry(carry)) if carry.backup.name == name.as_str()))
}

fn is_free(dir: &Path, path: &TreePath) -> bool {
    let on_disk = path.on_disk();
    on_disk.is_ok_and(|path| dir.join(path).symlink_metadata().is_err())
}

/// Of the paths that `comes` has otherwise than `now`, those that a restore passes by.
/// Refuses where it could neither bring one nor pass it by.
fn passed_by(
    dir: &Path,
    seen: &CheckoutView,
    (name, what): (&BackupName, &BackupRestore),
    [now, comes]: [&State; 2],
) -> Result<BTreeMap<TreePath, LeftWhy>, VcsError> {
    let but_whole = match what {
        BackupRestore::Whole => "without --whole, ",
        BackupRestore::Paths { .. } => "",
    };
    let refuse = |path: &TreePath, why: &str| {
        Err(VcsError::Failed {
            what: format!("restore from {name}"),
            detail: format!("{path}: {why}; {but_whole}-- <paths> restores the others"),
            ran: false,
        })
    };
    let skipped = |edit: &&Edit| edit.kind == EditKind::NotCompared(NotCompared::Skipped);
    let skipped = seen.edits.iter().filter(skipped).map(|edit| &edit.path);
    let skipped: BTreeSet<&String> = skipped.collect();
    let mut left = BTreeMap::new();
    for path in changed_between(now, comes) {
        let files = [now, comes].map(|of| of.files.get(&path));
        let recs = [now, comes].map(|of| of.recs.get(&path));
        let noted = recs.into_iter().flatten().filter_map(|rec| match rec {
            Rec::Entry(blob) => Some(blob),
            Rec::IntentToAdd(_) | Rec::Stages(_) => None,
        });
        let is_submodule = |(mode, _): &Blob| mode == GITLINK;
        if files.into_iter().flatten().chain(noted).any(is_submodule) {
            if files.into_iter().flatten().any(|file| !is_submodule(file)) {
                let mut why =
                    "a submodule and a file change places there, and rwv can't restore that yet"
                        .to_owned();
                let is_noted = matches!(recs[0], Some(Rec::Entry(blob)) if is_submodule(blob));
                if is_noted && is_free(dir, &path) {
                    let at = quoted(Path::new(&path.to_lossy()));
                    let _ = write!(
                        why,
                        ". The folder is gone, and this takes its entry out of what is staged: \
                         `git -C {} rm --cached -- {at}`",
                        quoted(dir)
                    );
                }
                return refuse(&path, &why);
            }
            if recs[0] == recs[1] {
                left.insert(path, LeftWhy::Submodule);
            }
        } else if skipped.contains(&path.to_lossy()) {
            left.insert(path, LeftWhy::NotCompared);
        } else if recs
            .iter()
            .flatten()
            .any(|rec| matches!(rec, Rec::IntentToAdd(_)))
        {
            let why = "it's marked by git add -N, and rwv can't restore that yet";
            let takes_it_away = match recs[0] {
                Some(Rec::IntentToAdd(_)) => format!(
                    ". This takes the mark away and leaves the file: `git -C {} \
                     --literal-pathspecs rm --cached -- {}`",
                    quoted(dir),
                    quoted(Path::new(&path.to_lossy()))
                ),
                _ => String::new(),
            };
            return refuse(&path, &format!("{why}{takes_it_away}"));
        }
    }
    Ok(left)
}

/// Has what stands above or below a file that comes go: it's kept, as all that stands.
fn make_room(now: &State, comes: &mut State) {
    let is_new =
        |(path, (mode, _)): &(&TreePath, &Blob)| mode != GITLINK && !now.files.contains_key(*path);
    let new: BTreeSet<TreePath> = (comes.files.iter().filter(is_new))
        .map(|(path, _)| path.clone())
        .collect();
    let folders: BTreeSet<TreePath> = new.iter().flat_map(TreePath::above).collect();
    let is_in = |path: &TreePath| path.above().any(|folder| new.contains(&folder));
    let stays = |path: &TreePath| !folders.contains(path) && !is_in(path);
    comes.files.retain(|path, _| stays(path));
}

/// Has each file that `git add -N` marked, and that doesn't stand so, come without the
/// mark, for a plan has no word for it.
fn lose_marks(now: &State, comes: &mut State) -> BTreeSet<TreePath> {
    let is_marked = |path: &TreePath, rec: &Rec| {
        let stands =
            now.recs.get(path) == Some(rec) && now.files.get(path) == comes.files.get(path);
        matches!(rec, Rec::IntentToAdd(_)) && !stands
    };
    let marked = comes.recs.iter().filter(|(path, rec)| is_marked(path, rec));
    let mut marked: BTreeSet<TreePath> = marked.map(|(path, _)| path.clone()).collect();
    comes.recs.retain(|path, _| !marked.contains(path));
    marked.retain(|path| comes.files.contains_key(path));
    marked
}

fn marks_again(dir: &Path, marked: BTreeSet<TreePath>) -> Option<(BTreeSet<TreePath>, String)> {
    let named = marked
        .iter()
        .map(|path| quoted(Path::new(&path.to_lossy())));
    let named: Vec<String> = named.collect();
    let line = format!(
        "git -C {} --literal-pathspecs add -N -- {}",
        quoted(dir),
        named.join(" ")
    );
    (!marked.is_empty()).then_some((marked, line))
}

fn changed_between(from: &State, to: &State) -> BTreeSet<TreePath> {
    let mut changed = differing(&from.files, &to.files);
    changed.extend(differing(&from.recs, &to.recs));
    changed
}

/// What a restore of `what` brings where the checkout is as `seen`: what stands is
/// put into the store, and nothing leads to it yet.
pub(super) fn to_restore(
    dir: &Path,
    seen: &CheckoutView,
    (name, tip): (&BackupName, &CommitId),
    what: &BackupRestore,
) -> Result<ToRestore, VcsError> {
    refuse_where_held(dir, seen, name, what)?;
    let held = whole_state::read(dir, tip)?;
    let goes_to = match (what, &held.files_at) {
        (BackupRestore::Paths { .. }, _) => None,
        (BackupRestore::Whole, Some(at)) => Some(at),
        (BackupRestore::Whole, None) => return Err(refused(dir, Why::Unsupported, None)),
    };
    let b = state_of_held(dir, &held)?;
    let base = base_files(dir, &held)?;
    let committed = match (goes_to, seen.on.commit()) {
        (Some(_), Some(on)) => tree_entries(dir, on.as_str())?,
        _ => Files::new(),
    };
    let mut may_change = known_paths(&b, &base);
    may_change.extend(committed.keys().cloned());
    if let BackupRestore::Paths {
        paths: Some(named), ..
    } = what
    {
        may_change.retain(|path| is_named(named, path));
    }
    let [ignored, hidden] = passed_over(dir, &may_change)?;
    let asked = match what {
        BackupRestore::Paths {
            paths: Some(asked), ..
        } => &asked[..],
        _ => &[],
    };
    let writes_any_file = match what {
        BackupRestore::Paths { version, .. } => *version == Version::Working,
        BackupRestore::Whole => true,
    };
    let (unasked, kept): (Vec<_>, Vec<_>) = ignored
        .iter()
        .cloned()
        .partition(|path| writes_any_file && !is_named(asked, path) && b.files.contains_key(path));
    let standing = whole_state::snapshot_with(dir, &kept, &hidden)?;
    let mut now = state_of_snapshot(dir, &standing)?;
    let mut named = &[][..];
    let mut writes_files = true;
    if let BackupRestore::Paths {
        paths,
        typed_in,
        version,
        ..
    } = what
    {
        writes_files = *version == Version::Working;
        if let Some(paths) = paths {
            let stands = now.files.keys().chain(now.recs.keys()).cloned();
            let known = known_paths(&b, &base).into_iter().chain(stands).collect();
            refuse_unknown(name, (paths, typed_in.as_deref()), &known)?;
            named = paths;
        }
    }
    let mut comes = target(dir, what, &held, [&b, &now], [&base, &committed], &standing)?;
    let unasked: BTreeSet<TreePath> = unasked.into_iter().collect();
    let stands = crate::git::kept_texts().name_each(&CheckoutAt(dir.to_path_buf()), &unasked)?;
    let mut left_ignored = BTreeSet::new();
    for (path, stands) in stands {
        let Some(file) = stands.file else { continue };
        let text = file.text();
        let stands_as = (text.mode.clone(), text.id.clone());
        if comes.files.get(&path) != Some(&stands_as) {
            left_ignored.insert(path.clone());
        }
        comes.files.remove(&path);
    }
    // A point has no word of an ignored file, so it can't say that one is to go.
    for path in ignored.iter().filter(|path| !b.files.contains_key(path)) {
        put(&mut comes.files, path, now.files.get(path));
    }
    make_room(&now, &mut comes);
    let unmarked = match what {
        BackupRestore::Whole => lose_marks(&now, &mut comes),
        BackupRestore::Paths { .. } => BTreeSet::new(),
    };
    let unresolved = conflicted_refused(what, &now, &comes);
    if !unresolved.is_empty() {
        return Err(refused(dir, Why::EditsHeld(unresolved), None));
    }
    let changed = changed_between(&now, &comes);
    let left_out = GitVcs.left_out(&CheckoutAt(dir.to_path_buf()), &changed)?;
    for path in left_out.iter().filter(|path| is_free(dir, path)) {
        now.files.remove(path);
        let indexed = match comes.recs.get(path) {
            Some(Rec::Entry(blob)) => Some(blob) == comes.files.get(path),
            _ => false,
        };
        if indexed || !writes_files {
            comes.files.remove(path);
        }
    }
    out_of_its_way(dir, &now, &comes, if writes_files { named } else { &[] })?;
    let mut left = passed_by(dir, seen, (name, what), [&now, &comes])?;
    left.extend(
        left_ignored
            .into_iter()
            .map(|path| (path, LeftWhy::Ignored)),
    );
    let is_asked = !named.is_empty()
        || matches!(what, BackupRestore::Paths { .. })
            && super::backup::taken_back_name(name).is_some();
    let not_compared =
        |(path, why): (&TreePath, &LeftWhy)| (*why == LeftWhy::NotCompared).then(|| path.clone());
    if let Some(path) = left.iter().find_map(not_compared).filter(|_| is_asked) {
        return Err(refused(dir, Why::LeftOut { path }, None));
    }
    for path in left.keys() {
        put(&mut comes.files, path, now.files.get(path));
        put(&mut comes.recs, path, now.recs.get(path));
    }
    let renamed = match left.is_empty() {
        true => takes_back_every_edit(dir, name, what, &b, &base, &comes)?,
        false => None,
    };
    let mut paths = changed_between(&now, &comes);
    let changes = !paths.is_empty();
    if goes_to.is_some() {
        paths.extend(differing(&committed, &base));
        paths.retain(|path| !left.contains_key(path));
    }
    let ends = |path: TreePath| {
        let ends = [stands_at(dir, &now, &path)?, stands_at(dir, &comes, &path)?];
        Ok((path, ends))
    };
    let paths = paths
        .into_iter()
        .map(ends)
        .collect::<Result<_, VcsError>>()?;
    let moves = goes_to.is_some_and(|at| seen.on.commit() != Some(at));
    let kept = match changes || moves {
        false => None,
        true => {
            let files_at = files_at(seen);
            let beside = whole_state::Beside::Nothing;
            let kept = whole_state::commit(dir, files_at.as_ref(), &standing, beside)?.commit;
            let mark = Some(RestorePointMark::KeptBeforeRestore);
            let (name, _) = GitVcs::name_for(dir, &source_of(seen), &kept.clone().into(), mark)?;
            Some((name, kept))
        }
    };
    if writes_files {
        let covered = covered_by_repositories(dir, &now, &comes).into_iter();
        let covered = covered.filter(|path| named.is_empty() || is_named(named, path));
        left.extend(covered.map(|path| (path, LeftWhy::RepositoryThere)));
    }
    Ok(ToRestore {
        paths,
        kept,
        renamed,
        left,
        unmarked: marks_again(dir, unmarked),
        whole: goes_to.map(|at| WholeAt {
            commit: at.clone(),
            record: set_back(name, tip, at),
        }),
    })
}

/// The record of a checkout that a restore set back to `at`, off the branch that the
/// restore point was taken on, if it was on one.
fn set_back(name: &BackupName, tip: &CommitId, at: &CommitId) -> Option<Vec<u8>> {
    let BackupSource::Branch(branch) = GitVcs::backup_named(name.as_str(), tip.clone()).source
    else {
        return None;
    };
    let record = CheckoutRecord {
        id: checkout_record::fresh_id(),
        stop: Some(StoredHold::SetBack {
            branch: branch.clone(),
        }),
        body: RecordBody::RestoredBackup {
            backup: BackupRef {
                name: name.as_str().to_owned(),
                commit: tip.as_str().to_owned(),
            },
            at: at.clone(),
            branch,
        },
    };
    Some(serde_json::to_vec(&record).expect("a record serializes"))
}

fn stands_at(dir: &Path, state: &State, path: &TreePath) -> Result<Place, VcsError> {
    let tracked = |(mode, id): &Blob| Tracked {
        mode: mode.clone(),
        id: id.clone(),
    };
    let file = state.files.get(path).filter(|(mode, _)| mode != GITLINK);
    let file = file.map(tracked);
    let index = match state.recs.get(path) {
        None => None,
        Some(Rec::Entry(blob)) => Some(tracked(blob)),
        Some(Rec::Stages(stages)) => {
            let stages = stages.each_ref().map(|of| of.as_ref().map(tracked));
            return Ok(Place::InConflict { file, stages });
        }
        Some(Rec::IntentToAdd(_)) => return Err(refused(dir, Why::Unsupported, None)),
    };
    let file = file.map(OnDisk::Recorded);
    Ok(Place::Named(Stands { index, file }))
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
            ..
        } => vec![
            backup.clone(),
            BackupRef {
                name: keep_first.clone(),
                commit: kept.as_str().to_owned(),
            },
        ],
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
    if let Ok(Some(marker)) = super::bracket::read_marker(private_dir) {
        named.extend(named_by_intent(&marker.intent));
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
    use super::super::bracket::{Marker, Standpoint};
    use super::*;
    use crate::cli::consent::DroppingKeptVersionsConsent;
    use crate::vcs::{BackupKept, Operation, RawRefName, Vcs};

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
                target: head.as_str().into(),
                whole: serde_json::Value::Null,
                taken_back: serde_json::Value::Null,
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

    fn whole_of(dir: &Path, point: &crate::vcs::Backup) -> ToRestore {
        let seen = GitVcs.open(dir).unwrap().view().unwrap();
        let point = (&point.name, point.tip.id());
        to_restore(dir, &seen, point, &BackupRestore::Whole).unwrap()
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
        let comes = whole_of(p, &k).paths;
        let [_, new] = &comes[&TreePath::of_text("new")];
        assert_eq!(new, &Place::Named(Stands::alike(None)));
        assert!(!comes.contains_key(&TreePath::of_text("a")));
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

        let restores = whole_of(p, &k);
        let paths: Vec<&TreePath> = restores.paths.keys().collect();
        assert_eq!(paths, [&TreePath::of_text("a"), &TreePath::of_text("nest")]);
        assert_eq!(restores.left, BTreeMap::new());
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
            };
            let backup = State {
                files: Files::from([("a".into(), ("100644".to_owned(), "0".repeat(40)))]),
                recs: BTreeMap::new(),
            };

            let created = super::created_by_plan(p, &held, &backup).unwrap();

            assert_eq!(
                created.contains(&TreePath::of_text("A")),
                !folds,
                "folds: {folds}"
            );
        }
    }
}
