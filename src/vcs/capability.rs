//! What a backend may lack, each reached through an `Option`: a project
//! store's records and merge driver ([`super::Vcs::project_store`]), and
//! checkouts linked to one store ([`super::StoreOps::linked`]).

use super::{
    Backup, Checkout, CheckoutView, CommitId, Effect, FileChange, FoundBranch, LockDriverSetup,
    RawRefName, RecordsAdvance, RecordsPublish, RecordsSite, RecoverHow, RefOrigin,
    RegistrationPrune, RemoteHandle, ResolvedRevisionId, Store, TrackedFile, VcsError,
};
use std::path::{Path, PathBuf};

/// What only the project repo's store needs: the records branch and the
/// lock's merge driver. The project repo's backend must have one; a member's
/// need not.
pub trait ProjectStore: Send + Sync {
    /// The name of the branch that holds the weave branches' records.
    ///
    /// It shares no history with a weave branch and is never one: a weave
    /// branch named like it, or below it, is refused.
    fn records_branch(&self) -> &'static str;

    /// The tip of the records branch at `site` as `seen` holds it, or `None`
    /// where it has none: never made and deleted read alike.
    fn records_tip(&self, seen: &super::StoreView, site: RecordsSite<'_>) -> Option<CommitId>;

    /// A commit with `message` on top of `parents` (none: a commit with no
    /// history), referenced by nothing, whose tree is the first parent's
    /// (empty where there is none) with `changes` applied in order. The author
    /// is the configured one, else rwv. A caller that removes a name and adds
    /// one below it lists the removal first, for a backend that cannot hold both.
    fn write_records(
        &self,
        s: &Store,
        parents: &[CommitId],
        changes: &[FileChange],
        message: &str,
    ) -> Result<CommitId, VcsError>;

    /// Move the local records branch from `expected` (`None`: it does not
    /// exist) to `to`, only if it still holds `expected`.
    fn advance_records(
        &self,
        s: &Store,
        expected: Option<&CommitId>,
        to: &CommitId,
    ) -> Result<(RecordsAdvance, Effect), VcsError>;

    /// Publish `commit` as the new tip of `remote`'s records branch, a
    /// fast-forward of the tip it was built on: a remote whose records branch
    /// holds anything else is [`RecordsPublish::RemoteMoved`], and one that
    /// refuses the branch is [`RecordsPublish::Rejected`]. A remote that
    /// cannot be reached is an error. No other ref of the remote is written.
    fn publish_records(
        &self,
        s: &Store,
        remote: &RemoteHandle,
        commit: &CommitId,
    ) -> Result<RecordsPublish, VcsError>;

    /// Record `remote` as the project repo's url remote, in the store's own
    /// configuration (git: `rwv.url-remote` in the local config).
    fn record_url_remote(&self, s: &Store, remote: &RemoteHandle) -> Result<(), VcsError>;

    /// The lock's merge driver, where the VCS runs one: without it the lock
    /// merges as text and a conflict stops for the operator.
    fn merge_driver(&self) -> Option<&dyn MergeDriver>;
}

/// Which declaration of the lock's merge driver [`MergeDriver::declare`]
/// rewrites.
#[derive(Debug, Clone, Copy)]
pub enum DeclareIn<'a> {
    WorkingCopy,
    Commit(&'a CommitId),
}

/// A declaration rewritten: the file, relative to the checkout's root, and
/// what it holds now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declaration {
    pub file: PathBuf,
    pub text: String,
}

/// The merge driver that resolves the lock file when the VCS merges it.
pub trait MergeDriver: Send + Sync {
    /// How the driver stands in the project repo's checkout `c`.
    ///
    /// The declaration is the one in force for the lock as of the
    /// checked-out commit, or the working copy where no commit is checked out
    /// yet: the committed form is the one that travels with the branch. The
    /// definition is read from every scope of configuration the VCS consults.
    ///
    /// For git: `merge` as `check-attr` reads it, `rwv-lock` for `rwv.lock`,
    /// and `merge.rwv-lock.driver` naming `rwv lock --merge-driver %O %A %B`.
    /// `rwv-ours` or `ours`, a local `merge.rwv-ours.*` entry, or
    /// `merge.rwv-lock.driver` naming another command, is superseded.
    fn state(&self, c: &Checkout) -> Result<LockDriverSetup, VcsError>;

    /// Define the driver's command in `c`'s store, replacing a superseded
    /// definition. Every checkout of the store shares it. Each write is
    /// idempotent.
    fn install(&self, c: &Checkout) -> Result<(), VcsError>;

    /// Declare the driver for the lock in `c`, once, last where no other
    /// line of the declaration can outrank it, and nothing superseded beside
    /// it; `None` where the declaration already says exactly that.
    ///
    /// [`DeclareIn::WorkingCopy`] rewrites the working file, its other lines
    /// kept. [`DeclareIn::Commit`] writes nothing: it answers the text the
    /// declaration at that commit becomes, for the caller to commit.
    fn declare(&self, c: &Checkout, at: DeclareIn<'_>) -> Result<Option<Declaration>, VcsError>;

    /// The two commits a merge in progress in `c` joins, checked-out side
    /// first, when the VCS names both to a merge driver it runs; `None` for a
    /// replay, a copy, or a merge computed without a checkout, whose sides
    /// are not two heads.
    fn merging_commits(&self, c: &Checkout) -> Option<(CommitId, CommitId)>;
}

/// Where a new checkout is born: on a branch found or minted for it, or
/// detached at a commit.
#[derive(Debug, Clone, Copy)]
pub enum Birth<'a> {
    OnBranch(&'a FoundBranch),
    Detached(&'a ResolvedRevisionId),
}

/// Whether a new checkout's tracked files are all written by the backend, or
/// placed by the caller first where it can, the backend writing the rest.
pub enum CheckoutFiles<'a> {
    Written,
    Placed(&'a mut dyn Placer),
}

/// Whether the paths a [`Placer`] places hold nothing yet, or hold what the
/// checkout records and are replaced whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placing {
    IntoEmpty,
    OverIntact,
}

/// Of `paths`, the files the checkout at the directory holds exactly as its
/// record writes them: bytes and executable bit, compared without any
/// conversion. The backend's answer, lent to a [`Placer`].
pub type Holding<'a> = dyn Fn(&Path, &[String]) -> Result<Vec<TrackedFile>, VcsError> + 'a;

/// Puts a checkout's files in place from somewhere other than the backend:
/// told every file the checkout records that may be placed, then asked for
/// each path in turn. The backend verifies every path placed, and writes
/// again, keeping first what it held, any that does not hold the record.
pub trait Placer {
    fn plan(
        &mut self,
        dest: &Path,
        wanted: &[&TrackedFile],
        placing: Placing,
        holding: &Holding<'_>,
    );
    /// Whether `path` was placed.
    fn place(&mut self, dest: &Path, path: &str, placing: Placing) -> bool;
}

/// What placing came to: the placed paths that hold the record, how many
/// files the backend wrote, and the backup of any placed path it wrote again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Placed {
    pub kept: Vec<String>,
    pub written: usize,
    pub backup: Option<Backup>,
}

/// A checkout made: whether its branch was authored or adopted (`None` for a
/// detached birth), what the store holds after, and, for
/// [`CheckoutFiles::Placed`], what placing came to.
#[derive(Debug)]
pub struct Born {
    pub ref_origin: Option<RefOrigin>,
    pub effect: Effect,
    pub placed: Option<Placed>,
}

/// A checkout removed, and the backup holding what it held that no branch
/// does (its edits, its next-commit record, a detached HEAD's commits).
#[derive(Debug)]
pub struct Removed {
    pub kept: Option<Backup>,
    pub effect: Effect,
}

/// One change to the store's record of a checkout, each one atomic write.
#[derive(Debug, Clone, Copy)]
pub enum RegistrationRepair<'a> {
    /// Drop the registration of `checkout` when nothing stands at its path
    /// and it is not held; otherwise leave it and say why. A path whose
    /// directory is gone is free for a new checkout only once its
    /// registration is.
    DropGone { checkout: &'a Path },
    /// Release the hold that keeps the registration of `checkout`, whose
    /// directory is away, from being dropped.
    ReleaseHold { checkout: &'a Path },
    /// Point `checkout` back at the store's record of it, where the store
    /// has one. HEAD, index and files are kept as they stand.
    Reattach { checkout: &'a Path },
    /// Register `checkout`, a directory of files whose link to a store
    /// resolves nowhere, on `branch`: created at `create_at` when given,
    /// attached where it stands otherwise. No file in it is written, so what
    /// differs from the branch tip reads as an edit.
    RegisterInPlace {
        checkout: &'a Path,
        branch: &'a RawRefName,
        create_at: Option<&'a ResolvedRevisionId>,
    },
    /// Record that the checkout at `checkout`, moved without the VCS, stands
    /// there. What the store keeps of it moves with it.
    RecordMoved { checkout: &'a Path },
}

/// What a [`RegistrationRepair`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repaired {
    Done,
    /// [`RegistrationRepair::DropGone`] left the registration.
    Left(RegistrationPrune),
    /// [`RegistrationRepair::Reattach`] found no record of the checkout.
    NoRecord,
}

/// How a create or remove a kill interrupted ended.
#[derive(Debug)]
pub enum LinkedRecovered {
    /// No create or remove of a checkout at the path was interrupted.
    NothingInterrupted,
    /// The interrupted call had written nothing; the verb plans again.
    NothingWritten,
    /// Finished: what stood after the kill and was neither where the call
    /// started nor where it was going is kept in `kept`.
    Finished { kept: Option<Backup> },
    /// The marker is removed and the checkout left as it stands.
    Abandoned,
}

/// Checkouts linked to one store, each with its own files and private state:
/// a backend without them clones per workspace and moves commits between
/// those clones.
///
/// Creating and removing one is bracketed in the store's shared state, keyed
/// by the checkout's path: a kill leaves the marker, and
/// [`LinkedCheckouts::recover`] finishes or abandons it.
pub trait LinkedCheckouts: Send + Sync {
    /// Make a checkout at `dir`, where nothing stands, born as `on` says.
    ///
    /// A VCS step that fails having written nothing leaves nothing; one that
    /// fails having written part of the checkout leaves its marker with the
    /// failure, for [`LinkedCheckouts::recover`], and returns the VCS's own
    /// failure. `key` is the step of the operation the create is, which its
    /// marker names.
    fn create_checkout(
        &self,
        dir: &Path,
        on: Birth<'_>,
        files: CheckoutFiles,
        key: Option<&super::RecordKey>,
    ) -> Result<Born, VcsError>;

    /// Remove `c`, planned against `seen`. Its edits, next-commit record and
    /// a detached HEAD's commits no branch reaches are kept first, in one
    /// reported backup. Refuses `Interrupted` and `Busy`. `key` is the step
    /// of the operation the removal is, which its marker names.
    fn remove_checkout(
        &self,
        c: Checkout,
        seen: &CheckoutView,
        key: Option<&super::RecordKey>,
    ) -> Result<Removed, VcsError>;

    /// Change the store's record of one checkout, with the store's
    /// checkouts after. Reopen the handle of the checkout named after any
    /// repair but [`RegistrationRepair::DropGone`].
    fn repair_registrations(
        &self,
        repair: RegistrationRepair<'_>,
    ) -> Result<(Repaired, Effect), VcsError>;

    /// Finish or abandon the create or remove of the checkout at `dir` that
    /// a kill interrupted. Refuses `Moved` where the checkout's HEAD left
    /// where the call read it, `Busy` while the VCS process the call started
    /// still runs. The effect holds the store's checkouts after, and the
    /// backup a finish kept.
    fn recover(&self, dir: &Path, how: RecoverHow) -> Result<(LinkedRecovered, Effect), VcsError>;
}
