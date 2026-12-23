//! A checkout moved by a `jj` command run in another one. jj moves the branch
//! and its own record of the checkout, detaches the checkout's HEAD at the
//! commit it stood on, and leaves the files and the index for whoever opens
//! the checkout next.

use super::engine::{in_the_way, index_entries, jj_id, rwv_id, Session, Settle};
use super::present::{head, index, stops};
use super::write::Said;
use super::{commit_id, failed, gix_at, OrFailed};
use crate::git::shared::checkout_record;
use crate::vcs::{CommitId, Held, HeldWhy, On, RawRefName, VcsError, Why};
use gix::bstr::ByteSlice as _;
use jj_lib::merge::Merge;
use jj_lib::merged_tree::MergedTree;
use jj_lib::repo::Repo;
use pollster::FutureExt as _;
use std::path::Path;

/// What jj-lib logs in git's reflogs for each ref it moves.
const EXPORTED: &str = "export from jj";

struct LogLine {
    from: CommitId,
    to: CommitId,
    seconds: i64,
    message: String,
}

/// Whether the checkout waits on something, stopped by git or by rwv's own
/// record: its HEAD, files and index are then its operator's to finish.
fn waits(git_dir: &Path) -> Result<bool, VcsError> {
    let recorded = checkout_record::read(git_dir)?.is_some_and(|record| record.stop.is_some());
    Ok(recorded || stops::kind(git_dir).is_some())
}

fn log_of(repo: &gix::Repository, name: &str) -> Result<Vec<LogLine>, VcsError> {
    let Some(found) = repo.try_find_reference(name).or_failed("read a ref")? else {
        return Ok(Vec::new());
    };
    let mut log = found.log_iter();
    let Some(lines) = log.all().or_failed("read a reflog")? else {
        return Ok(Vec::new());
    };
    Ok(lines
        .filter_map(Result::ok)
        .map(|line| LogLine {
            from: commit_id(line.previous_oid()),
            to: commit_id(line.new_oid()),
            seconds: line.signature.seconds(),
            message: line.message.to_str_lossy().into_owned(),
        })
        .collect())
}

fn switched_to(log: &[LogLine]) -> Option<RawRefName> {
    log.iter().rev().find_map(|line| {
        let (_, to) = line
            .message
            .strip_prefix("checkout: moving from ")?
            .rsplit_once(" to ")?;
        Some(RawRefName::new(to))
    })
}

fn held_by_another_checkout(repo: &gix::Repository, branch: &RawRefName) -> Result<bool, VcsError> {
    let main = repo.main_repo().or_failed("list the checkouts")?;
    let linked = main.worktrees().or_failed("list the checkouts")?;
    let others = linked
        .into_iter()
        .filter_map(|proxy| proxy.into_repo_with_possibly_inaccessible_worktree().ok())
        .chain([main.clone()])
        .filter(|other| other.git_dir() != repo.git_dir());
    for other in others {
        let holds = match head::symbolic(&head::head_text(other.git_dir())?) {
            Some(on) => Some(on),
            None => switched_to(&log_of(&other, "HEAD")?),
        };
        if holds.as_ref() == Some(branch) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The branch jj took HEAD off as it moved that branch, where HEAD has stood
/// still since.
pub(super) fn branch_let_go(dir: &Path) -> Result<Option<RawRefName>, VcsError> {
    let repo = gix_at(dir)?;
    if head::symbolic(&head::head_text(repo.git_dir())?).is_some() || waits(repo.git_dir())? {
        return Ok(None);
    }
    let log = log_of(&repo, "HEAD")?;
    let Some((last, earlier)) = log.split_last() else {
        return Ok(None);
    };
    let stood_there = earlier.last().is_none_or(|before| before.to == last.to);
    if last.message != EXPORTED || !stood_there {
        return Ok(None);
    }
    let mut moved = Vec::new();
    let refs = repo.references().or_failed("list the branches")?;
    for branch in refs.local_branches().or_failed("list the branches")? {
        let name = branch
            .map_err(|e| failed("list the branches", format!("{e:#}")))?
            .name()
            .as_bstr()
            .to_string();
        let left = log_of(&repo, &name)?.iter().any(|line| {
            line.message == EXPORTED && line.from == last.to && line.seconds >= last.seconds
        });
        if left {
            moved.push(RawRefName::new(&name[head::HEADS.len()..]));
        }
    }
    if let Some(named) = switched_to(&log).filter(|named| moved.contains(named)) {
        return Ok(Some(named));
    }
    if moved.len() > 1 {
        let mut free = Vec::new();
        for branch in moved {
            if !held_by_another_checkout(&repo, &branch)? {
                free.push(branch);
            }
        }
        moved = free;
    }
    match moved.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(one.clone())),
        several => {
            let names: Vec<&str> = several.iter().map(|b| b.as_str()).collect();
            Err(failed(
                format!("tell which branch {} is on", dir.display()),
                format!(
                    "a jj command moved {} and left HEAD on none of them; \
                     run `git switch <branch>` there",
                    names.join(" and ")
                ),
            ))
        }
    }
}

fn conflicts_of(tree: &MergedTree) -> Vec<String> {
    use futures::StreamExt as _;
    let mut found = Vec::new();
    let mut conflicts = tree.conflicts();
    while let Some((path, _)) = conflicts.next().block_on() {
        found.push(path.as_internal_file_string().to_owned());
    }
    found
}

impl Session {
    /// Where a jj command run in another checkout put this one, if one did,
    /// by `repo`, which holds git's refs as they are now.
    pub(super) fn moved_elsewhere(&self, repo: &dyn Repo) -> Result<Option<On>, VcsError> {
        if waits(self.git.git_dir())? {
            return Ok(None);
        }
        if let Some(name) = branch_let_go(self.dir())? {
            let tip = head::tip(&self.git, &format!("{}{name}", head::HEADS))?;
            return Ok(Some(On::Branch { name, tip }));
        }
        let name = self.name();
        let Some(stands) = head::on(&self.git)?.commit().map(jj_id) else {
            return Ok(None);
        };
        let Some(files) = repo.view().get_wc_commit_id(&name) else {
            return Ok(None);
        };
        if repo.view().git_head(&name).as_normal() != Some(&stands) {
            return Ok(None);
        }
        Ok(self
            .commit_by(repo, files)?
            .parent_ids()
            .first()
            .filter(|at| **at != stands && *at != repo.store().root_commit_id())
            .map(|at| On::Detached { at: rwv_id(at) }))
    }

    /// Bring the files, the index and HEAD to `to`, with the edits made since
    /// HEAD's commit. A refusal writes none of them, nor jj's record of them.
    pub(super) fn follow(&mut self, to: On) -> Result<(), VcsError> {
        let from = head::on(&self.git)?.commit().cloned();
        let left = match &from {
            Some(from) => self.commit(from)?,
            None => self.repo.store().root_commit().block_on(),
        };
        let target = match to.commit() {
            Some(at) => self.commit(at)?,
            None => self.repo.store().root_commit().block_on(),
        };
        let onto = target.tree();
        if onto.has_conflict() {
            return Err(failed(
                format!("bring {} to where jj moved it", self.dir().display()),
                format!(
                    "the commit there is in conflict in {}; resolve it with jj first",
                    conflicts_of(&onto).join(", ")
                ),
            ));
        }
        let files = self.files_since(&left, false)?;
        let carried = MergedTree::merge(Merge::from_vec(vec![
            (onto, String::new()),
            (left.tree(), String::new()),
            (files, String::new()),
        ]))
        .block_on()
        .or_failed("carry the edits")?;
        let settle = Settle {
            files_at: from.clone(),
            message: Some("rwv: follow a move jj made".to_owned()),
            unlogged: true,
            ..Settle::at(to.clone())
        };
        let mut held: Vec<Held> = conflicts_of(&carried)
            .into_iter()
            .map(|path| Held {
                path,
                why: HeldWhy::EditedAndMoved,
            })
            .collect();
        held.extend(in_the_way(
            &self.git,
            &index::open(&self.git)?,
            &index_entries(&self.git, from.as_ref())?,
            index_entries(&self.git, to.commit())?,
        )?);
        if !held.is_empty() {
            return Err(VcsError::refused(self.dir(), Why::EditsHeld(held)));
        }
        self.files_since(&left, true)?;
        let name = self.name();
        if self.repo.view().get_wc_commit_id(&name).is_none() {
            let mut tx = self.transaction();
            tx.repo_mut()
                .check_out(name, &target)
                .block_on()
                .or_failed("make the checkout a jj workspace again")?;
            self.repo = tx
                .commit("rwv: take back a checkout jj forgot")
                .block_on()
                .or_failed("make the checkout a jj workspace again")?;
        }
        self.snapshot()?;
        self.settle(settle, Said::of("rwv: follow a move jj made"))
    }
}
