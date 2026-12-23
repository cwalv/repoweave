//! Commits git let go: a ref that named one was moved or deleted by git, as
//! an amend, a reset or a branch deletion does. To git they are gone, and jj
//! goes on listing them until they are taken out of its view. What a jj
//! command left on no bookmark is work its user still sees, and stays.

use super::engine::{home_of, jj_id, rwv_id, JjId, Session, TAKE_IN};
use super::{commit_id, oid, other_versions, OrFailed};
use crate::vcs::VcsError;
use futures::StreamExt as _;
use jj_lib::commit::Commit;
use jj_lib::op_store::RefTarget;
use jj_lib::op_walk;
use jj_lib::operation::Operation;
use jj_lib::repo::{MutableRepo, Repo as _};
use jj_lib::view::View;
use pollster::FutureExt as _;
use std::collections::BTreeSet;
use std::path::Path;

const READ: &str = "read jj's operations";

/// The operations that bring git's refs into jj's view, rwv's and jj's own.
const IMPORTS: [&str; 3] = [TAKE_IN, "rwv: take in git's refs", "import git refs"];

fn names(view: &View, commit: &JjId) -> bool {
    let mut named = view.git_refs().values().flat_map(RefTarget::present_adds);
    named.any(|id| id == commit)
}

fn view_of(operation: &Operation) -> Result<View, VcsError> {
    operation.view().block_on().or_failed(READ)
}

/// Whether `view` lists `commit` for itself or for a checkout standing on it.
fn lists(view: &View, commit: &Commit) -> Result<bool, VcsError> {
    if view.heads().contains(commit.id()) {
        return Ok(true);
    }
    for copy in view.wc_commit_ids().values() {
        let copy = commit.store().get_commit(copy).or_failed(READ)?;
        if copy.parent_ids().contains(commit.id()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether git moved or deleted the last ref that named `commit`, by jj's
/// operations up to `latest`, in the store in `home`. No ref may name it now.
/// One that jj listed again after that was brought back with jj. Not so where
/// the answer lies behind an operation our jj does not know whole: the commit
/// then stays listed.
pub(super) fn by_git(home: &Path, latest: &[Operation], commit: &Commit) -> Result<bool, VcsError> {
    for operation in latest {
        if names(&view_of(operation)?, commit.id()) {
            return Ok(true);
        }
    }
    let made = commit.committer().timestamp.timestamp;
    let mut operations = std::pin::pin!(op_walk::walk_ancestors(latest));
    while let Some(operation) = operations.next().block_on() {
        let operation = operation.or_failed(READ)?;
        if operation.metadata().time.end.timestamp < made {
            return Ok(false);
        }
        let before = operation.parents().block_on().or_failed(READ)?;
        if !before.iter().all(|op| other_versions::knows(home, op)) {
            return Ok(false);
        }
        let mut left = !before.is_empty();
        for earlier in &before {
            left = left && names(&view_of(earlier)?, commit.id());
        }
        if left {
            let by_import = IMPORTS.contains(&operation.metadata().description.as_str());
            return Ok(by_import && lists(&view_of(&operation)?, commit)?);
        }
    }
    Ok(false)
}

/// Every commit a ref, a bookmark or a checkout of `view` holds.
fn held(view: &View) -> BTreeSet<JjId> {
    let bookmarks = view.local_bookmarks().map(|(_, target)| target);
    let tags = view.local_tags().map(|(_, target)| target);
    let remote = view.all_remote_bookmarks().map(|(_, r)| &r.target);
    let remote_tags = view.all_remote_tags().map(|(_, r)| &r.target);
    bookmarks
        .chain(tags)
        .chain(remote)
        .chain(remote_tags)
        .chain(view.git_refs().values())
        .flat_map(RefTarget::present_adds)
        .chain(view.wc_commit_ids().values())
        .cloned()
        .collect()
}

impl Session {
    /// Take out of `repo`'s view what git let go since this session's
    /// operation, where nothing holds it or stands on it. `replaced` is what
    /// jj kept of the files before git moved HEAD: without a description its
    /// edits are in the files, in git's commit, or thrown away.
    pub(super) fn hide_let_go(
        &self,
        repo: &mut MutableRepo,
        replaced: Option<&JjId>,
    ) -> Result<(), VcsError> {
        let before = self.repo.view();
        let held = held(repo.view());
        if let Some(copy) = replaced.filter(|copy| !held.contains(copy)) {
            let copy = self.commit_by(repo, copy)?;
            if copy.description().is_empty() && repo.view().heads().contains(copy.id()) {
                repo.remove_head(copy.id());
                self.list_again(repo, copy.parent_ids())?;
            }
        }
        let left = before.git_head(&self.name());
        let latest = [self.repo.operation().clone()];
        let home = home_of(&self.git)?;
        let mut let_go = Vec::new();
        let named = before.git_refs().values().chain([left]);
        for id in named
            .flat_map(RefTarget::present_adds)
            .collect::<BTreeSet<_>>()
        {
            let stands_alone = !held.contains(id) && repo.view().heads().contains(id);
            if stands_alone && by_git(&home, &latest, &self.commit_by(repo, id)?)? {
                let_go.push(id.clone());
            }
        }
        if let_go.is_empty() {
            return Ok(());
        }
        let root = repo.store().root_commit_id().clone();
        let walked = self
            .git
            .rev_walk(let_go.iter().map(|id| oid(&rwv_id(id))))
            .with_hidden(
                held.iter()
                    .filter(|id| **id != root)
                    .map(|id| oid(&rwv_id(id))),
            )
            .all()
            .or_failed("walk history")?;
        let mut gone = BTreeSet::new();
        let mut below = BTreeSet::new();
        for info in walked {
            let info = info.or_failed("walk history")?;
            gone.insert(jj_id(&commit_id(info.id)));
            below.extend(info.parent_ids.iter().map(|id| jj_id(&commit_id(id))));
        }
        for id in &let_go {
            repo.remove_head(id);
        }
        self.list_again(repo, below.difference(&gone))
    }

    /// Have jj go on listing `commits`, which a head just removed reached.
    fn list_again<'a>(
        &self,
        repo: &mut MutableRepo,
        commits: impl IntoIterator<Item = &'a JjId>,
    ) -> Result<(), VcsError> {
        let commits: Vec<Commit> = commits
            .into_iter()
            .map(|id| self.commit_by(repo, id))
            .collect::<Result<_, _>>()?;
        repo.add_heads(&commits)
            .block_on()
            .or_failed("take in git's refs")
    }
}
