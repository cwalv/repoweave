//! Whether a person can write in the tracked files of a checkout: one thing
//! with two sides, however many files there are.

use super::snapshot::Snapshot;
use super::{Between, Change, Left};
use crate::tree_path::TreePath;
use crate::vcs::{Bit, Place, WriteBit};
use crate::whose::change::{CheckoutAt, StoreAt, Thing};
use crate::whose::facts::Unread;

const NAMED: usize = 3;

/// The tracked files of the checkout, from one side to the other. The way back
/// leads all of them to `from`, those too that stood at `to` before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfBits {
    pub(crate) sides: Between<CheckoutAt, WriteBit>,
    pub(crate) store: StoreAt,
}

impl OfBits {
    pub(super) fn reversed(self) -> Self {
        let sides = self.sides.reversed();
        Self { sides, ..self }
    }

    pub(crate) fn thing(&self) -> Thing {
        Thing::Checkout(self.sides.at.clone())
    }

    pub(crate) fn said(&self) -> (String, String) {
        let files = |side: WriteBit| format!("its tracked files {side}");
        (files(self.sides.from), files(self.sides.to))
    }
}

fn listed(paths: &[&TreePath]) -> String {
    let paths = paths.iter().map(ToString::to_string);
    paths.collect::<Vec<_>>().join(", ")
}

/// The change with what is to be said of single files. `Ok(None)` where every
/// file stands so already.
pub(super) type Made = Result<(Option<OfBits>, Vec<Left>), String>;

/// `beside` is what else changes in the same plan.
pub(super) fn made<C>(
    weave: &Snapshot<'_>,
    at: &CheckoutAt,
    store: &StoreAt,
    to: WriteBit,
    beside: &[Change<C>],
) -> Result<Made, Unread> {
    let store = StoreAt(super::snapshot::folder_named(&store.0));
    let bits = weave.bits(at, &store)?;
    if let Some(why) = &bits.closed {
        return Ok(Err(format!("{at}: {why}")));
    }
    let comes_to_the_commit = |path: &TreePath| {
        beside.iter().any(|change| match change {
            Change::Checkout(it) if it.at == *at => {
                matches!(it.paths.get(path), Some([_, Place::Committed(_)]))
            }
            _ => false,
        })
    };
    let those = |is: &dyn Fn(&Bit) -> bool| {
        let those = bits.files.iter().filter(|(_, bit)| is(bit));
        let those = those.map(|(path, _)| path);
        those.collect::<Vec<_>>()
    };
    let mut named = Vec::new();
    let mut names = |why: String| {
        let thing = Thing::Checkout(at.clone());
        named.push(Left { thing, why });
    };
    let mut edited = those(&|bit| bit.stays(to));
    edited.retain(|path| !comes_to_the_commit(path));
    if !edited.is_empty() {
        let edited = listed(&edited);
        names(format!("edited, and so not made read-only: {edited}"));
    }
    if bits.to_bring(to).next().is_none() {
        return Ok(Ok((None, named)));
    }
    let from = to.other();
    let there = those(&|bit| bit.holds(to));
    if !there.is_empty() {
        let more = if there.len() > NAMED { ", ..." } else { "" };
        names(format!(
            "{} of its files stood {to} before, and a way back has them {from} too: {}{more}",
            there.len(),
            listed(&there[..there.len().min(NAMED)])
        ));
    }
    let at = at.clone();
    let sides = Between { at, from, to };
    Ok(Ok((Some(OfBits { sides, store }), named)))
}
