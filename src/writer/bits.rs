//! The write bit of a checkout's tracked files. A bit belongs to the file and
//! not to its name, so one with a second name elsewhere is replaced by a copy
//! first, by the two moves any text is. Where a run stands is asked of the
//! disk, and bringing a file twice to one side does no harm.

use super::aside::Aside;
use super::{disk, Piece, Run, Stands};
use crate::path_spelling::native_relative;
use crate::plan::bits::OfBits;
use crate::plan::Change;
use crate::vcs::{Bits, WriteBit};
use std::path::{Path, PathBuf};

const CHANGED: &str = "it was changed in between; the same command again finds it as it is now";

pub(super) fn bits_of(change: &Change) -> Option<&OfBits> {
    match change {
        Change::Bits(it) => Some(it),
        Change::Ref(_)
        | Change::File(_)
        | Change::Checkout(_)
        | Change::Part(_)
        | Change::Clone(_) => None,
    }
}

pub(super) fn aside_of(it: &OfBits, id: &str) -> Aside {
    Aside::within(&it.sides.at.0, id)
}

/// Each file that was taken, with its place and where its copy waits.
fn taken(it: &OfBits, aside: &Aside) -> Result<Vec<[PathBuf; 3]>, String> {
    let old = aside.old_texts();
    let taken = aside.taken().map_err(|e| format!("{e:#}"))?;
    let placed = |lies: PathBuf| {
        let name = lies.strip_prefix(&old).ok()?.to_path_buf();
        Some([
            it.sides.at.0.join(&name),
            aside.new_texts().join(name),
            lies,
        ])
    };
    Ok(taken.into_iter().filter_map(placed).collect())
}

fn is_empty(at: &Path) -> bool {
    matches!(disk::exists(at), Ok(false))
}

impl Run<'_, '_> {
    fn bits_now(&self, it: &OfBits) -> Result<Bits, String> {
        let bits = self.writer.files.bits(&it.sides.at);
        let bits = bits.map_err(|e| format!("{e:#}"))?;
        match &bits.closed {
            Some(why) => Err(why.clone()),
            None => Ok(bits),
        }
    }

    pub(super) fn bits_stand(&self, it: &OfBits, id: &str) -> Result<Stands, String> {
        let taken = taken(it, &aside_of(it, id))?;
        if taken.iter().any(|[at, ..]| is_empty(at)) {
            return Ok(Stands::Between);
        }
        let bits = self.bits_now(it)?;
        let is_all = |side| bits.to_bring(side).next().is_none();
        Ok(match (is_all(it.sides.to), is_all(it.sides.from)) {
            (true, _) => Stands::To { ours: true },
            (_, true) => Stands::From,
            _ => Stands::Between,
        })
    }

    /// The files whose copies are to be laid.
    pub(super) fn to_part(&self, it: &OfBits) -> Result<Vec<String>, String> {
        let bits = self.bits_now(it)?;
        let shared = bits.to_bring(it.sides.to).filter(|(_, bit)| bit.shared);
        Ok(shared.map(|(path, _)| path.clone()).collect())
    }

    pub(super) fn lay_copy_of(
        &self,
        it: &OfBits,
        path: &str,
        id: &str,
        side: WriteBit,
    ) -> Result<(), String> {
        let name = native_relative(path);
        let (at, new) = (
            it.sides.at.0.join(&name),
            aside_of(it, id).new_texts().join(&name),
        );
        self.effects
            .make("lay a copy of its own aside", |by| {
                disk::lay_own_copy(by, &at, &new, side)
            })
            .map_err(|e| format!("{path}: {e:#}"))
    }

    pub(super) fn bring_bits(&self, it: &OfBits, id: &str, side: WriteBit) -> Result<(), String> {
        let aside = aside_of(it, id);
        for [at, new, old] in taken(it, &aside)? {
            if is_empty(&at) {
                let is_whole = disk::are_alike(&new, &old).unwrap_or(false);
                self.put_bits_file(if is_whole { &new } else { &old }, &at)?;
            }
        }
        let bits = self.bits_now(it)?;
        for (path, bit) in bits.to_bring(side) {
            let at = it.sides.at.0.join(native_relative(path));
            let named = |why: String| format!("{path}: {why}");
            if !disk::is_file_in(&at, &it.sides.at.0).unwrap_or(false) || !bit.is_still(&at) {
                return Err(named(CHANGED.to_owned()));
            }
            if bit.shared {
                self.part_file(it, path, id, side).map_err(named)?;
                continue;
            }
            self.effects
                .make("set the write bit", |by| disk::set_write_bit(by, &at, side))
                .map_err(|e| named(format!("{e:#}")))?;
        }
        Ok(())
    }

    fn put_bits_file(&self, from: &Path, at: &Path) -> Result<(), String> {
        self.effects
            .make("put it in its place", |by| disk::put_into(by, from, at))
            .map_err(|why| format!("{}: {why}", at.display()))
    }

    /// Whoever saves in the file until it's taken has it put back as it is.
    fn part_file(&self, it: &OfBits, path: &str, id: &str, side: WriteBit) -> Result<(), String> {
        let (aside, name) = (aside_of(it, id), native_relative(path));
        let at = it.sides.at.0.join(&name);
        let (new, old) = (aside.new_texts().join(&name), aside.old_texts().join(&name));
        if !matches!(disk::is_file(&new), Ok(true)) {
            self.lay_copy_of(it, path, id, side)?;
        }
        self.effects
            .make("take what stands aside", |by| {
                disk::take_file(by, &at, &old)
            })
            .map_err(|e| format!("{e:#}"))?;
        if !disk::are_alike(&new, &old).unwrap_or(false) {
            self.put_bits_file(&old, &at)?;
            return Err(CHANGED.to_owned());
        }
        self.put_bits_file(&new, &at)?;
        self.effects
            .make("set the write bit", |by| disk::set_write_bit(by, &at, side))
            .map_err(|e| format!("{e:#}"))
    }

    /// What was taken is under its other name still, or it's kept where it
    /// differs from what stands in its place.
    pub(super) fn empty_bits_aside(&self, it: &OfBits, id: &str) -> Vec<PathBuf> {
        let aside = aside_of(it, id);
        let mut stay = Vec::new();
        for [at, _, old] in taken(it, &aside).unwrap_or_default() {
            let is_elsewhere = disk::has_another_name(&old);
            match is_elsewhere || disk::are_alike(&old, &at).unwrap_or(false) {
                true => drop(self.clear_if_there(&old)),
                false => stay.push(old),
            }
        }
        self.sweep_copies(&aside);
        stay
    }

    pub(super) fn sweep_copies(&self, aside: &Aside) {
        let new = aside.new_texts();
        if !is_empty(&new) {
            let _ = self
                .effects
                .make("clear the copies aside", |by| disk::sweep_aside(by, &new));
        }
    }

    pub(super) fn has_bits(pieces: &[(usize, Piece)]) -> bool {
        pieces
            .iter()
            .any(|(_, piece)| matches!(piece, Piece::Bits(_)))
    }
}

#[cfg(test)]
mod tests;
