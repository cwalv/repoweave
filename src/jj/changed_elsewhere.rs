//! A checkout whose files a `jj` command run in another one changed. jj writes
//! them into its commit of the files, and leaves the files on disk for whoever
//! opens the checkout next.

use super::engine::{self, in_the_way, rwv_id, Along, Session};
use super::moved_elsewhere::conflicts_of;
use super::present::names::Names;
use super::present::{converting, index, status};
use super::write::{named_in_the_way, paths_between, refuse_unreplaceable};
use super::{long_paths, other_versions, OrFailed};
use crate::vcs::VcsError;
use jj_lib::backend::CommitId;
use jj_lib::commit::Commit;
use jj_lib::merged_tree::MergedTree;
use jj_lib::operation::Operation;
use jj_lib::repo::Repo as _;
use jj_lib::repo_path::RepoPathBuf;
use jj_lib::store::Store;
use jj_lib::working_copy::LockedWorkingCopy;
use jj_lib::workspace::WorkingCopyFreshness;
use pollster::FutureExt as _;
use std::path::Path;
use std::sync::Arc;

const WHAT: &str = "take in what jj changed from another checkout";

/// jj's commit of a checkout's files, changed since they were brought to it.
#[derive(Clone)]
pub(super) struct Changed {
    /// What the files were brought to.
    pub(super) from: MergedTree,
    /// The commit of that.
    pub(super) was: Commit,
    pub(super) now: Commit,
    /// The files are yet to follow their branch, and are joined after that.
    pub(super) is_before_a_move: bool,
}

/// What becomes of a checkout's files beside such a change.
pub(super) enum Beside {
    /// They come to hold both.
    Both(MergedTree),
    /// They stay, and these paths are why.
    Theirs(Vec<String>),
    /// They stay for now.
    Later,
}

fn paths(from: &MergedTree, to: &MergedTree) -> Result<Vec<String>, VcsError> {
    let between = paths_between(from, to)?;
    Ok(between.into_iter().map(|(path, ..)| path).collect())
}

/// `tree` as read through `store`.
fn through(store: &Arc<Store>, tree: &MergedTree) -> MergedTree {
    let (ids, labels) = (tree.tree_ids().clone(), tree.labels().clone());
    MergedTree::new(store.clone(), ids, labels)
}

impl Changed {
    /// The same read through `store`: jj compares no trees of two.
    pub(super) fn through(self, store: &Arc<Store>) -> Result<Self, VcsError> {
        let commit = |commit: &Commit| store.get_commit(commit.id()).or_failed(WHAT);
        Ok(Self {
            from: through(store, &self.from),
            was: commit(&self.was)?,
            now: commit(&self.now)?,
            ..self
        })
    }

    /// What is left of it once the commit the files stand on went from the
    /// tree `left` to `onto`, and they with it.
    pub(super) fn beyond_a_move(
        self,
        left: &MergedTree,
        onto: &MergedTree,
    ) -> Result<Option<Self>, VcsError> {
        let Along::Made(from) = engine::along(&self.from, left, onto)? else {
            return Err(super::failed(WHAT, "what they were is in conflict"));
        };
        let is_all = from.tree_ids() == self.now.tree_ids();
        Ok((!is_all).then_some(Self { from, ..self }))
    }

    /// `files` as they stand, with what the change made of them.
    pub(super) fn beside(
        &self,
        git: &gix::Repository,
        files: &MergedTree,
    ) -> Result<Beside, VcsError> {
        if self.is_before_a_move {
            return Ok(Beside::Later);
        }
        let now = self.now.tree();
        let both = match engine::along(files, &self.from, &now)? {
            Along::Made(both) => both,
            Along::Meet(_) => return Ok(Beside::Theirs(paths(&self.from, &now)?)),
            Along::Clash(paths) => return Ok(Beside::Theirs(paths)),
        };
        let mut met = Vec::new();
        for path in conflicts_of(&both) {
            let at = RepoPathBuf::from_internal_string(path.as_str()).or_failed(WHAT)?;
            let has = |tree: &MergedTree| tree.path_value(&at).block_on().or_failed(WHAT);
            let here = has(files)?;
            if here != has(&both)? && here != has(&self.from)? {
                met.push(path);
            }
        }
        if !met.is_empty() {
            return Ok(Beside::Theirs(met));
        }
        let (have, gains) = (engine::split(git, files)?.0, engine::split(git, &both)?.0);
        let held = in_the_way(git, &index::open(git)?, &have, &gains)?;
        let mut held: Vec<String> = held.into_iter().map(|held| held.path).collect();
        let top = git.workdir().expect("a checkout has files");
        let names = Names::new(top, have.keys());
        let is_anothers = |path: &&String| {
            let other = names.owner(path).filter(|other| *other != path.as_str());
            !have.contains_key(*path) && other.is_some_and(|other| gains.contains_key(other))
        };
        held.extend(gains.keys().filter(is_anothers).cloned());
        if held.is_empty() {
            long_paths::refuse_move_beyond_git(top, top, &have, &gains)?;
        }
        Ok(match held.is_empty() {
            true => Beside::Both(both),
            false => Beside::Theirs(held),
        })
    }

    /// Tell whoever runs a verb here what became of it: the checkout
    /// held `files`, and jj's commit of them is `mine` now.
    pub(super) fn tell(
        &self,
        dir: &Path,
        beside: &Beside,
        files: &MergedTree,
        mine: &Commit,
    ) -> Result<(), VcsError> {
        let dir = dir.display();
        let [was, now, mine] = [&self.was, &self.now, mine].map(|c| rwv_id(c.id()));
        match beside {
            Beside::Both(both) => {
                let moved = paths(files, both)?;
                if !moved.is_empty() {
                    eprintln!(
                        "rwv: {dir}: {} changed from another checkout, and the files here \
                         follow; {} holds them as jj last saw them here",
                        moved.join(", "),
                        was.short()
                    );
                }
            }
            Beside::Later => {
                let paths = paths(&self.from, &self.now.tree())?;
                eprintln!(
                    "rwv: {dir}: another checkout changed {}: `{}`",
                    paths.join(", "),
                    status::command_showing(&now, &paths)
                );
            }
            Beside::Theirs(paths) => eprintln!(
                "rwv: {dir}: what another checkout made of {} does not go with what is here; the \
                 files here stay ({}), and the other version is in {}: `{}`",
                paths.join(", "),
                mine.short(),
                now.short(),
                status::command_showing(&now, paths)
            ),
        }
        Ok(())
    }
}

impl Session {
    /// What a `jj` command elsewhere made of this checkout's files since jj's
    /// record of them, by jj's own word for that.
    pub(super) fn changed_elsewhere(&mut self) -> Result<Option<Changed>, VcsError> {
        let name = self.name();
        if self.repo.view().get_wc_commit_id(&name).is_none() {
            return Ok(None);
        }
        let now = self.wc()?;
        let repo = self.repo.clone();
        let locked = self.ws.start_working_copy_mutation();
        let mut locked = locked.block_on().or_failed(WHAT)?;
        let files = locked.locked_wc();
        let stands = WorkingCopyFreshness::check_stale(files, &now, &repo).block_on();
        if stands.or_failed(WHAT)? != WorkingCopyFreshness::WorkingCopyStale {
            return Ok(None);
        }
        let from = through(repo.store(), files.old_tree());
        if from.tree_ids() == now.tree_ids() {
            return Ok(None);
        }
        let brought = repo.loader().load_operation(files.old_operation_id());
        let brought = brought.block_on().or_failed(WHAT)?;
        if self.is_from_here(&now)? {
            return Ok(None);
        }
        let was = match self.held_by(&brought)? {
            Some(was) => repo.store().get_commit(&was).or_failed(WHAT)?,
            None => {
                let mut tx = repo.start_transaction();
                let mut was = tx.repo_mut().rewrite_commit(&now).block_on().detach();
                was.set_tree(from.clone());
                was.write_hidden().block_on().or_failed(WHAT)?
            }
        };
        Ok(Some(Changed {
            from,
            was,
            now,
            is_before_a_move: false,
        }))
    }

    /// jj's commit of the files in `operation`; `None` too where our jj does not
    /// know all that its view holds.
    fn held_by(&self, operation: &Operation) -> Result<Option<CommitId>, VcsError> {
        if !other_versions::knows(&engine::home_of(&self.git)?, operation) {
            return Ok(None);
        }
        let view = operation.view().block_on().or_failed(WHAT)?;
        Ok(view.get_wc_commit_id(&self.name()).cloned())
    }

    /// Whether `now` is what an open of this checkout read of it, or of git's
    /// HEAD, and was killed before jj's record of the files said so.
    fn is_from_here(&self, now: &Commit) -> Result<bool, VcsError> {
        let name = self.name();
        let mut made = self.repo.operation().clone();
        while made.predecessors_for_commit(now.id()).is_none() {
            let earlier = made.parents().block_on().or_failed(WHAT)?;
            let mut held = None;
            for operation in earlier {
                if self.held_by(&operation)?.as_ref() == Some(now.id()) {
                    held = Some(operation);
                }
            }
            match held {
                Some(operation) => made = operation,
                None => break,
            }
        }
        let by = made.metadata();
        let reads = by.is_snapshot || by.description == engine::TAKE_IN;
        Ok(reads && by.workspace_name.as_ref() == Some(&name))
    }

    /// Have the files on disk follow from `files`, which `locked` holds, to
    /// those of `to`.
    pub(super) fn write_files(
        git: &gix::Repository,
        locked: &mut dyn LockedWorkingCopy,
        files: &MergedTree,
        to: &Commit,
    ) -> Result<(), VcsError> {
        let top = git.workdir().expect("a checkout has files");
        let moved = paths(files, &to.tree())?;
        refuse_unreplaceable(top, &moved)?;
        let tracked = index::paths(&index::open(git)?);
        let fileless = Names::new(top, &tracked).fileless(&moved);
        converting::prepare(locked, files, &to.tree(), fileless)?;
        let stats = locked.check_out(to).block_on().or_failed(WHAT)?;
        match stats.skipped_files {
            0 => Ok(()),
            _ => {
                let held = named_in_the_way(git, &to.tree(), &moved)?;
                Err(super::failed(WHAT, held))
            }
        }
    }
}
