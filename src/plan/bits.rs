//! Whether a person can write in the tracked files of a checkout: one thing
//! with two sides, however many files there are.

use super::snapshot::Snapshot;
use super::{Between, Left};
use crate::vcs::{Bits, WriteBit};
use crate::whose::change::{CheckoutAt, StoreAt, Thing};
use crate::whose::facts::Unread;

const NAMED: usize = 3;

/// The tracked files of the checkout, from one side to the other. The way back
/// leads all of them to `from`, those too that stood at `to` before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfBits {
    pub(crate) sides: Between<CheckoutAt, WriteBit>,
    pub(crate) store: StoreAt,
    /// How many stood at `to` already, and the first few of them.
    pub(crate) stood_there: usize,
    pub(crate) named: Vec<String>,
}

impl OfBits {
    pub(super) fn reversed(self) -> Self {
        Self {
            sides: self.sides.reversed(),
            stood_there: 0,
            named: Vec::new(),
            ..self
        }
    }

    pub(crate) fn thing(&self) -> Thing {
        Thing::Checkout(self.sides.at.clone())
    }

    pub(crate) fn said(&self) -> (String, String) {
        let files = |side: WriteBit| format!("its tracked files {side}");
        let named = match self.stood_there {
            0 => String::new(),
            n => format!(
                ", but for {n} that a way back changes too ({})",
                listed(&self.named, n)
            ),
        };
        (files(self.sides.from) + &named, files(self.sides.to))
    }
}

fn listed(named: &[String], of: usize) -> String {
    let more = if of > named.len() { ", ..." } else { "" };
    named.join(", ") + more
}

/// The change with the edited files it leaves alone. `Ok(None)` where every
/// file stands so already.
pub(super) type Made = Result<(Option<OfBits>, Vec<Left>), String>;

pub(super) fn made(
    weave: &Snapshot<'_>,
    at: &CheckoutAt,
    store: &StoreAt,
    to: WriteBit,
) -> Result<Made, Unread> {
    let at = super::snapshot::checkout_named(at);
    let store = StoreAt(super::snapshot::folder_named(&store.0));
    let bits = weave.bits(&at, &store)?;
    if let Some(why) = &bits.closed {
        return Ok(Err(format!("{at}: {why}")));
    }
    let left = left_alone(&at, &bits, to);
    if bits.to_bring(to).next().is_none() {
        return Ok(Ok((None, left)));
    }
    let there = bits.files.iter().filter(|(_, bit)| bit.holds(to));
    let there: Vec<&String> = there.map(|(path, _)| path).collect();
    let change = OfBits {
        stood_there: there.len(),
        named: there.into_iter().take(NAMED).cloned().collect(),
        sides: Between {
            at,
            from: to.other(),
            to,
        },
        store,
    };
    Ok(Ok((Some(change), left)))
}

/// An edited file stays writable.
fn left_alone(at: &CheckoutAt, bits: &Bits, to: WriteBit) -> Vec<Left> {
    let edited = bits.files.iter().filter(|(_, bit)| bit.stays(to));
    let edited: Vec<String> = edited.map(|(path, _)| path.clone()).collect();
    if edited.is_empty() {
        return Vec::new();
    }
    vec![Left {
        thing: Thing::Checkout(at.clone()),
        why: format!("edited, and so not made read-only: {}", edited.join(", ")),
    }]
}
