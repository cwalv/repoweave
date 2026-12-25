//! The files rwv writes as its own record of a weave, where each one lives,
//! and the one way to touch them.
//!
//! What separates these from the content rwv generates for an ecosystem tool
//! is what a torn one costs. A half-written `Cargo.toml` is regenerable from
//! the weave and the managed-file axis reports it. A half-written record here
//! is what that axis reads in order to decide, so tearing one takes the
//! detector down with it instead of being caught by it.
//!
//! A [`StatePath`] is the location of one of them. It converts to no path type
//! and hands none out, so the only way to write the file is one of its own
//! methods, and each of those publishes durably.

use crate::durable_file::{ClaimError, ClaimFile, CreateNewError};
use crate::file_plan::Draft;
use crate::path_spelling::WirePath;
use std::path::{Path, PathBuf};

/// A file rwv writes as its own record, and how it is written.
///
/// What a file may be asked for is the protocol of the module that owns it,
/// stated per variant. A replacement overwrites, so it is the right publish
/// only for a file no peer is racing to create.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StateFile {
    /// Replaced, by a writer holding [`StateFile::OwnedDigestsClaim`].
    OwnedDigests,
    /// Replaced.
    ActiveProject,
    /// Replaced.
    WorkweaveMarker,
    /// Written once by a workweave delete before it removes anything, and
    /// removed with the workweave.
    DeleteJournal,
    /// Replaced.
    ProjectLock,
    /// Replaced, by a writer holding [`StateFile::IndexClaim`].
    WorkweaveIndex,
    /// The file earlier releases kept the index in, read by nothing and
    /// removed by the rebuild of [`StateFile::WorkweaveIndex`].
    OldPathWorkweaveIndex,
    /// Replaced, when its content changes.
    WorkspaceState,
    /// Created exclusively by the op that acquires its workspace, then
    /// replaced by that op as it advances. The create's refusal on an
    /// occupied path is the mutual exclusion between ops.
    OpRecord,
    /// Created exclusively, and never replaced.
    OpLease,
    /// Claimed, and removed on release.
    OwnedDigestsClaim,
    /// Claimed, and removed on release.
    IndexClaim,
    /// Claimed, and removed on release.
    FetchClaim,
    /// Created exclusively by the landing that claims its target, taken over
    /// by that landing's own `--continue`, and removed on release.
    LandingClaim,
    /// Created on first use in a checkout's private state and never
    /// removed: held, not written.
    CheckoutHold,
    /// Replaced, by a writer holding [`StateFile::CheckoutHold`].
    CheckoutMarker,
    /// Replaced, by a writer holding [`StateFile::CheckoutHold`].
    CheckoutRecord,
    /// Replaced by the integration rwv started in a checkout, as it advances,
    /// and removed when that integration ends. It lives in the checkout's own
    /// private directory, beside the VCS's state.
    Integration,
    /// Replaced, in a checkout's private state, by the settle that brings the
    /// checkout's files to their role's permissions, and read by the next.
    Settled,
    /// Created on first use in a store's own directory: held by whoever writes
    /// the store, who names in it each lock file it makes. Whoever removes it
    /// holds it meanwhile.
    StoreLock,
    /// Replaced, in a store's own directory, by a write to the store as it
    /// advances, and removed when the write is done or put back.
    StoreNote,
    /// Replaced, in a checkout's private directory, by an integration jj made
    /// that stops there, and removed when it ends.
    JjIntegration,
    /// Replaced, in a checkout's private directory, by each write that shows
    /// another commit in conflict there, and removed when none waits any more.
    Waits,
    /// Replaced, by a writer holding [`StateFile::OneRunTakesClaim`], and
    /// removed with its last take.
    OneRunTakes,
    /// Claimed, and removed on release.
    OneRunTakesClaim,
}

const STORE_LOCK_FILE: &str = "rwv-store.lock";
const STORE_NOTE_FILE: &str = "rwv-store-writing";
const JJ_INTEGRATION_FILE: &str = "rwv-jj-integration";
const WAITS_FILE: &str = "rwv-waits";

/// Files in rwv's namespace that rwv reads and rewrites but does not own: an
/// operator authors them and may hold the only copy of what they mean. They
/// are not state rwv attests, so they have no [`StateFile`].
pub const OPERATOR_AUTHORED: [&str; 1] = [crate::manifest::Manifest::FILE_NAME];

impl StateFile {
    pub const ALL: [StateFile; 25] = [
        StateFile::OwnedDigests,
        StateFile::ActiveProject,
        StateFile::WorkweaveMarker,
        StateFile::DeleteJournal,
        StateFile::ProjectLock,
        StateFile::WorkweaveIndex,
        StateFile::OldPathWorkweaveIndex,
        StateFile::WorkspaceState,
        StateFile::OpRecord,
        StateFile::OpLease,
        StateFile::OwnedDigestsClaim,
        StateFile::IndexClaim,
        StateFile::FetchClaim,
        StateFile::LandingClaim,
        StateFile::CheckoutHold,
        StateFile::CheckoutMarker,
        StateFile::CheckoutRecord,
        StateFile::Integration,
        StateFile::Settled,
        StateFile::StoreLock,
        StateFile::StoreNote,
        StateFile::JjIntegration,
        StateFile::Waits,
        StateFile::OneRunTakes,
        StateFile::OneRunTakesClaim,
    ];

    pub fn file_name(self) -> &'static str {
        match self {
            StateFile::OwnedDigests => crate::owned_state::OWNED_DIGESTS_FILE,
            StateFile::ActiveProject => crate::workspace::ACTIVE_PROJECT_FILE,
            StateFile::WorkweaveMarker => crate::workspace::WORKWEAVE_MARKER_FILE,
            StateFile::DeleteJournal => crate::workweave::DELETING_FILE,
            StateFile::ProjectLock => crate::manifest::LockFile::FILE_NAME,
            StateFile::WorkweaveIndex => crate::workweave_index::INDEX_FILENAME,
            StateFile::OldPathWorkweaveIndex => crate::workweave_index::OLD_PATH_INDEX_FILENAME,
            StateFile::WorkspaceState => crate::alignment::WORKSPACE_STATE_FILE,
            StateFile::OpRecord => crate::op_state::OP_STATE_FILE,
            StateFile::OpLease => crate::op_state::OP_LEASE_FILE,
            StateFile::OwnedDigestsClaim => crate::owned_state::OWNED_DIGESTS_CLAIM_FILE,
            StateFile::IndexClaim => crate::workweave_index::INDEX_CLAIM_FILE,
            StateFile::FetchClaim => crate::fetch_claim::FETCH_CLAIM_FILE,
            StateFile::LandingClaim => crate::landing_claim::LANDING_CLAIM_FILE,
            StateFile::CheckoutHold => crate::git::HOLD_FILE,
            StateFile::CheckoutMarker => crate::git::MARKER_FILE,
            StateFile::CheckoutRecord => crate::git::RECORD_FILE,
            StateFile::Integration => crate::git::INTEGRATION_FILE,
            StateFile::Settled => crate::settle::SETTLED_FILE,
            StateFile::StoreLock => STORE_LOCK_FILE,
            StateFile::StoreNote => STORE_NOTE_FILE,
            StateFile::JjIntegration => JJ_INTEGRATION_FILE,
            StateFile::Waits => WAITS_FILE,
            StateFile::OneRunTakes => crate::one_run_take::TAKES_FILE,
            StateFile::OneRunTakesClaim => crate::one_run_take::TAKES_CLAIM_FILE,
        }
    }

    /// This file as it sits directly inside `dir`.
    pub fn in_dir(self, dir: &Path) -> StatePath {
        StatePath {
            dir: dir.to_path_buf(),
            file: self,
        }
    }
}

/// Where one of rwv's state files lives, and the operations on it that cannot
/// tear it.
///
/// It is not `AsRef<Path>`, does not deref to a path and has no accessor for
/// one, so `std::fs::write` and every other path-taking write refuse it at
/// compile time. What it offers is the durable writes, the reads, and
/// the spellings a message or a `--json` field takes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StatePath {
    dir: PathBuf,
    file: StateFile,
}

impl StatePath {
    pub fn file(&self) -> StateFile {
        self.file
    }

    /// The directory holding the file.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn located(&self) -> PathBuf {
        self.dir.join(self.file.file_name())
    }

    /// Publish `bytes` as the whole file, atomically and durably, replacing
    /// whatever is there.
    pub fn publish(&self, bytes: &[u8]) -> anyhow::Result<()> {
        self.logged(Some(bytes), || {
            crate::durable_file::replace(&self.located(), bytes)
        })
    }

    /// Have the file hold `bytes` in `files`.
    pub(crate) fn draft(&self, files: &mut Draft, bytes: &[u8]) -> anyhow::Result<()> {
        files.put(&self.located(), bytes.to_vec())
    }

    pub(crate) fn read_in(&self, files: &Draft) -> std::io::Result<String> {
        files.read_to_string(&self.located())
    }

    /// Publish `bytes` over a file whose present content is a valid state and
    /// which the new bytes only refine: atomically, with the bytes on disk
    /// before the name changes, but without forcing the name's change to disk.
    pub(crate) fn publish_refinement(&self, bytes: &[u8]) -> anyhow::Result<()> {
        self.logged(Some(bytes), || {
            crate::durable_file::replace_refining(&self.located(), bytes)
        })
    }

    /// Run `remove`, which removes the directory the file is in.
    pub(crate) fn goes_with(
        &self,
        remove: impl FnOnce() -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        self.logged(None, remove)
    }

    /// Make `write`, which leaves `new` here, said to the running verb's log
    /// entry first where the file is one an undo puts back.
    #[cfg(feature = "jj-engine")]
    fn logged(
        &self,
        new: Option<&[u8]>,
        write: impl FnOnce() -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let goes_back = matches!(
            self.file,
            StateFile::WorkspaceState
                | StateFile::WorkweaveIndex
                | StateFile::WorkweaveMarker
                | StateFile::DeleteJournal
                | StateFile::ProjectLock
        );
        match goes_back {
            true => crate::oplog::running::file(&self.located(), new, write),
            false => write(),
        }
    }

    #[cfg(not(feature = "jj-engine"))]
    fn logged(
        &self,
        _: Option<&[u8]>,
        write: impl FnOnce() -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        write()
    }

    /// Publish `bytes` only if nothing is there.
    pub(crate) fn create(&self, bytes: &[u8]) -> Result<(), CreateNewError> {
        crate::durable_file::create_new(&self.located(), bytes)
    }

    /// The file opened for writing, created where absent and never
    /// truncated: what a hold takes its lock on.
    pub(crate) fn open_to_hold(&self) -> std::io::Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.located())
    }

    /// The file opened for writing if it exists.
    pub(crate) fn open_existing(&self) -> std::io::Result<std::fs::File> {
        std::fs::OpenOptions::new().write(true).open(self.located())
    }

    pub(crate) fn claim(&self) -> Result<ClaimFile, ClaimError> {
        crate::durable_file::claim(&self.located())
    }

    pub fn read(&self) -> std::io::Result<Vec<u8>> {
        std::fs::read(self.located())
    }

    pub fn read_to_string(&self) -> std::io::Result<String> {
        std::fs::read_to_string(self.located())
    }

    pub fn exists(&self) -> bool {
        self.located().exists()
    }

    pub(crate) fn symlink_metadata(&self) -> std::io::Result<std::fs::Metadata> {
        self.located().symlink_metadata()
    }

    pub fn remove(&self) -> std::io::Result<()> {
        std::fs::remove_file(self.located())
    }

    /// Move the file, as it is, into the directory `dir` of the same disk.
    #[cfg(feature = "jj-engine")]
    pub(crate) fn move_into(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::rename(self.located(), dir.join(self.file.file_name()))
    }

    pub fn wire(&self) -> WirePath {
        WirePath::of(&self.located())
    }

    /// The location as a value a finding carries to be printed or sent: a
    /// path every writer refuses by construction here is writable once it is
    /// a `PathBuf`, so only a report built to be read takes one.
    pub(crate) fn reported(&self) -> PathBuf {
        self.located()
    }
}

impl std::fmt::Display for StatePath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let located = self.located();
        write!(f, "{}", located.display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn names_are_distinct() {
        let names: BTreeSet<&str> = StateFile::ALL.iter().map(|f| f.file_name()).collect();
        assert_eq!(names.len(), StateFile::ALL.len());
    }

    #[test]
    fn publish_replaces_and_leaves_no_temp() {
        let tmp = crate::tempdir().unwrap();
        let active = StateFile::ActiveProject.in_dir(tmp.path());
        active.publish(b"first\n").unwrap();
        active.publish(b"second\n").unwrap();
        assert_eq!(active.read().unwrap(), b"second\n");
        let leftovers: Vec<String> = std::fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp."))
            .collect();
        assert_eq!(leftovers, Vec::<String>::new());
    }

    #[test]
    fn create_refuses_an_occupied_path_and_leaves_it() {
        let tmp = crate::tempdir().unwrap();
        let record = StateFile::OpRecord.in_dir(tmp.path());
        record.create(b"first").unwrap();
        assert!(matches!(
            record.create(b"second"),
            Err(CreateNewError::AlreadyExists)
        ));
        assert_eq!(record.read_to_string().unwrap(), "first");
    }

    #[test]
    fn a_state_path_names_its_file_inside_its_directory() {
        let tmp = crate::tempdir().unwrap();
        let lock = StateFile::ProjectLock.in_dir(tmp.path());
        assert_eq!(lock.file(), StateFile::ProjectLock);
        assert_eq!(lock.dir(), tmp.path());
        assert!(!lock.exists());
        lock.publish(b"{}\n").unwrap();
        assert!(lock.exists());
        assert!(tmp.path().join(StateFile::ProjectLock.file_name()).exists());
        lock.remove().unwrap();
        assert!(!lock.exists());
    }

    #[test]
    fn display_and_wire_spell_the_same_location() {
        let tmp = crate::tempdir().unwrap();
        let marker = StateFile::WorkweaveMarker.in_dir(tmp.path());
        let located = tmp.path().join(StateFile::WorkweaveMarker.file_name());
        assert_eq!(marker.to_string(), crate::spelled::native(&located));
        assert_eq!(marker.wire(), WirePath::of(&located));
    }
}
