//! A branch moved to the copies of its commits, and the uncommitted edits of
//! the checkout on it moved along. Where an edit and what comes in disagree the
//! branch has moved all the same: the file holds both versions and is unmerged
//! in the index. That is a checkout with work to do, and nothing notes it.

use super::change::Edits;
use super::engine::{self, index_entries, Session, Settle};
use super::moved_elsewhere::conflicts_of;
use super::present::head::RefMove;
use super::present::index;
use super::write::{unresolved, Said};
use super::{checkout, VcsError};
use crate::vcs::{CheckoutView, CommitId, On, RawRefName, Standing, Why};
use std::collections::BTreeSet;

/// A branch, and the tip it goes to: no commit that brings is in conflict.
pub(super) struct Moved<'a> {
    pub(super) branch: &'a RawRefName,
    pub(super) from: &'a CommitId,
    pub(super) to: &'a CommitId,
    /// Each commit copied, with its copy.
    pub(super) copies: &'a [(CommitId, Option<CommitId>)],
}

impl Session {
    /// Move `moved`'s branch, which this checkout is on, and the edits with it.
    /// Given are the paths whose edits are in conflict now. A refusal has
    /// written nothing.
    pub(super) fn move_along(&mut self, moved: Moved<'_>) -> Result<Vec<String>, VcsError> {
        let dir = self.dir().to_path_buf();
        let on = |tip: &CommitId| On::Branch {
            name: moved.branch.clone(),
            tip: Some(tip.clone()),
        };
        let seen = checkout::read(&dir)?;
        if seen.stopped.is_some() {
            return Err(VcsError::refused(dir, Why::Stopped));
        }
        if !self.stood_on(&on(moved.from)) || seen.on != on(moved.from) {
            return Err(VcsError::refused(dir, Why::Moved));
        }
        let still = self.unresolved_edits()?;
        if !still.is_empty() {
            return Err(unresolved(&dir, still).into());
        }
        let from = Some(moved.from);
        engine::refuse_conflicted(&self.git, moved.branch.as_str(), from, moved.to)?;
        let files_at = match &seen.standing {
            Standing::Behind { files_at } => Some(files_at.clone()),
            Standing::Current { .. } | Standing::Unknown(_) => None,
        };
        let settle = Settle {
            moves: vec![RefMove::branch(moved.branch, from, Some(moved.to))],
            leaves: match moved.copies {
                [] => Vec::new(),
                _ => vec![moved.from.clone()],
            },
            copies: moved.copies.to_vec(),
            edits: Edits::Along,
            takes: self.edits_changed(&seen, files_at.as_ref().unwrap_or(moved.from), moved.to)?,
            files_at,
            ..Settle::at(on(moved.to))
        };
        self.settle(settle, Said::of("rwv: sync"))?;
        self.unresolved_edits()
    }

    /// The paths whose edits hold a conflict, by the index or by jj: whoever
    /// ends one tells the first, and takes the markers out for the second.
    fn unresolved_edits(&self) -> Result<Vec<String>, VcsError> {
        let mut found: BTreeSet<String> = conflicts_of(&self.wc()?.tree()).into_iter().collect();
        found.extend(index::unmerged(&*index::open(&self.git)?).into_keys());
        Ok(found.into_iter().collect())
    }

    /// The commit all this checkout holds is kept as, where what comes in
    /// changes a path that is edited or staged. Any other edit stands afterwards
    /// as it did.
    fn edits_changed(
        &self,
        seen: &CheckoutView,
        from: &CommitId,
        to: &CommitId,
    ) -> Result<Option<CommitId>, VcsError> {
        let [from, to] = [from, to].map(|at| index_entries(&self.git, Some(at)));
        let comes_in = index::differing(&from?, &to?);
        let mut edited = seen.edits.iter().filter(|edit| edit.is_tracked());
        match edited.any(|edit| comes_in.contains(&edit.path)) {
            true => checkout::whole_commit(self.dir(), seen).map(Some),
            false => Ok(None),
        }
    }
}
