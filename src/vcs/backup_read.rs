//! Reading and restoring a restore point in a checkout, and the guards on dropping
//! one.

use super::{BackupName, BackupWitness, CheckoutView, Effect, Hold, Operation, Version};
use std::path::PathBuf;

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

/// What [`super::CheckoutOps::restore_backup`] puts back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupRestore {
    /// `paths` `None`: every path the restore point holds that differs.
    Paths {
        paths: Option<Vec<String>>,
        version: Version,
        merge: bool,
        resolve: bool,
    },
    Whole,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredBackup {
    pub view: CheckoutView,
    pub effect: Effect,
    pub wrote: Vec<String>,
    pub left: Vec<(String, LeftWhy)>,
    pub kept: BackupWitness,
    /// The name the restored set-aside took, where the restore took back
    /// every edit it holds.
    pub taken_back: Option<BackupName>,
}

/// Why a restore left a path as it stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftWhy {
    /// Changed since the restore kept what stood: the change is the
    /// operator's, and is never overwritten.
    ChangedSince,
    /// The VCS does not compare the file with its entry, so what the disk
    /// holds is not known to be kept.
    NotCompared,
    /// A repository of its own stands in the file's place.
    RepositoryThere,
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
