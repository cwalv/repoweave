//! The folders above a file outside commits, or above a checkout or a clone, where they come
//! or go with it.
//! Those that aren't there wait aside, empty, and go to their place in one move
//! where nothing stands. So one that waits still, though a folder stands in its
//! place, tells that this is somebody's.

use super::aside::{Aside, Swap, Writes};
use super::clones::aside_of_folders;
use super::linked::aside_of as aside_of_linked;
use super::{disk, Entry, Run, Way};
use crate::plan::{Change, Content, FileAt, Left, OfFile};
use crate::whose::change::{EntryAt, RootAt, Thing};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The folder aside of `it`, and what that calls it. Where its root comes too all
/// waits beside that.
fn aside_and_name(it: &OfFile, id: &str) -> (Aside, PathBuf) {
    if let Some(outermost) = it.makes.first() {
        let at = it.sides.at.path();
        let name = at.strip_prefix(outermost.parent().unwrap_or(Path::new("")));
        return (Aside::beside(outermost, id), name.unwrap_or(&at).into());
    }
    match it.sides.at.in_its_root() {
        Some(at) => (Aside::within(&at.checkout.0, id), at.name()),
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

/// Every folder between `at` and the one that `aside` lies in, the nearest first,
/// each with where it waits.
struct Above(Vec<(PathBuf, PathBuf)>);

impl Above {
    fn of(at: &Path, aside: &Aside) -> Self {
        let root = aside.dir.parent().unwrap_or(Path::new(""));
        let above = at.ancestors().skip(1).take_while(|at| *at != root);
        let name = |at: &Path| at.strip_prefix(root).unwrap_or(at).to_path_buf();
        let waits = |at: &Path| aside.folders().join(name(at));
        Self(above.map(|at| (at.to_path_buf(), waits(at))).collect())
    }

    fn missing(&self) -> usize {
        self.0.iter().take_while(|(at, _)| !stands(at)).count()
    }

    /// Of the nearest `count`, those that this run brought.
    fn came(&self, count: usize) -> usize {
        let of = self.0.iter().take(count);
        of.take_while(|(_, waits)| !stands(waits)).count()
    }
}

fn stands(at: &Path) -> bool {
    !matches!(disk::exists(at), Ok(false))
}

/// What comes with folders above it, if `change` is of such a kind: its place, its
/// folder aside, and how many of them.
fn comes<'c>(change: &'c mut Change, id: &str) -> Option<(PathBuf, Aside, &'c mut Option<usize>)> {
    match change {
        Change::File(it) if it.sides.from.is_none() => {
            Some((it.sides.at.path(), aside_of_file(it, id), &mut it.folders))
        }
        Change::Linked(it) if !it.is_taken_away() => Some((
            it.sides.at.0.clone(),
            aside_of_linked(it, id),
            &mut it.folders,
        )),
        Change::Clone(it) => {
            let to = it.sides.to.as_ref()?;
            let aside = aside_of_folders(it, id)?;
            Some((to.0.clone(), aside, &mut it.folders))
        }
        _ => None,
    }
}

/// The roots that were to go with what `entry` took away in them and that still stand.
pub(super) fn roots_that_stay(entry: &Entry) -> Vec<Left> {
    let went_on = matches!(&entry.ended, Some(how) if how.way == Way::On);
    let changes = entry.changes.iter().filter(|_| went_on);
    let roots: BTreeSet<&Path> = changes.filter_map(Change::root_that_goes).collect();
    let stays = roots.into_iter().filter_map(|root| {
        let first = std::fs::read_dir(root).ok()?.flatten().next();
        let why = match first {
            Some(first) => format!("{} is in it", first.file_name().to_string_lossy()),
            None => "it's empty and can't be removed, as where a program is at work in it".into(),
        };
        let above = root.parent().unwrap_or(Path::new("")).to_path_buf();
        let name = root.file_name().unwrap_or_default().to_string_lossy();
        Some(Left {
            thing: Thing::Entry(EntryAt {
                root: RootAt(above),
                name: name.into(),
            }),
            why,
        })
    });
    stays.collect()
}

impl Run<'_, '_> {
    /// Note in `entry` which folders come with what it brings and aren't there, and
    /// lay them aside.
    pub(super) fn lay_folders_of(&self, entry: &mut Entry) -> Result<(), String> {
        let id = entry.id().to_owned();
        for change in &mut entry.changes {
            if let Some((at, aside, folders)) = comes(change, &id) {
                let count = Above::of(&at, &aside).missing();
                *folders = Some(count);
                self.lay_folders(&at, &aside, count)?;
            }
        }
        Ok(())
    }

    fn lay_folders(&self, at: &Path, aside: &Aside, count: usize) -> Result<(), String> {
        let above = Above::of(at, aside).0.into_iter().next();
        let Some((at, waits)) = above.filter(|_| count > 0) else {
            return Ok(());
        };
        self.effects
            .make("lay the folders it comes in aside", |by| {
                disk::make_folders(by, &waits)
            })
            .map_err(|e| format!("{}: {e:#}", at.display()))
    }

    pub(super) fn lay_folders_of_file(&self, it: &OfFile, id: &str) -> Result<(), String> {
        let count = it.sides.from.is_none().then_some(it.folders).flatten();
        self.lay_folders(
            &it.sides.at.path(),
            &aside_of_file(it, id),
            count.unwrap_or(0),
        )
    }

    /// Once one is in its place so are all that wait in it.
    pub(super) fn bring_folders(
        &self,
        at: &Path,
        aside: &Aside,
        count: Option<usize>,
    ) -> Result<(), String> {
        let above = Above::of(at, aside).0.into_iter().take(count.unwrap_or(0));
        let mut to_come = above.filter(|(at, waits)| stands(waits) && !stands(at));
        match to_come.next_back() {
            Some((at, waits)) => {
                self.move_folder("put the folders it comes in in their place", &waits, &at)
            }
            None => Ok(()),
        }
    }

    /// `entry`'s changes, with only the folders that this run made for what came:
    /// whoever takes it back leaves every other.
    pub(super) fn with_folders_that_came(&self, entry: &Entry) -> Vec<Change> {
        let mut changes = entry.changes.clone();
        for change in &mut changes {
            let Some((at, aside, folders)) = comes(change, entry.id()) else {
                continue;
            };
            if let Some(count) = folders {
                let is_whole = aside.is_whole();
                *count = if is_whole {
                    Above::of(&at, &aside).came(*count)
                } else {
                    0
                };
            }
        }
        changes
    }

    /// Remove the folders that `it` leaves empty: those that came with it, or as
    /// git does each one, where it isn't known which did.
    pub(super) fn clear_folders_of_file(&self, it: &OfFile, id: &str) {
        let went = it.sides.to.is_none() && stands(&swap(it, id).old);
        let at = it.sides.at.path();
        let count = match (&it.sides.from, it.folders) {
            (None, count) => count.unwrap_or(0),
            (Some(_), count) if went => {
                count.unwrap_or_else(|| Above::of(&at, &aside_of_file(it, id)).0.len())
            }
            _ => 0,
        };
        self.clear_folders(&at, count);
    }

    pub(super) fn clear_folders(&self, at: &Path, count: usize) {
        if count > 0 {
            self.effects
                .make("clear the folders it leaves empty", |by| {
                    disk::clear_above(by, at, count);
                });
        }
    }
}
