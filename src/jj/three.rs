//! The merge of three trees, made in this one place of the engine, and the
//! trees it may be made of.

use super::engine::{self, rwv_id, Session};
use super::present::unsettled::{self, Apart, Settling};
use super::OrFailed;
use crate::vcs::{CommitId, VcsError};
use jj_lib::commit::Commit;
use jj_lib::merge::Merge;
use jj_lib::merged_tree::MergedTree;
use pollster::FutureExt as _;
use std::collections::BTreeSet;

/// A tree in no conflict: the only one a merge is made of, whichever of the
/// three it is. The sides and the base of one in conflict would count as terms
/// of the merge beside the others, where a text can cancel out that nobody
/// took back, and what comes out has a text nobody gave it.
#[derive(Clone)]
pub(super) struct Settled(MergedTree);

impl Settled {
    pub(super) fn of(tree: MergedTree) -> Option<Self> {
        (!tree.has_conflict()).then_some(Self(tree))
    }

    /// What `commit` holds, or the refusal to do `what` with it, naming the
    /// way to settle it: with a commit of the branch at `tip` that has.
    pub(super) fn at(
        git: &gix::Repository,
        what: &str,
        commit: &Commit,
        tip: Option<&CommitId>,
    ) -> Result<Self, VcsError> {
        Self::of(commit.tree()).ok_or_else(|| {
            unsettled::refusal(git, what, &rwv_id(commit.id()), tip, Settling::ForAll)
        })
    }

    /// `tree` with nothing at `paths`; `None` where it is in conflict at
    /// another too.
    pub(super) fn without(
        tree: &MergedTree,
        paths: &BTreeSet<String>,
    ) -> Result<Option<Self>, VcsError> {
        Ok(Self::of(engine::without(tree, paths)?))
    }

    /// `tree` as git reads it, one side alone where jj has a conflict. Only
    /// edits known to be `apart` from those files are merged with it.
    pub(super) fn by_git(session: &Session, tree: gix::ObjectId, _apart: &Apart) -> Self {
        Self(engine::tree_at(session, tree))
    }

    pub(super) fn tree(&self) -> &MergedTree {
        &self.0
    }
}

/// What `ours` and `theirs` made of `base`, recorded in conflict where they
/// meet, under these labels of the three. `what` is said where it fails.
pub(super) fn merge(
    [ours, base, theirs]: [&Settled; 3],
    labels: [String; 3],
    what: &str,
) -> Result<MergedTree, VcsError> {
    let trees = [ours, base, theirs].map(|term| term.0.clone());
    MergedTree::merge(Merge::from_vec(
        trees.into_iter().zip(labels).collect::<Vec<_>>(),
    ))
    .block_on()
    .or_failed(what)
}
