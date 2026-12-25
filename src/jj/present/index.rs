//! Git's index: read as what a git user staged, and written so that nothing
//! staged is lost when a checkout moves. jj-lib's own index writers are
//! private, rebuild it from a tree, and list new files as intent-to-add.

use super::{blobs, filters, modes};
use crate::jj::hold::Made;
use crate::jj::{failed, oid, pending, whole_trees, OrFailed};
use crate::vcs::{BusyBy, CommitId, VcsError, Why};
use gix::bstr::{BStr, ByteSlice};
use gix::index::entry::{Flags, Mode, Stage, Stat};
use gix::index::File;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(in crate::jj) type Entries = BTreeMap<String, (Mode, gix::ObjectId)>;

/// Files read already, by path: what each was found to hold, and its stat data
/// from before it was read.
pub(in crate::jj) type Read = BTreeMap<String, ((Mode, gix::ObjectId), Stat)>;

/// What an index is to hold merged: a tree, listed once all its files are
/// asked for, or what merged of one in conflict.
pub(in crate::jj) struct Goal {
    tree: Option<gix::ObjectId>,
    files: OnceCell<Entries>,
}

impl Goal {
    pub(in crate::jj) fn of_tree(tree: gix::ObjectId) -> Self {
        Self {
            tree: Some(tree),
            files: OnceCell::new(),
        }
    }

    pub(in crate::jj) fn of_files(files: Entries) -> Self {
        Self {
            tree: None,
            files: OnceCell::from(files),
        }
    }

    pub(in crate::jj) fn tree(&self) -> Option<gix::ObjectId> {
        self.tree
    }

    #[cfg_attr(test, track_caller)]
    pub(in crate::jj) fn files(&self, repo: &gix::Repository) -> Result<&Entries, VcsError> {
        if let (None, Some(tree)) = (self.files.get(), self.tree) {
            let _ = self.files.set(entries_of_tree(repo, tree)?);
        }
        Ok(self.files.get().expect("a goal has a tree or files"))
    }
}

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
/// such a file clean unread. An entry of `put` can have it unproven. One an edit
/// was made to as the index was last written has it too: git reads such a file
/// while the index is no newer, and the one written next is newer.
fn show_hidden_edits(repo: &gix::Repository, index: &mut File, put: &Put) -> Result<(), VcsError> {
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
            !put.read.contains(&path)
                && (put.unread.contains(&path) || entry.stat.is_racy(read_at, options))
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

/// Have git read the file at `path` whatever its size. It calls one of another
/// size than its entry records edited without reading it.
pub(in crate::jj) fn forget_stat(repo: &gix::Repository, path: &str) -> Result<(), VcsError> {
    if !staged(&open(repo)?).contains_key(path) {
        return Ok(());
    }
    let _lock = lock(repo)?;
    let mut index = open(repo)?;
    let at = index.entry_index_by_path_and_stage(BStr::new(path), Stage::Unconflicted);
    if let Some(at) = at {
        index.entries_mut()[at].stat = Stat::default();
    }
    write(repo, &mut index)
}

/// Write `index` as the checkout's own.
pub(in crate::jj) fn write(repo: &gix::Repository, index: &mut File) -> Result<(), VcsError> {
    write_put(repo, index, &Put::default(), None)
}

/// The entries put in an index since it was read, by path.
#[derive(Default)]
struct Put {
    /// They say of their files what nothing has read there yet.
    unread: BTreeSet<String>,
    /// Their files were read since, and after their stat data was taken.
    read: BTreeSet<String>,
}

impl Put {
    fn unread(paths: impl Iterator<Item = String>) -> Self {
        Self {
            unread: paths.collect(),
            read: BTreeSet::new(),
        }
    }
}

/// [`write`], where the entries of `put` are new, and all entries make up `tree`
/// where it is known.
fn write_put(
    repo: &gix::Repository,
    index: &mut File,
    put: &Put,
    tree: Option<gix::ObjectId>,
) -> Result<(), VcsError> {
    let _lock = lock(repo)?;
    index.sort_entries();
    show_hidden_edits(repo, index, put)?;
    let staged = repo.git_dir().join("rwv-index");
    let known = index.remove_tree();
    let mut cache = match tree {
        Some(tree) => Some(cache_of(repo, tree, b"", known.as_ref())?),
        None => None,
    };
    cache.iter_mut().for_each(sort_as_git_does);
    write_with(index, cache.as_ref(), &staged)?;
    std::fs::rename(&staged, repo.index_path()).or_failed("write the index")
}

pub(in crate::jj) fn write_to(index: &mut File, at: &Path) -> Result<(), VcsError> {
    index.remove_tree();
    write_with(index, None, at)
}

/// Write `index`, which has no cache of its trees, with `cache` for one. gix
/// has no way to give an index one, so it goes behind what gix writes.
fn write_with(index: &File, cache: Option<&Cache>, at: &Path) -> Result<(), VcsError> {
    use gix::index::write::{Extensions, Options};
    const WHAT: &str = "write the index";
    let mut bytes = Vec::new();
    let options = Options {
        extensions: Extensions::None,
        skip_hash: true,
    };
    let (_, unhashed) = index.write_to(&mut bytes, options).or_failed(WHAT)?;
    bytes.truncate(bytes.len() - unhashed.as_slice().len());
    let whole =
        |cache: &&Cache| cache.num_entries.map(|n| n as usize) == Some(index.entries().len());
    if let Some(cache) = cache.filter(whole) {
        cache.write_to(&mut bytes).or_failed(WHAT)?;
    }
    let mut hash = gix::hash::hasher(unhashed.kind());
    hash.update(&bytes);
    let hash = hash.try_finalize().or_failed(WHAT)?;
    bytes.extend_from_slice(hash.as_slice());
    std::fs::write(at, bytes).or_failed(WHAT)
}

/// git's cache of the trees an index makes.
type Cache = gix::index::extension::Tree;

/// The cache of `tree`, called `name` in the one above it: read where `known`,
/// an earlier one, is of another tree.
fn cache_of(
    repo: &gix::Repository,
    tree: gix::ObjectId,
    name: &[u8],
    known: Option<&Cache>,
) -> Result<Cache, VcsError> {
    const WHAT: &str = "read a tree";
    if let Some(known) = known.filter(|known| known.id == tree && known.num_entries.is_some()) {
        return Ok(known.clone());
    }
    if name.is_empty() && known.is_none() {
        whole_trees::is_listed();
    }
    let mut files = 0;
    let mut children = Vec::new();
    let read = repo.find_tree(tree).or_failed(WHAT)?;
    for entry in read.iter() {
        let entry = entry.or_failed(WHAT)?;
        if !entry.mode().is_tree() {
            files += 1;
            continue;
        }
        let name = entry.filename().as_bytes();
        let known = known.and_then(|known| {
            let at = known
                .children
                .binary_search_by(|child| child.name.as_slice().cmp(name));
            at.ok().map(|at| &known.children[at])
        });
        let child = cache_of(repo, entry.object_id(), name, known)?;
        files += child.num_entries.unwrap_or_default();
        children.push(child);
    }
    Ok(Cache {
        name: name.into(),
        id: tree,
        num_entries: Some(files),
        children,
    })
}

/// Git keeps the trees below one shortest name first, where gix reads them by
/// name alone.
fn sort_as_git_does(cache: &mut Cache) {
    let below = &mut cache.children;
    below.sort_by(|a, b| (a.name.len(), &a.name).cmp(&(b.name.len(), &b.name)));
    below.iter_mut().for_each(sort_as_git_does);
}

/// The tree the entries of `index` make up, where git's cache in it says one.
/// Every change git makes to an entry drops the trees above it from the cache,
/// and so does an entry that is unmerged or only intended.
pub(in crate::jj) fn tree_of(index: &gix::index::State) -> Option<gix::ObjectId> {
    let whole = index.tree()?;
    let all_known = whole.num_entries.map(|n| n as usize) == Some(index.entries().len());
    all_known.then_some(whole.id)
}

/// Each path at which `staged`, what `index` holds, differs from `tree`, with
/// what the tree has there and what is staged.
#[cfg_attr(test, track_caller)]
pub(in crate::jj) fn staged_over(
    repo: &gix::Repository,
    index: &File,
    staged: &Entries,
    tree: gix::ObjectId,
) -> Result<Vec<blobs::Changed>, VcsError> {
    if let Some(own) = tree_of(index) {
        return blobs::changes(repo, Some(tree), own);
    }
    let held = entries_of_tree(repo, tree)?;
    let differing = differing(&held, staged).into_iter();
    Ok(differing
        .map(|path| {
            let (was, now) = (held.get(&path).copied(), staged.get(&path).copied());
            (path, was, now)
        })
        .collect())
}

/// Every file of `commit`'s tree.
#[cfg_attr(test, track_caller)]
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

#[cfg_attr(test, track_caller)]
pub(in crate::jj) fn entries_of_tree(
    repo: &gix::Repository,
    tree: gix::ObjectId,
) -> Result<Entries, VcsError> {
    entries_in(repo, tree, "read a tree")
}

#[cfg_attr(test, track_caller)]
fn entries_in(
    repo: &gix::Repository,
    tree: gix::ObjectId,
    what: &str,
) -> Result<Entries, VcsError> {
    if tree == gix::ObjectId::empty_tree(repo.object_hash()) {
        return Ok(Entries::new());
    }
    let state = whole_trees::list(repo, tree, what)?;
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

/// Bring the index from the tree `from`, `None` the empty one, to `to`: what is
/// staged on a path the move does not change stays staged.
pub(in crate::jj) fn bring(
    repo: &gix::Repository,
    from: Option<gix::ObjectId>,
    to: gix::ObjectId,
) -> Result<(), VcsError> {
    let changed = blobs::changes(repo, from, to)?;
    let mut index = open(repo)?;
    let stood_at_from = match from {
        Some(from) => tree_of(&index) == Some(from),
        None => index.entries().is_empty(),
    };
    let outside = super::sparse::outside(repo, &index, changed.iter().map(|(path, ..)| path))?;
    drop_paths(&mut index, changed.iter().map(|(path, ..)| path));
    for (path, _, goes) in &changed {
        if let Some(entry) = goes {
            let flags = outside_flags(&outside, path);
            put_flagged(&mut index, path, flags, *entry, stat_of(repo, path));
        }
    }
    write_put(
        repo,
        &mut index,
        &Put::unread(changed.into_iter().map(|(path, ..)| path)),
        stood_at_from.then_some(to),
    )
}

/// The files of `head` that `index` has too. A merge that stopped took what it
/// deletes out of the index and the checkout, and HEAD still has it.
pub(in crate::jj) fn still_indexed(mut head: Entries, index: &File) -> Entries {
    head.retain(|path, _| index.entry_range(path.as_str().into()).is_some());
    head
}

/// Rebuild the index as `goal`, each of `conflicts` unmerged, dropping whatever
/// was staged. A file of `read` is not read again while its stat data stays as
/// it was in every field.
pub(in crate::jj) fn reset_unmerged(
    repo: &gix::Repository,
    goal: &Goal,
    conflicts: &BTreeMap<String, Stages>,
    read: &Read,
) -> Result<(), VcsError> {
    let to = goal.files(repo)?;
    let mut index = open(repo)?;
    let was: Read = index
        .entries()
        .iter()
        .filter(|e| e.stage() == Stage::Unconflicted && e.stat != Stat::default())
        .map(|e| (e.path(&index).to_string(), ((e.mode, e.id), e.stat)))
        .collect();
    let outside = super::sparse::outside(repo, &index, to.keys())?;
    index.remove_entries(|_, _, _| true);
    let mut put = Put::default();
    for (path, entry) in to.iter().filter(|(path, _)| !conflicts.contains_key(*path)) {
        let stat = stat_of(repo, path);
        let now = Some(&(*entry, stat));
        if read.get(path) == now {
            put.read.insert(path.clone());
        } else if was.get(path) != now {
            put.unread.insert(path.clone());
        }
        let flags = outside_flags(&outside, path);
        put_flagged(&mut index, path, flags, *entry, stat);
    }
    for (path, stages) in conflicts {
        put_stages(&mut index, path, stages);
    }
    let tree = goal.tree().filter(|_| conflicts.is_empty());
    write_put(repo, &mut index, &put, tree)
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
    let put = Put::unread(paths.iter().map(|(path, _)| path.clone()));
    write_put(repo, &mut index, &put, None)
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

/// `tree` with each file of `changes` made to it: one that goes and that it
/// does not hold changes nothing, a directory of that name included.
pub(in crate::jj) fn changed_files(
    repo: &gix::Repository,
    tree: gix::ObjectId,
    mut changes: Changes,
) -> Result<gix::ObjectId, VcsError> {
    for path in changes.keys().cloned().collect::<Vec<_>>() {
        if changes[&path].is_none() && blobs::version_at(repo, Some(tree), &path)?.is_none() {
            changes.remove(&path);
        }
    }
    match changes.is_empty() {
        true => Ok(tree),
        false => changed_tree(repo, tree, &changes),
    }
}

/// An index of the files of `tree`, none of them read.
pub(in crate::jj) fn of_tree(
    repo: &gix::Repository,
    tree: gix::ObjectId,
) -> Result<File, VcsError> {
    if tree == gix::ObjectId::empty_tree(repo.object_hash()) {
        let empty = gix::index::State::new(repo.object_hash());
        return Ok(File::from_state(empty, repo.index_path()));
    }
    whole_trees::list(repo, tree, "read a tree")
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
    for_a_commit: bool,
}

impl<'r> Files<'r> {
    pub(in crate::jj) fn of(repo: &'r gix::Repository, index: &'r File) -> Result<Self, VcsError> {
        let converter = filters::Converter::beside(repo, index)?;
        Ok(Self {
            repo,
            index,
            converter,
            for_a_commit: false,
        })
    }

    /// [`Files::of`], refusing a file as [`filters::Converter::stored_to_commit`]
    /// does.
    pub(in crate::jj) fn for_a_commit(
        repo: &'r gix::Repository,
        index: &'r File,
    ) -> Result<Self, VcsError> {
        Ok(Self {
            for_a_commit: true,
            ..Self::of(repo, index)?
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
            let target = std::fs::read_link(&at).or_failed(&format!("read {path}"))?;
            let id = blob(target.as_os_str().as_encoded_bytes())?;
            return Ok(Some((Mode::SYMLINK, id)));
        }
        if meta.is_dir() {
            let nested = gix::open(&at)
                .ok()
                .and_then(|r| r.head_id().ok().map(|id| id.detach()));
            return Ok(nested.map(|id| (Mode::COMMIT, id)));
        }
        let mut file = std::fs::File::open(&at).or_failed(&format!("read {path}"))?;
        let stored = match self.for_a_commit {
            true => self.converter.stored_to_commit(path, &mut file)?,
            false => self.converter.stored(path, &mut file)?,
        };
        let id = blob(&stored)?;
        let mode = modes::of_file(self.repo, &meta, held_mode(self.index, path));
        Ok(Some((mode, id)))
    }

    /// What git writes to the file at `path` where it stores `stored`.
    pub(in crate::jj) fn written(
        &mut self,
        path: &str,
        stored: &[u8],
    ) -> Result<Vec<u8>, VcsError> {
        self.converter.written(path, stored)
    }

    /// The blob git would store for the file at `path`, stored.
    pub(in crate::jj) fn stored(&mut self, path: &str) -> Result<Version, VcsError> {
        let repo = self.repo;
        self.read(path, |bytes| {
            Ok(repo.write_blob(bytes).or_failed("store a file")?.detach())
        })
    }

    /// What git would call the file at `path` if it held `bytes`.
    pub(in crate::jj) fn blob_of(
        &mut self,
        path: &str,
        mut bytes: &[u8],
    ) -> Result<gix::ObjectId, VcsError> {
        blob_id(&self.converter.stored(path, &mut bytes)?)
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

/// [`Files::stored`], of one file.
pub(in crate::jj) fn stored(
    repo: &gix::Repository,
    index: &File,
    path: &str,
) -> Result<Version, VcsError> {
    Files::of(repo, index)?.stored(path)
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
            let found = {
                let mut files = Files::for_a_commit(repo, &index)?;
                paths
                    .iter()
                    .map(|p| Ok(((*p).to_owned(), files.stored(p)?)))
                    .collect::<Result<Vec<_>, VcsError>>()?
            };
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
            let path = crate::path_spelling::weave_relative(path);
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
        .map_err(|e| failed(format!("read {path} as the next commit holds it"), e))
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
