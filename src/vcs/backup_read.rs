//! Reading and restoring a restore point in a checkout, and the guards on dropping
//! one.

use super::{BackupName, Hold, Operation, Version};
use std::path::{Component, Path, PathBuf};

/// What [`super::CheckoutOps::read_backup`] reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupRead {
    List,
    /// Each value the restore point's slot has held, newest first.
    History,
    Version {
        path: String,
        version: BackupVersion,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupVersion {
    Working,
    NextCommit,
    /// A carry's restore point: the result its plan carried.
    Carried,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupReading {
    Paths(Vec<BackupPath>),
    History(Vec<BackupHistoryEntry>),
    /// The version as the checkout would write it; `None` where the restore point
    /// holds the path as absent.
    Bytes(Option<Vec<u8>>),
}

/// A value a restore point's slot held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupHistoryEntry {
    /// The restore point's commit while the slot held it.
    pub tip: super::CommitId,
    /// When the slot took it, as the store records.
    pub at: String,
    /// What wrote it, as the store records: the verb.
    pub wrote: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupPath {
    pub path: String,
    pub differs: Differs,
    pub planned_by_carry: bool,
}

/// How a path the restore point holds differs from what stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Differs {
    Working,
    NextCommit,
    Both,
    /// The restore point holds the path; the checkout has neither file nor entry.
    AbsentHere,
    /// The restore point holds the path as absent; the checkout has it.
    AbsentThere,
}

/// What a restore puts back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupRestore {
    /// `paths` `None`: every path the restore point holds that differs.
    /// `typed_in`: the folder of the checkout they were typed in.
    Paths {
        paths: Option<Vec<NamedPath>>,
        typed_in: Option<String>,
        version: Version,
        merge: bool,
        resolve: bool,
    },
    Whole,
}

/// A file, or a folder with all that is in it, named from the checkout's top.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedPath {
    at: String,
    is_folder: bool,
}

impl std::str::FromStr for NamedPath {
    type Err = &'static str;

    fn from_str(typed: &str) -> Result<Self, Self::Err> {
        let mut at = Vec::new();
        for part in Path::new(typed).components() {
            match part {
                Component::CurDir => {}
                Component::Normal(name) => at.push(name.to_string_lossy()),
                _ => return Err("a path is read from the repo's top and stays in the repo"),
            }
        }
        if typed.is_empty() {
            return Err("the path is empty; `.` names the whole repo");
        }
        Ok(Self {
            at: at.join("/"),
            is_folder: typed.ends_with(std::path::is_separator),
        })
    }
}

impl NamedPath {
    pub fn is_top(&self) -> bool {
        self.at.is_empty()
    }

    /// The path, where it can be a file's.
    pub(crate) fn as_file(&self) -> Option<&String> {
        (!self.is_folder && !self.is_top()).then_some(&self.at)
    }

    /// Whether `path` is the file named, or in the folder named.
    pub fn covers(&self, path: &str) -> bool {
        let below = path.strip_prefix(self.at.as_str());
        self.is_top()
            || below.is_some_and(|rest| rest.starts_with('/') || rest.is_empty() && !self.is_folder)
    }

    /// The same name read from `folder`.
    pub(crate) fn within(&self, folder: &str) -> Self {
        let at = format!("{folder}/{}", self.at);
        Self { at, ..*self }
    }
}

impl std::fmt::Display for NamedPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let at = if self.is_top() { "." } else { &self.at };
        write!(f, "{at}{}", if self.is_folder { "/" } else { "" })
    }
}

/// Why a restore left a path as it stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftWhy {
    /// The VCS is told to skip the file, so nothing is written at it.
    NotCompared,
    /// A submodule, whose commit is to be another.
    Submodule,
    /// A repository of its own stands in the file's place.
    RepositoryThere,
    /// An ignored file stands there that no path of the restore names.
    Ignored,
}

/// What [`super::StoreOps::guard_backups`] says of one restore point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupGuard {
    pub name: BackupName,
    pub held: Option<BackupHeld>,
    /// The restore point is the only home of a version rwv set apart for the
    /// operator.
    pub sole_home: bool,
}

/// A checkout's marker or record names the restore point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupHeld {
    pub by: PathBuf,
    pub state: HeldState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeldState {
    Interrupted(Operation),
    Stopped(Hold),
}
