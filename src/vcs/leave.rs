//! Leaving a repository: a store and its checkouts stop being rwv's, and stay
//! as the VCS's own tools read them. The steps are apart so that a caller
//! with several repositories finishes each step in all of them before the
//! next, and removes nothing before all of them hold everything on their own.

use super::{Backup, CommitId, ListedCommit, RawRefName, VcsError};
use crate::state_file::StateFile;
use std::path::{Path, PathBuf};

/// Why a repository cannot be left as it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaveBlock {
    /// A repository is kept, at `at`, inside what leaving removes.
    RepositoryInside { at: PathBuf },
    /// `dir` holds files of the store that no checkout of the repository is
    /// at: an edit there would be in no repository.
    WorkspaceOutside { name: String, dir: PathBuf },
    /// The checkout is one of a store that lives at `home`.
    LinkedElsewhere { home: PathBuf },
    /// The checkout at `dir` waits on a conflict: what it goes on from is
    /// rwv's alone to read.
    Waits { dir: PathBuf },
}

impl LeaveBlock {
    /// What the checkout at `dir`, whose own state is in `private_dir`, waits
    /// on.
    pub(crate) fn waiting(dir: &Path, private_dir: &Path) -> Option<Self> {
        let waits = StateFile::Waits.in_dir(private_dir).symlink_metadata();
        waits.is_ok().then(|| Self::Waits {
            dir: dir.to_path_buf(),
        })
    }
}

/// A verb that the engine's log shows begun and not ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnfinishedVerb {
    /// The operation recorded in this workspace goes on with it.
    InOperation(PathBuf),
    /// No operation does.
    Alone {
        /// Whether its process may still be at it.
        runs: bool,
        verb: String,
        workspace: PathBuf,
        entry: String,
    },
    /// What the log holds of it cannot be read, for the reason given.
    Unreadable(String),
}

/// What [`Leaving::judge`] read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeaveJudged {
    /// Every checkout of the store that stands, its own first.
    pub checkouts: Vec<PathBuf>,
    pub blocks: Vec<LeaveBlock>,
}

/// A branch made for commits no ref held, and those of them it reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchMade {
    pub name: RawRefName,
    pub commit: CommitId,
    pub holds: Vec<ListedCommit>,
}

/// A branch on a commit in conflict, which the repository's own tools do not
/// read as one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InConflict {
    pub branch: RawRefName,
    pub commit: CommitId,
    /// Where the branch last stood on a commit without one, and the name its
    /// log has for that.
    pub before: Option<(CommitId, String)>,
}

/// Something leaving does not remove, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stays {
    pub what: String,
    pub why: String,
}

impl Stays {
    /// The `refs` of rwv's that are neither its log's nor restore points.
    pub(crate) fn kept_for_operations(refs: &[String]) -> Option<Self> {
        (!refs.is_empty()).then(|| Self {
            what: refs.join(", "),
            why: "rwv kept it for an operation, and none is recorded here now; a commit it holds \
                  may be nowhere else. `rwv doctor` says what it is"
                .to_owned(),
        })
    }
}

/// What [`Leaving::hold`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeaveHeld {
    pub branches: Vec<BranchMade>,
    pub in_conflict: Vec<InConflict>,
    pub stays: Vec<Stays>,
    /// Why the list the engine's own store has of commits was not read. What
    /// only it named is not named here.
    pub unread: Option<String>,
    /// Whether the refs that keep the engine's own commits alive stay, since
    /// some store of its that listed them was not read.
    pub(crate) keeping_refs_stay: bool,
}

pub trait Leaving: Send + Sync {
    /// Read the repository at `home` and all its checkouts. Writes nothing.
    fn judge(&self, home: &Path) -> Result<LeaveJudged, VcsError>;

    /// The verbs that the engine's log of the weave at `primary` shows begun and
    /// not ended.
    fn unfinished_verbs(&self, _primary: &Path) -> anyhow::Result<Vec<UnfinishedVerb>> {
        Ok(Vec::new())
    }

    /// Wait for whoever writes to the store at `home`, end what a kill cut
    /// short there, and keep every other rwv from writing to it until what is
    /// returned is dropped. All who lock several lock them in one order.
    fn lock(&self, _home: &Path) -> Result<Box<dyn std::any::Any>, VcsError> {
        Ok(Box::new(()))
    }

    /// Take in what stands in each checkout, and put each commit no ref holds
    /// on a branch. From here the repository holds everything on its own.
    fn hold(&self, home: &Path) -> Result<LeaveHeld, VcsError>;

    /// Drop the refs and settings rwv and its engine keep for themselves.
    /// What only such a ref held becomes a restore point.
    fn release(&self, home: &Path, held: &LeaveHeld) -> Result<(), VcsError>;

    /// Remove what the engine keeps in the checkouts and in the store, and
    /// answer with each of its own directories that went.
    fn remove(&self, home: &Path) -> Result<Vec<PathBuf>, VcsError>;

    /// Remove the engine's log of the weave at `primary`, and answer whether all
    /// of it went. The entry of a verb begun meanwhile stays.
    fn remove_log(&self, primary: &Path) -> anyhow::Result<bool>;

    /// The restore points of the store, opened without making the engine's
    /// own store again.
    fn restore_points(&self, home: &Path) -> Result<Vec<Backup>, VcsError>;

    /// Drop `value` from the store's own setting `key`, and answer what else
    /// the setting holds.
    fn drop_setting(&self, home: &Path, key: &str, value: &str) -> Result<Vec<String>, VcsError>;
}
