//! Git's index: read as what a git user staged, and written so that nothing
//! staged is lost when a checkout moves. jj-lib's own index writers are
//! private, rebuild it from a tree, and list new files as intent-to-add.

use super::{filters, modes};
use crate::jj::hold::Made;
use crate::jj::{failed, oid, pending, OrFailed};
use crate::vcs::{BusyBy, CommitId, VcsError, Why};
use gix::bstr::{BStr, ByteSlice};
use gix::index::entry::{Flags, Mode, Stage, Stat};
use gix::index::File;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(in crate::jj) type Entries = BTreeMap<String, (Mode, gix::ObjectId)>;

pub(in crate::jj) fn open(repo: &gix::Repository) -> Result<File, VcsError> {
    if never_written(repo) {
        return Ok(File::from_state(
            gix::index::State::new(repo.object_hash()),
            repo.index_path(),
        ));
    }
    let mut index = repo.open_index().or_failed(&format!(
        "read the index of {}",
        repo.workdir().unwrap_or(repo.git_dir()).display()
    ))?;
    open_out(repo, &mut index)?;
    if crate::engine::only_reads() {
        super::sparse::mark_in(repo, &mut index)?;
    }
    Ok(index)
}

/// Put the files of each directory a sparse index holds as one entry in its
/// place, as git does before it changes one.
fn open_out(repo: &gix::Repository, index: &mut File) -> Result<(), VcsError> {
    let collapsed: Vec<(String, gix::ObjectId)> = index
        .entries()
        .iter()
        .filter(|e| e.mode == Mode::DIR)
        .map(|e| (e.path(index).to_string(), e.id))
        .collect();
    if collapsed.is_empty() {
        return Ok(());
    }
    index.remove_entries(|_, _, e| e.mode == Mode::DIR);
    for (dir, tree) in collapsed {
        for (path, entry) in entries_of_tree(repo, tree)? {
            put_flagged(
                index,
                &format!("{dir}{path}"),
                OUTSIDE,
                entry,
                Stat::default(),
            );
        }
    }
    index.sort_entries();
    Ok(())
}

/// Whether nothing ever filled the checkout, as after `git clone
/// --no-checkout`: git takes no file missing from it for a deletion.
pub(in crate::jj) fn never_written(repo: &gix::Repository) -> bool {
    !repo.index_path().exists()
}

/// Drop the stat data of each entry its file does not hold: git would call
/// such a file clean unread. An entry of `put` has it unproven. One an edit was
/// made to as the index was last written has it too: git reads such a file
/// while the index is no newer, and the one written next is newer.
fn show_hidden_edits(
    repo: &gix::Repository,
    index: &mut File,
    put: &BTreeSet<String>,
) -> Result<(), VcsError> {
    let top = repo.workdir().expect("a checkout has files");
    let options = repo.stat_options().or_failed("read git's settings")?;
    let read_at = index.timestamp();
    let unproven: Vec<usize> = index
        .entries()
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.mode != Mode::COMMIT && entry.stat != Stat::default())
        .filter(|(_, entry)| {
            let path = entry.path(index).to_string();
            (put.contains(&path) || entry.stat.is_racy(read_at, options))
                && cut_off_by(top, &path).is_none()
                && filters::stat_of(&top.join(&path))
                    .is_some_and(|now| entry.stat.matches(&now, options))
        })
        .map(|(n, _)| n)
        .collect();
    if unproven.is_empty() {
        return Ok(());
    }
    let mut converter = filters::Converter::beside(repo, index)?;
    let mut hidden = Vec::new();
    for n in unproven {
        let entry = &index.entries()[n];
        let mut unread = entry.clone();
        unread.stat = Stat::default();
        let edited = converter.edited(&entry.path(index).to_string(), &unread);
        if !matches!(edited, Ok(None)) {
            hidden.push(n);
        }
    }
    drop(converter);
    for n in hidden {
        index.entries_mut()[n].stat = Stat::default();
    }
    Ok(())
}

/// The index's lock: the one the write under way holds, or one taken for this
/// alone.
pub(in crate::jj) fn lock(repo: &gix::Repository) -> Result<Made, VcsError> {
    let at = repo.index_path();
    let hold = pending::enter(repo)?;
    let started = std::time::Instant::now();
    loop {
        match hold.lock(&at)? {
            Some(lock) => return Ok(lock),
            None if started.elapsed() < std::time::Duration::from_secs(1) => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            None => {
                let dir = repo.workdir().unwrap_or(repo.git_dir());
                return Err(VcsError::refused(dir, Why::Busy(BusyBy::VcsMark)));
            }
        }
    }
}

/// Write `index` as the checkout's own.
pub(in crate::jj) fn write(repo: &gix::Repository, index: &mut File) -> Result<(), VcsError> {
    write_put(repo, index, &BTreeSet::new())
}

/// [`write`], where the entries of `put` say of their files what nothing has
/// read there yet.
fn write_put(
    repo: &gix::Repository,
    index: &mut File,
    put: &BTreeSet<String>,
) -> Result<(), VcsError> {
    let _lock = lock(repo)?;
    index.sort_entries();
    show_hidden_edits(repo, index, put)?;
    let staged = repo.git_dir().join("rwv-index");
    write_to(index, &staged)?;
    std::fs::rename(&staged, repo.index_path()).or_failed("write the index")
}

pub(in crate::jj) fn write_to(index: &mut File, at: &Path) -> Result<(), VcsError> {
    index.remove_tree();
    let mut out = std::io::BufWriter::new(std::fs::File::create(at).or_failed("write the index")?);
    index
        .write_to(&mut out, gix::index::write::Options::default())
        .or_failed("write the index")?;
    std::io::Write::flush(&mut out).or_failed("write the index")
}

/// Every file of `commit`'s tree.
pub(in crate::jj) fn entries_of(
    repo: &gix::Repository,
    commit: &CommitId,
) -> Result<Entries, VcsError> {
    let tree = repo
        .find_commit(oid(commit))
        .or_failed("read a commit")?
        .tree_id()
        .or_failed("read a commit's tree")?
        .detach();
    entries_in(repo, tree, &format!("read the files of commit {commit}"))
}

pub(in crate::jj) fn entries_of_tree(
    repo: &gix::Repository,
    tree: gix::ObjectId,
) -> Result<Entries, VcsError> {
    entries_in(repo, tree, "read a tree")
}

fn entries_in(
    repo: &gix::Repository,
    tree: gix::ObjectId,
    what: &str,
) -> Result<Entries, VcsError> {
    if tree == gix::ObjectId::empty_tree(repo.object_hash()) {
        return Ok(Entries::new());
    }
    let state = repo.index_from_tree(&tree).or_failed(what)?;
    Ok(state
        .entries()
        .iter()
        .map(|e| (e.path(&state).to_string(), (e.mode, e.id)))
        .collect())
}

/// The paths at which `a` and `b` differ.
pub(in crate::jj) fn differing(a: &Entries, b: &Entries) -> Vec<String> {
    let mut paths: Vec<String> = a
        .iter()
        .filter(|(path, entry)| b.get(*path) != Some(entry))
        .map(|(path, _)| path.clone())
        .chain(b.keys().filter(|path| !a.contains_key(*path)).cloned())
        .collect();
    paths.sort();
    paths
}

/// The stat data git compares a file by, so that it need not read it again.
fn stat_of(repo: &gix::Repository, path: &str) -> Stat {
    repo.workdir()
        .and_then(|top| gix::index::fs::Metadata::from_path_no_follow(&top.join(path)).ok())
        .and_then(|meta| Stat::from_fs(&meta).ok())
        .unwrap_or_default()
}

fn put(index: &mut File, path: &str, stage: Stage, entry: (Mode, gix::ObjectId), stat: Stat) {
    put_flagged(index, path, Flags::from_stage(stage), entry, stat);
}

fn put_flagged(
    index: &mut File,
    path: &str,
    flags: Flags,
    entry: (Mode, gix::ObjectId),
    stat: Stat,
) {
    index.dangerously_push_entry(stat, entry.1, flags, entry.0, BStr::new(path));
}

fn drop_paths<'a>(index: &mut File, paths: impl IntoIterator<Item = &'a String>) {
    let paths: BTreeSet<&[u8]> = paths.into_iter().map(|p| p.as_bytes()).collect();
    index.remove_entries(|_, path, _| paths.contains(path.as_bytes()));
}

/// Bring the index from the tree holding `from` to the one holding `to`: what
/// is staged on a path the move does not change stays staged.
pub(in crate::jj) fn bring(
    repo: &gix::Repository,
    from: &Entries,
    to: &Entries,
) -> Result<(), VcsError> {
    let changed = differing(from, to);
    let mut index = open(repo)?;
    let outside = super::sparse::outside(repo, &index, to.keys())?;
    drop_paths(&mut index, &changed);
    for path in &changed {
        if let Some(entry) = to.get(path) {
            let flags = outside_flags(&outside, path);
            put_flagged(&mut index, path, flags, *entry, stat_of(repo, path));
        }
    }
    write_put(repo, &mut index, &changed.into_iter().collect())
}

/// The files of `head` that `index` has too. A merge that stopped took what it
/// deletes out of the index and the checkout, and HEAD still has it.
pub(in crate::jj) fn still_indexed(mut head: Entries, index: &File) -> Entries {
    head.retain(|path, _| index.entry_range(path.as_str().into()).is_some());
    head
}

/// Rebuild the index as `to`, each of `conflicts` unmerged, dropping whatever
/// was staged.
pub(in crate::jj) fn reset_unmerged(
    repo: &gix::Repository,
    to: &Entries,
    conflicts: &BTreeMap<String, Stages>,
) -> Result<(), VcsError> {
    let mut index = open(repo)?;
    let was: BTreeMap<String, ((Mode, gix::ObjectId), Stat)> = index
        .entries()
        .iter()
        .filter(|e| e.stage() == Stage::Unconflicted && e.stat != Stat::default())
        .map(|e| (e.path(&index).to_string(), ((e.mode, e.id), e.stat)))
        .collect();
    let outside = super::sparse::outside(repo, &index, to.keys())?;
    index.remove_entries(|_, _, _| true);
    let mut unread = BTreeSet::new();
    for (path, entry) in to.iter().filter(|(path, _)| !conflicts.contains_key(*path)) {
        let stat = stat_of(repo, path);
        if was.get(path) != Some(&(*entry, stat)) {
            unread.insert(path.clone());
        }
        let flags = outside_flags(&outside, path);
        put_flagged(&mut index, path, flags, *entry, stat);
    }
    for (path, stages) in conflicts {
        put_stages(&mut index, path, stages);
    }
    write_put(repo, &mut index, &unread)
}

/// The paths marked as left out of the checkout's sparse set.
pub(in crate::jj) fn skipped(index: &File) -> BTreeSet<String> {
    index
        .entries()
        .iter()
        .filter(|e| e.flags.contains(Flags::SKIP_WORKTREE))
        .map(|e| e.path(index).to_string())
        .collect()
}

/// Of the entry of a path no file is written for.
const OUTSIDE: Flags = Flags::EXTENDED.union(Flags::SKIP_WORKTREE);

fn outside_flags(outside: &BTreeSet<String>, path: &str) -> Flags {
    match outside.contains(path) {
        true => OUTSIDE,
        false => Flags::from_stage(Stage::Unconflicted),
    }
}

pub(in crate::jj) type Version = Option<(Mode, gix::ObjectId)>;

/// The three versions of a conflicted path, as git numbers its stages: the
/// base, HEAD's side, the other side.
pub(in crate::jj) type Stages = [Version; 3];

/// Mark each of `conflicts` unmerged, over whatever the index holds for it.
pub(in crate::jj) fn mark_unmerged(
    repo: &gix::Repository,
    conflicts: &BTreeMap<String, Stages>,
) -> Result<(), VcsError> {
    let mut index = open(repo)?;
    drop_paths(&mut index, conflicts.keys());
    for (path, stages) in conflicts {
        put_stages(&mut index, path, stages);
    }
    write(repo, &mut index)
}

/// Each path the index holds unmerged, with its stages.
pub(in crate::jj) fn unmerged(index: &gix::index::State) -> BTreeMap<String, Stages> {
    let mut found: BTreeMap<String, Stages> = BTreeMap::new();
    for entry in index.entries() {
        let at = match entry.stage() {
            Stage::Unconflicted => continue,
            Stage::Base => 0,
            Stage::Ours => 1,
            Stage::Theirs => 2,
        };
        found.entry(entry.path(index).to_string()).or_default()[at] = Some((entry.mode, entry.id));
    }
    found
}

pub(in crate::jj) fn paths(index: &File) -> BTreeSet<String> {
    let entries = index.entries().iter();
    entries.map(|e| e.path(index).to_string()).collect()
}

/// What the next commit holds: every merged entry but those only intended
/// for adding.
pub(in crate::jj) fn staged(index: &File) -> Entries {
    index
        .entries()
        .iter()
        .filter(|e| e.stage() == Stage::Unconflicted && !e.flags.contains(Flags::INTENT_TO_ADD))
        .map(|e| (e.path(index).to_string(), (e.mode, e.id)))
        .collect()
}

/// The entries `git add -N` made, which no tree written from the index holds.
pub(in crate::jj) fn intended(index: &File) -> Entries {
    index
        .entries()
        .iter()
        .filter(|e| e.flags.contains(Flags::INTENT_TO_ADD))
        .map(|e| (e.path(index).to_string(), (e.mode, e.id)))
        .collect()
}

/// All the index is to hold of one path.
pub(in crate::jj) enum Versions {
    None,
    Merged((Mode, gix::ObjectId)),
    Intended((Mode, gix::ObjectId)),
    Unmerged(Stages),
}

/// Make each path's entries the ones given, over whatever the index holds for
/// it.
pub(in crate::jj) fn put_versions(
    repo: &gix::Repository,
    paths: &[(String, Versions)],
) -> Result<(), VcsError> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut index = open(repo)?;
    let top = repo.workdir().expect("a checkout has files");
    let mut outside = super::sparse::outside(repo, &index, paths.iter().map(|(path, _)| path))?;
    outside.retain(|path| !super::sparse::stands(top, path));
    drop_paths(&mut index, paths.iter().map(|(path, _)| path));
    for (path, versions) in paths {
        match versions {
            Versions::None => {}
            Versions::Merged(entry) => {
                let flags = outside_flags(&outside, path);
                put_flagged(&mut index, path, flags, *entry, stat_of(repo, path));
            }
            Versions::Intended(entry) => index.dangerously_push_entry(
                Stat::default(),
                entry.1,
                Flags::INTENT_TO_ADD | Flags::EXTENDED,
                entry.0,
                BStr::new(path),
            ),
            Versions::Unmerged(stages) => put_stages(&mut index, path, stages),
        }
    }
    let put = paths.iter().map(|(path, _)| path.clone()).collect();
    write_put(repo, &mut index, &put)
}

fn put_stages(index: &mut File, path: &str, stages: &Stages) {
    for (stage, entry) in [Stage::Base, Stage::Ours, Stage::Theirs]
        .into_iter()
        .zip(stages)
    {
        if let Some(entry) = entry {
            put(index, path, stage, *entry, Stat::default());
        }
    }
}

/// The tree holding `entries`, written.
pub(in crate::jj) fn write_tree(
    repo: &gix::Repository,
    entries: &Entries,
) -> Result<gix::ObjectId, VcsError> {
    let mut tree = repo
        .edit_tree(gix::ObjectId::empty_tree(repo.object_hash()))
        .or_failed("write a tree")?;
    for (path, (mode, id)) in entries {
        tree.upsert(path.as_str(), kind_of(path, *mode)?, *id)
            .or_failed("write a tree")?;
    }
    written(repo, tree)
}

/// `tree`, written. gix requires each file it holds to be in the store, which
/// in a partial clone those outside a sparse set never were.
fn written(
    repo: &gix::Repository,
    mut tree: gix::object::tree::Editor<'_>,
) -> Result<gix::ObjectId, VcsError> {
    use gix::validate::path::component;
    if !super::blobs::is_partial(repo) {
        return Ok(tree.write().or_failed("write a tree")?.detach());
    }
    let protects = component::Options {
        protect_windows: cfg!(windows),
        ..Default::default()
    };
    tree.detach().write(|tree| {
        for entry in &tree.entries {
            let link = entry.mode.is_link().then_some(component::Mode::Symlink);
            gix::validate::path::component(entry.filename.as_ref(), link, protects)
                .or_failed("write a tree")?;
        }
        Ok(repo.write_object(tree).or_failed("write a tree")?.detach())
    })
}

/// What each path is to hold; `None` for nothing.
pub(in crate::jj) type Changes = BTreeMap<String, Version>;

pub(in crate::jj) fn set(entries: &mut Entries, path: &str, to: Version) {
    match to {
        Some(entry) => entries.insert(path.to_owned(), entry),
        None => entries.remove(path),
    };
}

/// The tree `of` with `changes` made to it, written.
pub(in crate::jj) fn changed_tree(
    repo: &gix::Repository,
    of: gix::ObjectId,
    changes: &Changes,
) -> Result<gix::ObjectId, VcsError> {
    let mut tree = repo.edit_tree(of).or_failed("write a tree")?;
    for (path, _) in changes.iter().filter(|(_, to)| to.is_none()) {
        tree.remove(path.as_str()).or_failed("write a tree")?;
    }
    for (path, to) in changes {
        if let Some((mode, id)) = to {
            tree.upsert(path.as_str(), kind_of(path, *mode)?, *id)
                .or_failed("write a tree")?;
        }
    }
    written(repo, tree)
}

pub(in crate::jj) fn is_directory(
    repo: &gix::Repository,
    tree: gix::ObjectId,
    path: &str,
) -> Result<bool, VcsError> {
    let found = repo
        .find_tree(tree)
        .or_failed("read a tree")?
        .lookup_entry_by_path(path)
        .or_failed("read a tree")?;
    Ok(found.is_some_and(|entry| entry.mode().is_tree()))
}

fn kind_of(path: &str, mode: Mode) -> Result<gix::objs::tree::EntryKind, VcsError> {
    Ok(mode
        .to_tree_entry_mode()
        .ok_or_else(|| failed("write a tree", format!("{path} has no tree mode")))?
        .kind())
}

/// The link or the file standing where one of `path`'s directories would be:
/// git reads such a path as absent and never goes through it.
pub(in crate::jj) fn cut_off_by<'a>(top: &Path, path: &'a str) -> Option<&'a str> {
    path.match_indices('/')
        .map(|(at, _)| &path[..at])
        .find(|above| {
            let stands = top.join(above).symlink_metadata();
            stands.is_ok_and(|meta| !meta.is_dir())
        })
}

/// The mode `index` has for `path`, in a conflict that of HEAD's side first, as
/// git takes it.
fn held_mode(index: &File, path: &str) -> Option<Mode> {
    [Stage::Unconflicted, Stage::Ours, Stage::Base, Stage::Theirs]
        .into_iter()
        .find_map(|stage| index.entry_by_path_and_stage(path.into(), stage))
        .map(|entry| entry.mode)
}

/// A checkout's files, read as git would store them: line endings converted
/// and filters run as git's settings say.
pub(in crate::jj) struct Files<'r> {
    repo: &'r gix::Repository,
    index: &'r File,
    converter: filters::Converter<'r>,
}

impl<'r> Files<'r> {
    pub(in crate::jj) fn of(repo: &'r gix::Repository, index: &'r File) -> Result<Self, VcsError> {
        let converter = filters::Converter::beside(repo, index)?;
        Ok(Self {
            repo,
            index,
            converter,
        })
    }

    fn read(
        &mut self,
        path: &str,
        blob: impl FnOnce(&[u8]) -> Result<gix::ObjectId, VcsError>,
    ) -> Result<Version, VcsError> {
        let top = self.repo.workdir().expect("a checkout has files");
        let at = top.join(path);
        let meta = match at.symlink_metadata() {
            Ok(meta) if cut_off_by(top, path).is_none() => meta,
            _ => {
                return Ok(self
                    .index
                    .entry_by_path_and_stage(path.into(), Stage::Unconflicted)
                    .filter(|e| e.flags.contains(Flags::SKIP_WORKTREE))
                    .map(|e| (e.mode, e.id)))
            }
        };
        if meta.is_symlink() {
            let target = std::fs::read_link(&at).or_failed("read a link")?;
            let id = blob(target.as_os_str().as_encoded_bytes())?;
            return Ok(Some((Mode::SYMLINK, id)));
        }
        if meta.is_dir() {
            let nested = gix::open(&at)
                .ok()
                .and_then(|r| r.head_id().ok().map(|id| id.detach()));
            return Ok(nested.map(|id| (Mode::COMMIT, id)));
        }
        let mut file = std::fs::File::open(&at).or_failed("read a file")?;
        let id = blob(&self.converter.to_git(path, &mut file)?)?;
        let mode = modes::of_file(self.repo, &meta, held_mode(self.index, path));
        Ok(Some((mode, id)))
    }

    /// What git writes to the file at `path` where it stores `stored`.
    pub(in crate::jj) fn written(
        &mut self,
        path: &str,
        stored: &[u8],
    ) -> Result<Vec<u8>, VcsError> {
        self.converter.to_file(path, stored)
    }

    /// What git would call the file at `path`, nothing stored.
    pub(in crate::jj) fn entry(&mut self, path: &str) -> Result<Version, VcsError> {
        self.read(path, blob_id)
    }
}

pub(in crate::jj) fn blob_id(bytes: &[u8]) -> Result<gix::ObjectId, VcsError> {
    gix::objs::compute_hash(gix::hash::Kind::Sha1, gix::objs::Kind::Blob, bytes)
        .or_failed("name a file's content")
}

/// The blob git would store for the file at `path`, stored.
pub(in crate::jj) fn stored(
    repo: &gix::Repository,
    index: &File,
    path: &str,
) -> Result<Option<(Mode, gix::ObjectId)>, VcsError> {
    Files::of(repo, index)?.read(path, |bytes| {
        Ok(repo.write_blob(bytes).or_failed("store a file")?.detach())
    })
}

/// [`Staging`](crate::vcs::Staging), on git's index.
pub(in crate::jj) fn stage(
    repo: &gix::Repository,
    head: Option<&CommitId>,
    staging: crate::vcs::Staging<'_>,
) -> Result<(), VcsError> {
    use crate::vcs::Staging;
    let _lock = lock(repo)?;
    let mut index = open(repo)?;
    let owned = |paths: &[&str]| paths.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
    match staging {
        Staging::Add(paths) => {
            let found = paths
                .iter()
                .map(|p| Ok(((*p).to_owned(), stored(repo, &index, p)?)))
                .collect::<Result<Vec<_>, VcsError>>()?;
            drop_paths(&mut index, &owned(paths));
            for (path, entry) in found {
                if let Some(entry) = entry {
                    put(
                        &mut index,
                        &path,
                        Stage::Unconflicted,
                        entry,
                        stat_of(repo, &path),
                    );
                }
            }
        }
        Staging::Content { path, bytes } => {
            let path = path.to_string_lossy().replace('\\', "/");
            let mode = staged(&index)
                .get(&path)
                .map_or(Mode::FILE, |(mode, _)| *mode);
            let id = repo.write_blob(bytes).or_failed("store a file")?.detach();
            drop_paths(&mut index, [&path]);
            put(
                &mut index,
                &path,
                Stage::Unconflicted,
                (mode, id),
                Stat::default(),
            );
        }
        Staging::Unstage(paths) => {
            let committed = match head {
                Some(head) => entries_of(repo, head)?,
                None => Entries::new(),
            };
            drop_paths(&mut index, &owned(paths));
            for path in paths {
                if let Some(entry) = committed.get(*path) {
                    put(
                        &mut index,
                        path,
                        Stage::Unconflicted,
                        *entry,
                        Stat::default(),
                    );
                }
            }
        }
        Staging::Untrack(paths) => drop_paths(&mut index, &owned(paths)),
        Staging::Unchanged => {
            for (path, (mode, id)) in staged(&index) {
                if stored(repo, &index, &path)? == Some((mode, id)) {
                    drop_paths(&mut index, [&path]);
                    put(
                        &mut index,
                        &path,
                        Stage::Unconflicted,
                        (mode, id),
                        stat_of(repo, &path),
                    );
                }
            }
        }
    }
    write(repo, &mut index)
}

pub(in crate::jj) fn text(repo: &gix::Repository, id: gix::ObjectId) -> Result<Vec<u8>, VcsError> {
    Ok(repo.find_object(id).or_failed("read a file")?.data.clone())
}

pub(in crate::jj) fn next_commit_version(
    repo: &gix::Repository,
    path: &str,
) -> Result<Option<String>, VcsError> {
    let index = open(repo)?;
    let Some((_, id)) = staged(&index).get(path).copied() else {
        return Ok(None);
    };
    String::from_utf8(text(repo, id)?)
        .map(Some)
        .map_err(|e| failed(format!("read {path} as staged"), e))
}

/// Every file below `dir` of the checkout at `top`, by its path there.
pub(in crate::jj) fn files_under(top: &Path, dir: &str) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(top.join(dir))
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = format!("{dir}/{}", entry.file_name().to_string_lossy());
        match entry.file_type().is_ok_and(|t| t.is_dir()) {
            true => found.extend(files_under(top, &path)),
            false => found.push(path),
        }
    }
    found
}

#[cfg(test)]
mod tests;
