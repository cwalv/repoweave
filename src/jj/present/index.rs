//! Git's index: read as what a git user staged, and written so that nothing
//! staged is lost when a checkout moves. jj-lib's own index writers are
//! private, rebuild it from a tree, and list new files as intent-to-add.

use crate::jj::{failed, oid, pending, OrFailed};
use crate::vcs::{BusyBy, CommitId, VcsError, Why};
use gix::bstr::{BStr, ByteSlice};
use gix::index::entry::{Flags, Mode, Stage, Stat};
use gix::index::File;
use std::collections::BTreeMap;
use std::path::Path;

pub(in crate::jj) type Entries = BTreeMap<String, (Mode, gix::ObjectId)>;

pub(in crate::jj) fn open(repo: &gix::Repository) -> Result<File, VcsError> {
    let at = repo.index_path();
    if !at.exists() {
        return Ok(File::from_state(
            gix::index::State::new(repo.object_hash()),
            at,
        ));
    }
    let mut index = repo.open_index().or_failed("read the index")?;
    forget_racy_stats(&mut index);
    Ok(index)
}

/// git reads a file as old as the index again, since an edit in the same
/// second can leave its stat data as it was. Written back later, the index
/// would be newer than that edit and hide it.
fn forget_racy_stats(index: &mut File) {
    let read_at = index.timestamp();
    for entry in index.entries_mut() {
        if entry.stat.is_racy(read_at, Default::default()) {
            entry.stat = Stat::default();
        }
    }
}

/// Write the index under its lock: the one the write under way holds, or one
/// taken for this alone.
fn write(repo: &gix::Repository, index: &mut File) -> Result<(), VcsError> {
    let at = repo.index_path();
    let hold = pending::enter(repo.common_dir())?;
    let started = std::time::Instant::now();
    let _lock = loop {
        match hold.lock(&at)? {
            Some(lock) => break lock,
            None if started.elapsed() < std::time::Duration::from_secs(1) => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            None => {
                let dir = repo.workdir().unwrap_or(repo.git_dir());
                return Err(VcsError::refused(dir, Why::Busy(BusyBy::VcsMark)));
            }
        }
    };
    let staged = repo.git_dir().join("rwv-index");
    write_to(index, &staged)?;
    std::fs::rename(&staged, &at).or_failed("write the index")
}

pub(in crate::jj) fn write_to(index: &mut File, at: &Path) -> Result<(), VcsError> {
    index.sort_entries();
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
    entries_of_tree(repo, tree)
}

pub(in crate::jj) fn entries_of_tree(
    repo: &gix::Repository,
    tree: gix::ObjectId,
) -> Result<Entries, VcsError> {
    if tree == gix::ObjectId::empty_tree(repo.object_hash()) {
        return Ok(Entries::new());
    }
    let state = repo.index_from_tree(&tree).or_failed("read a tree")?;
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
    index.dangerously_push_entry(
        stat,
        entry.1,
        Flags::from_stage(stage),
        entry.0,
        BStr::new(path),
    );
}

fn drop_paths<'a>(index: &mut File, paths: impl IntoIterator<Item = &'a String>) {
    let paths: std::collections::BTreeSet<&[u8]> =
        paths.into_iter().map(|p| p.as_bytes()).collect();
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
    drop_paths(&mut index, &changed);
    let mut files = Files::of(repo)?;
    for path in &changed {
        if let Some(entry) = to.get(path) {
            let stat = files.stat_holding(&index, path, entry)?;
            put(&mut index, path, Stage::Unconflicted, *entry, stat);
        }
    }
    write(repo, &mut index)
}

/// Rebuild the index as `to`, dropping whatever was staged.
pub(in crate::jj) fn reset(repo: &gix::Repository, to: &Entries) -> Result<(), VcsError> {
    let mut index = open(repo)?;
    let was: BTreeMap<String, ((Mode, gix::ObjectId), Stat)> = index
        .entries()
        .iter()
        .filter(|e| e.stage() == Stage::Unconflicted && e.stat != Stat::default())
        .map(|e| (e.path(&index).to_string(), ((e.mode, e.id), e.stat)))
        .collect();
    index.remove_entries(|_, _, _| true);
    let mut files = Files::of(repo)?;
    for (path, entry) in to {
        let known = was
            .get(path)
            .filter(|(held, stat)| held == entry && *stat == stat_of(repo, path));
        let stat = match known {
            Some((_, stat)) => *stat,
            None => files.stat_holding(&index, path, entry)?,
        };
        put(&mut index, path, Stage::Unconflicted, *entry, stat);
    }
    write(repo, &mut index)
}

/// The three versions of a conflicted path, as git numbers its stages: the
/// base, HEAD's side, the other side.
pub(in crate::jj) type Stages = [Option<(Mode, gix::ObjectId)>; 3];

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
pub(in crate::jj) fn unmerged(index: &File) -> BTreeMap<String, Stages> {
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
    drop_paths(&mut index, paths.iter().map(|(path, _)| path));
    let mut files = Files::of(repo)?;
    for (path, versions) in paths {
        match versions {
            Versions::None => {}
            Versions::Merged(entry) => {
                let stat = files.stat_holding(&index, path, entry)?;
                put(&mut index, path, Stage::Unconflicted, *entry, stat);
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
    write(repo, &mut index)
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
        let kind = mode
            .to_tree_entry_mode()
            .ok_or_else(|| failed("write a tree", format!("{path} has no tree mode")))?
            .kind();
        tree.upsert(path.as_str(), kind, *id)
            .or_failed("write a tree")?;
    }
    Ok(tree.write().or_failed("write a tree")?.detach())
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

/// A checkout's files, read as git would store them: line endings converted
/// and filters run as git's settings say.
pub(in crate::jj) struct Files<'r> {
    repo: &'r gix::Repository,
    filters: gix::filter::Pipeline<'r>,
}

impl<'r> Files<'r> {
    pub(in crate::jj) fn of(repo: &'r gix::Repository) -> Result<Self, VcsError> {
        let (filters, _) = repo.filter_pipeline(None).or_failed("open the filters")?;
        Ok(Self { repo, filters })
    }

    fn read(
        &mut self,
        index: &File,
        path: &str,
        mut blob: impl FnMut(&[u8]) -> Result<gix::ObjectId, VcsError>,
    ) -> Result<Option<(Mode, gix::ObjectId)>, VcsError> {
        use gix::filter::plumbing::pipeline::convert::ToGitOutcome;
        let top = self.repo.workdir().expect("a checkout has files");
        let at = top.join(path);
        let meta = match at.symlink_metadata() {
            Ok(meta) if cut_off_by(top, path).is_none() => meta,
            _ => return Ok(None),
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
        let file = std::fs::File::open(&at).or_failed("read a file")?;
        let converted = self
            .filters
            .convert_to_git(file, Path::new(path), index)
            .or_failed("store a file as git does")?;
        let mut bytes = Vec::new();
        let id = match converted {
            ToGitOutcome::Unchanged(mut plain) => {
                std::io::Read::read_to_end(&mut plain, &mut bytes).or_failed("read a file")?;
                blob(&bytes)?
            }
            ToGitOutcome::Process(mut filtered) => {
                std::io::Read::read_to_end(&mut filtered, &mut bytes).or_failed("read a file")?;
                blob(&bytes)?
            }
            ToGitOutcome::Buffer(bytes) => blob(bytes)?,
        };
        let mode = match executable(self.repo, &meta) {
            true => Mode::FILE_EXECUTABLE,
            false => Mode::FILE,
        };
        Ok(Some((mode, id)))
    }

    /// What git would call the file at `path`, nothing stored.
    pub(in crate::jj) fn entry(
        &mut self,
        index: &File,
        path: &str,
    ) -> Result<Option<(Mode, gix::ObjectId)>, VcsError> {
        self.read(index, path, blob_id)
    }

    /// The stat data for an entry of `path` that says `entry`: none where the
    /// file holds something else, so that git reads it. It is taken before
    /// the file is read, so an edit in between shows.
    fn stat_holding(
        &mut self,
        index: &File,
        path: &str,
        entry: &(Mode, gix::ObjectId),
    ) -> Result<Stat, VcsError> {
        let stat = stat_of(self.repo, path);
        Ok(match self.entry(index, path)? == Some(*entry) {
            true => stat,
            false => Stat::default(),
        })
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
    Files::of(repo)?.read(index, path, |bytes| {
        Ok(repo.write_blob(bytes).or_failed("store a file")?.detach())
    })
}

#[cfg(unix)]
fn executable(repo: &gix::Repository, meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    repo.config_snapshot().boolean("core.fileMode") != Some(false)
        && meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_: &gix::Repository, _: &std::fs::Metadata) -> bool {
    false
}

/// [`Staging`](crate::vcs::Staging), on git's index.
pub(in crate::jj) fn stage(
    repo: &gix::Repository,
    head: Option<&CommitId>,
    staging: crate::vcs::Staging<'_>,
) -> Result<(), VcsError> {
    use crate::vcs::Staging;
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
