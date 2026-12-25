//! Files a user's own `jj` put into a commit as they stood on disk. It converts
//! nothing, so where git converts, such a commit holds what git never stores.

use super::blobs::{self, Changed};
use super::converting::OPERATOR;
use super::filters::{is_file, Converter};
use super::index;
use crate::jj::engine::{self, jj_id, rwv_id, JjId};
use crate::jj::{failed, oid, OrFailed};
use crate::vcs::{CommitId, CommitInfo, VcsError};
use futures::StreamExt as _;
use gix::bstr::ByteSlice as _;
use gix::index::entry::Mode;
use jj_lib::backend::ChangeId;
use jj_lib::repo::{ReadonlyRepo, Repo as _};
use pollster::FutureExt as _;
use std::collections::HashSet;
use std::sync::Arc;

const READ: &str = "read who made a commit";

/// The change jj wrote into `commit`; a commit git made names none.
fn change_named_in(git: &gix::Repository, commit: &CommitId) -> Result<Option<ChangeId>, VcsError> {
    let commit = git.find_commit(oid(commit)).or_failed(READ)?;
    let read = commit.decode().or_failed(READ)?;
    let named = read.extra_headers().find("change-id");
    Ok(named
        .and_then(|id| id.to_str().ok())
        .and_then(ChangeId::try_from_reverse_hex))
}

/// What jj's log of operations tells of the commits others' commands wrote.
struct Told {
    repos: Vec<Arc<ReadonlyRepo>>,
    by_others: HashSet<JjId>,
}

impl Told {
    fn by(git: &gix::Repository) -> Result<Self, VcsError> {
        let mut told = Self {
            repos: Vec::new(),
            by_others: HashSet::new(),
        };
        let home = engine::home_unless_bare(git)?;
        let Some(home) = home.filter(|home| home.join(".jj").join("repo").exists()) else {
            return Ok(told);
        };
        let ws = engine::load(&engine::settings(git)?, &home)?;
        let loader = ws.repo_loader();
        let mut heads = Vec::new();
        let latest = loader.op_heads_store().get_op_heads().block_on();
        for head in latest.or_failed(READ)? {
            let head = loader.load_operation(&head).block_on().or_failed(READ)?;
            told.repos
                .push(loader.load_at(&head).block_on().or_failed(READ)?);
            heads.push(head);
        }
        let mut operations = Box::pin(jj_lib::op_walk::walk_ancestors(&heads));
        while let Some(operation) = operations.next().block_on() {
            let operation = operation.or_failed(READ)?;
            if operation.metadata().username != OPERATOR {
                let wrote = operation.store_operation().commit_predecessors.iter();
                told.by_others
                    .extend(wrote.flat_map(|wrote| wrote.keys().cloned()));
            }
        }
        Ok(told)
    }

    /// Whether another's `jj` command put `now` at `path` in the change that
    /// `commit` is of. rwv's own copies of a commit keep its change, so one of
    /// a commit git made leads back to it.
    fn stored_by_a_command(
        &self,
        git: &gix::Repository,
        commit: &CommitId,
        change: &ChangeId,
        (path, now): (&str, index::Version),
    ) -> Result<bool, VcsError> {
        let mut of_the_change = HashSet::from([jj_id(commit)]);
        for repo in &self.repos {
            let known = repo.resolve_change_id(change).block_on().or_failed(READ)?;
            let known = known.into_iter().flat_map(|known| known.targets);
            of_the_change.extend(known.map(|(id, _)| id));
        }
        let mut stored = false;
        for id in of_the_change {
            let commit = rwv_id(&id);
            if !git.has_object(oid(&commit)) {
                continue;
            }
            let tree = blobs::tree_of(git, &commit)?;
            if blobs::version_at(git, Some(tree), path)? != now {
                continue;
            }
            if change_named_in(git, &commit)?.is_none() {
                return Ok(false);
            }
            stored |= self.by_others.contains(&id);
        }
        Ok(stored)
    }
}

/// The files `commit` holds as none of its parents does.
fn files_made_in(git: &gix::Repository, commit: &CommitInfo) -> Result<Vec<Changed>, VcsError> {
    let tree = blobs::tree_of(git, &commit.id)?;
    let mut parents = commit.parents.iter();
    let first = blobs::tree_below(git, parents.next())?;
    let mut made = blobs::changes(git, first, tree)?;
    made.retain(|(_, _, now)| {
        now.is_some_and(|(mode, _)| mode == Mode::FILE || mode == Mode::FILE_EXECUTABLE)
    });
    for parent in parents {
        let parent = blobs::tree_below(git, Some(parent))?;
        let mut kept = Vec::new();
        for (path, was, now) in made {
            if blobs::version_at(git, parent, &path)? != now {
                kept.push((path, was, now));
            }
        }
        made = kept;
    }
    Ok(made)
}

/// Converts as git did when `made` was staged in `commit`.
fn converter_at(
    git: &gix::Repository,
    commit: &CommitId,
    made: &[Changed],
) -> Result<Converter<'static>, VcsError> {
    let tree = blobs::tree_of(git, commit)?;
    let mut held = index::Entries::new();
    for (path, was, _) in made {
        index::set(&mut held, path, *was);
    }
    let above = made.iter().flat_map(|(path, ..)| {
        let ends = path.match_indices('/').map(|(at, _)| at + 1);
        std::iter::once(0).chain(ends).map(|end| &path[..end])
    });
    for dir in above.collect::<HashSet<_>>() {
        let says = format!("{dir}.gitattributes");
        let version = blobs::version_at(git, Some(tree), &says)?;
        index::set(&mut held, &says, version);
    }
    Converter::of_commit(git, &held)
}

/// The paths of `left`, each as a stop left it, whose file `files`, those of a
/// commit, hold the same once git has converted it: a `jj` command commits a
/// file as it stands on disk. A file git cannot convert is among them.
pub(in crate::jj) fn as_left<'a>(
    git: &gix::Repository,
    files: &index::Entries,
    left: impl Iterator<Item = (&'a str, index::Version)>,
) -> Result<Vec<&'a str>, VcsError> {
    let left: Vec<_> = left.collect();
    // Git leaves CRLF as it is where what is staged holds it already, so the
    // recorded files stand in for those the commit staged.
    let mut held = files.clone();
    for (path, file) in &left {
        index::set(&mut held, path, *file);
    }
    let mut converter = Converter::of_commit(git, &held)?;
    let mut found = Vec::new();
    for (path, file) in left {
        let now = files.get(path).copied();
        let is_as_left = match (file, now) {
            (Some((was, left)), Some((mode, now))) if left != now && is_file(mode) => {
                let (left, now) = (index::text(git, left)?, index::text(git, now)?);
                let stored = converter.stored(path, &mut &now[..]);
                was == mode && stored.map_or(true, |stored| stored == left)
            }
            _ => file == now,
        };
        if is_as_left {
            found.push(path);
        }
    }
    Ok(found)
}

/// Refuse `commits`, which a landing brings, where one holds a file as a
/// user's own `jj` found it on disk and not as git stores it. Where nothing
/// tells such a file from one git stored, it is none.
pub(in crate::jj) fn refuse(git: &gix::Repository, commits: &[CommitInfo]) -> Result<(), VcsError> {
    let mut told = None;
    for commit in commits.iter().rev() {
        let Some(change) = change_named_in(git, &commit.id)? else {
            continue;
        };
        let made = files_made_in(git, commit)?;
        if made.is_empty() {
            continue;
        }
        let mut converter = converter_at(git, &commit.id, &made)?;
        for (path, _, now) in &made {
            let Some((_, blob)) = now.filter(|(_, blob)| git.has_object(blob)) else {
                continue;
            };
            if !converter.stores_otherwise(path)?
                || !converter.is_unconverted(path, &index::text(git, blob)?)?
            {
                continue;
            }
            let told = match &mut told {
                Some(told) => told,
                none => none.insert(Told::by(git)?),
            };
            if told.stored_by_a_command(git, &commit.id, &change, (path, *now))? {
                let id = commit.id.short();
                return Err(failed(
                    format!("land {id}"),
                    format!(
                        "it holds {path} as the file stood on disk, not as git stores it: a \
                         `jj` command wrote it, and jj does not convert files. If {id} is the \
                         last commit, `git commit --amend -- {path}` stores it converted. If \
                         not, commit the file with `git commit -- {path}`, unless a later \
                         commit holds it converted already, and move that into {id}: `jj \
                         squash --from <later commit> --into {id} {path}`"
                    ),
                ));
            }
        }
    }
    Ok(())
}
