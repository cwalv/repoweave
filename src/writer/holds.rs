//! What keeps the writes of the older route, which ask for no store's claim, out of each
//! checkout that changes here. It's needed until no write goes by that route any more.

use super::{refused, Outcome, Run};
use crate::path_spelling::CanonicalPath;
use crate::plan::clones::Is;
use crate::plan::Change;
use crate::whose::change::{CheckoutAt, Thing};
use std::collections::BTreeSet;

/// The checkouts that `change` writes in, moves or takes away.
pub(super) fn checkouts_in(change: &Change) -> Vec<CheckoutAt> {
    match (change, change.thing()) {
        (Change::Clone(it), _) if !matches!(it.is, Is::AtRoot(_)) => {
            let ends = [&it.sides.from, &it.sides.to].into_iter().flatten();
            ends.cloned().collect()
        }
        (_, Thing::Checkout(at)) => vec![at],
        (_, Thing::Path(at)) => vec![at.checkout],
        (_, Thing::Region(at)) => vec![at.file.checkout],
        _ => Vec::new(),
    }
}

impl Run<'_, '_> {
    /// Do `work` with each of `all` held, or refuse at once where another process is
    /// writing in one.
    pub(super) fn holding_checkouts<T>(
        &self,
        all: &BTreeSet<CheckoutAt>,
        work: impl FnOnce() -> Outcome<T>,
    ) -> Outcome<T> {
        if !all.is_empty() {
            let hold = |by: &_| self.writer.files.hold(by, all);
            let held = self.effects.make("hold the checkouts", hold);
            self.held_checkouts.replace(held.map_err(refused)?);
            crate::test_pause::point("checkouts-held");
        }
        let done = work();
        self.held_checkouts.take();
        done
    }

    pub(super) fn let_go_of_checkouts_in(&self, store: &CanonicalPath) {
        let mut held = self.held_checkouts.borrow_mut();
        held.retain(|held| !held.private_dir.starts_with(store.as_path()));
    }
}
