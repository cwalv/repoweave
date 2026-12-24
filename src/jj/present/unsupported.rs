//! What the jj engine cannot take: a repository refused by name, with the way
//! out, before anything is written.

use super::index;
use crate::jj::{oid, OrFailed};
use crate::vcs::{CommitId, VcsError};
use gix::bstr::ByteSlice;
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

/// The letters HFS+ leaves out when it compares two names.
fn is_left_out(letter: char) -> bool {
    matches!(letter as u32, 0x200c..=0x200f | 0x202a..=0x202e | 0x206a..=0x206f | 0xfeff)
}

/// Why the jj engine cannot hold a file at `path`.
fn unusable(path: &gix::bstr::BStr) -> Option<&'static str> {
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

fn first_unusable(held: &gix::index::State) -> Option<(&gix::bstr::BStr, &'static str)> {
    held.entries().iter().find_map(|entry| {
        let path = entry.path(held);
        Some((path, unusable(path)?))
    })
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
            .and_then(|workdir| Some((workdir.canonicalize().ok()?, dir.canonicalize().ok()?)))
            .is_some_and(|(workdir, here)| workdir == here);
        if !stands_here {
            return Err(refusal(
                dir,
                "core.worktree names another directory than this checkout",
            ));
        }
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
    match first_unusable(&held) {
        Some((path, why)) => Err(refusal(
            dir,
            format!("the index holds the path {path:?}, {why}"),
        )),
        None => Ok(()),
    }
}

/// Refuse a commit whose tree holds a path the jj engine cannot, before it is
/// brought in.
pub(in crate::jj) fn names_in(repo: &gix::Repository, commit: &CommitId) -> Result<(), VcsError> {
    let tree = repo
        .find_commit(oid(commit))
        .or_failed("read a commit")?
        .tree_id()
        .or_failed("read a commit's tree")?
        .detach();
    if tree == gix::ObjectId::empty_tree(repo.object_hash()) {
        return Ok(());
    }
    let what = format!("read the files of commit {commit}");
    let state = repo.index_from_tree(&tree).or_failed(&what)?;
    match first_unusable(&state) {
        Some((path, why)) => Err(refusal(
            repo.workdir().unwrap_or(repo.git_dir()),
            format!("commit {commit} holds the path {path:?}, {why}"),
        )),
        None => Ok(()),
    }
}
