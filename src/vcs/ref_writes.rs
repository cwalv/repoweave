//! Moving refs of one store together, in two steps: whatever may refuse
//! refuses in the first, and between the two nothing has moved and nobody else
//! can move them.

use super::{CommitId, OnCommit, VcsError};
use crate::whose::change::{CheckoutAt, RefAt, StoreAt};
use crate::writer::effects::Numbered;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub trait StandingRefs {
    /// What `at` names, itself and not through a tag, `None` where there is no
    /// such ref.
    fn stands(&self, at: &RefAt) -> Result<Option<CommitId>, VcsError>;

    /// Every ref of `store`, read at once.
    fn listed(&self, store: &StoreAt) -> Result<ListedRefs, VcsError>;

    /// [`stands`](Self::stands), by what `listed` has of the store of `at`.
    fn stands_among(&self, listed: &ListedRefs, at: &RefAt) -> Result<Option<CommitId>, VcsError>;

    /// The name the store has for `at`, by which one of its refs is told from
    /// every other. An error where `at` is spelled as a ref of no kind of its
    /// own and names one that has its own.
    fn full_name(&self, at: &RefAt) -> Result<String, VcsError>;

    /// What the log of each ref in `led`, which are of `store` and stand, says
    /// of the run that led it to the commit beside it and gave `run` in its
    /// reason.
    fn logged(
        &self,
        store: &StoreAt,
        led: &[(&RefAt, &CommitId)],
        run: &str,
    ) -> Result<Vec<Result<Logged, VcsError>>, VcsError>;

    /// The branches of `store` that stand on one of `commits`, with that one.
    fn branches_on(
        &self,
        store: &StoreAt,
        commits: &BTreeSet<CommitId>,
    ) -> Result<Vec<(RefAt, CommitId)>, VcsError>;

    /// Whether a branch, a tag or a remote's branch in `store` has `commit`.
    fn is_named(&self, store: &StoreAt, commit: &CommitId) -> Result<bool, VcsError>;

    /// Whether `commit` is `on`, or has it among those it comes from.
    fn is_built_on(
        &self,
        store: &StoreAt,
        commit: &CommitId,
        on: &CommitId,
    ) -> Result<bool, VcsError>;

    /// The texts [`RefWrites::make_hold`] had held in `store`, the newest first, as far
    /// back as the VCS still has them by its own settings.
    fn held_texts(&self, store: &StoreAt) -> Result<Vec<String>, VcsError>;
}

/// By the name the store has for each: what it names itself, or why that is
/// nothing a plan can go from.
#[derive(Debug)]
pub struct ListedRefs(pub(crate) BTreeMap<String, Result<CommitId, String>>);

/// How the newest line of a run stands in a ref's log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Logged {
    /// There is none, or it leads elsewhere.
    No,
    /// It leads there, and no line comes after it.
    Last,
    /// It leads there, and somebody moved the ref after it.
    ThenOthers,
}

pub trait RefWrites: StandingRefs {
    /// Make what holds `commits` and the files `beside` them in `store`, with
    /// `text`, once each that this answers is held by
    /// [`prepare_to_hold`](Self::prepare_to_hold).
    fn make_hold(
        &self,
        by: &Numbered,
        store: &StoreAt,
        commits: &BTreeSet<CommitId>,
        beside: &BTreeSet<&str>,
        text: &str,
    ) -> Result<MadeHold, VcsError>;

    /// Have the VCS lock the one ref of rwv's own that is to stand on `id`. The
    /// one held last is held by that ref, those before it by its log.
    fn prepare_to_hold(
        &self,
        by: &Numbered,
        store: &StoreAt,
        id: &CommitId,
    ) -> Result<Box<dyn PreparedRefs>, VcsError>;

    /// Have the VCS lock every ref in `moves`, find each where its move says it
    /// is, and ask whoever may refuse. `why` goes into the log of each ref,
    /// where [`StandingRefs::logged`] finds the run it names. Beside each is the
    /// checkout that is on it, whose own log says it too where the VCS can write
    /// that of more than one.
    fn prepare(
        &self,
        by: &Numbered,
        store: &StoreAt,
        moves: &[(RefMove, Option<CheckoutAt>)],
        why: &str,
    ) -> Result<Box<dyn PreparedRefs>, VcsError>;

    /// Have the VCS call `tip` the one that the checkout at `at` was on before, by
    /// the name it has for that in each.
    fn keep_tip(&self, by: &Numbered, at: &CheckoutAt, tip: &CommitId) -> Result<(), VcsError>;

    /// The files that say where each of `refs`, all in `store`, stands and stood, and
    /// what is held there, with the folders that have them.
    fn kept_in(&self, store: &StoreAt, refs: &[RefAt]) -> Vec<PathBuf>;

    /// The files, and their folders, of all that the commits `made` in `store` lead to,
    /// that no branch and none of `from` does and that isn't packed.
    fn new_object_files(
        &self,
        store: &StoreAt,
        made: &BTreeSet<CommitId>,
        from: &BTreeSet<CommitId>,
    ) -> Result<Vec<PathBuf>, VcsError>;

    /// Whether what says where the checkout at `at` is has no text, which the VCS
    /// can't read and which it's asked nothing about.
    fn has_empty_head(&self, at: &CheckoutAt) -> bool;

    /// Have the checkout at `at` be `on` that, by no log.
    fn fill_head(&self, by: &Numbered, at: &CheckoutAt, on: &OnCommit) -> Result<(), VcsError>;

    /// Whether the ref of [`prepare_to_hold`](Self::prepare_to_hold) has no text.
    fn has_empty_log(&self, store: &StoreAt) -> bool;

    /// Have that ref on the last commit its log has and `store` too, or have none:
    /// whether there was one.
    fn mend_log(&self, by: &Numbered, store: &StoreAt) -> Result<bool, VcsError>;

    /// Whether `process`, which ran on this machine, runs no more.
    fn ended(&self, process: &Process) -> bool;

    /// The rwv that moves refs right now and waits for this process, which a
    /// hook of the VCS's started.
    fn waits_for_us(&self) -> Option<Process>;
}

/// What holds commits, once it's held itself.
pub struct MadeHold {
    pub first: Vec<CommitId>,
    /// This one has the text.
    pub last: CommitId,
    /// The files it lies in, with their folders.
    pub files: Vec<PathBuf>,
}

/// A process of the VCS, told from any later one that gets its number where the
/// platform says when a process began. `born` is `None` where it doesn't, and
/// then a later one counts as this for as long as it runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Process {
    pub pid: u32,
    pub born: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefMove {
    pub at: RefAt,
    pub from: Option<CommitId>,
    pub to: Option<CommitId>,
}

/// Refs that are locked and not moved. Where this process ends with it, the
/// VCS lets them go by itself.
pub trait PreparedRefs {
    fn store(&self) -> &Path;

    /// The process of the VCS that holds the locks.
    fn process(&self) -> &Process;

    /// The files that process made and still needs, which stay if it's killed
    /// and then stand in everybody's way.
    fn files(&self) -> &[PathBuf];

    /// Move them. After an error some may have moved.
    fn commit(self: Box<Self>, by: &Numbered) -> Result<(), VcsError>;

    /// Let them go where they are.
    fn give_up(self: Box<Self>, by: &Numbered);
}
