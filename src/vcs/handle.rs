//! Handles: a [`Store`] and the [`Checkout`]s of it, opened once and held.
//!
//! A handle remembers paths, never anything read through them.

use super::{
    AbsentRemote, Backup, BackupSource, BackupWitness, BranchMove, CheckoutView, CommitId, Effect,
    History, MovedTag, PruningFetch, Publish, Pushed, RawRefName, RemoteHandle, RestorePointMark,
    SavepointDrop, SavepointFiling, Spelled, StoreView, ToolReadiness, Unclaimed, Upstream,
    VcsError,
};
use super::{
    Annotation, BackupGuard, BackupName, BackupRead, BackupReading, BackupRestore, BringPlan,
    BringTo, Brought, CommitWhat, Committed, Conflict, DestroyProof, OnTheWay, OpRecord, RecordKey,
    RecoverHow, Recovered, RestoredBackup,
};
use crate::op_state::SavepointKey;
use crate::path_spelling::CanonicalPath;
use crate::whose::parts::ProjectFiles;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// What a backend is and whether the tool it drives can run rwv's operations,
/// read once per process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub name: &'static str,
    /// The oldest release of the tool this backend runs on, spelled as the
    /// tool numbers its releases.
    pub minimum_release: String,
    pub readiness: ToolReadiness,
    /// Whether, on this platform, an update in one checkout changes neither
    /// the content nor the permissions of a file in another checkout that
    /// shares its storage: `true` only where a conformance test proves it,
    /// since nothing may be shared by hardlink otherwise.
    pub updates_replace_files: bool,
}

/// The file identity of a store's directory: two spellings of one directory
/// (case on a case-insensitive filesystem, a symlinked parent, a verbatim
/// prefix) are one id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum StoreId {
    File {
        volume: u64,
        index: u128,
    },
    /// A filesystem that names no file identity: the resolved spelling is the
    /// whole answer there.
    Spelling(CanonicalPath),
}

impl StoreId {
    pub(crate) fn of(dir: &Path) -> Result<Self, VcsError> {
        match crate::liveness::directory_identity(dir) {
            Ok(Some((volume, index))) => Ok(Self::File { volume, index }),
            Ok(None) => Ok(Self::Spelling(CanonicalPath::of(dir))),
            Err(source) => Err(VcsError::io(
                format!("failed to read the identity of {}", dir.display()),
                source,
            )),
        }
    }
}

/// An object and ref store. Every checkout of one store opened in a process
/// shares the one `Store`.
pub trait StoreOps: Send + Sync + std::fmt::Debug {
    fn id(&self) -> &StoreId;

    /// The directory where the store keeps what all its checkouts share.
    fn shared_dir(&self) -> &Path;

    fn history(&self) -> &dyn History;

    /// The names display text shows for each of `at`, where `seen`, a view
    /// of this store, holds one: a commit with none is absent. Of several
    /// names on one commit, a name shaped like a release wins.
    fn display_names(&self, seen: &StoreView, at: &[CommitId]) -> BTreeMap<CommitId, String>;

    /// The store as it stands now: read afresh on every call.
    fn view(&self) -> Result<StoreView, VcsError>;

    /// Every commit the store's own log of `branch` says it stood at, newest
    /// first, less what an abort took back; none where the store keeps no log
    /// of it.
    fn stood_at(&self, branch: &RawRefName) -> Result<Vec<CommitId>, VcsError>;

    /// Move or delete a branch only from where `m` says it is. A move off a
    /// tip refuses while a checkout holds the branch: it moves through that
    /// checkout.
    fn move_branch(&self, m: BranchMove) -> Result<Effect, VcsError>;

    /// Move or delete a branch on a remote only from where `p` says it is
    /// there, and give the tags the store's settings sent with it; the effect is
    /// what the store's copy of the remote's branch became.
    fn push(&self, p: Publish) -> Result<(Pushed, Effect), VcsError>;

    /// The tags the store's settings would send with `p`, which is not sent.
    fn tags_with(&self, p: &Publish) -> Result<Vec<String>, VcsError>;

    /// Record `to` as the remote branch `branch` takes in from, `None` for
    /// none, only where it takes in from `expect` now.
    fn set_takes_in_from(
        &self,
        branch: &RawRefName,
        expect: Option<&Upstream>,
        to: Option<&Upstream>,
    ) -> Result<Effect, VcsError>;

    /// Rename `from`, at `expect`, to the untaken name `to`; it stops taking
    /// in from any remote branch. Checkouts holding it hold it under its new
    /// name.
    fn rename_branch(
        &self,
        from: &RawRefName,
        to: &RawRefName,
        expect: &CommitId,
    ) -> Result<Effect, VcsError>;

    /// Keep `tip` as a restore point of `source`, named for it and `mark`.
    ///
    /// Idempotent: keeping a tip already kept under the same source and mark
    /// names the restore point that exists. A restore point whose mark makes its name one
    /// deep (a slot) is overwritten by the next keep into it, and what it held
    /// before stays readable in the VCS's own history of that name until the
    /// VCS expires it; a backend whose names keep no history numbers the
    /// slot's earlier values itself, since operators are told they remain.
    fn keep(
        &self,
        source: &BackupSource,
        tip: &CommitId,
        mark: Option<RestorePointMark>,
    ) -> Result<(BackupWitness, Effect), VcsError>;

    /// The name [`StoreOps::keep`] would give the restore point, writing nothing.
    fn name_kept_as(
        &self,
        source: &BackupSource,
        tip: &CommitId,
        mark: Option<RestorePointMark>,
    ) -> Result<BackupName, VcsError>;

    /// Drop the restore point `w` names, only while it still holds the tip it was
    /// read at and `proof` is about it. Refuses `HeldBy` while a checkout's
    /// marker or record names it, whatever the proof. The pin rule is the
    /// caller's to apply first.
    fn drop_backup(&self, w: BackupWitness, proof: &DestroyProof) -> Result<Effect, VcsError>;

    /// For each of `names`, which checkout's marker or record names it, and
    /// whether it is the only home of a version rwv kept for the operator.
    /// Reads every checkout's marker and record.
    fn guard_backups(&self, names: &[BackupName]) -> Result<Vec<BackupGuard>, VcsError>;

    /// File each of `filing` under `key`, all or none; a checkout's starting state
    /// replaces the one filed for it before, and a branch's first filing
    /// under the key stands, so a branch the operation moves twice keeps the
    /// tip it held before the operation. The effect is every starting state the
    /// key holds after, a branch filed before at its first tip.
    fn file_savepoints(
        &self,
        key: &SavepointKey,
        filing: &[SavepointFiling],
    ) -> Result<Effect, VcsError>;

    /// Drop the starting states `which` names under `key`, each only while it
    /// holds the tip the call read; none filed is no error.
    fn drop_savepoints(&self, key: &SavepointKey, which: SavepointDrop)
        -> Result<Effect, VcsError>;

    /// Where `remote` would be fetched from now, by the url the VCS makes of
    /// the one recorded. Reaches no network.
    fn fetched_from(&self, remote: &RemoteHandle) -> Result<super::FetchedFrom, VcsError>;

    /// What the refs of `remote` name, as it answers now. Writes nothing. With
    /// `by`, asking ends then, with every process it started, and nobody is
    /// asked for a password.
    fn ask_remote(
        &self,
        remote: &RemoteHandle,
        by: Option<std::time::Instant>,
    ) -> Result<super::RemoteRefs, VcsError>;

    /// Where `remote` has its branches now, or `names` of them, and what it said
    /// where it gave no answer. Writes nothing.
    fn branches_at(
        &self,
        remote: &RemoteHandle,
        names: Option<&[RawRefName]>,
    ) -> Result<Result<BTreeMap<RawRefName, super::BranchAtRemote>, String>, VcsError>;

    /// Bring the store the commits `ids`, which `remote` answered that it has,
    /// moving no ref and recording nothing; `by` as in [`StoreOps::ask_remote`].
    fn bring_commits(
        &self,
        remote: &RemoteHandle,
        ids: &[CommitId],
        by: Option<std::time::Instant>,
    ) -> Result<(), VcsError>;

    /// Fetch `only`'s remotes (every remote, when `only` is `None`), pruning
    /// what each no longer has and updating remote-tracking branches, and tags
    /// as `tags` says: no local branch and no checkout moves. A copy whose new tip does not
    /// descend from its old one keeps the old tip as a restore point marked
    /// superseded. `claim` is the proof that no other rwv fetches into this
    /// store meanwhile.
    fn fetch(
        &self,
        claim: &crate::fetch_claim::FetchClaim,
        only: Option<&[RemoteHandle]>,
        tags: crate::vcs::Tags,
    ) -> Result<(PruningFetch, Effect), VcsError>;

    /// Move each of `tags` to the commit its remote has, which a fetch left
    /// where it was, and give by tag the backup of each commit left that nothing
    /// else holds, made first. `claim` is the proof that no other rwv fetches into
    /// this store meanwhile.
    fn take_tags(
        &self,
        claim: &crate::fetch_claim::FetchClaim,
        tags: &[MovedTag],
    ) -> Result<(BTreeMap<String, Backup>, Effect), VcsError>;

    /// Copy into this store what `from` holds of `tips` and everything they
    /// reach, so their ids read here. No ref moves, and nothing is copied
    /// where `from` is this store.
    fn take_from(&self, from: &dyn StoreOps, tips: &[CommitId]) -> Result<(), VcsError>;

    /// Drop a reference in rwv's namespace that no key or restore point names, only
    /// while it holds the tip it was read at, keeping that tip first as a
    /// restore point where nothing else reaches it.
    fn drop_unclaimed(&self, unclaimed: &Unclaimed) -> Result<Effect, VcsError>;
    /// Checkouts linked to this store, where the backend makes them.
    fn linked(&self) -> Option<&dyn super::LinkedCheckouts>;
    /// Checkouts of other repositories nested in this store's checkouts,
    /// where the backend makes them.
    fn nested(&self) -> Option<&dyn super::NestedCheckouts>;

    /// The programs the VCS runs at its steps in this store alone, by name,
    /// sorted. For git: the files of its own `hooks` directory, but for the
    /// `.sample` ones a clone comes with.
    fn own_hooks(&self) -> Result<Vec<String>, VcsError>;

    /// The remote that has `url`, as `seen` holds the store's remotes.
    /// Nothing is written: an absent remote comes back as the one
    /// [`StoreOps::add_remote`] would add, so a verb judges every repo before
    /// it changes one.
    ///
    /// Urls are compared as [`CloneUrl::names_same_remote`] compares them. The
    /// name an absent remote would take is the VCS's (git: the url's owner
    /// segment, `origin` for a repo with no remote yet), and a name that
    /// holds another url is [`super::UrlRemote::NameTaken`].
    ///
    /// [`CloneUrl::names_same_remote`]: crate::registry::CloneUrl::names_same_remote
    fn url_remote(&self, seen: &StoreView, url: &crate::registry::CloneUrl) -> super::UrlRemote;

    /// Add the remote [`StoreOps::url_remote`] found absent.
    fn add_remote(&self, absent: &AbsentRemote) -> Result<(RemoteHandle, Effect), VcsError>;

    /// Point `remote`, as `seen` holds it, at `url`: the copies of its branches
    /// last fetched stay, as the repository they came from stands at the new
    /// url.
    fn repoint_remote(
        &self,
        seen: &super::RemoteFacts,
        url: &crate::registry::CloneUrl,
    ) -> Result<Effect, VcsError>;

    /// What one of this seam's writes left under `key`, `None` where nothing
    /// stands under it: unknown, never "nothing was done".
    fn record(&self, key: &RecordKey) -> Result<Option<OpRecord>, VcsError>;

    /// Remove what stands under `key`.
    fn release(&self, key: &RecordKey, which: super::RecordRelease) -> Result<Effect, VcsError>;

    /// What restoring each target to its starting state under its key would do,
    /// read without writing: every checkout planned before any branch, so a
    /// branch held only by a checkout the plan switches off reads as free.
    fn plan_restore(
        &self,
        targets: Vec<crate::vcs::RestoreTarget>,
    ) -> Result<crate::vcs::RestorePlan, VcsError>;

    /// Carry out `plan`: each target re-read, written only where it still
    /// holds what its line expects, under its checkout's bracket, keeping
    /// first whatever a line discards.
    fn restore(
        &self,
        plan: crate::vcs::RestorePlan,
        consent: &crate::vcs::RestoreConsent,
    ) -> Result<crate::vcs::Restored, VcsError>;

    /// Write `commit`, moving no ref: a branch takes it by
    /// [`StoreOps::move_branch`] or a bring.
    fn write_commit(&self, commit: crate::vcs::NewCommit<'_>) -> Result<CommitId, VcsError>;

    /// Compose a rewrite core made of an integration's result into the
    /// record under `key`: each `(was, now)` replaces a commit the record
    /// names as an image or as written; `now` is `None` where core dropped
    /// it, which reads as dropped and leaves `written`. `tip` becomes the
    /// result's tip. Refuses a `was` the record does not name.
    fn compose_rewrites(
        &self,
        key: &RecordKey,
        rewrites: &[(CommitId, Option<CommitId>)],
        tip: &CommitId,
    ) -> Result<Effect, VcsError>;
}

/// One working copy of a store.
pub trait CheckoutOps: Send + Sync + std::fmt::Debug {
    fn dir(&self) -> &Path;
    fn store(&self) -> &Store;
    /// Whether this is the checkout the store lives in.
    fn is_store_home(&self) -> bool;

    /// The directory where the VCS keeps this checkout's own state.
    ///
    /// Refuses [`Why::Replaced`](super::Why::Replaced) when the checkout's pointer to it no
    /// longer names the directory it named at open: core reopens.
    fn private_dir(&self) -> Result<&Path, VcsError>;

    /// The commit `spelled` names as read from this checkout, `None` where it
    /// names none.
    ///
    /// Refuses [`Why::Ambiguous`](super::Why::Ambiguous) where the spelling names
    /// different commits by different meanings, naming each.
    fn resolve(&self, spelled: &Spelled) -> Result<Option<CommitId>, VcsError>;

    /// What the checkout holds now.
    fn view(&self) -> Result<CheckoutView, VcsError>;

    /// Where HEAD stands, when the checkout is at rest: nothing stopped,
    /// interrupted, held or recorded in it. `None` otherwise, and then only
    /// [`CheckoutOps::view`] says what it holds. Reads no edits.
    fn at_rest(&self) -> Result<Option<super::On>, VcsError>;

    /// Whether the checkout is at rest and its own record of its moves says
    /// its files were brought to the commit it stands on. Reads no edits;
    /// `false` where only [`CheckoutOps::view`] can say.
    fn files_stand_at_head(&self) -> Result<bool, VcsError>;

    /// What [`CheckoutOps::bring`] would write from `seen`, writing nothing.
    /// Refuses only a state no bring could start from.
    fn plan_bring(&self, seen: &CheckoutView, to: BringTo) -> Result<BringPlan, VcsError>;

    /// What a move to `to` of the checkout `seen` shows finds in its way,
    /// writing nothing. `files` tells which files rwv generates, where the
    /// checkout is a project's; [`CheckoutOps::bring`] knows of none and refuses
    /// over what is left of them.
    fn in_the_way(
        &self,
        seen: &CheckoutView,
        to: &CommitId,
        files: Option<&ProjectFiles>,
    ) -> Result<OnTheWay, VcsError>;

    /// Carry out `plan` under the checkout's hold and kill bracket, refusing
    /// `Moved` where the checkout or its branch is not where the plan read
    /// them. With a `key`, the outcome is written under it before the call
    /// returns.
    fn bring(&self, plan: BringPlan, key: Option<&RecordKey>) -> Result<Brought, VcsError>;

    /// Commit `what` onto the tip `seen` shows, with the VCS's own commit
    /// command and its hooks.
    fn commit(
        &self,
        seen: &CheckoutView,
        what: CommitWhat,
        message: &str,
        notes: &[Annotation],
        key: Option<&RecordKey>,
    ) -> Result<Committed, VcsError>;

    /// Finish or put back the interrupted write `seen` shows, or with
    /// [`RecoverHow::Abandon`] leave the checkout as it stands.
    fn recover(&self, seen: &CheckoutView, how: RecoverHow) -> Result<Recovered, VcsError>;

    /// Keep the checkout's whole state as a restore point before a destructive verb:
    /// every file, untracked ones included and ignored ones not, and every
    /// next-commit version. `None` where nothing differs from the commit
    /// the files stand on. Writes only the restore point.
    fn keep_edits(&self, seen: &CheckoutView) -> Result<Option<(BackupWitness, Effect)>, VcsError>;

    /// Keep the texts that stand at `paths`, files rwv or a tool it runs
    /// generates, as a restore point marked as one of those, and nothing else
    /// that differs from the commit the files stand on. `None` where none of
    /// them does.
    fn keep_generated(
        &self,
        seen: &CheckoutView,
        paths: &[String],
    ) -> Result<Option<(BackupWitness, Effect)>, VcsError>;

    /// Of `paths`, those the VCS does not compare with what it records, as the
    /// checkout `seen` shows it: a restore point of its working copy would not keep
    /// them. It answers for any path, an edit or not, which a view does not
    /// list.
    fn uncompared(
        &self,
        seen: &CheckoutView,
        paths: &[String],
    ) -> Result<crate::vcs::UncomparedPaths, VcsError>;

    /// The files the VCS's ignore rules hide from the view's edits: files no
    /// commit records that the view does not list. Together the two are
    /// everything deleting the checkout would lose that its history would
    /// not give back.
    fn ignored(&self) -> Result<Vec<String>, VcsError>;

    /// The files the VCS records but is told not to compare, which differ from
    /// what it records: edits a view does not report.
    fn hidden_edits(&self) -> Result<Vec<String>, VcsError>;

    /// The conflicts the checkout records, each with its sides.
    fn conflicts(&self, seen: &CheckoutView) -> Result<Vec<Conflict>, VcsError>;

    /// `text`, a version of `path` the VCS left conflicted here, with every
    /// region in conflict taken from yours, then from incoming, as the VCS
    /// marks its regions; `None` where it holds none, or one not well formed.
    fn picks(&self, path: &str, text: &str) -> Result<Option<[String; 2]>, VcsError>;

    /// The paths restore point `name` holds and how each differs from what stands,
    /// or one version as this checkout would write it. Writes nothing.
    fn read_backup(
        &self,
        seen: &CheckoutView,
        name: &BackupName,
        read: BackupRead,
    ) -> Result<BackupReading, VcsError>;

    /// Make again the name of each restore point `seen.unanchored` lists, at the
    /// commit its stop or interrupted write recorded, where no restore point of
    /// that name stands; nothing else is written.
    fn anchor_backups(&self, seen: &CheckoutView) -> Result<(CheckoutView, Effect), VcsError>;

    /// Put back what `what` names from restore point `name`, first keeping what
    /// stands as a restore point, never writing a path changed since that keep.
    /// `Whole` of the restore point an interrupted or stopped operation took is
    /// that operation's walk-away.
    fn restore_backup(
        &self,
        seen: &CheckoutView,
        name: &BackupName,
        what: BackupRestore,
    ) -> Result<RestoredBackup, VcsError>;

    /// Take `how` into the branch the checkout `seen` shows is on, under
    /// the kill bracket. What it rewrote goes into the record under its key.
    fn integrate(
        &self,
        seen: &CheckoutView,
        how: crate::vcs::Integration,
    ) -> Result<crate::vcs::Integrated, VcsError>;

    /// Continue the stopped operation `seen` shows: the VCS's own, or a
    /// carry's stop that waits on a hold.
    fn resume(&self, seen: &CheckoutView) -> Result<crate::vcs::Resumed, VcsError>;

    /// Where the checkout reads busy by `holder`, a holder on a host this
    /// one cannot check, name this process its holder instead, so the write
    /// reads interrupted once this process ends, and read the checkout
    /// after. `None` where it no longer reads busy by `holder`.
    fn release_unreachable(
        &self,
        holder: &crate::vcs::Holder,
    ) -> Result<Option<CheckoutView>, VcsError>;

    /// Put back each of `changes`' paths to what the commit the checkout
    /// stands on records, where its working file holds exactly the bytes
    /// given and nothing else uncommitted, and read the checkout after.
    /// The caller has copied the bytes elsewhere: this never discards one
    /// the copy does not hold.
    fn discard_captured(
        &self,
        changes: &[(&Path, &[u8])],
    ) -> Result<(Vec<crate::vcs::DiscardOutcome>, CheckoutView), VcsError>;

    /// Change what the next commit records for some paths, leaving the
    /// files as they stand, and read the checkout after.
    fn stage(&self, staging: Staging<'_>) -> Result<CheckoutView, VcsError>;

    /// [`CheckoutView::reports_edits`], without reading the rest of the view.
    fn reports_edits(&self) -> Result<bool, VcsError>;

    /// Every tracked file the checkout records, with its kind, read from the
    /// record alone: no file's attributes or content are read, so the cost
    /// is the size of the record. A path mid-merge records no single content
    /// and is omitted.
    fn tracked(&self) -> Result<Vec<crate::vcs::TrackedFile>, VcsError>;

    /// The path of everything the checkout records, a path mid-merge too.
    fn recorded_paths(&self) -> Result<std::collections::BTreeSet<String>, VcsError>;

    /// The next-commit version of `path`, as text; `None` where the checkout
    /// records none for it.
    fn next_commit_version(&self, path: &str) -> Result<Option<String>, VcsError>;

    /// Replace with `placer`'s each of `only` that holds exactly what the
    /// checkout records, verify each placed path, write again (keeping first
    /// what it held) each that does not hold the record, and read the
    /// checkout after.
    fn place(
        &self,
        placer: &mut dyn crate::vcs::Placer,
        only: &[String],
    ) -> Result<(crate::vcs::Placed, CheckoutView), VcsError>;
}

/// What [`CheckoutOps::stage`] writes to the next commit's versions.
#[derive(Debug, Clone, Copy)]
pub enum Staging<'a> {
    /// The files as they stand.
    Add(&'a [&'a str]),
    /// `bytes` as `path`'s next-commit version, the file left as it stands.
    Content { path: &'a Path, bytes: &'a [u8] },
    /// The committed versions back.
    Unstage(&'a [&'a str]),
    /// No version: the next commit stops tracking them, and one already
    /// untracked stays so.
    Untrack(&'a [&'a str]),
    /// Each tracked file's version re-recorded where its content, stored as
    /// the VCS stores it, is what the record already holds: a rewrite that
    /// changed only how the file sits on disk, its line endings under an
    /// end-of-line conversion included, stops reading as an edit. No recorded
    /// content changes.
    Unchanged,
}

pub type Store = Arc<dyn StoreOps>;
pub type Checkout = Arc<dyn CheckoutOps>;

impl dyn CheckoutOps + '_ {
    /// [`CheckoutOps::resolve`], keeping the spelling to show where it differs
    /// from the id.
    pub fn resolve_spelled(
        &self,
        spelled: &Spelled,
    ) -> Result<Option<super::ResolvedRevisionId>, VcsError> {
        Ok(self
            .resolve(spelled)?
            .map(|id| super::ResolvedRevisionId::from_canonical(id, Some(spelled.to_string()))))
    }
}
