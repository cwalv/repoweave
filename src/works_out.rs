//! The one call between a sync's plan over all repos and whoever works out what a
//! branch's commits become on a newer base.

use crate::manifest::History;
use crate::manifest_conflict::{alike, with_changes};
use crate::plan::Otherwise;
use crate::vcs::{BackupName, CheckoutView, CommitId, CommitInfo, RawRefName, Vcs, VcsError};
use crate::views::Views;
use std::any::Any;
use std::collections::BTreeSet;
use std::path::Path;

/// Whoever works out commits. All of it reads, or writes objects that nothing leads to.
pub trait WorksOut {
    /// What the branch becomes. No branch, index or file moves.
    fn work_out(&self, asked: &Asked<'_>) -> anyhow::Result<Answer>;

    /// Whether there is something to work out though the branch at `tip` has all of
    /// `onto`. For the project that hangs on the members: a commit of its own may pin one
    /// that no member's branch has any more.
    fn is_owed(&self, _: Repo<'_>, _tip: &CommitId, _onto: &CommitId) -> Result<bool, VcsError> {
        Ok(false)
    }

    /// Where the lock may pin a branch at `tip` that isn't moved, whose own work is
    /// beyond `from`.
    fn pin(
        &self,
        _: Repo<'_>,
        tip: &CommitId,
        _from: Option<&CommitId>,
    ) -> anyhow::Result<CommitId> {
        Ok(tip.clone())
    }

    /// What a branch that isn't moved still asks of a person.
    fn asks(
        &self,
        _: Repo<'_>,
        _tip: &CommitId,
        _from: &CommitId,
    ) -> anyhow::Result<Option<Box<dyn Asks>>> {
        Ok(None)
    }

    /// Get ready to sign in this repo, and say whether git signs there.
    fn signs(&self, repo: Repo<'_>) -> Result<bool, VcsError>;

    /// `yours` and `theirs` merged over `base` by lines. Where both changed the same ones
    /// `theirs` stand, with what `yours` only added above or below them.
    fn by_lines(
        &self,
        repo: Repo<'_>,
        [base, yours, theirs]: [&str; 3],
    ) -> Result<String, VcsError> {
        crate::git::merged_by_lines(repo.dir, [base, yours, theirs])
    }

    /// The `rwv.toml` of the project at `repo` where `commit` of its own, which found
    /// `before` and made `own` of it, comes to stand on `onto`, and all three differ.
    fn manifest(
        &self,
        repo: Repo<'_>,
        commit: &CommitId,
        [before, own, onto]: [String; 3],
    ) -> anyhow::Result<Decided> {
        let [before, own, onto] = [before, own, onto].map(|text| alike(&text));
        let by_lines = |texts: [&str; 3]| self.by_lines(repo, texts);
        with_changes(&by_lines, commit, &[[before, own]], onto)
    }

    /// The entries that are open in `toml`, the `rwv.toml` of the project at `dir`, which
    /// takes in the branch `lands_on`.
    fn open_entries(&self, _toml: &str, _dir: &Path, _lands_on: &str) -> OpenEntries {
        OpenEntries::default()
    }

    /// The end of what is printed, on all that `of` asks; empty where that is nothing.
    fn last_words(&self, _root: &Path, _of: &[Asking<'_>], _open: &OpenEntries) -> String {
        String::new()
    }
}

/// What both sides changed in `rwv.toml` and nobody has answered.
#[derive(Default)]
pub struct OpenEntries {
    /// Each repo that one of them is about, which stays as it is till then.
    pub repos: BTreeSet<String>,
    /// What is said of each.
    pub said: Vec<String>,
    /// The lines that answer all of them, where commands do.
    pub answers: Option<String>,
}

#[derive(Clone, Copy)]
pub struct Repo<'a> {
    pub views: &'a Views,
    pub vcs: &'a dyn Vcs,
    pub dir: &'a Path,
    pub label: &'a str,
    pub is_project: bool,
}

/// A branch to work out: its own work is what `tip` reaches and `from` doesn't.
pub struct Asked<'a> {
    pub repo: Repo<'a>,
    /// The checkout as it was read, on `branch`.
    pub seen: &'a CheckoutView,
    pub branch: &'a RawRefName,
    pub from: &'a CommitId,
    pub tip: &'a CommitId,
    pub onto: &'a CommitId,
    /// Rebased onto it, or merged with it under `message`.
    pub history: History,
    pub message: &'a str,
    pub decide: &'a Decide<'a>,
    /// `None` for what is worked out only to see it: nobody is asked for a key then.
    pub signs: Option<Signs<'a>>,
}

#[derive(Clone, Copy)]
pub struct Signs<'a> {
    /// The last commit is left, for another takes its place.
    pub but_the_last: bool,
    /// Told once how many commits there are to sign, before the first key is asked for,
    /// where there are any.
    pub says: &'a dyn Fn(usize),
}

/// What stands at each path rwv decides itself, whatever a merge makes of it.
pub type Decide<'a> = dyn Fn(&Moving<'_>) -> Result<Vec<(String, Decided)>, VcsError> + 'a;

/// A commit about to be written on `onto`, the commits below it done. Under a
/// merge it is the branch's tip, and `onto` the base.
pub struct Moving<'a> {
    pub commit: &'a CommitId,
    pub onto: &'a CommitId,
    pub is_merge: bool,
}

pub enum Decided {
    File(String),
    /// The texts of its sides, theirs and the base and mine, which a person has to
    /// choose from. Whoever can't write a commit that leaves them open stops there.
    Open([String; 3]),
}

pub enum Answer {
    Came(Box<Came>),
    Stops(WouldStop),
    /// Why it can't be worked out.
    Cannot(String),
}

pub struct Came {
    pub tip: CommitId,
    /// Each commit that was written anew with what it became, parents first; `None`
    /// where it is dropped.
    pub became: Vec<(CommitId, Option<CommitId>)>,
    /// How many of its commits `onto` had already.
    pub had: usize,
    /// Refs to make as the branch moves, each with the commit it is to name.
    pub holds: Vec<(String, CommitId)>,
    pub otherwise: Otherwise,
    /// Paths that stand otherwise than the commit has them and are in nobody's way.
    pub not_in_the_way: BTreeSet<String>,
    /// An answer left nothing of a commit, so where the branch was is kept.
    pub leaves_out: bool,
    pub asks: Option<Box<dyn Asks>>,
}

/// Where a branch can't go on without a person. Nothing that counts was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WouldStop {
    /// The first of the branch's own commits that stops, the `nth` of `of`.
    pub commit: CommitId,
    pub subject: String,
    pub nth: usize,
    pub of: usize,
    /// Of that commit alone.
    pub paths: Vec<String>,
    /// What the branch's own work stands on.
    pub stood_on: CommitId,
}

/// What the commits of a branch ask of a person, or had answered just now. `own` are
/// those commits, parents first, but for a last one that another takes the place of.
pub trait Asks: Any {
    /// The place among `own` of the first that waits for an answer.
    fn first(&self, own: &[CommitInfo]) -> Option<usize>;

    /// The files whose answers went in just now.
    fn answered(&self) -> Vec<&str>;

    /// What is said under the repo's line.
    fn lines(&self, own: &[CommitInfo], how: &How<'_>) -> Vec<String>;
}

pub struct How<'a> {
    /// Whether it is done, or only shown.
    pub is_done: bool,
    /// The restore point that keeps what an answer left nothing of.
    pub kept: Option<&'a BackupName>,
    /// One of the project's lock comes on top.
    pub and_the_lock: bool,
}

/// A branch that asks, or did.
pub struct Asking<'a> {
    pub repo: &'a str,
    pub is_project: bool,
    pub own: &'a [CommitInfo],
    pub asks: &'a dyn Asks,
}
