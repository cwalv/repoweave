//! Symbolic file and next-commit contents, and the three-way merge over them.
//! A version the operator typed is `T(id, conflicts)`; it is what the loss
//! check follows.

use std::collections::BTreeSet;

use crate::explore::Renaming;
use std::fmt;

pub const P: usize = 2;

#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum C {
    Abs,
    O(u8),
    N(u8),
    N2(u8),
    T(u8, bool),
    Merged(Box<C>),
    Markers(Box<C>),
    Debris,
}

impl fmt::Debug for C {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            C::Abs => write!(f, "-"),
            C::O(p) => write!(f, "O{p}"),
            C::N(p) => write!(f, "N{p}"),
            C::N2(p) => write!(f, "N2_{p}"),
            C::T(i, b) => write!(f, "T{i}{}", if *b { "!" } else { "" }),
            C::Merged(c) => write!(f, "merged({c:?})"),
            C::Markers(c) => write!(f, "markers({c:?})"),
            C::Debris => write!(f, "DEBRIS"),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Idx {
    Stage0(C),
    Unmerged(C, C, C),
}

impl fmt::Debug for Idx {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Idx::Stage0(c) => write!(f, "{c:?}"),
            Idx::Unmerged(a, b, c) => write!(f, "[1:{a:?} 2:{b:?} 3:{c:?}]"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Commit {
    O,
    N,
    N2,
    Other,
}

pub fn content(c: Commit, p: usize) -> C {
    match c {
        Commit::O => C::O(p as u8),
        Commit::N => C::N(p as u8),
        Commit::N2 if p == 0 => C::N2(0),
        Commit::N2 => C::N(p as u8),
        Commit::Other => C::Abs,
    }
}

fn conflicts(c: &C) -> bool {
    match c {
        C::T(_, b) => *b,
        C::Merged(x) | C::Markers(x) => conflicts(x),
        _ => true,
    }
}

pub fn merge(base: &C, ours: &C, theirs: &C) -> (C, bool) {
    if theirs == base || theirs == ours {
        (ours.clone(), false)
    } else if ours == base {
        (theirs.clone(), false)
    } else if conflicts(theirs) {
        (C::Markers(Box::new(theirs.clone())), true)
    } else {
        (C::Merged(Box::new(theirs.clone())), false)
    }
}

pub fn ids(c: &C, out: &mut BTreeSet<u8>) {
    match c {
        C::T(i, _) => {
            out.insert(*i);
        }
        C::Merged(x) | C::Markers(x) => ids(x, out),
        _ => {}
    }
}

pub fn ids_idx(i: &Idx, out: &mut BTreeSet<u8>) {
    match i {
        Idx::Stage0(c) => ids(c, out),
        Idx::Unmerged(a, b, c) => {
            ids(a, out);
            ids(b, out);
            ids(c, out);
        }
    }
}

pub fn ids_of(f: &[C; P], ix: &[Idx; P], out: &mut BTreeSet<u8>) {
    for p in 0..P {
        ids(&f[p], out);
        ids_idx(&ix[p], out);
    }
}

pub fn unmerged(ix: &[Idx; P]) -> bool {
    ix.iter().any(|i| matches!(i, Idx::Unmerged(..)))
}

/// A starting edit of one path: from the first free version id, its file
/// and its next-commit entry (`Abs` where the path is untouched).
pub type StartingEdit = fn(u8) -> (C, C);

/// The starting contents of the two paths: what the operator has in the
/// file and the next-commit record before rwv runs.
pub fn initial_edits() -> Vec<(&'static str, StartingEdit)> {
    vec![
        ("untouched", |_| (C::Abs, C::Abs)),
        ("unstaged-clean", |a| (C::T(a, false), C::Abs)),
        ("unstaged-conflict", |a| (C::T(a, true), C::Abs)),
        ("staged=working-conflict", |a| {
            (C::T(a, true), C::T(a, true))
        }),
        ("staged!=working-both-conflict", |a| {
            (C::T(a + 1, true), C::T(a, true))
        }),
        ("staged-conflicts-working-clean", |a| {
            (C::T(a + 1, false), C::T(a, true))
        }),
        ("staged-clean-working-conflicts", |a| {
            (C::T(a + 1, true), C::T(a, false))
        }),
    ]
}

pub fn rename(c: &mut C, r: &mut Renaming) {
    match c {
        C::T(i, _) => r.name(i),
        C::Merged(x) | C::Markers(x) => rename(x, r),
        C::Abs | C::O(_) | C::N(_) | C::N2(_) | C::Debris => {}
    }
}

pub fn rename_idx(i: &mut Idx, r: &mut Renaming) {
    match i {
        Idx::Stage0(c) => rename(c, r),
        Idx::Unmerged(a, b, c) => {
            rename(a, r);
            rename(b, r);
            rename(c, r);
        }
    }
}
