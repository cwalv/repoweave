//! The edits a move took along. Its entry keeps them as they were before it and
//! as it left them, so each that still stands so goes back whole, staged or
//! not, and in conflict or not.

use super::{edited_and_moved, NotReverted, Refused};
use crate::git::shared::restore_backup::{differing, Blob, Rec, State};
use crate::jj::checkout::whole;
use crate::jj::engine::index_entries;
use crate::jj::present::index::{self, Entries};
use crate::vcs::{CommitId, VcsError};
use std::collections::{BTreeMap, BTreeSet};

/// The commits a checkout's files and index are kept as: as a move left them,
/// and as they were before it.
#[derive(Debug, Clone)]
pub(super) struct Kept {
    pub(super) left: CommitId,
    pub(super) before: CommitId,
}

pub(super) struct MovedEdits {
    /// All the checkout holds.
    pub(super) now: State,
    before: State,
    /// Where the move found the checkout, where it holds just what the move
    /// left it.
    found_at: Option<(CommitId, CommitId)>,
    /// The paths that go back to what they held before.
    pub(super) back: BTreeSet<String>,
    /// The paths whose edit stands no more, and is in no commit that stays.
    pub(super) dropped: Vec<String>,
}

/// What one path holds: its file, and its place in the index.
type Holds<'s> = (Option<&'s Blob>, Option<&'s Rec>);

fn held<'s>(state: &'s State, path: &String) -> Holds<'s> {
    (state.files.get(path), state.recs.get(path))
}

/// A whole state, and the files of the commit it stands on.
struct Stood {
    state: State,
    at: Option<CommitId>,
    on: Entries,
}

impl Stood {
    fn read(git: &gix::Repository, kept: &CommitId) -> Result<Self, VcsError> {
        let whole = whole::read(git, kept)?;
        Ok(Self {
            state: whole.state,
            on: index_entries(git, whole.files_at.as_ref())?,
            at: whole.files_at,
        })
    }

    fn is_edited(&self, path: &String) -> bool {
        is_edited(&self.state, &self.on, path)
    }
}

fn is_edited(state: &State, on: &Entries, path: &String) -> bool {
    let committed = on.get(path).copied().map(whole::blob);
    let entry = committed.clone().map(Rec::Entry);
    held(state, path) != (committed.as_ref(), entry.as_ref())
}

fn same(one: &State, other: &State) -> bool {
    differing(&one.files, &other.files).is_empty() && differing(&one.recs, &other.recs).is_empty()
}

/// Whether somebody changed `path` between two of the `moves` of one verb,
/// each what it left and what it found, the last first. A move that a kill kept
/// from being made is followed by one that finds the same.
fn changed_between(moves: &[(Stood, Stood)], path: &String) -> bool {
    moves.windows(2).any(|pair| {
        let [(_, found), (left, before)] = pair else {
            return false;
        };
        let holds = held(&found.state, path);
        (found.is_edited(path) || left.is_edited(path))
            && holds != held(&left.state, path)
            && holds != held(&before.state, path)
    })
}

impl MovedEdits {
    /// Judge each edit of the checkout of `git` that the moves of `kept` took
    /// along, the last first, where the files go from those of `was` to those
    /// of `onto`. Refused are those that somebody changed since the first of
    /// them, and that would be written over.
    pub(super) fn of(
        git: &gix::Repository,
        kept: &[Kept],
        was: &Entries,
        onto: &Entries,
    ) -> Result<Self, NotReverted> {
        let read = |kept: &Kept| {
            let left = Stood::read(git, &kept.left)?;
            Ok((left, Stood::read(git, &kept.before)?))
        };
        let mut moves = kept
            .iter()
            .map(read)
            .collect::<Result<Vec<_>, VcsError>>()?;
        let now = whole::now(git)?;
        let (mut back, mut dropped, mut since) = (BTreeSet::new(), Vec::new(), Vec::new());
        let (left, before) = (&moves[0].0, &moves[moves.len() - 1].1);
        let mut paths = differing(&left.state.files, &before.state.files);
        paths.extend(differing(&left.state.recs, &before.state.recs));
        for path in paths {
            if !before.is_edited(&path) && !left.is_edited(&path) {
                continue;
            }
            let stands = was.get(&path) == left.on.get(&path)
                && held(&now, &path) == held(&left.state, &path)
                && !changed_between(&moves, &path);
            if stands {
                back.insert(path);
            } else if !is_edited(&now, was, &path) {
                if before.is_edited(&path) && onto.get(&path) == before.on.get(&path) {
                    dropped.push(path);
                }
            } else if was.get(&path) != onto.get(&path) {
                since.push(path);
            }
        }
        if !since.is_empty() {
            let dir = git.workdir().expect("a checkout has files").to_path_buf();
            let held = since.into_iter().map(edited_and_moved).collect();
            return Err(Refused::EditsHeld { dir, held }.into());
        }
        let is_untouched = same(&now, &moves[0].0.state)
            && moves
                .windows(2)
                .all(|pair| same(&pair[0].1.state, &pair[1].0.state));
        let left_at = moves[0].0.at.clone().filter(|_| is_untouched);
        let (_, before) = moves.pop().expect("a checkout is moved at least once");
        Ok(Self {
            now,
            found_at: left_at.zip(before.at),
            before: before.state,
            back,
            dropped,
        })
    }

    /// All the checkout held before, where it goes from the commit the moves
    /// left it on to the one they found it on and nothing changed since.
    pub(super) fn found_again(
        &self,
        was: Option<&CommitId>,
        to: Option<&CommitId>,
    ) -> Option<State> {
        let (left, found) = self.found_at.as_ref()?;
        (was == Some(left) && to == Some(found)).then(|| self.before.clone())
    }

    /// All the checkout comes to hold: the edits that go back whole, on the
    /// files of `brought`, where it has those of `files`, and on the commit
    /// that has `onto`, where it stands on the one that has `was`.
    pub(super) fn brought(
        &self,
        (files, brought): (&Entries, &Entries),
        (was, onto): (&Entries, &Entries),
    ) -> State {
        fn set<V>(all: &mut BTreeMap<String, V>, path: String, to: Option<V>) {
            match to {
                Some(to) => all.insert(path, to),
                None => all.remove(&path),
            };
        }
        let mut to = self.now.clone();
        for path in index::differing(files, brought) {
            let file = brought.get(&path).copied().map(whole::blob);
            set(&mut to.files, path, file);
        }
        for path in index::differing(was, onto) {
            let entry = onto.get(&path).copied().map(whole::blob).map(Rec::Entry);
            set(&mut to.recs, path, entry);
        }
        for path in &self.back {
            let (file, rec) = held(&self.before, path);
            set(&mut to.files, path.clone(), file.cloned());
            set(&mut to.recs, path.clone(), rec.cloned());
        }
        to
    }
}
