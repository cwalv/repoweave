//! The one record a checkout keeps of a write no core operation keys: a
//! stop that waits, or an outcome not yet printed. It lives in the
//! checkout's private state, so it goes with the checkout.

use crate::vcs::{CommitId, Hold, RawRefName, RecordId, VcsError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub(crate) const RECORD_FILE: &str = "rwv-record";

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
    SetAside {
        backup: super::backup::BackupRef,
        stands_on: CommitId,
    },
    Carry {
        branch: String,
        at: String,
        carries: Vec<super::carry_plan::write::CarryDone>,
    },
    /// A `Whole` restore set the checkout back: detached at `at`, where the
    /// restore point was taken, off `branch`.
    RestoredBackup {
        backup: super::backup::BackupRef,
        at: CommitId,
        branch: RawRefName,
    },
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

fn path(private_dir: &Path) -> crate::state_file::StatePath {
    crate::state_file::StateFile::CheckoutRecord.in_dir(private_dir)
}

pub(super) fn read(private_dir: &Path) -> Result<Option<CheckoutRecord>, VcsError> {
    let at = path(private_dir);
    match at.read() {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            crate::known_schema::from_json(&text)
                .map(Some)
                .map_err(|unread| {
                    VcsError::unreadable(
                        private_dir.to_path_buf(),
                        format!("{at} does not read: {unread}"),
                    )
                })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(VcsError::io(format!("failed to read {at}"), e)),
    }
}

/// Publish `record` whole, replacing any record the checkout held.
pub(super) fn write(private_dir: &Path, record: &CheckoutRecord) -> Result<(), VcsError> {
    let at = path(private_dir);
    let bytes = serde_json::to_vec(record).expect("a record serializes");
    at.publish(&bytes).map_err(|e| {
        VcsError::io(
            format!("failed to write {at}"),
            std::io::Error::other(format!("{e:#}")),
        )
    })
}

/// Remove the record, only while its id is `id`.
pub(super) fn release(private_dir: &Path, id: RecordId) -> Result<bool, VcsError> {
    match read(private_dir)? {
        Some(record) if record.id == id => {
            let at = path(private_dir);
            match at.remove() {
                Ok(()) => Ok(true),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(VcsError::io(format!("failed to remove {at}"), e)),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn read_of(text: &str) -> String {
        let dir = crate::tempdir().unwrap();
        std::fs::write(dir.path().join(RECORD_FILE), text).unwrap();
        read(dir.path()).unwrap_err().to_string()
    }

    #[test]
    fn a_record_with_a_field_or_body_this_rwv_does_not_know_is_a_newer_rwvs() {
        let field = read_of(r#"{"id":1,"stop":null,"body":{"branch-gone":{}},"later":true}"#);
        let body = read_of(r#"{"id":1,"stop":null,"body":{"someday":{}}}"#);
        for said in [field, body] {
            assert!(
                said.contains("written by a newer rwv") && said.contains("upgrade"),
                "{said}"
            );
        }
    }

    #[test]
    fn a_damaged_record_is_not_called_a_newer_rwvs() {
        for text in ["{\"id\":", r#"{"id":"x","stop":null,"body":{}}"#, ""] {
            let said = read_of(text);
            assert!(
                said.contains("does not read") && !said.contains("newer rwv"),
                "{said}"
            );
        }
    }
}
