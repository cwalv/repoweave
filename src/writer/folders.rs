//! The folders above a file outside commits, where they come or go with it.
//! Those that aren't there wait aside, empty, and go to their place in one move
//! where nothing stands. So one that waits still, though a folder stands in its
//! place, tells that this is somebody's.

use super::aside::{Aside, Swap, Writes};
use super::{disk, Entry, Run};
use crate::path_spelling::native_relative;
use crate::plan::{Change, Content, FileAt, OfFile};
use std::path::{Path, PathBuf};

/// The folder aside of `it`, and what that calls it.
fn aside_and_name(it: &OfFile, id: &str) -> (Aside, PathBuf) {
    match it.sides.at.in_its_root() {
        Some(at) => (Aside::within(&at.checkout.0, id), native_relative(&at.path)),
        None => {
            let at = it.sides.at.path();
            let name = at.file_name().unwrap_or_default().into();
            (Aside::beside(&at, id), name)
        }
    }
}

pub(super) fn aside_of_file(it: &OfFile, id: &str) -> Aside {
    aside_and_name(it, id).0
}

/// How `it` stands, and what brings it on or back, for the run of entry `id`.
pub(super) fn swap<'s>(it: &'s OfFile, id: &str) -> Swap<'s, Content> {
    let writes = match it.sides.at {
        FileAt::Own(_) => Writes::OnlyRwv,
        FileAt::AtRoot(_) | FileAt::InCheckout(_) => Writes::APerson,
    };
    let (aside, name) = aside_and_name(it, id);
    let sides = [it.sides.from.as_ref(), it.sides.to.as_ref()];
    Swap::of(&aside, &name, writes, it.sides.at.path(), sides)
}

/// Every folder between `it` and its root, the nearest first, each with where it
/// waits.
fn above(it: &OfFile, id: &str) -> Vec<(PathBuf, PathBuf)> {
    let (aside, name) = aside_and_name(it, id);
    let at = it.sides.at.path();
    let named = name.ancestors().skip(1);
    let named = named.take_while(|name| *name != Path::new(""));
    let waits = named.map(|name| aside.folders().join(name));
    let above = at.ancestors().skip(1).map(Path::to_path_buf);
    above.zip(waits).collect()
}

fn stands(at: &Path) -> bool {
    !matches!(disk::exists(at), Ok(false))
}

impl Run<'_, '_> {
    /// Note in `entry` which folders its files come in that aren't there, and lay
    /// them aside.
    pub(super) fn lay_folders_of(&self, entry: &mut Entry) -> Result<(), String> {
        let id = entry.id().to_owned();
        for change in &mut entry.changes {
            let Change::File(it) = change else { continue };
            if it.sides.from.is_none() {
                let above = above(it, &id);
                let missing = above.iter().take_while(|(at, _)| !stands(at));
                it.folders = Some(missing.count());
                self.lay_folders(it, &id)?;
            }
        }
        Ok(())
    }

    pub(super) fn lay_folders(&self, it: &OfFile, id: &str) -> Result<(), String> {
        let comes = it.sides.from.is_none() && it.folders > Some(0);
        let Some((at, waits)) = above(it, id).into_iter().next().filter(|_| comes) else {
            return Ok(());
        };
        self.effects
            .make("lay the folders it comes in aside", |by| {
                disk::make_folders(by, &waits)
            })
            .map_err(|e| format!("{}: {e:#}", at.display()))
    }

    /// Once one is in its place so are all that wait in it.
    pub(super) fn bring_folders(&self, it: &OfFile, id: &str) -> Result<(), String> {
        let count = it.sides.from.is_none().then_some(it.folders).flatten();
        let above = above(it, id).into_iter().take(count.unwrap_or(0));
        let mut to_come = above.filter(|(at, waits)| stands(waits) && !stands(at));
        match to_come.next_back() {
            Some((at, waits)) => {
                self.move_folder("put the folders it comes in in their place", &waits, &at)
            }
            None => Ok(()),
        }
    }

    /// `entry`'s changes, with only the folders that this run made for a file
    /// that came: whoever takes it back leaves every other.
    pub(super) fn with_folders_that_came(&self, entry: &Entry) -> Vec<Change> {
        let mut changes = entry.changes.clone();
        for change in &mut changes {
            let Change::File(it) = change else { continue };
            if let (None, Some(count)) = (&it.sides.from, it.folders) {
                let above = above(it, entry.id()).into_iter().take(count);
                let came = above.take_while(|(_, waits)| !stands(waits)).count();
                let is_whole = aside_of_file(it, entry.id()).is_whole();
                it.folders = Some(if is_whole { came } else { 0 });
            }
        }
        changes
    }

    /// Remove the folders that `it` leaves empty: those that came with it, or as
    /// git does each one, where it isn't known which did.
    pub(super) fn clear_folders(&self, it: &OfFile, id: &str) {
        let went = it.sides.to.is_none() && stands(&swap(it, id).old);
        let count = match (&it.sides.from, it.folders) {
            (None, count) => count.unwrap_or(0),
            (Some(_), count) if went => count.unwrap_or_else(|| above(it, id).len()),
            _ => 0,
        };
        if count > 0 {
            let at = it.sides.at.path();
            self.effects
                .make("clear the folders it leaves empty", |by| {
                    disk::clear_above(by, &at, count);
                });
        }
    }
}
