//! The way back of a branch that was handed to the VCS, for it to rebase, to merge or to
//! pick commits onto: to the tip it had first, from whatever stands there. What a
//! person did elsewhere in the checkout stays.

use super::operation::{HandedOver, Operation};
use super::snapshot::{checkout_named, Stood};
use super::{Commit, Draft, HeadAt, LeadsTo, Left, On, Otherwise, Snapshot};
use crate::tree_path::TreePath;
use crate::vcs::{CommitId, Files, Keeps, KeepsTexts, Kind, Looks, Tracked, WriteBit};
use crate::whose::change::{BranchAt, CheckoutAt, RefAt, StoreAt, Thing};
use crate::whose::facts::{unread, Unread, WhyUnread};
use std::collections::BTreeSet;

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

impl<C: LeadsTo> Draft<C> {
    /// Have the branch that was handed over at its first tip again and its checkout on
    /// it, with nothing stopped, and with the files and the index of whatever bringing
    /// the target to it writes. All that stands there is kept first.
    pub fn leads_back(
        &mut self,
        asking: &Snapshot<'_>,
        keeps: &dyn KeepsTexts,
        operation: &Operation,
        handed: &HandedOver,
    ) -> Result<Back, Unread> {
        let at = checkout_named(&operation.checkout(handed));
        let (first, target) = (&handed.first, &operation.target.commit);
        let midst = asking.midst(&at, &Looks::AT_NONE)?;
        let branch = BranchAt {
            store: midst.store,
            branch: handed.branch.clone(),
        };
        let store = &branch.store;
        let stays = match (&midst.on, &midst.stop) {
            (Some(on), _) if *on != branch.branch => Some(format!("it's on {on} by now")),
            (_, Some(stop)) if stop.forget().is_empty() => Some(format!(
                "a {} that rwv didn't start is stopped in it, and that is to be ended first",
                stop.name()
            )),
            _ => None,
        };
        if let Some(why) = stays {
            self.left.push(Left {
                thing: Thing::Checkout(at),
                why: format!("{why}, so it stays, and so does {branch}"),
            });
            return Ok(Back::Left);
        }
        let not_there = || WhyUnread::CouldNotRead(format!("{branch}, which it's on, isn't there"));
        let stands_on = midst.at.ok_or_else(|| unread_checkout(&at, not_there()))?;
        let tip = asking.tip_as::<CommitId>(&RefAt::Branch(branch.clone()))?;
        let (goes_to, back) = match (&midst.on, &tip) {
            (None, Some(tip)) if tip != first => (tip.clone(), Back::OnItsBranch),
            _ => (first.clone(), Back::Whole),
        };
        let mut written = asking.written_by(store, first, target)?;
        let stop = midst.stop.as_ref();
        for commit in stop
            .iter()
            .filter(|it| it.kind != Kind::Merge)
            .flat_map(|it| &it.at)
        {
            written.extend(asking.changed_by(store, commit)?);
        }
        let [from, to] = [&stands_on, &goes_to].map(|end| Files::Of(end.clone()));
        let moves = asking.brings(store, &from, &to)?.into_keys().collect();
        written.extend(BTreeSet::clone(&moves));
        let had = &[first, target][..];
        let what = Keeps::Before {
            writing: &written,
            had,
        };
        let kept = keeps.keep_state(&at, what);
        let kept =
            kept.map_err(|e| unread_checkout(&at, WhyUnread::CouldNotRead(format!("{e:#}"))))?;
        let there = |commit| C::of(Commit::There(commit)).expect("it's there in every plan");
        if let Some((name, commit)) = kept {
            let (store, mark) = (store.clone(), None);
            let restore_point = RefAt::RestorePoint { store, name, mark };
            self.moves(restore_point, Some(there(commit)));
        }
        let otherwise = Otherwise {
            ends: midst.stop,
            ..asking.as_it_was_left(keeps, &at, store, &from, &moves, &written)?
        };
        let bit = WriteBit::Writable;
        if midst.on.is_some() {
            self.brings_otherwise(at, branch, there(goes_to), bit, &[], otherwise);
            return Ok(back);
        }
        let leaves = HeadAt::Lone(store.clone());
        let onto = match tip {
            Some(_) => On::Standing(branch),
            None => On::New(branch, goes_to),
        };
        self.switches_otherwise(at, leaves, onto, bit, otherwise);
        Ok(back)
    }
}

fn unread_checkout(at: &CheckoutAt, why: WhyUnread) -> Unread {
    unread::<Stood>(at, why)
}

impl Snapshot<'_> {
    /// Every path among `written` of a checkout whose commit has `from`, as it stands,
    /// where that is otherwise: what is in conflict, what is staged, and of `moves` also
    /// what is edited. An edit elsewhere stays.
    fn as_it_was_left(
        &self,
        keeps: &dyn KeepsTexts,
        at: &CheckoutAt,
        store: &StoreAt,
        from: &Files,
        moves: &BTreeSet<TreePath>,
        written: &BTreeSet<TreePath>,
    ) -> Result<Otherwise, Unread> {
        let (stand, in_conflict) = self.named_as_it_stands(keeps, at, written)?;
        let committed = self.has(store, from, &stand.keys().collect())?;
        let is_a_submodule = |of: &Option<Tracked>| of.as_ref().is_some_and(Tracked::is_submodule);
        let mut taken_up = stand;
        taken_up.retain(|path, is| {
            let was = &committed[path];
            let is_edited =
                || !is_a_submodule(was) && is.file.as_ref().map(|of| of.text()) != was.as_ref();
            is.index != *was || moves.contains(path) && is_edited()
        });
        Ok(Otherwise {
            taken_up,
            in_conflict,
            ..Otherwise::default()
        })
    }
}
