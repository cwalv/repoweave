//! The commits jj's log lists that nothing else holds: in jj a commit on no
//! bookmark is ordinary work.

use super::engine::{home_unless_bare, jj_id, linked_workspace_name, load, rwv_id, settings};
use super::{changed_history, failed, let_go, other_versions, pending, OrFailed};
use crate::vcs::{CommitId, CommitInfo, History, ListedCommit, Range, StoreOps as _, VcsError};
use futures::StreamExt as _;
use jj_lib::backend::TreeId;
use jj_lib::commit::Commit;
use jj_lib::merge::Merge;
use jj_lib::op_walk;
use jj_lib::operation::Operation;
use jj_lib::ref_name::{WorkspaceName, WorkspaceNameBuf};
use jj_lib::repo::{Repo as _, RepoLoader};
use pollster::FutureExt as _;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const READ: &str = "read the commits jj lists";

type Content = (Vec<CommitId>, Merge<TreeId>);

/// jj's log by its latest operation, or by each of several that no jj command
/// has merged yet.
struct Log {
    jj: RepoLoader,
    home: PathBuf,
    latest: Vec<Operation>,
    heads: BTreeSet<CommitId>,
    /// What jj keeps of the files of each checkout that stands.
    copies: BTreeSet<CommitId>,
    /// Whether jj's index of `latest` may be asked, which writes one it lacks.
    indexed: bool,
}

impl Log {
    /// `None` where the store is not jj's yet.
    fn read(git: &gix::Repository) -> Result<Option<Self>, VcsError> {
        let home = home_unless_bare(git)?;
        let Some(home) = home.filter(|home| home.join(".jj").join("repo").exists()) else {
            return Ok(None);
        };
        if pending::is_half_made(git.common_dir()) {
            return Ok(None);
        }
        other_versions::refuse_a_newer(&home)?;
        let ws = load(&settings(git)?, &home)?;
        let jj = ws.repo_loader().clone();
        changed_history::refuse_commits_git_lacks(&jj, git, &home)?;
        let heads = jj.op_heads_store().get_op_heads().block_on();
        let mut latest = Vec::new();
        for id in heads.or_failed(READ)? {
            latest.push(jj.load_operation(&id).block_on().or_failed(READ)?);
        }
        Self::by(jj, git, home, latest, true).map(Some)
    }

    fn by(
        jj: RepoLoader,
        git: &gix::Repository,
        home: PathBuf,
        latest: Vec<Operation>,
        indexed: bool,
    ) -> Result<Self, VcsError> {
        let standing = standing(git)?;
        let (mut heads, mut copies) = (BTreeSet::new(), BTreeSet::new());
        for operation in &latest {
            let view = operation.view().block_on().or_failed(READ)?;
            heads.extend(view.heads().iter().map(rwv_id));
            let kept = view.wc_commit_ids().iter();
            copies.extend(
                kept.filter(|(name, _)| standing.contains(*name))
                    .map(|(_, id)| rwv_id(id)),
            );
        }
        Ok(Self {
            jj,
            home,
            latest,
            heads,
            copies,
            indexed,
        })
    }

    fn commit(&self, id: &CommitId) -> Result<Commit, VcsError> {
        self.jj.store().get_commit(&jj_id(id)).or_failed(READ)
    }

    fn is_root(&self, id: &CommitId) -> bool {
        jj_id(id) == *self.jj.store().root_commit_id()
    }

    /// Whether `commit` only stands for the files of a checkout, which are
    /// newer than it.
    fn is_a_copy_of_files(&self, commit: &Commit) -> bool {
        commit.description().is_empty() && self.copies.contains(&rwv_id(commit.id()))
    }

    /// What jj lists for itself, not for the files of a checkout above it.
    fn tips(&self) -> Result<BTreeSet<CommitId>, VcsError> {
        let mut tips = BTreeSet::new();
        for head in self.heads.iter().filter(|head| !self.is_root(head)) {
            let commit = self.commit(head)?;
            match self.is_a_copy_of_files(&commit) {
                true => tips.extend(commit.parent_ids().iter().map(rwv_id)),
                false => {
                    tips.insert(head.clone());
                }
            }
        }
        tips.retain(|tip| !self.is_root(tip));
        Ok(tips)
    }

    fn is_discardable(&self, commit: &Commit) -> Result<bool, VcsError> {
        if !commit.description().is_empty() {
            return Ok(false);
        }
        if let [parent] = commit.parent_ids() {
            let parent = self.jj.store().get_commit(parent).or_failed(READ)?;
            return Ok(parent.tree_ids() == commit.tree_ids());
        }
        let Some(latest) = self.latest.first().filter(|_| self.indexed) else {
            return Ok(false);
        };
        let repo = self.jj.load_at(latest).block_on().or_failed(READ)?;
        let discardable = commit.is_discardable(repo.index()).block_on();
        discardable.or_failed(READ)
    }

    fn content(&self, info: &CommitInfo) -> Result<Content, VcsError> {
        let trees = self.commit(&info.id)?.tree_ids().clone();
        Ok((info.parents.clone(), trees))
    }

    /// The parents and tree of each commit of `held` that has the parents of
    /// one of `undescribed`.
    fn twins_in(
        &self,
        history: &dyn History,
        held: &[CommitId],
        undescribed: &[&CommitInfo],
    ) -> Result<Vec<Content>, VcsError> {
        let mut twins = Vec::new();
        let asked: BTreeSet<&Vec<CommitId>> =
            undescribed.iter().map(|info| &info.parents).collect();
        for parents in asked {
            let above = history.commits(&Range {
                to: held.to_vec(),
                excluding: parents.clone(),
                ..Range::default()
            })?;
            for info in above.iter().filter(|info| &info.parents == parents) {
                twins.push(self.content(info)?);
            }
        }
        Ok(twins)
    }
}

/// The jj workspaces of the checkouts whose directories stand.
fn standing(git: &gix::Repository) -> Result<BTreeSet<WorkspaceNameBuf>, VcsError> {
    let found = super::store::registered(git)?;
    let standing = found.iter().filter(|reg| !reg.gone);
    Ok(standing
        .filter_map(|reg| match reg.home {
            true => Some(WorkspaceName::DEFAULT.to_owned()),
            false => reg.private_dir.as_deref().map(linked_workspace_name),
        })
        .collect())
}

/// The commits jj lists that none of `held` reaches, newest first, less those
/// that hold no work of their own and those git let go. `held` is all that the
/// store's refs and checkouts name.
pub(super) fn beyond(
    git: &gix::Repository,
    history: &dyn History,
    held: &[CommitId],
) -> Result<Vec<ListedCommit>, VcsError> {
    match Log::read(git)? {
        Some(log) => listed_in(&log, history, held),
        None => Ok(Vec::new()),
    }
}

/// The last operation up to `latest` whose commits git holds, all of them.
fn last_held_whole(
    jj: &RepoLoader,
    git: &gix::Repository,
    home: &Path,
    latest: Operation,
) -> Result<Operation, VcsError> {
    let mut operations = std::pin::pin!(op_walk::walk_ancestors(&[latest]));
    while let Some(operation) = operations.next().block_on() {
        let operation = operation.or_failed(READ)?;
        if !other_versions::knows(home, &operation) {
            return Err(failed(READ, "a newer jj wrote one of its operations"));
        }
        let view = operation.view().block_on().or_failed(READ)?;
        if changed_history::lacked_by(git, jj, &view).is_none() {
            return Ok(operation);
        }
    }
    Err(failed(
        READ,
        "git holds the commits of none of its operations",
    ))
}

/// [`beyond`] for a store that names commits git lacks, since git's repository
/// was put back from an older copy: what jj listed when that copy was made.
/// Nothing is written.
pub(super) fn still_held(
    jj: &RepoLoader,
    git: &gix::Repository,
    home: &Path,
) -> Result<Vec<ListedCommit>, VcsError> {
    let mut whole: Vec<Operation> = Vec::new();
    for id in jj
        .op_heads_store()
        .get_op_heads()
        .block_on()
        .or_failed(READ)?
    {
        let latest = jj.load_operation(&id).block_on().or_failed(READ)?;
        let found = last_held_whole(jj, git, home, latest)?;
        if whole.iter().all(|other| other.id() != found.id()) {
            whole.push(found);
        }
    }
    let log = Log::by(jj.clone(), git, home.to_path_buf(), whole, false)?;
    let store = super::store::as_it_stands(git)?;
    listed_in(&log, store.history(), &store.view()?.named_commits())
}

fn listed_in(
    log: &Log,
    history: &dyn History,
    held: &[CommitId],
) -> Result<Vec<ListedCommit>, VcsError> {
    let reached_from = |tips: &BTreeSet<CommitId>| {
        history.commits(&Range {
            to: tips.iter().cloned().collect(),
            excluding: held.to_vec(),
            ..Range::default()
        })
    };
    let mut tips = log.tips()?;
    let unheld: BTreeSet<CommitId> = reached_from(&tips)?.into_iter().map(|c| c.id).collect();
    for tip in tips.clone().intersection(&unheld) {
        if let_go::by_git(&log.home, &log.latest, &log.commit(tip)?)? {
            tips.remove(tip);
        }
    }
    let mut work = Vec::new();
    for info in reached_from(&tips)? {
        let commit = log.commit(&info.id)?;
        if !log.is_a_copy_of_files(&commit) && !log.is_discardable(&commit)? {
            work.push((info, commit));
        }
    }
    let undescribed: Vec<&CommitInfo> = work
        .iter()
        .filter(|(_, commit)| commit.description().is_empty())
        .map(|(info, _)| info)
        .collect();
    let mut known = log.twins_in(history, held, &undescribed)?;
    for (info, commit) in &work {
        if !commit.description().is_empty() {
            known.push(log.content(info)?);
        }
    }
    let mut listed = Vec::new();
    for (info, commit) in work {
        if commit.description().is_empty() {
            let content = log.content(&info)?;
            if known.contains(&content) {
                continue;
            }
            known.push(content);
        }
        let mut change = commit.change_id().reverse_hex();
        change.truncate(CommitId::SHORT_WIDTH);
        listed.push(ListedCommit {
            id: info.id,
            listed_as: change,
            subject: info.summary,
        });
    }
    Ok(listed)
}
