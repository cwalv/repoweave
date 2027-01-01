//! What a backend may lack, each reached through an `Option`: a project
//! store's records and merge driver ([`super::Vcs::project_store`]),
//! checkouts linked to one store ([`super::StoreOps::linked`]), and the
//! checkouts nested in one ([`super::StoreOps::nested`]).

use super::{
    Backup, Checkout, CheckoutView, CommitId, Effect, FileChange, FoundBranch, LockDriverSetup,
    NestedStanding, NoCopy, RawRefName, RecordedSubmodule, RecordsAdvance, RecordsPublish,
    RecordsSite, RecoverHow, RefOrigin, RegistrationPrune, RemoteHandle, ResolvedRevisionId,
    ShareableFile, Store, SubmoduleBirth, SubmoduleFollow, VcsError,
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
    /// and `merge.rwv-lock.driver` naming the command this release defines.
    /// `rwv-ours`, a local `merge.rwv-ours.*` entry, or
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

    /// What [`Self::declare`] makes of a file that holds `text`; `None` where it
    /// says exactly that already, which one that isn't there never does.
    fn declared_in(&self, text: Option<&str>) -> Option<Declaration>;

    /// Each setting that [`Self::install`] writes, `None` for one that goes.
    fn definition(&self) -> Vec<(&'static str, Option<&'static str>)>;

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

/// Of the files `wanted` records, those the checkout at the directory holds
/// exactly as `wanted` writes them: bytes and executable bit, compared
/// without any conversion. The backend's answer, lent to a [`Placer`].
pub type Holding<'a> =
    dyn Fn(&Path, &[&ShareableFile]) -> Result<Vec<ShareableFile>, VcsError> + 'a;

/// Puts a checkout's files in place from somewhere other than the backend:
/// told every file the checkout records that may be placed, then asked for
/// each path in turn. The backend verifies every path placed, and writes
/// again, keeping first what it held, any that does not hold the record.
pub trait Placer {
    fn plan(
        &mut self,
        dest: &Path,
        wanted: &[&ShareableFile],
        placing: Placing,
        holding: &Holding<'_>,
    );
    /// Whether `path` was placed.
    fn place(&mut self, dest: &Path, path: &str, placing: Placing) -> bool;
}

/// What placing came to: the placed paths that hold the record, how many
/// files the backend wrote, and the restore point of any placed path it wrote again.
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

/// A checkout removed, and the restore point holding what it held that no branch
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
    /// Point `checkout` back at the store's record of it, where the store
    /// has one. HEAD, index and files are kept as they stand; where nothing
    /// stands at its path, its files are those the index has.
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
    /// Point every checkout of the store, which moved without the VCS while
    /// they stayed where the store records them, back at it.
    StoreMoved,
}

/// What a [`RegistrationRepair`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repaired {
    Done,
    /// The registration was left as it is, a held one by
    /// [`RegistrationRepair::Reattach`] too where nothing stands at its path.
    Left(RegistrationPrune),
    /// [`RegistrationRepair::Reattach`] found no record of the checkout that reads.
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
    /// started nor where it was going is kept in `kept`, and what the
    /// interrupted remove had kept of the checkout is `held`.
    Finished {
        kept: Option<Backup>,
        held: Option<Box<Backup>>,
    },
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
    /// reported restore point. Refuses `Interrupted`, `Busy`, and `HoldsNested`
    /// over a store in it that holds what no remote has. `key` is the step of
    /// the operation the removal is, which its marker names.
    fn remove_checkout(
        &self,
        c: Checkout,
        seen: &CheckoutView,
        key: Option<&super::RecordKey>,
    ) -> Result<Removed, VcsError>;

    /// [`LinkedCheckouts::remove_checkout`] where what each store of `let_go`
    /// held was judged: the operator was named it and consented to losing it,
    /// or a remote answered that it has it. Anything there since refuses. `mark`
    /// is that of the restore point its edits are kept in.
    fn remove_checkout_letting_go(
        &self,
        c: Checkout,
        seen: &CheckoutView,
        let_go: &[super::NestedHolds],
        mark: Option<super::RestorePointMark>,
        key: Option<&super::RecordKey>,
    ) -> Result<Removed, VcsError> {
        let _ = (let_go, mark);
        self.remove_checkout(c, seen, key)
    }

    /// Keep what the store's record of the checkout at `dir`, whose folder is
    /// gone, has marked for the next commit; `None` where it has no record.
    fn keep_of_gone(&self, dir: &Path) -> Result<(Option<super::Backup>, Effect), VcsError>;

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
    /// restore point a finish kept.
    fn recover(&self, dir: &Path, how: RecoverHow) -> Result<(LinkedRecovered, Effect), VcsError>;

    /// [`LinkedCheckouts::recover`] finishing it, where what each store of
    /// `let_go` held was judged as for
    /// [`LinkedCheckouts::remove_checkout_letting_go`].
    fn recover_letting_go(
        &self,
        dir: &Path,
        let_go: &[super::NestedHolds],
    ) -> Result<(LinkedRecovered, Effect), VcsError> {
        let _ = let_go;
        self.recover(dir, RecoverHow::Resolve)
    }
}

/// Where a nested checkout's repository comes from.
pub enum NestedFrom<'a> {
    /// The copy of its repository held under `module_data`, and nothing
    /// else: its files placed by `placer` where it can and written by the
    /// backend otherwise, then the remotes of the copy given to it, so a
    /// later fetch there reaches what one in the copy would.
    ///
    /// `module_data` is the store a checkout of the workspace's repository
    /// keeps its nested repositories under: the canonical store for a
    /// member, and the returned [`SubmoduleBirth::Born`] source for one
    /// nested in a nested checkout.
    Local {
        module_data: &'a Path,
        placer: &'a mut dyn Placer,
    },
    /// Its upstream remote, with every checkout nested in it, each
    /// repository kept in the store where a checkout of the workspace's
    /// repository looks for it. The one way of making one that reaches the
    /// network.
    Upstream,
}

/// The checkouts of other repositories a workspace records nested in it
/// (git: submodules), each at a commit.
pub trait NestedCheckouts: Send + Sync {
    /// The nested checkouts `workspace` records, each with the commit it is
    /// recorded at. One whose name could address a place outside the store
    /// it belongs in is omitted.
    fn recorded(&self, workspace: &Path) -> Result<Vec<RecordedSubmodule>, VcsError>;

    /// Whether `module_data` holds a copy of `nested`'s repository with its
    /// recorded commit, read without reaching any remote.
    fn holds(&self, module_data: &Path, nested: &RecordedSubmodule) -> bool;

    /// Where `module_data` keeps its copy of `nested`'s repository, if it has one: the
    /// `module_data` of those nested in that.
    fn copy_of(&self, module_data: &Path, nested: &RecordedSubmodule) -> PathBuf;

    /// Why [`create`](Self::create) makes no checkout of `nested` in `workspace` from the
    /// copy under `module_data`, `None` where it can. Nothing is written.
    fn no_copy(
        &self,
        workspace: &Path,
        nested: &RecordedSubmodule,
        module_data: &Path,
    ) -> Result<Option<NoCopy>, VcsError>;

    /// Make `nested`'s directory in `workspace`, which must be empty, a
    /// checkout of it at its recorded commit, from `from`.
    fn create(
        &self,
        workspace: &Path,
        nested: &RecordedSubmodule,
        from: NestedFrom<'_>,
    ) -> Result<SubmoduleBirth, VcsError>;

    /// Where `nested`'s checkout in `workspace` stands, read without reaching
    /// any remote; `None` where it has none or stands at the recorded commit.
    fn standing(
        &self,
        workspace: &Path,
        nested: &RecordedSubmodule,
    ) -> Result<Option<NestedStanding>, VcsError>;

    /// Move `nested`'s checkout in `workspace` to the commit `workspace`
    /// records for it, as the VCS's own update does for a checkout on no
    /// branch with no edits; content it lacks comes from the copy under
    /// `module_data` and from nothing else. A checkout on a branch, holding
    /// edits, stopped in an operation, whose move would leave a commit without
    /// a name or overwrite a file the VCS ignores, or whose recorded commit is
    /// held nowhere here is left, with why.
    ///
    /// For git: `checkout --detach --no-overwrite-ignore` in the submodule,
    /// after a fetch of the commit from its copy under `module_data`'s
    /// `modules` where its own store lacks it, which runs before anything is
    /// judged, so the line a checkout left is given runs where it stands.
    fn follow(
        &self,
        workspace: &Path,
        nested: &RecordedSubmodule,
        module_data: &Path,
    ) -> Result<SubmoduleFollow, VcsError>;

    /// Undo a [`SubmoduleBirth::Born`]: the directory left empty and the
    /// repository made for it removed.
    fn discard(&self, workspace: &Path, nested: &RecordedSubmodule) -> Result<(), VcsError>;

    /// Fetch `nested`'s recorded commit from its upstream remote into the
    /// copy of its repository held under `module_data`, leaving every
    /// checkout as it is. `false` where no copy is held there.
    fn fetch(&self, module_data: &Path, nested: &RecordedSubmodule) -> Result<bool, VcsError>;

    /// Every store nested in `checkout`, one of this store's, that removing
    /// it removes, at any depth, checked out or not: each checked-out one by
    /// its checkout, outermost first, then each other one by its store. Each
    /// is relative to `checkout`, or absolute where it lies outside it.
    ///
    /// For git: every gitlink entry of the index, at any depth, whose path
    /// holds a repository, whether or not `.gitmodules` describes it; every
    /// other repository in the checkout's files, ignored directories included,
    /// a bare one the checkout tracks as files of its own left out; then every
    /// repository under the `modules` directory of the checkout's git dir and
    /// of each store found, and, where one is its own store, of each linked
    /// worktree's.
    fn removed_with(&self, checkout: &Path) -> Result<Vec<NestedStore>, VcsError>;

    /// This store as one its checkout's removal takes, `checkout` being the
    /// full clone itself.
    fn itself(&self, checkout: &Path) -> NestedStore;
}

/// A store a removal takes with the checkout it is nested in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NestedStore {
    /// Where its files are, or the store where it has none.
    pub dir: PathBuf,
    /// Where it opens.
    pub store: PathBuf,
    /// The checkout records it, rather than somebody having put it there.
    pub is_submodule: bool,
    pub goes: NestedGoes,
    /// Its edits, where its files are none the VCS shows as a checkout of it.
    ///
    /// For git: a clone made by jj without `.git` beside its files.
    pub edits: Option<Vec<String>>,
}

impl NestedStore {
    /// What stands where a checkout of the weave's own clone would, listed in
    /// itself.
    pub fn the_checkout_itself() -> Self {
        Self {
            dir: PathBuf::new(),
            store: PathBuf::new(),
            is_submodule: false,
            goes: NestedGoes::Store,
            edits: None,
        }
    }

    pub fn is_the_checkout_itself(&self) -> bool {
        self.dir.as_os_str().is_empty()
    }

    /// Whether the commits it holds go, as against its files alone.
    pub fn has_a_store(&self) -> bool {
        matches!(self.goes, NestedGoes::Store | NestedGoes::OnlyFetched)
    }
}

/// What of a nested store goes with the checkout it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NestedGoes {
    Store,
    /// Everything it holds came from its remotes and nothing was made in it:
    /// no commit its remotes lack, no ref but branches and remote copies, and
    /// a record of where its checkout stood that reaches back to its first
    /// entry and names only clones, checkouts and resets, each to a commit its
    /// remote copies reach as last fetched. Not where that record is
    /// missing, expired in part, unreadable or names anything else; a commit,
    /// amend, merge, rebase, pull, cherry-pick or patch applied there counts
    /// as made in it.
    ///
    /// For git: refs under `refs/heads/` and `refs/remotes/` alone, and the
    /// store's `logs/HEAD`, whose first entry's old id is the null id and
    /// each of whose messages begins `clone: `, `checkout: ` or `reset: `.
    OnlyFetched,
    /// The store stays; its files here go, and where it is on no branch the
    /// record of the commit it stands on.
    WorkingTree,
    /// The VCS cannot read it, and why.
    Unreadable(String),
}
