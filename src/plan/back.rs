//! The way back of a branch that was handed to the VCS, for it to rebase, to merge or to
//! pick commits onto: to the tip it had first, from whatever stands there. What a
//! person did elsewhere in the checkout stays.

use super::snapshot::checkout_named;
use super::{Commit, Draft, LeadsTo, Left, On, Otherwise, Snapshot};
use crate::tree_path::TreePath;
use crate::vcs::{CommitId, Files, KeepsTexts, Stop, Tracked, WriteBit};
use crate::whose::change::{BranchAt, CheckoutAt, RefAt, StoreAt, Thing};
use crate::whose::facts::Unread;
use std::collections::BTreeSet;

/// What the VCS is to bring to a branch, which says where it writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakesIn {
    /// All that the commit has.
    All(CommitId),
    /// What each of these changes.
    Each(Vec<CommitId>),
}

/// How far one plan leads a branch back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum Back {
    Whole,
    /// Its checkout is on it again, where it stands, and nothing is stopped any more.
    /// The branch goes back with the plan after that.
    OnItsBranch,
    /// The checkout is elsewhere by now, and that is told.
    Left,
}

impl Snapshot<'_> {
    /// The paths that are written where `takes_in` comes to a branch of `store` that is
    /// at `first`.
    pub fn written_by(
        &self,
        store: &StoreAt,
        first: &CommitId,
        takes_in: &TakesIn,
    ) -> Result<BTreeSet<TreePath>, Unread> {
        match takes_in {
            TakesIn::All(commit) => {
                let [first, commit] = [first, commit].map(|of| Files::Of(of.clone()));
                Ok(self.brings(store, &first, &commit)?.into_keys().collect())
            }
            TakesIn::Each(commits) => {
                let mut written = BTreeSet::new();
                for commit in commits {
                    written.extend(self.changed_by(store, commit)?);
                }
                Ok(written)
            }
        }
    }
}

impl<C: LeadsTo> Draft<C> {
    /// Have `branch` at `first` again and the checkout at `at` on it, with the files
    /// and the index of whatever is written there where `takes_in` comes to it, and
    /// with nothing stopped. What stands there of those is a person's by now, and is
    /// for the planner to keep.
    pub fn takes_back(
        &mut self,
        asking: &Snapshot<'_>,
        keeps: &dyn KeepsTexts,
        at: &CheckoutAt,
        branch: &BranchAt,
        first: &CommitId,
        takes_in: &TakesIn,
    ) -> Result<Back, Unread> {
        let (at, store) = (checkout_named(at), &branch.store);
        let (on, stands_on) = asking.on_now(&at)?;
        if let Some(other) = on.as_ref().filter(|on| **on != branch.branch) {
            asking.in_use(&RefAt::Branch(BranchAt {
                store: store.clone(),
                branch: other.clone(),
            }))?;
            self.left.push(Left {
                thing: Thing::Checkout(at),
                why: format!("it's on {other} by now, so it stays, and so does {branch}"),
            });
            return Ok(Back::Left);
        }
        let tip = match asking.tip(&RefAt::Branch(branch.clone()))? {
            Some(Commit::There(tip)) => Some(tip),
            Some(Commit::New(_)) | None => None,
        };
        let (goes_to, back) = match (&on, tip) {
            (None, Some(tip)) if tip != *first => (tip, Back::OnItsBranch),
            _ => (first.clone(), Back::Whole),
        };
        let stop = asking.stop_in(&at, store)?;
        let otherwise =
            asking.as_it_was_left(keeps, &at, store, [&stands_on, &goes_to], |written| {
                written.extend(asking.written_by(store, first, takes_in)?);
                if let Some(Stop::Rebase { at: Some(at), .. }) = &stop {
                    written.extend(asking.changed_by(store, at)?);
                }
                Ok(())
            })?;
        let otherwise = Otherwise {
            ends: stop,
            ..otherwise
        };
        let bit = WriteBit::Writable;
        if on.is_some() {
            let to = C::of(Commit::There(goes_to)).expect("it's there in every plan");
            self.brings_otherwise(at, branch.clone(), to, bit, &[], otherwise);
            return Ok(back);
        }
        let onto = match asking.tip(&RefAt::Branch(branch.clone()))? {
            Some(_) => On::Standing(branch.clone()),
            None => On::New(branch.clone(), goes_to),
        };
        let leaves = super::HeadAt::Lone(store.clone());
        self.switches_otherwise(at, leaves, onto, bit, otherwise);
        Ok(back)
    }
}

impl Snapshot<'_> {
    /// Every path of a checkout that isn't as the first of `ends` has it and that is to
    /// be as the second has it, as it stands: what is in conflict, and what is staged or
    /// goes with the move of the paths that differ or that `more` adds. A file that a
    /// person has edited and that is as it was in both ends and in the index stays.
    fn as_it_was_left(
        &self,
        keeps: &dyn KeepsTexts,
        at: &CheckoutAt,
        store: &StoreAt,
        ends: [&CommitId; 2],
        more: impl FnOnce(&mut BTreeSet<TreePath>) -> Result<(), Unread>,
    ) -> Result<Otherwise, Unread> {
        let [from, to] = ends.map(|end| Files::Of(end.clone()));
        let moves = self.brings(store, &from, &to)?;
        let mut written = moves.keys().cloned().collect();
        more(&mut written)?;
        let (stand, in_conflict) = self.kept_as_it_stands(keeps, at, &written)?;
        let committed = self.has(store, &from, &stand.keys().collect())?;
        let is_a_submodule = |of: &Option<Tracked>| of.as_ref().is_some_and(Tracked::is_submodule);
        let mut taken_up = stand;
        taken_up.retain(|path, is| {
            let was = &committed[path];
            let is_edited =
                || !is_a_submodule(was) && is.file.as_ref().map(|of| of.text()) != was.as_ref();
            is.index != *was || moves.contains_key(path) && is_edited()
        });
        Ok(Otherwise {
            taken_up,
            in_conflict,
            ..Otherwise::default()
        })
    }
}
