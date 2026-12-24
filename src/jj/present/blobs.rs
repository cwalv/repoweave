//! Whether the store holds the content a step reads, asked while nothing has
//! moved: a tree names a blob whether or not it is there, and a write that
//! finds one missing stops half way. A partial clone fetches what it lacks.

use super::{index, sparse};
use crate::jj::history::JjHistory;
use crate::jj::{by_git, commit_id, failed, oid, reach, whole_trees, OrFailed};
use crate::vcs::{CommitId, History as _, Integration, Range, VcsError};
use gix::bstr::{BString, ByteSlice as _};
use gix::index::entry::Mode;
use gix::validate::path::component;
use index::Version;
use std::collections::{BTreeMap, BTreeSet};

const READ: &str = "read what a step changes";

/// A path a change makes other, with what it held and what it holds then.
pub(in crate::jj) type Changed = (String, Version, Version);

pub(in crate::jj) fn tree_of(
    git: &gix::Repository,
    commit: &CommitId,
) -> Result<gix::ObjectId, VcsError> {
    let commit = git.find_commit(oid(commit)).or_failed(READ)?;
    Ok(commit.tree_id().or_failed(READ)?.detach())
}

/// The tree of a commit's `parent`: none for a root, nor for the last commit a
/// shallow store holds.
pub(super) fn tree_below(
    git: &gix::Repository,
    parent: Option<&CommitId>,
) -> Result<Option<gix::ObjectId>, VcsError> {
    let held = parent.filter(|parent| git.has_object(oid(parent)));
    held.map(|parent| tree_of(git, parent)).transpose()
}

/// The files that differ between two trees, `None` the empty one, read
/// without the directories the two share.
#[cfg_attr(test, track_caller)]
pub(in crate::jj) fn changes(
    git: &gix::Repository,
    from: Option<gix::ObjectId>,
    to: gix::ObjectId,
) -> Result<Vec<Changed>, VcsError> {
    let found = changes_by_name(git, from, to)?.into_iter();
    Ok(found
        .map(|(path, (was, now))| (path.to_string(), was, now))
        .collect())
}

/// [`changes`] from one commit to another, `None` one with no files.
#[cfg_attr(test, track_caller)]
pub(in crate::jj) fn changes_between(
    git: &gix::Repository,
    from: Option<&CommitId>,
    to: Option<&CommitId>,
) -> Result<Vec<Changed>, VcsError> {
    let from = from.map(|from| tree_of(git, from)).transpose()?;
    changes(git, from, tree_or_empty(git, to)?).map_err(|e| match to {
        Some(to) => failed(format!("read the files of commit {to}"), format!("{e:#}")),
        None => e,
    })
}

/// The tree of a commit, `None` one with no files.
pub(in crate::jj) fn tree_or_empty(
    git: &gix::Repository,
    commit: Option<&CommitId>,
) -> Result<gix::ObjectId, VcsError> {
    match commit {
        Some(commit) => tree_of(git, commit),
        None => Ok(gix::ObjectId::empty_tree(git.object_hash())),
    }
}

/// The paths `to` has and `from`, `None` the empty tree, has not.
#[cfg_attr(test, track_caller)]
pub(in crate::jj) fn added(
    git: &gix::Repository,
    from: Option<gix::ObjectId>,
    to: gix::ObjectId,
) -> Result<Vec<String>, VcsError> {
    let changed = changes(git, from, to)?.into_iter();
    Ok(changed
        .filter(|(_, was, _)| was.is_none())
        .map(|(path, ..)| path)
        .collect())
}

/// Which names a tree may not hold: git's own, however a disk spells them.
fn names_not_taken(git: &gix::Repository) -> component::Options {
    let config = git.config_snapshot();
    let set = |key: &str, unset: bool| config.boolean(key).unwrap_or(unset);
    component::Options {
        protect_windows: cfg!(windows),
        protect_hfs: set("core.protectHFS", cfg!(target_os = "macos")),
        protect_ntfs: set("core.protectNTFS", true),
    }
}

/// [`changes`], by the names git has, which need not be UTF-8.
#[cfg_attr(test, track_caller)]
pub(super) fn changes_by_name(
    git: &gix::Repository,
    from: Option<gix::ObjectId>,
    to: gix::ObjectId,
) -> Result<BTreeMap<BString, (Version, Version)>, VcsError> {
    use gix::object::tree::diff::ChangeDetached as Change;
    let empty = gix::ObjectId::empty_tree(git.object_hash());
    if from == Some(to) || from.is_none() && to == empty {
        return Ok(BTreeMap::new());
    }
    if from.is_none_or(|from| from == empty) || to == empty {
        whole_trees::is_listed();
    }
    let from = from
        .map(|from| git.find_tree(from))
        .transpose()
        .or_failed(READ)?;
    let to = git.find_tree(to).or_failed(READ)?;
    let version =
        |mode: gix::objs::tree::EntryMode, id| (!mode.is_tree()).then(|| (Mode::from(mode), id));
    let mut found: BTreeMap<BString, (Version, Version)> = BTreeMap::new();
    let differs = git.diff_tree_to_tree(from.as_ref(), Some(&to), gix::diff::Options::default());
    // gix reads the index here, for attributes, and its error does not name it.
    if differs.is_err() {
        index::open(git)?;
    }
    for change in differs.or_failed(READ)? {
        let (path, was, now) = match change {
            Change::Addition {
                location,
                entry_mode,
                id,
                ..
            } => (location, None, version(entry_mode, id)),
            Change::Deletion {
                location,
                entry_mode,
                id,
                ..
            } => (location, version(entry_mode, id), None),
            Change::Modification {
                location,
                previous_entry_mode,
                previous_id,
                entry_mode,
                id,
            } => (
                location,
                version(previous_entry_mode, previous_id),
                version(entry_mode, id),
            ),
            Change::Rewrite { .. } => unreachable!("renames are not looked for"),
        };
        let held = found.entry(path).or_default();
        held.0 = held.0.or(was);
        held.1 = held.1.or(now);
    }
    found.retain(|_, (was, now)| was != now);
    let options = names_not_taken(git);
    for (path, (_, now)) in &found {
        let Some((mode, _)) = now else { continue };
        let mut parts = path.split_str("/").peekable();
        while let Some(part) = parts.next() {
            let is_link = parts.peek().is_none() && *mode == Mode::SYMLINK;
            let link = is_link.then_some(component::Mode::Symlink);
            gix::validate::path::component(part.as_bstr(), link, options)
                .or_failed(&format!("take in the path {path:?}"))?;
        }
    }
    Ok(found)
}

pub(in crate::jj) fn version_at(
    git: &gix::Repository,
    tree: Option<gix::ObjectId>,
    path: &str,
) -> Result<Version, VcsError> {
    let Some(tree) = tree else {
        return Ok(None);
    };
    let tree = git.find_tree(tree).or_failed(READ)?;
    let found = tree.lookup_entry_by_path(path).or_failed(READ)?;
    Ok(found
        .filter(|entry| !entry.mode().is_tree())
        .map(|entry| (Mode::from(entry.mode()), entry.object_id())))
}

type Blobs = BTreeSet<(String, gix::ObjectId)>;

fn add(blobs: &mut Blobs, path: &str, version: Version) {
    if let Some((_, id)) = version.filter(|(mode, _)| *mode != Mode::COMMIT) {
        blobs.insert((path.to_owned(), id));
    }
}

/// The blobs a step reads that takes the files from one tree to another, with
/// changes merged in on the way.
struct Reads<'a> {
    git: &'a gix::Repository,
    stands: Option<gix::ObjectId>,
    onto: Option<gix::ObjectId>,
    /// What a merged change that met no other left at its path.
    taken: BTreeMap<String, Version>,
    /// Paths two sides changed, whose result is made of the versions merged.
    mixed: BTreeSet<String>,
    merged: Blobs,
    /// What a search for renames compares and goes without where it must.
    compared: Blobs,
}

impl<'a> Reads<'a> {
    fn of(
        git: &'a gix::Repository,
        stands: Option<gix::ObjectId>,
        onto: Option<gix::ObjectId>,
    ) -> Self {
        Self {
            git,
            stands,
            onto,
            taken: BTreeMap::new(),
            mixed: BTreeSet::new(),
            merged: Blobs::new(),
            compared: Blobs::new(),
        }
    }

    fn merge(&mut self, from: Option<gix::ObjectId>, to: gix::ObjectId) -> Result<(), VcsError> {
        for (path, was, now) in changes(self.git, from, to)? {
            let held = match self.taken.get(&path) {
                Some(taken) => *taken,
                None => version_at(self.git, self.onto, &path)?,
            };
            if !self.mixed.contains(&path) && (held == was || held == now) {
                if now.is_none() {
                    add(&mut self.compared, &path, was);
                }
                self.taken.insert(path, now);
                continue;
            }
            for version in [was, now, held] {
                add(&mut self.merged, &path, version);
            }
            self.mixed.insert(path);
        }
        Ok(())
    }

    /// The files the step writes, once every change is merged.
    fn written(&self) -> Result<Blobs, VcsError> {
        let mut now: BTreeMap<String, Version> = match self.onto {
            Some(onto) if self.stands != self.onto => changes(self.git, self.stands, onto)?
                .into_iter()
                .map(|(path, _, now)| (path, now))
                .collect(),
            _ => BTreeMap::new(),
        };
        for (path, taken) in &self.taken {
            match *taken == version_at(self.git, self.stands, path)? {
                true => now.remove(path),
                false => now.insert(path.clone(), *taken),
            };
        }
        let mut written = Blobs::new();
        for (path, version) in now {
            if !self.mixed.contains(&path) {
                add(&mut written, &path, version);
            }
        }
        let left_out = match self.git.workdir() {
            Some(_) => {
                let paths: Vec<String> = written.iter().map(|(path, _)| path.clone()).collect();
                sparse::outside(self.git, &index::open(self.git)?, &paths)?
            }
            None => BTreeSet::new(),
        };
        written.retain(|(path, _)| !left_out.contains(path));
        Ok(written)
    }

    fn hold(self, written: Blobs) -> Result<(), VcsError> {
        let mut read = self.merged;
        read.extend(written);
        hold(self.git, &read, &self.compared)
    }
}

fn lacking(git: &gix::Repository, blobs: &Blobs) -> Blobs {
    let lacks = blobs.iter().filter(|(_, id)| !git.has_object(id));
    lacks.cloned().collect()
}

/// The remotes a partial clone was promised its missing objects by.
fn promisors(git: &gix::Repository) -> Vec<String> {
    let config = git.config_snapshot();
    let named = config.string("extensions.partialClone");
    let mut found: Vec<String> = named.iter().map(|name| name.to_string()).collect();
    for remote in git.remote_names() {
        let remote = remote.to_string();
        let promises = config.boolean(format!("remote.{remote}.promisor").as_str());
        if promises == Some(true) && !found.contains(&remote) {
            found.push(remote);
        }
    }
    found
}

pub(super) fn is_partial(git: &gix::Repository) -> bool {
    !promisors(git).is_empty()
}

fn hold(git: &gix::Repository, read: &Blobs, compared: &Blobs) -> Result<(), VcsError> {
    let mut wanted = lacking(git, read);
    wanted.extend(lacking(git, compared));
    if wanted.is_empty() {
        return Ok(());
    }
    let at = git.workdir().unwrap_or(git.git_dir());
    let mut unfetched = None;
    for remote in promisors(git) {
        let ids: BTreeSet<gix::ObjectId> = wanted.iter().map(|(_, id)| *id).collect();
        let fetched = by_git::fetch_promised(at, &remote, &ids);
        unfetched = fetched.err().map(|e| (remote, e));
        wanted = lacking(git, &wanted);
        if wanted.is_empty() {
            return Ok(());
        }
    }
    let lacks = lacking(git, read);
    if lacks.is_empty() {
        return Ok(());
    }
    Err(match unfetched {
        Some((remote, e)) => failed(
            format!("fetch {} from {remote}", named(&lacks)),
            format!("this partial clone does not hold it, so nothing was moved: {e:#}"),
        ),
        None => failed(
            format!("read {}", named(&lacks)),
            format!(
                "the repository at {} names this content and does not hold it, so nothing \
                 was moved; `git fetch --refetch <remote>` gets it again from a remote that \
                 has it",
                git.common_dir().display()
            ),
        ),
    })
}

fn named(blobs: &Blobs) -> String {
    const SHOWN: usize = 10;
    let paths: BTreeSet<&str> = blobs.iter().map(|(path, _)| path.as_str()).collect();
    let shown: Vec<&str> = paths.iter().take(SHOWN).copied().collect();
    match paths.len().saturating_sub(SHOWN) {
        0 => shown.join(", "),
        more => format!("{} and {more} more", shown.join(", ")),
    }
}

/// Before the files go from `from`, `None` where none stand, to `to`; those
/// at `edited` are merged with what stands there.
pub(in crate::jj) fn before_a_move<'a>(
    git: &gix::Repository,
    from: Option<&CommitId>,
    to: &CommitId,
    edited: impl Iterator<Item = &'a str>,
) -> Result<(), VcsError> {
    let from = from.map(|from| tree_of(git, from)).transpose()?;
    let to = tree_of(git, to)?;
    let mut reads = Reads::of(git, from, Some(to));
    for path in edited {
        let (was, now) = (
            version_at(git, from, path)?,
            version_at(git, Some(to), path)?,
        );
        if was != now {
            add(&mut reads.merged, path, was);
        }
    }
    let written = reads.written()?;
    reads.hold(written)
}

/// Before `theirs` is merged into `ours` with no file written.
pub(in crate::jj) fn before_a_merge(
    git: &gix::Repository,
    ours: &CommitId,
    theirs: &CommitId,
) -> Result<(), VcsError> {
    let reads = merging(git, ours, theirs)?;
    reads.hold(Blobs::new())
}

fn merging<'a>(
    git: &'a gix::Repository,
    ours: &CommitId,
    theirs: &CommitId,
) -> Result<Reads<'a>, VcsError> {
    let base = reach::merge_bases(git, ours, theirs)?;
    let base = base.first().map(|base| tree_of(git, base)).transpose()?;
    let stands = Some(tree_of(git, ours)?);
    let mut reads = Reads::of(git, stands, stands);
    reads.merge(base, tree_of(git, theirs)?)?;
    Ok(reads)
}

/// Before `how` is integrated into the checkout of `git`, which stands on
/// `start`.
pub(in crate::jj) fn before_integrating(
    git: &gix::Repository,
    start: &CommitId,
    how: &Integration,
) -> Result<(), VcsError> {
    let stands = Some(tree_of(git, start)?);
    let reads = match how {
        Integration::Merge { with, .. } => merging(git, start, with)?,
        Integration::Replay { onto, from, .. } => {
            let mut reads = Reads::of(git, stands, Some(tree_of(git, onto)?));
            let history = JjHistory {
                opened_at: git.common_dir().to_path_buf(),
            };
            let replayed = history.commits(&Range::beyond(start, from))?;
            for commit in replayed.iter().rev().filter(|c| c.parents.len() <= 1) {
                let below = tree_below(git, commit.parents.first())?;
                reads.merge(below, tree_of(git, &commit.id)?)?;
            }
            reads
        }
        Integration::Copy {
            commits, mainline, ..
        } => {
            let mut reads = Reads::of(git, stands, stands);
            for commit in commits {
                let read = git.find_commit(oid(commit)).or_failed(READ)?;
                let nth = mainline.unwrap_or(1).saturating_sub(1);
                let below = read.parent_ids().nth(nth).map(|id| commit_id(id.detach()));
                let below = tree_below(git, below.as_ref())?;
                reads.merge(below, tree_of(git, commit)?)?;
            }
            reads
        }
    };
    let written = reads.written()?;
    reads.hold(written)
}
