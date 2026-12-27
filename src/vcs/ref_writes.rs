//! Moving refs of one store together, in two steps: whatever may refuse
//! refuses in the first, and between the two nothing has moved and nobody else
//! can move them.

use super::{CommitId, VcsError};
use crate::whose::change::{RefAt, StoreAt};
use crate::writer::effects::Numbered;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub trait StandingRefs {
    /// What `at` names, itself and not through a tag, `None` where there is no
    /// such ref.
    fn stands(&self, at: &RefAt) -> Result<Option<CommitId>, VcsError>;

    /// Whether `later` has all that `earlier` has.
    fn has_all_of(
        &self,
        store: &StoreAt,
        earlier: &CommitId,
        later: &CommitId,
    ) -> Result<bool, VcsError>;

    /// The texts [`RefWrites::hold`] kept in `store`, the newest first, as far
    /// back as the VCS still has them by its own settings.
    fn held_texts(&self, store: &StoreAt) -> Result<Vec<String>, VcsError>;
}

pub trait RefWrites: StandingRefs {
    /// Have `store` hold `commits`, and `text` beside them. The newest is held
    /// by a ref, those before it by that ref's log.
    fn hold(
        &self,
        by: &Numbered,
        store: &StoreAt,
        commits: &BTreeSet<CommitId>,
        text: &str,
    ) -> Result<(), VcsError>;

    /// Have the VCS lock every ref in `moves`, find each where its move says it
    /// is, and ask whoever may refuse. `why` goes into the log of each ref.
    fn prepare(
        &self,
        by: &Numbered,
        store: &StoreAt,
        moves: &[RefMove],
        why: &str,
    ) -> Result<Box<dyn PreparedRefs>, VcsError>;

    /// Whether `process`, which ran on this machine, runs no more.
    fn ended(&self, process: &Process) -> bool;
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
