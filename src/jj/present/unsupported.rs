//! What the jj engine cannot take: a repository refused by name, with the way
//! out, before anything is written.

use super::{blobs, index};
use crate::jj::{failed, OrFailed};
use crate::liveness::{self, LockedFile};
use crate::path_spelling::{resolve, CanonicalPath};
use crate::state_file::StateFile;
use crate::vcs::{CommitId, VcsError, Why};
use gix::bstr::{BStr, ByteSlice};
use std::collections::BTreeMap;
use std::path::Path;

const EXTENSIONS_GIT_KNOWS: [&str; 9] = [
    "compatobjectformat",
    "noop",
    "noop-v1",
    "objectformat",
    "partialclone",
    "preciousobjects",
    "refstorage",
    "relativeworktrees",
    "worktreeconfig",
];

const WITHOUT_TREES: &str = "tree:0";

fn refusal(dir: &Path, why: impl std::fmt::Display) -> VcsError {
    VcsError::unreadable(
        dir.to_path_buf(),
        format!("the jj engine cannot take this repository: {why}; the git engine handles it"),
    )
}

/// Refuse a store on a file system that holds no file locks, which every
/// write to a store needs. Creates nothing: the lock file is opened where it
/// exists, else the store's HEAD, for reading. Costs a file opened, a shared
/// lock taken and let go, and the file closed.
pub(in crate::jj) fn without_file_locks(
    repo: &gix::Repository,
    dir: &Path,
) -> Result<(), VcsError> {
    let common_dir = CanonicalPath::of(repo.common_dir()).into_path_buf();
    let lock = StateFile::StoreLock.in_dir(&common_dir);
    let (file, at) = match std::fs::File::open(lock.reported()) {
        Ok(file) => (file, lock.reported()),
        Err(_) => {
            let head = common_dir.join("HEAD");
            let file = std::fs::File::open(&head).or_failed("read the store's HEAD")?;
            (file, head)
        }
    };
    match liveness::try_hold_shared(&LockedFile::new(file), &at) {
        liveness::Hold::Unavailable => Err(refusal(
            dir,
            format!(
                "{} is on a file system with no file locks, which every write to a store needs",
                at.display()
            ),
        )),
        liveness::Hold::Taken | liveness::Hold::Busy => Ok(()),
    }
}

/// Refuse a merge that asks for each of `drivers`, given with the paths that
/// name it, where none can be run.
pub(in crate::jj) fn merge_drivers(
    repo: &gix::Repository,
    drivers: &BTreeMap<String, Vec<String>>,
) -> Result<(), VcsError> {
    if drivers.is_empty() {
        return Ok(());
    }
    let named = drivers
        .iter()
        .map(|(driver, paths)| format!("{driver} (for {})", paths.join(", ")));
    let common_dir = CanonicalPath::of(repo.common_dir()).into_path_buf();
    let attributes = common_dir.join("info").join("attributes");
    let said = format!(
        "this merge needs a merge driver, which the jj engine cannot run on Windows: {}. The git \
         engine, a build of rwv without the jj engine, runs it. To merge such a file line by \
         line instead, add the line `<path> !merge` to {}",
        named.collect::<Vec<_>>().join(", "),
        attributes.display(),
    );
    let dir = repo.workdir().unwrap_or(repo.git_dir());
    Err(VcsError::refused(dir, Why::MergeDriver(said)))
}

/// The letters HFS+ leaves out when it compares two names.
fn is_left_out(letter: char) -> bool {
    matches!(letter as u32, 0x200c..=0x200f | 0x202a..=0x202e | 0x206a..=0x206f | 0xfeff)
}

/// Why the jj engine cannot hold a file at `path`.
fn unusable(path: &BStr) -> Option<&'static str> {
    let Ok(text) = path.to_str() else {
        return Some("which is not UTF-8");
    };
    let is_jjs = |name: &str| {
        let letters = name.chars().filter(|letter| !is_left_out(*letter));
        letters.flat_map(char::to_lowercase).eq(".jj".chars())
    };
    text.split('/')
        .any(is_jjs)
        .then_some("which names jj's own directory on some disks")
}

fn first_unusable<'a>(
    mut paths: impl Iterator<Item = &'a BStr>,
) -> Option<(&'a BStr, &'static str)> {
    paths.find_map(|path| Some((path, unusable(path)?)))
}

/// Refuse a repository the jj engine would read wrongly, in the order of what
/// each check costs: its configuration, a file under its git directory, then
/// every path in its index.
pub(in crate::jj) fn at_open(repo: &gix::Repository, dir: &Path) -> Result<(), VcsError> {
    let config = repo.config_snapshot();
    let file = config.plumbing();
    if config.integer("core.repositoryFormatVersion") == Some(1) {
        let unknown = file
            .sections_by_name("extensions")
            .into_iter()
            .flatten()
            .flat_map(|section| section.body().value_names().collect::<Vec<_>>())
            .find(|name| !EXTENSIONS_GIT_KNOWS.contains(&name.to_lowercase().as_str()));
        if let Some(name) = unknown {
            return Err(refusal(
                dir,
                format!("it uses extensions.{name}, which git does not know"),
            ));
        }
    }
    if config.string("core.worktree").is_some() {
        let stands_here = repo
            .workdir()
            .and_then(|workdir| Some((resolve(workdir).ok()?, resolve(dir).ok()?)))
            .is_some_and(|(workdir, here)| workdir == here);
        if !stands_here {
            return Err(refusal(
                dir,
                "core.worktree names another directory than this checkout",
            ));
        }
    }
    if config.string("attr.tree").is_some() {
        return Err(refusal(
            dir,
            "attr.tree has git take its attributes from a commit and not from the files",
        ));
    }
    let without_trees = file
        .sections_by_name("remote")
        .into_iter()
        .flatten()
        .any(|section| {
            section
                .body()
                .values("partialclonefilter")
                .iter()
                .any(|filter| filter.as_slice() == WITHOUT_TREES.as_bytes())
        });
    if without_trees {
        return Err(refusal(
            dir,
            format!("it is a partial clone with {WITHOUT_TREES}, which holds no trees to read"),
        ));
    }
    if repo.common_dir().join("info").join("grafts").exists() {
        return Err(refusal(
            dir,
            "info/grafts joins history jj does not see; `git replace --convert-graft-file` turns it into replace refs",
        ));
    }
    // An index that does not read refuses each read of what the checkout holds.
    let Ok(held) = index::open(repo) else {
        return Ok(());
    };
    match first_unusable(held.entries().iter().map(|entry| entry.path(&held))) {
        Some((path, why)) => Err(refusal(
            dir,
            format!("the checkout tracks the path {path:?}, {why}"),
        )),
        None => Ok(()),
    }
}

/// Refuse a commit whose tree holds a path the jj engine cannot, before it is
/// brought to a checkout whose files are those of `from`, edited at `edited`.
/// Every other path of `from` is in the index, which [`at_open`] reads.
pub(in crate::jj) fn names_in<'a>(
    repo: &gix::Repository,
    from: Option<&CommitId>,
    commit: &CommitId,
    edited: impl Iterator<Item = &'a str>,
) -> Result<(), VcsError> {
    let from = from.map(|from| blobs::tree_of(repo, from)).transpose()?;
    let tree = blobs::tree_of(repo, commit)?;
    let changed = blobs::changes_by_name(repo, from, tree).map_err(|e| {
        failed(
            format!("read the files of commit {commit}"),
            format!("{e:#}"),
        )
    })?;
    let brought = changed.iter().filter(|(_, (_, now))| now.is_some());
    let mut kept = Vec::new();
    for path in edited {
        if blobs::version_at(repo, Some(tree), path)?.is_some() {
            kept.push(BStr::new(path));
        }
    }
    match first_unusable(brought.map(|(path, _)| path.as_bstr()).chain(kept)) {
        Some((path, why)) => Err(refusal(
            repo.workdir().unwrap_or(repo.git_dir()),
            format!("commit {commit} holds the path {path:?}, {why}"),
        )),
        None => Ok(()),
    }
}
