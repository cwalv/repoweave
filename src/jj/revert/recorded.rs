//! What an entry's changes say each thing was, and the branch records among
//! them put back.

use super::{Kept, NotReverted, Refused, HEADS};
use crate::jj::{failed, JjVcs, OrFailed};
use crate::oplog::Change;
use crate::records::{BranchName, Entry, Store, Write};
use crate::vcs::{CommitId, On, ProjectStore as _, RawRefName, VcsError};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// What the changes to one thing say it was, one after another: as the entry
/// left it first, as it was before the entry last.
#[derive(Debug)]
pub(super) struct States<T>(Vec<T>, Vec<(T, T)>);

impl<T: PartialEq> States<T> {
    /// Where one round began elsewhere than the one before it ended: that
    /// round's new, and the next one's old.
    pub(super) fn gaps(&self) -> &[(T, T)] {
        &self.1
    }

    pub(super) fn left(&self) -> &T {
        self.0.first().expect("a change gives two states")
    }

    pub(super) fn before(&self) -> &T {
        self.0.last().expect("a change gives two states")
    }

    /// The states a thing may be found in and still be the entry's to take
    /// back. One the entry never finished may have got part of the way.
    pub(super) fn to_undo(&self, unfinished: bool) -> &[T] {
        match unfinished {
            true => &self.0[..self.0.len() - 1],
            false => &self.0[..1],
        }
    }
}

pub(super) type Recordings<T> = BTreeMap<String, States<Option<T>>>;

fn add<T: PartialEq + Clone>(to: &mut Recordings<T>, name: &str, old: Option<T>, new: Option<T>) {
    let states = to
        .entry(name.to_owned())
        .or_insert(States(Vec::new(), Vec::new()));
    if let Some(last) = states.0.last().filter(|last| **last != old) {
        states.1.push((old.clone(), last.clone()));
    }
    if states.0.last() != Some(&old) {
        states.0.push(old);
    }
    states.0.push(new);
}

#[derive(Debug, Default)]
pub(super) struct Recorded {
    pub(super) refs: Recordings<CommitId>,
    pub(super) checkouts: Recordings<On>,
    pub(super) records: Recordings<Entry>,
    /// What each checkout that stays kept of its edits, by its name, for each
    /// move of it.
    pub(super) edits: BTreeMap<String, Vec<Kept>>,
    /// The commits a rewrite went from. Later commits on what it made go back
    /// onto one of these.
    pub(super) originals: BTreeSet<CommitId>,
}

fn parsed(id: &str) -> Result<CommitId, VcsError> {
    CommitId::parse(id).or_failed("read a log entry")
}

impl Recorded {
    pub(super) fn read(changes: &[Change]) -> Result<Self, VcsError> {
        let commit = |id: &Option<String>| id.as_deref().map(parsed).transpose();
        let record = |text: &Option<String>| text.as_ref().map(|t| Entry::parse(t.as_bytes()));
        let mut all = Self::default();
        let mut dropped = BTreeSet::new();
        for change in changes {
            match change {
                Change::Ref { name, old, new, .. } => {
                    add(&mut all.refs, name, commit(old)?, commit(new)?);
                }
                Change::Rewritten { commits, .. } => {
                    for rewrite in commits {
                        all.originals.extend(commit(&rewrite.copy)?);
                        if rewrite.copy.is_none() {
                            dropped.extend(commit(&rewrite.original)?);
                        }
                    }
                }
                Change::Checkout {
                    checkout,
                    branch,
                    old,
                    new,
                    ..
                } => {
                    let on = |at: CommitId| match branch {
                        Some(name) => On::Branch {
                            name: RawRefName::new(name),
                            tip: Some(at),
                        },
                        None => On::Detached { at },
                    };
                    let (old, new) = (commit(old)?.map(on), commit(new)?.map(on));
                    add(&mut all.checkouts, checkout, old, new);
                }
                Change::BranchRecord {
                    branch, old, new, ..
                } => add(&mut all.records, branch, record(old), record(new)),
                Change::EditsMoved {
                    checkout,
                    found,
                    left,
                    ..
                } => {
                    let (left, before) = (parsed(found)?, parsed(left)?);
                    let moves = all.edits.entry(checkout.clone()).or_default();
                    moves.push(Kept { left, before });
                }
                Change::WorkingCopy { checkout, .. } => {
                    let why = format!("what {checkout} held is the caller's to put back");
                    return Err(failed("read a log entry", why));
                }
                Change::File { path, .. } => {
                    let why = format!("{path} is in no repo, and no store puts it back");
                    return Err(failed("read a log entry", why));
                }
            }
        }
        // A tip that was dropped has no copy to tell what it was dropped for.
        for states in all.refs.values() {
            if states
                .left()
                .as_ref()
                .is_some_and(|tip| dropped.contains(tip))
            {
                all.originals.extend(states.before().clone());
            }
        }
        let records = format!("{HEADS}{}", JjVcs.records_branch());
        if all.refs.contains_key(&records) {
            let why = "it moves the records branch, which holds other branches' records too";
            return Err(failed("read a log entry", why));
        }
        Ok(all)
    }
}

pub(super) fn branch_name(branch: &str) -> Result<BranchName, VcsError> {
    BranchName::parse(&JjVcs, branch)
        .map_err(|_| failed("read a log entry", format!("{branch} is no weave branch")))
}

/// Those of `recorded` that do not stand as before the entry, in the project
/// repo at `dir`, and the branches of those that were in conflict then.
pub(super) fn records_to_put_back(
    dir: &Path,
    mut recorded: Recordings<Entry>,
    unfinished: bool,
) -> Result<(Recordings<Entry>, Vec<String>), NotReverted> {
    if recorded.is_empty() {
        return Ok((recorded, Vec::new()));
    }
    let views = crate::views::Views::new();
    let view = Store::open(&JjVcs, &views, dir)?.view()?;
    let (mut done, mut unclear, mut changed) = (Vec::new(), Vec::new(), Vec::new());
    for (branch, states) in &recorded {
        let now = view.entry(&branch_name(branch)?);
        if now == *states.before() {
            done.push(branch.clone());
        } else if !states.to_undo(unfinished).contains(&now) {
            let branch = branch.clone();
            changed.push(Refused::RecordChanged { branch });
        } else if let Some(Entry::Conflict(..) | Entry::Unreadable(_)) = states.before() {
            unclear.push(branch.clone());
        }
    }
    super::unless_any(changed)?;
    recorded.retain(|branch, _| !done.contains(branch) && !unclear.contains(branch));
    Ok((recorded, unclear))
}

/// Put one branch's record back, whatever other branches' became since.
pub(super) fn put_record_back(
    dir: &Path,
    branch: &str,
    states: &States<Option<Entry>>,
    unfinished: bool,
) -> Result<(), VcsError> {
    let views = crate::views::Views::new();
    let store = Store::open(&JjVcs, &views, dir)?;
    let name = branch_name(branch)?;
    let changed = Cell::new(false);
    let writes = |view: &crate::records::View| {
        changed.set(!states.to_undo(unfinished).contains(&view.entry(&name)));
        match states.before() {
            Some(Entry::Value(record)) if !changed.get() => Ok(vec![Write {
                branch: name.clone(),
                record: record.clone(),
            }]),
            _ => Ok(Vec::new()),
        }
    };
    let drops = |names: &[String]| {
        let drop = !changed.get() && states.before().is_none();
        let own = names.iter().filter(|name| drop && *name == branch);
        Ok(own.cloned().collect())
    };
    const WHAT: &str = "put a branch's record back";
    store.write_dropping(writes, &drops).or_failed(WHAT)?;
    match changed.get() {
        true => Err(failed(WHAT, format!("{branch}'s was changed meanwhile"))),
        false => Ok(()),
    }
}

/// The commits some changes go from, those they go to, and of the latter
/// those a branch or a checkout is left at after the last change.
pub(in crate::jj) struct Ways {
    pub(in crate::jj) from: BTreeSet<CommitId>,
    pub(in crate::jj) to: BTreeSet<CommitId>,
    pub(in crate::jj) left: BTreeSet<CommitId>,
}

pub(in crate::jj) fn ways_of(changes: &[Change]) -> Result<Ways, VcsError> {
    let (mut from, mut to) = (BTreeSet::new(), BTreeSet::new());
    let mut places = BTreeMap::new();
    for change in changes {
        match change {
            Change::Ref { old, new, name, .. } => {
                from.extend(old);
                to.extend(new);
                places.insert((None, name), new);
            }
            Change::Checkout {
                old, new, checkout, ..
            } => {
                from.extend(old);
                to.extend(new);
                places.insert((Some(checkout), checkout), new);
            }
            Change::WorkingCopy { old, new, .. } => {
                from.extend(old);
                to.extend(new);
            }
            Change::EditsMoved { found, left, .. } => {
                from.insert(found);
                to.insert(left);
            }
            Change::Rewritten { commits, .. } => {
                from.extend(commits.iter().flat_map(|r| &r.original));
                to.extend(commits.iter().flat_map(|r| &r.copy));
            }
            _ => {}
        }
    }
    let parse = |ids: BTreeSet<&String>| -> Result<BTreeSet<CommitId>, VcsError> {
        ids.into_iter().map(|id| parsed(id)).collect()
    };
    Ok(Ways {
        from: parse(from)?,
        to: parse(to)?,
        left: parse(places.into_values().flatten().collect())?,
    })
}

/// The commits `changes` go from and to, for their entry to hold.
pub(in crate::jj) fn commits_of(changes: &[Change]) -> Result<Vec<CommitId>, VcsError> {
    let ways = ways_of(changes)?;
    Ok(ways.from.union(&ways.to).cloned().collect())
}

#[cfg(test)]
pub(super) fn from_to(old: Option<Entry>, new: Option<Entry>) -> States<Option<Entry>> {
    States(vec![old, new], Vec::new())
}
