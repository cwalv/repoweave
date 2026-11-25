//! The one record a checkout keeps of a write no core operation keys: a
//! stop that waits, or an outcome not yet printed. It lives in the
//! checkout's private state, so it goes with the checkout.

use crate::vcs::{CommitId, Hold, RawRefName, RecordId, VcsError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const RECORD_FILE: &str = "rwv-record";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CheckoutRecord {
    pub(super) id: RecordId,
    pub(super) stop: Option<StoredHold>,
    pub(super) body: RecordBody,
}

/// What the record is of. Each operation that leaves one names its own
/// variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum RecordBody {
    SetAside { backup: String, stands_on: CommitId },
}

/// [`Hold`] as the record stores it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum StoredHold {
    ConflictsBeforeMovingOn { to: CommitId },
    BranchGone,
    BranchElsewhere(PathBuf),
    SetBack { branch: RawRefName },
}

impl StoredHold {
    pub(super) fn hold(&self) -> Hold {
        match self {
            Self::ConflictsBeforeMovingOn { to } => {
                Hold::ConflictsBeforeMovingOn { to: to.clone() }
            }
            Self::BranchGone => Hold::BranchGone,
            Self::BranchElsewhere(dir) => Hold::BranchElsewhere(dir.clone()),
            Self::SetBack { .. } => Hold::SetBack,
        }
    }
}

fn path(private_dir: &Path) -> PathBuf {
    private_dir.join(RECORD_FILE)
}

pub(super) fn read(private_dir: &Path) -> Result<Option<CheckoutRecord>, VcsError> {
    let at = path(private_dir);
    match std::fs::read(&at) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| VcsError::Unreadable {
                repo: private_dir.to_path_buf(),
                detail: format!("{} does not read: {e}", at.display()),
            }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(VcsError::Io {
            ctx: format!("failed to read {}", at.display()),
            source: e,
        }),
    }
}

/// Publish `record` whole, replacing any record the checkout held.
pub(super) fn write(private_dir: &Path, record: &CheckoutRecord) -> Result<(), VcsError> {
    let at = path(private_dir);
    let bytes = serde_json::to_vec(record).expect("a record serializes");
    crate::durable_file::replace(&at, &bytes).map_err(|e| VcsError::Io {
        ctx: format!("failed to write {}", at.display()),
        source: std::io::Error::other(format!("{e:#}")),
    })
}

/// Remove the record, only while its id is `id`.
pub(super) fn release(private_dir: &Path, id: RecordId) -> Result<bool, VcsError> {
    match read(private_dir)? {
        Some(record) if record.id == id => {
            let at = path(private_dir);
            match crate::durable_file::remove_named(&at) {
                Ok(()) => Ok(true),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(VcsError::Io {
                    ctx: format!("failed to remove {}", at.display()),
                    source: e,
                }),
            }
        }
        _ => Ok(false),
    }
}

/// An id no record of this checkout held before.
pub(super) fn fresh_id() -> RecordId {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    RecordId(nanos ^ u64::from(std::process::id()))
}
