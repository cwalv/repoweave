//! The write bit of a checkout's tracked files. A bit belongs to the file and
//! not to its name, so one with a second name elsewhere is replaced by a copy
//! first, by the two moves any text is. Where a run stands is asked of the
//! disk, and bringing a file twice to one side does no harm.

use super::aside::{Aside, Side, Swap, Writes};
use super::checkouts::Seen;
use super::{checkout_of, disk, Run, Stands};
use crate::path_spelling::native_relative;
use crate::plan::bits::OfBits;
use crate::plan::{Change, Plan};
use crate::vcs::{Bit, Bits, WriteBit};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const CHANGED: &str = "it was changed in between; the same command again finds it as it is now";

/// The files of a checkout but for those that its own change brings in the same
/// run, which lays them as they are to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OfRest {
    pub(super) of: OfBits,
    brought: BTreeSet<PathBuf>,
}

impl OfRest {
    pub(super) fn beside(of: &OfBits, changes: &[Change]) -> Self {
        let mut checkouts = changes.iter().filter_map(checkout_of);
        let brings = checkouts.find(|it| it.at == of.sides.at);
        let brought = brings.map(|it| it.files()).unwrap_or_default();
        Self {
            of: of.clone(),
            brought: brought.keys().map(|path| native_relative(path)).collect(),
        }
    }

    pub(super) fn all(changes: &[Change]) -> Vec<Self> {
        let of_rest = |change: &Change| match change {
            Change::Bits(it) => Some(Self::beside(it, changes)),
            _ => None,
        };
        changes.iter().filter_map(of_rest).collect()
    }

    fn root(&self) -> &Path {
        &self.of.sides.at.0
    }

    pub(super) fn aside(&self, id: &str) -> Aside {
        Aside::within(self.root(), id)
    }

    /// Those of `files` that lie in `folder` for it, each with its place.
    fn its_own(&self, files: Vec<PathBuf>, folder: &Path) -> Vec<[PathBuf; 2]> {
        let own = |lies: PathBuf| {
            let name = lies.strip_prefix(folder).ok()?;
            let at = self.root().join(name);
            (!self.brought.contains(name)).then_some([at, lies])
        };
        files.into_iter().filter_map(own).collect()
    }

    fn taken(&self, aside: &Aside) -> Result<Vec<[PathBuf; 2]>, String> {
        let taken = aside.taken().map_err(|e| format!("{e:#}"))?;
        Ok(self.its_own(taken, &aside.old_texts()))
    }

    fn to_bring<'b>(
        &'b self,
        bits: &'b Bits,
        side: WriteBit,
    ) -> impl Iterator<Item = (PathBuf, &'b Bit)> {
        let named = bits.to_bring(side);
        let named = named.map(|(path, bit)| (native_relative(path), bit));
        named.filter(|(name, _)| !self.brought.contains(name))
    }

    /// The files with a second name, by what `plan` found.
    pub(super) fn to_part(&self, plan: &Plan) -> Vec<PathBuf> {
        let found = plan.relies_on().iter().filter_map(|relied| relied.bits());
        let found = found.filter(|(at, _)| **at == self.of.sides.at);
        let to_bring = found.flat_map(|(_, bits)| self.to_bring(bits, self.of.sides.to));
        let shared = to_bring.filter(|(_, bit)| bit.shared);
        shared.map(|(name, _)| name).collect()
    }
}

fn is_empty(at: &Path) -> bool {
    matches!(disk::exists(at), Ok(false))
}

impl Run<'_, '_> {
    fn bits_now(&self, it: &OfRest) -> Result<Bits, String> {
        let bits = self.writer.files.bits(&it.of.sides.at);
        let bits = bits.map_err(|e| format!("{e:#}"))?;
        match &bits.closed {
            Some(why) => Err(why.clone()),
            None => Ok(bits),
        }
    }

    pub(super) fn bits_stand(&self, it: &OfRest, id: &str) -> Result<Stands, String> {
        let taken = it.taken(&it.aside(id))?;
        if taken.iter().any(|[at, _]| is_empty(at)) {
            return Ok(Stands::Between);
        }
        let bits = self.bits_now(it)?;
        let is_all = |side| it.to_bring(&bits, side).next().is_none();
        let sides = &it.of.sides;
        Ok(match (is_all(sides.to), is_all(sides.from)) {
            (true, _) => Stands::To { ours: true },
            (_, true) => Stands::From,
            _ => Stands::Between,
        })
    }

    pub(super) fn lay_copies(
        &self,
        it: &OfRest,
        names: &[PathBuf],
        id: &str,
    ) -> Result<(), String> {
        let new = it.aside(id).new_texts();
        for name in names {
            self.lay_copy_of(&it.root().join(name), &new.join(name), it.of.sides.to)?;
        }
        self.effects.make("have them on the disk", disk::flush);
        Ok(())
    }

    fn lay_copy_of(&self, at: &Path, new: &Path, side: WriteBit) -> Result<(), String> {
        self.effects
            .make("lay a copy of its own aside", |by| {
                disk::lay_own_copy(by, at, new, side)
            })
            .map_err(|e| format!("{}: {e:#}", at.display()))
    }

    /// What can't be brought keeps no other file from it.
    pub(super) fn bring_bits(&self, it: &OfRest, id: &str, side: WriteBit) -> Result<(), String> {
        for [at, old] in it.taken(&it.aside(id))? {
            if is_empty(&at) {
                self.effects
                    .make("put it in its place", |by| disk::put_into(by, &old, &at))
                    .map_err(|why| format!("{}: {why}", at.display()))?;
            }
        }
        let looked = self.looked.borrow_mut().remove(&it.of.sides.at);
        let bits = looked.map_or_else(|| self.bits_now(it), Ok)?;
        let mut failed = Vec::new();
        for (name, bit) in it.to_bring(&bits, side) {
            if let Err(why) = self.bring_bit(it, &name, bit, id, side) {
                failed.push(format!("{}: {why}", name.display()));
            }
        }
        match &failed[..] {
            [] => Ok(()),
            [why] => Err(why.clone()),
            [why, more @ ..] => Err(format!("{why} (and {} more)", more.len())),
        }
    }

    /// Whoever saves in the file until it's taken has it put back as it is.
    fn bring_bit(
        &self,
        it: &OfRest,
        name: &Path,
        bit: &Bit,
        id: &str,
        side: WriteBit,
    ) -> Result<(), String> {
        let at = it.root().join(name);
        let text = match bit.shared {
            true => Seen::at(&at)?,
            false => None,
        };
        if !disk::is_file_in(&at, it.root()).unwrap_or(false) || !bit.is_still(&at) {
            return Err(CHANGED.to_owned());
        }
        let Some(text) = text else {
            let set = self
                .effects
                .make("set the write bit", |by| disk::set_write_bit(by, &at, side));
            return set.map_err(|e| format!("{e:#}"));
        };
        // Its folder stays, for a person may be in it.
        let writes = Writes::InCheckout(at.parent().unwrap_or(&at).to_path_buf());
        let sides = [Some(&text); 2];
        let swap = Swap::of(&it.aside(id), name, writes, at, sides);
        if text.stands_at(&swap.new) != Ok(true) {
            self.lay_copy_of(&swap.at, &swap.new, side)?;
        }
        swap.on(&self.effects)
    }

    /// What was taken is under its other name still, or it's kept where it
    /// differs from what stands in its place.
    pub(super) fn empty_bits_aside(&self, it: &OfRest, id: &str) -> Vec<PathBuf> {
        let aside = it.aside(id);
        let mut stay = Vec::new();
        for [at, old] in it.taken(&aside).unwrap_or_default() {
            let is_alike =
                || matches!(Seen::at(&old), Ok(Some(text)) if text.stands_at(&at) == Ok(true));
            match disk::has_another_name(&old) || is_alike() {
                true => drop(self.clear_if_there(&old)),
                false => stay.push(old),
            }
        }
        let copies = aside.waiting().unwrap_or_default();
        for [_, copy] in it.its_own(copies, &aside.new_texts()) {
            let _ = self.clear_if_there(&copy);
        }
        stay
    }
}

#[cfg(test)]
mod tests;
