//! A checkout moved by a `jj` command run in another one. jj moves the branch
//! and its own record of the checkout, detaches the checkout's HEAD at the
//! commit it stood on, and leaves the files and the index for whoever opens
//! the checkout next.

use super::changed_elsewhere::Changed;
use super::engine::{self, in_the_way_between, jj_id, rwv_id, Along, Session, Settle};
use super::present::unsettled::{self, Asked};
use super::present::{head, index, stops};
use super::write::Said;
use super::{commit_id, failed, gix_at, other_versions, pending, waiting, OrFailed};
use crate::git::shared::checkout_record;
use crate::vcs::{CommitId, Held, HeldWhy, On, RawRefName, VcsError, Why};
use gix::bstr::ByteSlice as _;
use jj_lib::merged_tree::MergedTree;
use jj_lib::object_id::ObjectId as _;
use jj_lib::ref_name::WorkspaceName;
use jj_lib::repo::Repo;
use jj_lib::store::Store;
use jj_lib::view::View;
use pollster::FutureExt as _;
use std::path::Path;
use std::sync::Arc;

/// What jj-lib logs in git's reflogs for each ref it moves.
pub(super) const EXPORTED: &str = "export from jj";

pub(super) struct LogLine {
    from: CommitId,
    pub(super) to: CommitId,
    seconds: i64,
    pub(super) message: String,
}

/// Whether the checkout waits on something, stopped by git or by rwv's own
/// record: its HEAD, files and index are then its operator's to finish.
fn waits(git_dir: &Path) -> Result<bool, VcsError> {
    let recorded = checkout_record::read(git_dir)?.is_some_and(|record| record.stop.is_some());
    Ok(recorded || stops::kind(git_dir).is_some() || waiting::read(git_dir)?.is_some())
}

pub(super) fn log_of(repo: &gix::Repository, name: &str) -> Result<Vec<LogLine>, VcsError> {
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

/// Where a jj command run in another checkout put the branch `name`, which
/// HEAD let go.
fn on_branch(repo: &gix::Repository, name: RawRefName) -> Result<On, VcsError> {
    let tip = head::tip(repo, &format!("{}{name}", head::HEADS))?;
    Ok(On::Branch { name, tip })
}

/// The commit a jj command run in another checkout put the checkout `name`
/// on, by `view`, where HEAD stands on no branch.
fn commit_moved_to(
    git: &gix::Repository,
    name: &WorkspaceName,
    view: &View,
    store: &Arc<Store>,
) -> Result<Option<On>, VcsError> {
    let Some(stands) = head::on(git)?.commit().map(jj_id) else {
        return Ok(None);
    };
    let Some(files) = view.get_wc_commit_id(name) else {
        return Ok(None);
    };
    if view.git_head(name).as_normal() != Some(&stands) {
        return Ok(None);
    }
    let files = store
        .get_commit(files)
        .or_failed(&format!("read commit {}", files.hex()))?;
    Ok(files
        .parent_ids()
        .first()
        .filter(|at| **at != stands && *at != store.root_commit_id())
        .map(|at| On::Detached { at: rwv_id(at) }))
}

/// [`Session::moved_elsewhere`] for a verb that writes nothing: by jj's store
/// as its last operation left it. Operations made apart, which only a write
/// joins, say nothing yet, nor does a store a newer jj wrote to.
pub(super) fn moved_to(git: &gix::Repository, dir: &Path) -> Result<Option<On>, VcsError> {
    if waits(git.git_dir())? {
        return Ok(None);
    }
    if let Some(name) = branch_let_go(dir)? {
        return on_branch(git, name).map(Some);
    }
    if head::symbolic(&head::head_text(git.git_dir())?).is_some() || !dir.join(".jj").exists() {
        return Ok(None);
    }
    if [git.common_dir(), git.git_dir()]
        .into_iter()
        .any(pending::is_half_made)
    {
        return Ok(None);
    }
    if engine::home_unless_bare(git)?.is_some_and(|home| other_versions::is_by_a_newer(&home)) {
        return Ok(None);
    }
    let Ok(workspace) = engine::load(&engine::settings(git)?, dir) else {
        return Ok(None);
    };
    let loader = workspace.repo_loader();
    let heads = loader
        .op_heads_store()
        .get_op_heads()
        .block_on()
        .or_failed("read jj's last operation")?;
    let [last] = heads.as_slice() else {
        return Ok(None);
    };
    let operation = loader
        .load_operation(last)
        .block_on()
        .or_failed("read jj's last operation")?;
    let view = operation
        .view()
        .block_on()
        .or_failed("read jj's last operation")?;
    commit_moved_to(git, workspace.workspace_name(), &view, loader.store())
}

pub(super) fn conflicts_of(tree: &MergedTree) -> Vec<String> {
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
            return on_branch(&self.git, name).map(Some);
        }
        commit_moved_to(&self.git, &self.name(), repo.view(), repo.store())
    }

    /// Bring the files, the index and HEAD to `to`, with the edits made since
    /// HEAD's commit. A refusal writes none of them, nor jj's record of them.
    /// `changed` is jj's commit of the files as it moved them along.
    pub(super) fn follow(&mut self, to: On, mut changed: Option<Changed>) -> Result<(), VcsError> {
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
        if let Some(at) = to.commit() {
            unsettled::refuse(
                &self.git,
                format!("bring {} to where jj moved it", self.dir().display()),
                &[Asked::alone(at.clone())],
            )?;
        }
        unsettled::refuse_somebodys(&self.git, from.as_ref(), to.commit())?;
        let files = self.files_since(&left, false)?;
        let held = |paths: Vec<String>, why: HeldWhy| {
            let held = paths.into_iter().map(|path| Held { path, why });
            held.collect::<Vec<_>>()
        };
        let unresolved = engine::unresolved(&files, &left.tree())?;
        if !unresolved.is_empty() && onto.tree_ids() != left.tree_ids() {
            let held = held(unresolved, HeldWhy::Unresolved);
            return Err(VcsError::refused(self.dir(), Why::EditsHeld(held)));
        }
        // What jj took for an edit may be what git writes for a commit in conflict.
        let only_told = changed.take_if(|changed| {
            changed.from.tree_ids() != left.tree_ids()
                && (left.has_conflict() || changed.from.has_conflict())
        });
        let changed = match changed {
            Some(changed) => changed.beyond_a_move(&left.tree(), &onto)?,
            None => None,
        };
        let (carried, clash) = match engine::along(&files, &left.tree(), &onto)? {
            Along::Made(carried) => (conflicts_of(&carried), Vec::new()),
            Along::Clash(paths) => (Vec::new(), paths),
            Along::Meet(edits) => {
                let ends = (from.as_ref(), to.commit());
                return Err(unsettled::edits_refused(
                    &self.git,
                    self.dir(),
                    ends,
                    &edits,
                ));
            }
        };
        let settle = Settle {
            files_at: from.clone(),
            message: Some("rwv: follow a move jj made".to_owned()),
            unlogged: true,
            ..Settle::at(to.clone())
        };
        let mut held = held([carried, clash].concat(), HeldWhy::EditedAndMoved);
        held.extend(in_the_way_between(
            &self.git,
            &index::open(&self.git)?,
            from.as_ref(),
            to.commit(),
        )?);
        if !held.is_empty() {
            return Err(VcsError::refused(self.dir(), Why::EditsHeld(held)));
        }
        if changed.is_none() {
            self.files_since(&left, true)?;
        }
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
        let before = changed.clone().or(only_told).map(|changed| Changed {
            is_before_a_move: true,
            ..changed
        });
        self.snapshot_beside(before)?;
        self.settle(settle, Said::of("rwv: follow a move jj made"))?;
        match changed {
            Some(changed) => {
                self.load_again()?;
                self.snapshot_beside(Some(changed))
            }
            None => Ok(()),
        }
    }
}
