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
use crate::path_spelling::WirePath;
use crate::plan::FileAt;
use serde::{Deserialize, Serialize};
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
    /// Left where a delete of an earlier release was cut short. Nothing writes or
    /// reads it, and it goes with its workweave.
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
    /// Laid where nothing stands under the name, and written by the plan that makes a
    /// workweave. Nothing of this release removes it but what removes its workspace.
    ShutOut,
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
    /// Replaced, by a writer holding [`StateFile::OneRunTakesClaim`], and
    /// removed with its last take.
    OneRunTakes,
    /// Claimed, and removed on release.
    OneRunTakesClaim,
}

/// Whether a file called `name` is one rwv writes for itself: a [`StateFile`]
/// of its namespace, the lock file beside one, or a temp or probe a killed run
/// left.
pub(crate) fn is_rwvs_own(name: &str) -> bool {
    let is = |file: &str| name == file || crate::durable_file::is_temp_of(name, file);
    let state = name.strip_suffix(crate::liveness::BESIDE).unwrap_or(name);
    let is_state = |file: &StateFile| state == file.file_name() || is(file.file_name());
    let probed = name.strip_prefix(crate::share::PLACE_PROBE);
    name.starts_with(".rwv") && StateFile::ALL.iter().any(is_state)
        || is(crate::durable_file::PROBE)
        || probed.is_some_and(|pid| pid.parse::<u32>().is_ok())
}

/// Files in rwv's namespace that rwv reads and rewrites but does not own: an
/// operator authors them and may hold the only copy of what they mean. They
/// are not state rwv attests, so they have no [`StateFile`].
pub const OPERATOR_AUTHORED: [&str; 1] = [crate::manifest::Manifest::FILE_NAME];

impl StateFile {
    pub const ALL: [StateFile; 22] = [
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
        StateFile::ShutOut,
        StateFile::OwnedDigestsClaim,
        StateFile::IndexClaim,
        StateFile::FetchClaim,
        StateFile::LandingClaim,
        StateFile::CheckoutHold,
        StateFile::CheckoutMarker,
        StateFile::CheckoutRecord,
        StateFile::Integration,
        StateFile::Settled,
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
            StateFile::ShutOut => crate::shut_out::FILE,
            StateFile::OwnedDigestsClaim => crate::owned_state::OWNED_DIGESTS_CLAIM_FILE,
            StateFile::IndexClaim => crate::workweave_index::INDEX_CLAIM_FILE,
            StateFile::FetchClaim => crate::fetch_claim::FETCH_CLAIM_FILE,
            StateFile::LandingClaim => crate::landing_claim::LANDING_CLAIM_FILE,
            StateFile::CheckoutHold => crate::git::HOLD_FILE,
            StateFile::CheckoutMarker => crate::git::MARKER_FILE,
            StateFile::CheckoutRecord => crate::git::RECORD_FILE,
            StateFile::Integration => crate::git::INTEGRATION_FILE,
            StateFile::Settled => crate::settle::SETTLED_FILE,
            StateFile::OneRunTakes => crate::one_run_take::TAKES_FILE,
            StateFile::OneRunTakesClaim => crate::one_run_take::TAKES_CLAIM_FILE,
        }
    }

    fn is_replaced_by_rwv_alone(self) -> bool {
        match self {
            StateFile::OwnedDigests
            | StateFile::ActiveProject
            | StateFile::WorkweaveMarker
            | StateFile::WorkweaveIndex
            | StateFile::WorkspaceState
            | StateFile::OpRecord
            | StateFile::ShutOut
            | StateFile::CheckoutMarker
            | StateFile::CheckoutRecord
            | StateFile::Integration
            | StateFile::Settled
            | StateFile::OneRunTakes => true,
            // None is ever replaced.
            StateFile::DeleteJournal | StateFile::OldPathWorkweaveIndex | StateFile::OpLease => {
                false
            }
            // A person may type a pin into it.
            StateFile::ProjectLock => false,
            // Another file under the name would be held by nobody.
            StateFile::OwnedDigestsClaim
            | StateFile::IndexClaim
            | StateFile::FetchClaim
            | StateFile::LandingClaim
            | StateFile::CheckoutHold
            | StateFile::OneRunTakesClaim => false,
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

/// A state file that rwv replaces and nobody else writes, and nobody holds by a lock on the
/// very file. Whoever has one may move another over it without asking what a
/// person did there, so this is made of no other path.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "PathBuf", into = "PathBuf")]
pub struct OwnFile(StatePath);

impl OwnFile {
    pub(crate) fn path(&self) -> PathBuf {
        self.0.located()
    }

    pub(crate) fn in_folder(self, folder: impl FnOnce(&Path) -> PathBuf) -> Self {
        Self(self.0.file.in_dir(&folder(&self.0.dir)))
    }
}

impl From<OwnFile> for PathBuf {
    fn from(own: OwnFile) -> Self {
        own.path()
    }
}

impl TryFrom<PathBuf> for OwnFile {
    type Error = String;

    fn try_from(path: PathBuf) -> Result<Self, String> {
        let is_it = |file: &StateFile| path.file_name() == Some(file.file_name().as_ref());
        let file = StateFile::ALL.into_iter().find(is_it);
        let at = file.map(|file| file.in_dir(path.parent().unwrap_or(Path::new(""))));
        at.and_then(|at| at.only_rwv_writes())
            .ok_or_else(|| format!("{} is no file that only rwv writes", path.display()))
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

    pub(crate) fn only_rwv_writes(self) -> Option<OwnFile> {
        self.file
            .is_replaced_by_rwv_alone()
            .then_some(OwnFile(self))
    }

    /// The place that a plan can ask for, of a file that only rwv writes.
    pub(crate) fn for_a_plan(self) -> FileAt {
        FileAt::Own(self.only_rwv_writes().expect("only rwv writes it"))
    }

    fn located(&self) -> PathBuf {
        self.dir.join(self.file.file_name())
    }

    /// Publish `bytes` as the whole file, atomically and durably, replacing
    /// whatever is there.
    pub fn publish(&self, bytes: &[u8]) -> anyhow::Result<()> {
        crate::durable_file::replace(&self.located(), bytes)
    }

    /// Publish `bytes` over a file whose present content is a valid state and
    /// which the new bytes only refine: atomically, with the bytes on disk
    /// before the name changes, but without forcing the name's change to disk.
    pub(crate) fn publish_refinement(&self, bytes: &[u8]) -> anyhow::Result<()> {
        crate::durable_file::replace_refining(&self.located(), bytes)
    }

    /// Write it where nobody looks yet, flushing nothing.
    pub(crate) fn lay(&self, bytes: &[u8]) -> std::io::Result<()> {
        std::fs::write(self.located(), bytes)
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

    /// [`claim`](Self::claim), which calls `tells` once with the holder where the
    /// wait lasts.
    pub(crate) fn claim_telling(&self, tells: &dyn Fn(&str)) -> Result<ClaimFile, ClaimError> {
        crate::durable_file::claim_telling(&self.located(), tells)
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
    fn a_name_is_rwvs_own_in_full_and_not_by_how_it_begins() {
        for own in [
            ".rwv-op",
            ".rwv-op.running",
            ".rwv-workweave",
            ".rwv-deleting",
        ] {
            assert!(is_rwvs_own(own), "{own}");
        }
        for own in [".rwv-publish-probe", ".rwv-place-probe-17"] {
            assert!(is_rwvs_own(own), "{own}");
        }
        for other in [
            ".rwv-notes",
            ".rwv-op-notes",
            ".rwv-place-probe-notes",
            "rwv.lock",
        ] {
            assert!(!is_rwvs_own(other), "{other}");
        }
    }

    #[test]
    fn what_a_person_writes_or_a_process_holds_is_no_file_of_rwvs_alone() {
        let own = |path: &str| serde_json::from_value::<OwnFile>(path.into());
        for other in ["rwv.lock", "rwv.toml", ".rwv-fetch.lock", ".rwv-notes", ""] {
            let why = own(&format!("p/{other}")).unwrap_err().to_string();
            assert!(why.contains("only rwv writes"), "{other}: {why}");
        }
        for file in StateFile::ALL {
            let at = file.in_dir(Path::new("p"));
            let is_own = at.clone().only_rwv_writes();
            assert_eq!(own(&at.to_string()).ok(), is_own, "{file:?}");
            let is_a_claim = format!("{file:?}").ends_with("Claim");
            let is_made_once = matches!(file, StateFile::OpLease | StateFile::DeleteJournal);
            assert!(
                !(is_a_claim || is_made_once) || is_own.is_none(),
                "{file:?}"
            );
        }
        let marker = StateFile::WorkweaveMarker.in_dir(Path::new("p"));
        assert!(marker.only_rwv_writes().is_some());
    }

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
        assert_eq!(marker.to_string(), located.display().to_string());
        assert_eq!(marker.wire(), WirePath::of(&located));
    }
}
