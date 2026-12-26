//! A checkout's whole state: kept as the commit the git backend keeps one
//! as, so that either reads the other's, and written back path by path, each
//! only where it still stands as it was read.

use crate::git::shared::restore_backup::{classify, differing, Blob, Rec, State, Wrote};
use crate::git::shared::whole_state::{
    INTENT_TO_ADD, NEXT_COMMIT, RESTORE_TARGET, STAGE, UNBORN, WHOLE_STATE,
};
use crate::git::shared::{mark_of_name, BackupRef, RwvRef};
use crate::jj::change::Shown;
use crate::jj::present::filters::is_file;
use crate::jj::present::filters::Converter;
use crate::jj::present::names::Names;
use crate::jj::present::{config, index, modes, sparse, status};
use crate::jj::{commit_id, failed, gix_at, oid, records, OrFailed};
use crate::vcs::{
    BackupName, BackupSource, BackupWitness, CommitId, EditKind, Effect, Held, HeldWhy, LeftWhy,
    RestorePointMark, StoreId, VcsError,
};
use gix::index::entry::Mode;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Debug)]
pub(in crate::jj) struct Whole {
    pub(in crate::jj) files_at: Option<CommitId>,
    pub(in crate::jj) state: State,
    pub(super) plan: Option<CommitId>,
}

/// What a whole state keeps beside the checkout's own.
#[derive(Clone, Copy)]
pub(in crate::jj) enum Beside<'a> {
    Nothing,
    Plan(&'a CommitId),
    RestoreTarget(&'a CommitId),
}

pub(in crate::jj) fn blob((mode, id): (Mode, gix::ObjectId)) -> Blob {
    (format!("{:06o}", mode.bits()), id.to_hex().to_string())
}

pub(super) fn entry((mode, id): &Blob) -> Result<(Mode, gix::ObjectId), VcsError> {
    let mode = u32::from_str_radix(mode, 8).or_failed("read a kept mode")?;
    let id = gix::ObjectId::from_hex(id.as_bytes()).or_failed("read a kept file's id")?;
    Ok((Mode::from_bits_retain(mode), id))
}

pub(in crate::jj) fn blobs(entries: index::Entries) -> BTreeMap<String, Blob> {
    entries.into_iter().map(|(p, e)| (p, blob(e))).collect()
}

pub(super) fn tree_of<'a>(
    repo: &gix::Repository,
    files: impl IntoIterator<Item = (&'a String, &'a Blob)>,
) -> Result<gix::ObjectId, VcsError> {
    let entries = files
        .into_iter()
        .map(|(path, blob)| Ok((path.clone(), entry(blob)?)))
        .collect::<Result<index::Entries, VcsError>>()?;
    index::write_tree(repo, &entries)
}

/// What the next commit holds, less what is conflicted or only intended for
/// adding.
pub(super) fn next_commit(state: &State) -> impl Iterator<Item = (&String, &Blob)> {
    state.recs.iter().filter_map(|(path, rec)| match rec {
        Rec::Entry(blob) => Some((path, blob)),
        Rec::IntentToAdd(_) | Rec::Stages(_) => None,
    })
}

/// The files and the index as they stand. A file git does not compare reads
/// as its entry does, as git reads it.
pub(in crate::jj) fn now(repo: &gix::Repository) -> Result<State, VcsError> {
    let held = index::open(repo)?;
    let mut files = index::staged(&held);
    let mut stand = index::Files::of(repo, &held)?;
    for edit in status::edits(repo, None, false)? {
        if !edit.file || matches!(edit.kind, EditKind::NotCompared(_)) {
            continue;
        }
        match stand.stored(&edit.path)? {
            Some(entry) => files.insert(edit.path, entry),
            None => files.remove(&edit.path),
        };
    }
    let mut recs: BTreeMap<String, Rec> = blobs(index::staged(&held))
        .into_iter()
        .map(|(path, blob)| (path, Rec::Entry(blob)))
        .collect();
    for (path, entry) in index::intended(&held) {
        recs.insert(path, Rec::IntentToAdd(blob(entry)));
    }
    for (path, stages) in index::unmerged(&held) {
        recs.insert(path, Rec::Stages(stages.map(|stage| stage.map(blob))));
    }
    Ok(State {
        files: blobs(files),
        recs,
    })
}

/// A commit of rwv's own, made by whoever commits here, or by rwv where
/// nobody is named; `seconds` dates it where the clock must not.
pub(super) fn commit_object(
    repo: &gix::Repository,
    tree: gix::ObjectId,
    parents: &[CommitId],
    message: &str,
    seconds: Option<i64>,
) -> Result<CommitId, VcsError> {
    let who = config::signature(repo);
    let by = gix::actor::Signature {
        name: who.name.as_str().into(),
        email: who.email.as_str().into(),
        time: gix::date::Time {
            seconds: seconds.unwrap_or(who.seconds),
            offset: match seconds {
                Some(_) => 0,
                None => who.offset_minutes * 60,
            },
        },
    };
    let made = repo
        .write_object(gix::objs::Commit {
            tree,
            parents: parents.iter().map(oid).collect(),
            author: by.clone(),
            committer: by,
            encoding: None,
            message: format!("{}\n", message.trim_end()).into(),
            extra_headers: Vec::new(),
        })
        .or_failed("keep a checkout's state")?;
    Ok(commit_id(made.detach()))
}

/// `state` as a commit no ref names, its files standing on `files_at`.
pub(in crate::jj) fn commit(
    repo: &gix::Repository,
    files_at: Option<&CommitId>,
    state: &State,
    beside: Beside<'_>,
) -> Result<CommitId, VcsError> {
    let mut parts = Vec::new();
    let stages = (0..3).map(|n| {
        let of: Vec<_> = state
            .recs
            .iter()
            .filter_map(|(path, rec)| match rec {
                Rec::Stages(stages) => stages[n].as_ref().map(|blob| (path, blob)),
                Rec::Entry(_) | Rec::IntentToAdd(_) => None,
            })
            .collect();
        (STAGE[n], of)
    });
    let intended = state.recs.iter().filter_map(|(path, rec)| match rec {
        Rec::IntentToAdd(blob) => Some((path, blob)),
        Rec::Entry(_) | Rec::Stages(_) => None,
    });
    for (label, held) in stages.chain([(INTENT_TO_ADD, intended.collect())]) {
        if !held.is_empty() {
            parts.push(commit_object(repo, tree_of(repo, held)?, &[], label, None)?);
        }
    }
    let record = tree_of(repo, next_commit(state))?;
    let record = commit_object(repo, record, &parts, NEXT_COMMIT, None)?;
    let mut parents: Vec<CommitId> = files_at.into_iter().cloned().collect();
    parents.push(record);
    let mut message = WHOLE_STATE.to_owned();
    if files_at.is_none() {
        message.push_str(&format!("\n\n{UNBORN}"));
    }
    match beside {
        Beside::Nothing => {}
        Beside::Plan(plan) => parents.push(plan.clone()),
        Beside::RestoreTarget(target) => {
            let gap = if files_at.is_none() { "\n" } else { "\n\n" };
            message.push_str(&format!("{gap}{RESTORE_TARGET}{target}"));
            parents.push(target.clone());
        }
    }
    let working = tree_of(repo, &state.files)?;
    commit_object(repo, working, &parents, &message, None)
}

struct Raw {
    tree: gix::ObjectId,
    parents: Vec<CommitId>,
    message: String,
}

fn raw(repo: &gix::Repository, id: &CommitId) -> Result<Raw, VcsError> {
    let commit = repo
        .find_commit(oid(id))
        .or_failed("read a restore point")?;
    Ok(Raw {
        tree: commit.tree_id().or_failed("read a restore point")?.detach(),
        parents: commit
            .parent_ids()
            .map(|id| commit_id(id.detach()))
            .collect(),
        message: commit
            .message_raw()
            .or_failed("read a restore point")?
            .to_string(),
    })
}

/// What the restore point at `id` holds. A plain commit, a tip kept before a
/// rewrite, holds its tree as both versions.
pub(in crate::jj) fn read(repo: &gix::Repository, id: &CommitId) -> Result<Whole, VcsError> {
    let kept = raw(repo, id)?;
    let files = blobs(index::entries_of_tree(repo, kept.tree)?);
    let entries = |files: BTreeMap<String, Blob>| {
        files
            .into_iter()
            .map(|(path, blob)| (path, Rec::Entry(blob)))
            .collect::<BTreeMap<_, _>>()
    };
    let says = |line: &str| kept.message.lines().any(|l| l == line);
    if !says(WHOLE_STATE) {
        return Ok(Whole {
            files_at: kept.parents.first().cloned(),
            state: State {
                recs: entries(files.clone()),
                files,
            },
            plan: None,
        });
    }
    let mut parents = kept.parents.iter();
    let files_at = match says(UNBORN) {
        true => None,
        false => parents.next().cloned(),
    };
    let record = parents
        .next()
        .ok_or_else(|| failed("read a restore point", "it names no next-commit record"))?;
    let beside = parents.next().cloned();
    let named_target = kept.message.lines().any(|l| l.starts_with(RESTORE_TARGET));
    let record = raw(repo, record)?;
    let mut recs = entries(blobs(index::entries_of_tree(repo, record.tree)?));
    for part in &record.parents {
        let part = raw(repo, part)?;
        let label = part.message.trim_end();
        let held = blobs(index::entries_of_tree(repo, part.tree)?);
        let stage = STAGE.iter().position(|s| *s == label);
        for (path, blob) in held {
            match stage {
                None if label == INTENT_TO_ADD => {
                    recs.insert(path, Rec::IntentToAdd(blob));
                }
                None => {}
                Some(n) => {
                    let rec = recs.entry(path).or_insert(Rec::Stages([None, None, None]));
                    if !matches!(rec, Rec::Stages(_)) {
                        *rec = Rec::Stages([None, None, None]);
                    }
                    if let Rec::Stages(stages) = rec {
                        stages[n] = Some(blob);
                    }
                }
            }
        }
    }
    Ok(Whole {
        files_at,
        state: State { files, recs },
        plan: beside.filter(|_| !named_target),
    })
}

/// A file marked assume-unchanged is read from disk, where an edit may stand
/// that nothing else compares; one marked skip-worktree stays as indexed.
fn read_assumed_from_disk(repo: &gix::Repository, state: &mut State) -> Result<(), VcsError> {
    let held = index::open(repo)?;
    let mut files = index::Files::of(repo, &held)?;
    for entry in held.entries() {
        if entry.flags.contains(gix::index::entry::Flags::ASSUME_VALID)
            && !entry
                .flags
                .contains(gix::index::entry::Flags::SKIP_WORKTREE)
        {
            let path = entry.path(&held).to_string();
            if let Some(stored) = files.stored(&path)? {
                state.files.insert(path, blob(stored));
            }
        }
    }
    Ok(())
}

/// Keep `state` as a restore point of `source`, or name the one a call cut
/// short already kept of it.
pub(super) fn keep(
    (id, repo): (&StoreId, &gix::Repository),
    source: &BackupSource,
    mark: Option<RestorePointMark>,
    files_at: Option<&CommitId>,
    state: &State,
    beside: Beside<'_>,
) -> Result<(BackupWitness, Effect), VcsError> {
    let mut state = state.clone();
    if mark == Some(RestorePointMark::AbortedWorkingCopy) {
        read_assumed_from_disk(repo, &mut state)?;
    }
    let state = &state;
    let plan = match beside {
        Beside::Plan(plan) => Some(plan),
        Beside::Nothing | Beside::RestoreTarget(_) => None,
    };
    if matches!(
        mark,
        Some(RestorePointMark::SetAside | RestorePointMark::Carry)
    ) {
        for (name, tip) in records::backups(repo, source)? {
            if mark_of_name(&name) != mark {
                continue;
            }
            let held = read(repo, &tip)?;
            if held.files_at.as_ref() == files_at
                && held.plan.as_ref() == plan
                && held.state == *state
            {
                return Ok(records::kept(id, name.as_str(), tip));
            }
        }
    }
    let tip = commit(repo, files_at, state, beside)?;
    records::keep(id, repo.common_dir(), source, &tip, mark)
}

pub(super) fn backup_tip(repo: &gix::Repository, name: &BackupName) -> Result<CommitId, VcsError> {
    let at = format!("{}{name}", RwvRef::Backup.prefix());
    crate::jj::present::head::tip(repo, &at)?.ok_or_else(|| {
        failed(
            format!("read restore point {name}"),
            "the store holds no such restore point",
        )
    })
}

/// The files `to` holds otherwise than `from` that cannot be written: a link
/// or a file that stays stands where one of their directories would be.
pub(super) fn in_the_way(dir: &Path, from: &State, to: &State) -> Vec<Held> {
    let names = Names::new(dir, from.files.keys());
    let goes = |at: &str| {
        let owner = names.owner(at);
        owner.is_some_and(|owner| !to.files.contains_key(owner))
    };
    differing(&from.files, &to.files)
        .into_iter()
        .filter(|path| to.files.contains_key(path))
        .filter(|path| index::cut_off_by(dir, path).is_some_and(|at| !goes(at)))
        .map(|path| Held {
            path,
            why: HeldWhy::InTheWay,
        })
        .collect()
}

/// Refuse to bring the files from `from` to `to` where one would be written
/// otherwise than git writes it.
pub(super) fn refuse_unhonored(
    repo: &gix::Repository,
    from: &State,
    to: &State,
) -> Result<(), VcsError> {
    let entries = |state: &State| -> Result<index::Entries, VcsError> {
        let files = state.files.iter();
        files
            .map(|(path, blob)| Ok((path.clone(), entry(blob)?)))
            .collect()
    };
    let to_write = differing(&from.files, &to.files);
    let mut converter = Converter::of_files(repo, &entries(from)?, &entries(to)?)?;
    for path in to_write.iter().filter(|path| to.files.contains_key(*path)) {
        converter.refuse_unhonored(path, entry(&to.files[path])?)?;
    }
    Ok(())
}

pub(super) fn named(kept: &BackupWitness) -> BackupRef {
    BackupRef::of(kept.backup())
}

/// All the index holds of a path of which a whole state says `rec`.
pub(in crate::jj) fn versions(rec: Option<&Rec>) -> Result<index::Versions, VcsError> {
    Ok(match rec {
        None => index::Versions::None,
        Some(Rec::Entry(blob)) => index::Versions::Merged(entry(blob)?),
        Some(Rec::IntentToAdd(blob)) => index::Versions::Intended(entry(blob)?),
        Some(Rec::Stages([base, ours, theirs])) => {
            let stage = |blob: &Option<Blob>| blob.as_ref().map(entry).transpose();
            index::Versions::Unmerged([stage(base)?, stage(ours)?, stage(theirs)?])
        }
    })
}

/// What a whole state says of a path of which the index holds `versions`.
pub(in crate::jj) fn rec(versions: index::Versions) -> Option<Rec> {
    Some(match versions {
        index::Versions::None => return None,
        index::Versions::Merged(entry) => Rec::Entry(blob(entry)),
        index::Versions::Intended(entry) => Rec::IntentToAdd(blob(entry)),
        index::Versions::Unmerged(stages) => Rec::Stages(stages.map(|stage| stage.map(blob))),
    })
}

/// The index entries `state` has, unmerged ones and those only intended for
/// adding left out.
pub(in crate::jj) fn staged(state: &State) -> Result<index::Entries, VcsError> {
    next_commit(state)
        .map(|(path, blob)| Ok((path.clone(), entry(blob)?)))
        .collect()
}

/// The paths `state` has unmerged.
pub(in crate::jj) fn unmerged(state: &State) -> Result<BTreeMap<String, index::Stages>, VcsError> {
    let mut found = BTreeMap::new();
    for (path, rec) in &state.recs {
        if let index::Versions::Unmerged(stages) = versions(Some(rec))? {
            found.insert(path.clone(), stages);
        }
    }
    Ok(found)
}

/// The tree of those files of `state` that jj tracks, which are those of its
/// index, of the commit it stands on, and `also`.
pub(in crate::jj) fn tracked_tree(
    repo: &gix::Repository,
    state: &State,
    on: &index::Entries,
    also: &BTreeSet<String>,
) -> Result<gix::ObjectId, VcsError> {
    let is_tracked = |path: &String| {
        let listed = matches!(state.recs.get(path), Some(Rec::Entry(_) | Rec::Stages(_)));
        listed || on.contains_key(path) || also.contains(path)
    };
    tree_of(
        repo,
        state.files.iter().filter(|(path, _)| is_tracked(path)),
    )
}

/// Bring each path at which `to` differs from `from` to `to`, where it stands
/// as in `from`; what stands otherwise is left, and `out` says why. `between`
/// runs once the files are written and the index is not.
pub(super) fn write(
    dir: &Path,
    (from, to): (&State, &State),
    out: &mut Wrote,
    between: impl FnOnce() -> Result<(), VcsError>,
) -> Result<(), VcsError> {
    let repo = gix_at(dir)?;
    let files = differing(&from.files, &to.files);
    let recs = differing(&from.recs, &to.recs);
    let every: Vec<String> = files.union(&recs).cloned().collect();
    let read = status::uncompared(&repo, &every)?;
    let uncompared: BTreeSet<String> = read.assumed.into_iter().chain(read.skipped).collect();
    let stands = now(&repo)?;
    let mut files = classify(
        &files,
        &uncompared,
        &stands.files,
        &from.files,
        &to.files,
        out,
    );
    // Outside the sparse set, a file no more than its entry says is not written.
    let outside = sparse::outside(&repo, &index::open(&repo)?, &files)?;
    files.retain(|path| {
        let only_recorded = match (to.files.get(path), to.recs.get(path)) {
            (Some(file), Some(Rec::Entry(entry))) => file == entry,
            (file, rec) => file.is_none() && rec.is_none(),
        };
        !(only_recorded && outside.contains(path) && !sparse::stands(dir, path))
    });
    write_files(&repo, dir, &files, (from, to), out)?;
    between()?;
    let stands = now(&repo)?;
    let recs = classify(&recs, &uncompared, &stands.recs, &from.recs, &to.recs, out);
    let mut changes = Vec::new();
    for path in recs {
        let versions = versions(to.recs.get(&path))?;
        changes.push((path, versions));
    }
    // An entry has the stat data of its file, which was written anew.
    for path in files {
        let entry = stands.recs.get(&path);
        if let Some(Rec::Entry(_)) = entry.filter(|_| !changes.iter().any(|(p, _)| *p == path)) {
            changes.push((path, versions(entry)?));
        }
    }
    index::put_versions(&gix_at(dir)?, &changes)
}

fn write_files(
    repo: &gix::Repository,
    dir: &Path,
    paths: &[String],
    (from, to): (&State, &State),
    out: &mut Wrote,
) -> Result<(), VcsError> {
    let (mut present, absent): (Vec<&String>, Vec<&String>) =
        paths.iter().partition(|path| to.files.contains_key(*path));
    let stood = Names::new(dir, from.files.keys());
    for path in absent {
        if index::cut_off_by(dir, path).is_none() && !stood.is_shadowed(path) {
            remove_file(dir, path)?;
        }
    }
    let names = Names::new(dir, to.files.keys());
    // What the attributes say of a file decides the bytes written for it.
    let is_attributes = |path: &str| path.rsplit('/').next() == Some(".gitattributes");
    present.sort_by_key(|path| !is_attributes(path));
    let attributes = present.iter().take_while(|p| is_attributes(p)).count();
    let mut written = 0;
    for some in [&present[..attributes], &present[attributes..]] {
        if some.is_empty() {
            continue;
        }
        let mut converter = Converter::of_checkout(repo)?;
        for path in some {
            if names.is_shadowed(path) {
                continue;
            }
            if index::cut_off_by(dir, path).is_some() {
                out.wrote.remove(*path);
                out.left.insert((*path).clone(), LeftWhy::ChangedSince);
                continue;
            }
            written += 1;
            crate::test_pause::point(&format!("carry-file-{written}"));
            let (mode, id) = entry(&to.files[*path])?;
            write_file(repo, &mut converter, &dir.join(path), path, mode, id)?;
        }
    }
    Ok(())
}

/// Each file `shown` leaves that git finds standing there, as it stands: git
/// writes no such file anew.
pub(in crate::jj) fn left_standing(
    repo: &gix::Repository,
    dir: &Path,
    shown: &Shown,
) -> Result<BTreeMap<String, Vec<u8>>, VcsError> {
    let held = index::open(repo)?;
    let mut disk = index::Files::of(repo, &held)?;
    let mut found = BTreeMap::new();
    for (path, file) in shown.left()? {
        if file.is_some_and(|(mode, _)| is_file(mode)) && disk.entry(&path)? == file {
            let at = dir.join(&path);
            let bytes = std::fs::read(&at).or_failed(&format!("read {}", at.display()))?;
            found.insert(path, bytes);
        }
    }
    Ok(found)
}

/// Write the file a merge leaves at each path it stopped on, those it leaves
/// none at first: the disk may take two of its paths for one file. A file of
/// `stood` is written as it was.
pub(in crate::jj) fn leave(
    repo: &gix::Repository,
    dir: &Path,
    shown: &Shown,
    stood: &BTreeMap<String, Vec<u8>>,
) -> Result<(), VcsError> {
    let left = shown.left()?;
    if left.is_empty() {
        return Ok(());
    }
    let merged = index::entries_of_tree(repo, shown.tree()?)?;
    let stages = shown.stages()?;
    let has_a_file = |path: &&String| left.get(*path).is_none_or(Option::is_some);
    let stopped_on = stages.keys().filter(has_a_file);
    let names = Names::new(dir, merged.keys().chain(stopped_on));
    let here = |path: &String| index::cut_off_by(dir, path).is_none() && !names.is_shadowed(path);
    for (path, _) in left.iter().filter(|(_, file)| file.is_none()) {
        if here(path) {
            remove_file(dir, path)?;
        }
    }
    let mut converter = Converter::of_checkout(repo)?;
    for (path, file) in &left {
        let Some((mode, id)) = file.filter(|_| here(path)) else {
            continue;
        };
        let at = dir.join(path);
        match stood.get(path) {
            Some(bytes) => write_bytes(repo, &at, mode, bytes).or_failed("write a file back")?,
            None => write_file(repo, &mut converter, &at, path, mode, id)?,
        }
    }
    Ok(())
}

fn remove_file(dir: &Path, path: &str) -> Result<(), VcsError> {
    let at = dir.join(path);
    if at.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        return Ok(());
    }
    match std::fs::remove_file(&at) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(VcsError::io(
                format!("failed to remove {}", at.display()),
                e,
            ))
        }
        _ => {}
    }
    let mut parent = Path::new(path).parent();
    while let Some(within) = parent.filter(|p| !p.as_os_str().is_empty()) {
        if std::fs::remove_dir(dir.join(within)).is_err() {
            break;
        }
        parent = within.parent();
    }
    Ok(())
}

pub(super) fn write_file(
    repo: &gix::Repository,
    converter: &mut Converter<'_>,
    at: &Path,
    path: &str,
    mode: Mode,
    id: gix::ObjectId,
) -> Result<(), VcsError> {
    let what = format!("write {path}");
    if mode == Mode::COMMIT {
        return std::fs::create_dir_all(at).or_failed(&what);
    }
    if let Some(parent) = at.parent() {
        std::fs::create_dir_all(parent).or_failed(&what)?;
    }
    match at.symlink_metadata() {
        Ok(meta) if meta.is_symlink() => std::fs::remove_file(at).or_failed(&what)?,
        Ok(meta) if meta.is_dir() => std::fs::remove_dir(at).or_failed(&what)?,
        _ => {}
    }
    let held = index::text(repo, id)?;
    #[cfg(unix)]
    if mode == Mode::SYMLINK {
        use std::os::unix::ffi::OsStrExt as _;
        match std::fs::remove_file(at) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(failed(what, e)),
            _ => {}
        }
        let target = Path::new(std::ffi::OsStr::from_bytes(&held));
        let kind = crate::symlink::LinkTarget::on_disk(&at.with_file_name("").join(target));
        return crate::symlink::create(target, at, kind).or_failed(&what);
    }
    let bytes = match mode {
        Mode::SYMLINK => held,
        _ => converter.written(path, &held)?,
    };
    write_bytes(repo, at, mode, &bytes).or_failed(&what)
}

fn write_bytes(repo: &gix::Repository, at: &Path, mode: Mode, bytes: &[u8]) -> anyhow::Result<()> {
    if let Some(parent) = at.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::durable_file::replace(at, bytes)?;
    Ok(modes::set(repo, at, mode == Mode::FILE_EXECUTABLE)?)
}
