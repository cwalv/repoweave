//! A [`Vcs`] backed by an in-memory ref store, for arms a real repo cannot
//! reach.
//!
//! Two things a script of return values cannot express, and both are why this
//! exists:
//!
//! - **A window.** A caller that classifies refs and then acts on the
//!   classification has an interval between the two calls. Handing the second
//!   call a canned verdict asserts the effect and skips the cause. Here the
//!   verdict is derived from the ref store, and [`FakeVcs::before_next`] runs
//!   a caller-supplied hook inside the interval, so a test states what happened
//!   in the window and the double works out the rest.
//! - **A failure the operating system will not produce on demand.** A ref
//!   deletion that fails, a branch listing that errors: reachable through
//!   [`FakeVcs::fail_next`] and otherwise only through permission games that
//!   depend on who is running the suite.
//!
//! Only the methods some uncovered arm needed are modeled. Every other method
//! panics naming itself: a method nobody has needed yet is one whose faithful
//! fake behavior nobody has thought about, and guessing quietly is how a
//! double starts lying.

use super::*;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};

/// The trait methods [`FakeVcs`] models, and the key a script or a hook is
/// registered under.
///
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum VcsCall {
    ReadStore,
    CreateCheckout,
    CreatePlacedCheckout,
    DeleteBranch,
    Open,
}

type Hook = Box<dyn FnOnce(&FakeState) + Send>;

/// A fake [`Vcs`] over a map of `(store, ref name) -> tip`.
///
/// Dropping one with a scripted failure or hook still queued panics: a script
/// nothing consumed means the call it was written for never happened, and the
/// assertions that ran did so against a path the test did not intend.
///
/// State sits behind [`Mutex`] rather than `RefCell` because [`Vcs`] is
/// `Send + Sync`. `Mutex` is not reentrant, so no guard may be held while a
/// hook runs — see [`FakeVcs::locks_all_free`].
#[derive(Default)]
pub(crate) struct FakeState {
    branches: Mutex<BTreeMap<(PathBuf, String), ResolvedRevisionId>>,
    ancestries: Mutex<BTreeSet<(String, String)>>,
    failures: Mutex<BTreeMap<VcsCall, VecDeque<VcsError>>>,
    hooks: Mutex<BTreeMap<VcsCall, VecDeque<Hook>>>,
    log: Mutex<Vec<VcsCall>>,
}

#[derive(Default)]
pub(crate) struct FakeVcs {
    state: Arc<FakeState>,
}

impl std::ops::Deref for FakeVcs {
    type Target = FakeState;

    fn deref(&self) -> &FakeState {
        &self.state
    }
}

impl FakeVcs {
    pub(crate) fn new() -> Self {
        Self::default()
    }
}

impl FakeState {
    /// Put a ref in the store at `at`, as a birth would.
    ///
    /// Takes `&self` so a hook can call it: opening a window means writing to
    /// the store from inside a call the subject is already making.
    pub(crate) fn put_branch(&self, store: &Path, name: &RawRefName, at: ResolvedRevisionId) {
        self.branches
            .lock()
            .unwrap()
            .insert(Self::key(store, name), at);
    }

    pub(crate) fn branch_tip(&self, store: &Path, name: &RawRefName) -> Option<ResolvedRevisionId> {
        self.branches
            .lock()
            .unwrap()
            .get(&Self::key(store, name))
            .cloned()
    }

    pub(crate) fn declare_ancestor(
        &self,
        ancestor: &ResolvedRevisionId,
        descendant: &ResolvedRevisionId,
    ) {
        self.ancestries.lock().unwrap().insert((
            ancestor.id().as_str().to_owned(),
            descendant.id().as_str().to_owned(),
        ));
    }

    /// Make the next `call` return `err` instead of consulting the store.
    pub(crate) fn fail_next(&self, call: VcsCall, err: VcsError) {
        self.failures
            .lock()
            .unwrap()
            .entry(call)
            .or_default()
            .push_back(err);
    }

    /// Run `hook` immediately before the next `call`, with the store open for
    /// writing.
    pub(crate) fn before_next(
        &self,
        call: VcsCall,
        hook: impl FnOnce(&FakeState) + Send + 'static,
    ) {
        self.hooks
            .lock()
            .unwrap()
            .entry(call)
            .or_default()
            .push_back(Box::new(hook));
    }

    /// Every modeled call this double has served, in order.
    pub(crate) fn calls(&self) -> Vec<VcsCall> {
        self.log.lock().unwrap().clone()
    }

    /// True when every lock this double holds is free.
    ///
    /// A hook runs inside a call the subject is already making, and may call
    /// back into any method. `Mutex` is not reentrant, so a guard still held
    /// when the hook fires turns that re-entry into a deadlock — a hang, which
    /// no assertion can report — rather than a failure.
    fn locks_all_free(&self) -> bool {
        self.branches.try_lock().is_ok()
            && self.ancestries.try_lock().is_ok()
            && self.failures.try_lock().is_ok()
            && self.hooks.try_lock().is_ok()
            && self.log.try_lock().is_ok()
    }

    fn key(store: &Path, name: &RawRefName) -> (PathBuf, String) {
        (store.to_path_buf(), name.as_str().to_owned())
    }

    fn author_or_adopt(
        &self,
        store: &Path,
        name: &RawRefName,
        at: &ResolvedRevisionId,
    ) -> RefOrigin {
        let key = Self::key(store, name);
        let mut branches = self.branches.lock().unwrap();
        if branches.contains_key(&key) {
            return RefOrigin::Adopted;
        }
        branches.insert(key, at.clone());
        RefOrigin::Authored
    }

    fn enter(&self, call: VcsCall) -> Result<(), VcsError> {
        self.log.lock().unwrap().push(call);
        let hook = self
            .hooks
            .lock()
            .unwrap()
            .get_mut(&call)
            .and_then(VecDeque::pop_front);
        if let Some(hook) = hook {
            hook(self);
        }
        let failure = self
            .failures
            .lock()
            .unwrap()
            .get_mut(&call)
            .and_then(VecDeque::pop_front);
        match failure {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

impl Drop for FakeVcs {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        fn queued<T>(m: &Mutex<BTreeMap<VcsCall, VecDeque<T>>>) -> usize {
            m.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .values()
                .map(VecDeque::len)
                .sum()
        }
        let failures = queued(&self.failures);
        let hooks = queued(&self.hooks);
        assert_eq!(
            (failures, hooks),
            (0, 0),
            "FakeVcs dropped with {failures} scripted failure(s) and {hooks} hook(s) unconsumed \
             after serving {served:?}",
            served = self
                .log
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }
}

#[derive(Debug)]
struct FakeStore {
    id: crate::vcs::StoreId,
    at: PathBuf,
    state: Arc<FakeState>,
    history: FakeHistory,
}

impl std::fmt::Debug for FakeState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FakeState")
    }
}

impl crate::vcs::StoreOps for FakeStore {
    fn id(&self) -> &crate::vcs::StoreId {
        &self.id
    }

    fn shared_dir(&self) -> &Path {
        &self.at
    }

    fn history(&self) -> &dyn crate::vcs::History {
        &self.history
    }

    fn display_names(&self, _seen: &StoreView, _at: &[CommitId]) -> BTreeMap<CommitId, String> {
        unsupported("display_names")
    }

    fn view(&self) -> Result<StoreView, VcsError> {
        self.state.enter(VcsCall::ReadStore)?;
        let mut view = StoreView::default();
        for ((store, name), tip) in self.state.branches.lock().unwrap().iter() {
            if store == &self.at {
                view.branches.insert(
                    RawRefName::new(name.clone()),
                    crate::vcs::BranchFacts {
                        tip: tip.id().clone(),
                        takes_in_from: None,
                        takes_in_from_local: None,
                        publishes_to: None,
                    },
                );
            }
        }
        Ok(view)
    }

    fn own_hooks(&self) -> Result<Vec<String>, VcsError> {
        unsupported("own_hooks")
    }

    fn move_branch(&self, m: crate::vcs::BranchMove) -> Result<crate::vcs::Effect, VcsError> {
        let crate::vcs::BranchMove::Gone(proof) = m else {
            unsupported("move_branch to a tip")
        };
        self.state.enter(VcsCall::DeleteBranch)?;
        let subject = proof.branch_subject().expect("a branch's proof");
        let key = FakeState::key(proof.store(), subject.branch);
        let mut branches = self.state.branches.lock().unwrap();
        let expected = subject.tip.id();
        match branches.get(&key) {
            Some(tip) if tip.id() != expected => Err(VcsError::command_failed(
                vec![
                    "delete".to_owned(),
                    format!("refs/heads/{}", subject.branch),
                    expected.to_string(),
                ],
                proof.store(),
                format!(
                    "cannot lock ref 'refs/heads/{}': is at {} but expected {expected}",
                    subject.branch,
                    tip.id()
                ),
            )),
            _ => {
                branches.remove(&key);
                Ok(crate::vcs::Effect::Branch {
                    name: subject.branch.clone(),
                    from: Some(expected.clone()),
                    to: None,
                })
            }
        }
    }

    fn set_takes_in_from(
        &self,
        _branch: &RawRefName,
        _expect: Option<&Upstream>,
        _to: Option<&Upstream>,
    ) -> Result<crate::vcs::Effect, VcsError> {
        unsupported("set_takes_in_from")
    }

    fn rename_branch(
        &self,
        _from: &RawRefName,
        _to: &RawRefName,
        _expect: &crate::vcs::CommitId,
    ) -> Result<crate::vcs::Effect, VcsError> {
        unsupported("rename_branch")
    }

    fn stood_at(&self, _branch: &RawRefName) -> Result<Vec<CommitId>, VcsError> {
        unsupported("stood_at")
    }

    fn keep(
        &self,
        _source: &BackupSource,
        _tip: &crate::vcs::CommitId,
        _mark: Option<RestorePointMark>,
    ) -> Result<(crate::vcs::BackupWitness, crate::vcs::Effect), VcsError> {
        unsupported("keep")
    }

    fn name_kept_as(
        &self,
        _source: &BackupSource,
        _tip: &crate::vcs::CommitId,
        _mark: Option<RestorePointMark>,
    ) -> Result<crate::vcs::BackupName, VcsError> {
        unsupported("name_kept_as")
    }

    fn drop_backup(
        &self,
        _w: crate::vcs::BackupWitness,
        _proof: &crate::vcs::DestroyProof,
    ) -> Result<crate::vcs::Effect, VcsError> {
        unsupported("drop_backup")
    }

    fn guard_backups(
        &self,
        _names: &[crate::vcs::BackupName],
    ) -> Result<Vec<crate::vcs::BackupGuard>, VcsError> {
        unsupported("guard_backups")
    }

    fn file_savepoints(
        &self,
        _key: &SavepointKey,
        _filing: &[crate::vcs::SavepointFiling],
    ) -> Result<crate::vcs::Effect, VcsError> {
        unsupported("file_savepoints")
    }

    fn drop_savepoints(
        &self,
        _key: &SavepointKey,
        _which: crate::vcs::SavepointDrop,
    ) -> Result<crate::vcs::Effect, VcsError> {
        unsupported("drop_savepoints")
    }

    fn push(
        &self,
        _p: crate::vcs::Publish,
    ) -> Result<(crate::vcs::Pushed, crate::vcs::Effect), VcsError> {
        unsupported("push")
    }

    fn tags_with(&self, _p: &crate::vcs::Publish) -> Result<Vec<String>, VcsError> {
        unsupported("tags_with")
    }

    fn fetched_from(&self, _remote: &RemoteHandle) -> Result<crate::vcs::FetchedFrom, VcsError> {
        unsupported("fetched_from")
    }

    fn ask_remote(
        &self,
        _remote: &RemoteHandle,
        _by: Option<std::time::Instant>,
    ) -> Result<crate::vcs::RemoteRefs, VcsError> {
        unsupported("ask_remote")
    }

    fn branches_at(
        &self,
        _remote: &RemoteHandle,
        _names: Option<&[RawRefName]>,
    ) -> Result<Result<BTreeMap<RawRefName, crate::vcs::BranchAtRemote>, String>, VcsError> {
        unsupported("branches_at")
    }

    fn bring_commits(
        &self,
        _remote: &RemoteHandle,
        _ids: &[CommitId],
        _by: Option<std::time::Instant>,
    ) -> Result<(), VcsError> {
        unsupported("bring_commits")
    }

    fn fetch(
        &self,
        _claim: &crate::fetch_claim::FetchClaim,
        _only: Option<&[RemoteHandle]>,
        _tags: crate::vcs::Tags,
    ) -> Result<(crate::vcs::PruningFetch, crate::vcs::Effect), VcsError> {
        unsupported("fetch")
    }

    fn take_tags(
        &self,
        _claim: &crate::fetch_claim::FetchClaim,
        _tags: &[crate::vcs::MovedTag],
    ) -> Result<(BTreeMap<String, crate::vcs::Backup>, crate::vcs::Effect), VcsError> {
        unsupported("take_tags")
    }

    fn drop_unclaimed(
        &self,
        _unclaimed: &crate::vcs::Unclaimed,
    ) -> Result<crate::vcs::Effect, VcsError> {
        unsupported("drop_unclaimed")
    }

    fn url_remote(&self, _seen: &crate::vcs::StoreView, _url: &CloneUrl) -> UrlRemote {
        unsupported("url_remote")
    }

    fn add_remote(
        &self,
        _absent: &crate::vcs::AbsentRemote,
    ) -> Result<(RemoteHandle, crate::vcs::Effect), VcsError> {
        unsupported("add_remote")
    }

    fn repoint_remote(
        &self,
        _seen: &crate::vcs::RemoteFacts,
        _url: &crate::registry::CloneUrl,
    ) -> Result<crate::vcs::Effect, VcsError> {
        unsupported("repoint_remote")
    }

    fn record(
        &self,
        _key: &crate::vcs::RecordKey,
    ) -> Result<Option<crate::vcs::OpRecord>, VcsError> {
        unsupported("record")
    }

    fn release(
        &self,
        _key: &crate::vcs::RecordKey,
        _which: crate::vcs::RecordRelease,
    ) -> Result<crate::vcs::Effect, VcsError> {
        unsupported("release")
    }

    fn plan_restore(
        &self,
        _targets: Vec<crate::vcs::RestoreTarget>,
    ) -> Result<crate::vcs::RestorePlan, VcsError> {
        unsupported("plan_restore")
    }

    fn restore(
        &self,
        _plan: crate::vcs::RestorePlan,
        _consent: &crate::vcs::RestoreConsent,
    ) -> Result<crate::vcs::Restored, VcsError> {
        unsupported("restore")
    }

    fn write_commit(&self, _commit: crate::vcs::NewCommit<'_>) -> Result<CommitId, VcsError> {
        unsupported("write_commit")
    }

    fn compose_rewrites(
        &self,
        _key: &crate::vcs::RecordKey,
        _rewrites: &[(CommitId, Option<CommitId>)],
        _tip: &CommitId,
    ) -> Result<crate::vcs::Effect, VcsError> {
        unsupported("compose_rewrites")
    }

    fn take_from(
        &self,
        _from: &dyn crate::vcs::StoreOps,
        _tips: &[CommitId],
    ) -> Result<(), VcsError> {
        unsupported("take_from")
    }

    fn linked(&self) -> Option<&dyn crate::vcs::LinkedCheckouts> {
        Some(self)
    }

    fn nested(&self) -> Option<&dyn crate::vcs::NestedCheckouts> {
        None
    }
}

impl crate::vcs::LinkedCheckouts for FakeStore {
    fn create_checkout(
        &self,
        _dir: &Path,
        on: crate::vcs::Birth<'_>,
        files: crate::vcs::CheckoutFiles,
        _key: Option<&crate::vcs::RecordKey>,
    ) -> Result<crate::vcs::Born, VcsError> {
        let crate::vcs::Birth::OnBranch(found) = on else {
            unsupported("create_checkout detached")
        };
        self.state.enter(match files {
            crate::vcs::CheckoutFiles::Written => VcsCall::CreateCheckout,
            crate::vcs::CheckoutFiles::Placed(_) => VcsCall::CreatePlacedCheckout,
        })?;
        Ok(crate::vcs::Born {
            ref_origin: Some(self.state.author_or_adopt(
                found.store(),
                found.name(),
                found.start(),
            )),
            effect: Effect::none(),
            placed: None,
        })
    }

    fn remove_checkout(
        &self,
        _c: Checkout,
        _seen: &CheckoutView,
        _key: Option<&crate::vcs::RecordKey>,
    ) -> Result<crate::vcs::Removed, VcsError> {
        unsupported("remove_checkout")
    }

    fn keep_of_gone(&self, _dir: &Path) -> Result<(Option<crate::vcs::Backup>, Effect), VcsError> {
        unsupported("keep_of_gone")
    }

    fn repair_registrations(
        &self,
        _repair: crate::vcs::RegistrationRepair<'_>,
    ) -> Result<(crate::vcs::Repaired, Effect), VcsError> {
        unsupported("repair_registrations")
    }

    fn recover(
        &self,
        _dir: &Path,
        _how: crate::vcs::RecoverHow,
    ) -> Result<(crate::vcs::LinkedRecovered, Effect), VcsError> {
        unsupported("recover")
    }
}

fn unsupported(method: &str) -> ! {
    panic!(
        "FakeVcs models no behavior for `{method}`; add it, scoped to the arm under test, \
         rather than to the trait"
    )
}

#[derive(Debug)]
struct FakeHistory {
    ancestries: BTreeSet<(String, String)>,
}

impl crate::vcs::History for FakeHistory {
    fn relation(&self, a: &CommitId, b: &CommitId) -> Result<crate::vcs::Relation, VcsError> {
        let declared =
            |x: &CommitId, y: &CommitId| self.ancestries.contains(&(x.to_string(), y.to_string()));
        Ok(if a == b {
            crate::vcs::Relation::Same
        } else if declared(a, b) {
            crate::vcs::Relation::Behind(1)
        } else if declared(b, a) {
            crate::vcs::Relation::Ahead(1)
        } else {
            crate::vcs::Relation::Diverged {
                ahead: 1,
                behind: 1,
            }
        })
    }

    fn merge_bases(&self, _a: &CommitId, _b: &CommitId) -> Result<Vec<CommitId>, VcsError> {
        unsupported("merge_bases")
    }

    fn commits(&self, _range: &crate::vcs::Range) -> Result<Vec<crate::vcs::CommitInfo>, VcsError> {
        unsupported("commits")
    }

    fn file_in_each(
        &self,
        _at: &[crate::vcs::ContentAt<'_>],
        _path: &str,
    ) -> Result<Vec<Option<Vec<u8>>>, VcsError> {
        unsupported("file_in_each")
    }

    fn files_at(
        &self,
        _at: crate::vcs::ContentAt<'_>,
        _paths: &[&str],
    ) -> Result<Vec<Option<Vec<u8>>>, VcsError> {
        unsupported("files_at")
    }

    fn held(&self, _of: &[CommitId]) -> Result<BTreeSet<CommitId>, VcsError> {
        unsupported("held")
    }

    fn files(&self, _at: &CommitId) -> Result<Vec<CommittedFile>, VcsError> {
        unsupported("files")
    }

    fn changed_paths(&self, _from: &CommitId, _to: &CommitId) -> Result<Vec<String>, VcsError> {
        unsupported("changed_paths")
    }

    fn derived_among(
        &self,
        _paths: &[String],
        _at: &CommitId,
    ) -> Result<BTreeSet<String>, VcsError> {
        unsupported("derived_among")
    }

    fn diff(&self, _from: &CommitId, _to: &CommitId) -> Result<String, VcsError> {
        unsupported("diff")
    }

    fn merge(
        &self,
        _ours: &CommitId,
        _theirs: &CommitId,
        _derived: &crate::vcs::DerivedContentPolicy,
    ) -> Result<crate::vcs::Merged, VcsError> {
        unsupported("merge")
    }

    fn patch_equivalents(
        &self,
        _of: &[CommitId],
        _among: &crate::vcs::Range,
    ) -> Result<PatchEquivalents, VcsError> {
        unsupported("patch_equivalents")
    }
}

impl crate::vcs::WholeClones for FakeVcs {
    fn clone_at(
        &self,
        _at: &Path,
        _look: crate::vcs::Look,
        _outputs: &std::collections::BTreeSet<String>,
        _beside: &std::collections::BTreeSet<PathBuf>,
    ) -> Result<crate::vcs::AtPlace, VcsError> {
        unsupported("clone_at")
    }

    fn moving_checkout_at(
        &self,
        _at: &crate::whose::change::CheckoutAt,
        _store: &crate::whose::change::StoreAt,
        _beside: &std::collections::BTreeSet<PathBuf>,
    ) -> Result<crate::vcs::AtPlace, VcsError> {
        unsupported("moving_checkout_at")
    }

    fn store_at(&self, _at: &Path) -> Result<Option<crate::vcs::StoreSeen>, VcsError> {
        unsupported("store_at")
    }

    fn holds(&self, _at: &Path) -> Result<crate::vcs::AllInIt, VcsError> {
        unsupported("holds")
    }

    fn entry_at(
        &self,
        _at: &Path,
        _held_by: crate::vcs::HeldBy,
    ) -> Result<crate::vcs::AtPlace, VcsError> {
        unsupported("entry_at")
    }

    fn entry_still_holds(
        &self,
        _goes: crate::vcs::Goes<'_>,
        _was: &crate::vcs::AllInIt,
        _held_by: crate::vcs::HeldBy,
    ) -> Result<Still, VcsError> {
        unsupported("entry_still_holds")
    }

    fn still_holds(
        &self,
        _goes: crate::vcs::Goes<'_>,
        _was: &crate::vcs::AllInIt,
        _outputs: crate::vcs::Outputs,
    ) -> Result<Still, VcsError> {
        unsupported("still_holds")
    }

    fn links_to_write(
        &self,
        _linked: &[crate::vcs::Linked],
        _store: Option<&crate::whose::change::StoreAt>,
        _stood: &Path,
        _stands: &Path,
    ) -> Result<Vec<crate::vcs::LinkText>, VcsError> {
        unsupported("links_to_write")
    }
}

impl crate::vcs::WholeCheckouts for FakeVcs {
    fn checkout_at(
        &self,
        _at: &crate::whose::change::CheckoutAt,
        _store: &crate::whose::change::StoreAt,
        _outputs: &std::collections::BTreeSet<String>,
    ) -> Result<crate::vcs::AtCheckout, VcsError> {
        unsupported("checkout_at")
    }

    fn checkout_still_holds(
        &self,
        _goes: crate::vcs::Goes<'_>,
        _store: &crate::whose::change::StoreAt,
        _id: &str,
        _was: &crate::vcs::AllInIt,
        _outputs: crate::vcs::Outputs,
    ) -> Result<Still, VcsError> {
        unsupported("checkout_still_holds")
    }

    fn branch_on(&self, _folder: &Path) -> Result<Option<RawRefName>, VcsError> {
        unsupported("branch_on")
    }

    fn record_still_holds(
        &self,
        _store: &crate::whose::change::StoreAt,
        _id: &str,
        _was: &crate::vcs::AllInIt,
    ) -> Result<Still, VcsError> {
        unsupported("record_still_holds")
    }

    fn head_in(&self, _folder: &Path) -> Result<(Option<RawRefName>, Option<CommitId>), VcsError> {
        unsupported("head_in")
    }

    fn to_lead(
        &self,
        _store: &crate::whose::change::StoreAt,
        _id: &str,
        _folder: &Path,
    ) -> Result<Vec<crate::vcs::LinkText>, VcsError> {
        unsupported("to_lead")
    }

    fn lock_of(&self, store: &crate::whose::change::StoreAt, _id: &str) -> PathBuf {
        store.0.clone()
    }

    fn keeps(&self, _store: &crate::whose::change::StoreAt, _id: &str, _commit: &CommitId) -> bool {
        false
    }

    fn record_of(&self, _lies: &Path) -> Result<Option<PathBuf>, VcsError> {
        unsupported("record_of")
    }

    fn leads_to(&self, _folder: &Path) -> Result<Option<PathBuf>, VcsError> {
        unsupported("leads_to")
    }

    fn recorded_at(
        &self,
        _store: &crate::whose::change::StoreAt,
        _id: &str,
    ) -> Result<Option<PathBuf>, VcsError> {
        unsupported("recorded_at")
    }

    fn blank_in(&self, _store: &crate::whose::change::StoreAt) -> Result<Vec<PathBuf>, VcsError> {
        unsupported("blank_in")
    }

    fn waiting_in(
        &self,
        _store: &crate::whose::change::StoreAt,
    ) -> Result<Vec<(PathBuf, PathBuf)>, VcsError> {
        unsupported("waiting_in")
    }
}

impl crate::vcs::Untouched for FakeVcs {
    fn stands(
        &self,
        _at: &crate::whose::change::CheckoutAt,
    ) -> Result<crate::whose::facts::Stands, VcsError> {
        unsupported("stands")
    }

    fn checkout_state(
        &self,
        _at: &crate::whose::change::CheckoutAt,
        _store: Option<&crate::whose::change::StoreAt>,
    ) -> Result<
        (
            crate::whose::facts::CheckoutState,
            Option<crate::op_state::OpId>,
        ),
        VcsError,
    > {
        unsupported("checkout_state")
    }

    fn every_difference(
        &self,
        _at: &crate::whose::change::CheckoutAt,
        _files_at: Option<&CommitId>,
    ) -> Result<BTreeMap<crate::tree_path::TreePath, crate::whose::facts::PathTexts>, VcsError>
    {
        unsupported("every_difference")
    }

    fn move_writes(
        &self,
        _at: &crate::whose::change::CheckoutAt,
        _from: &CommitId,
        _to: &CommitId,
    ) -> Result<crate::whose::facts::Writes, VcsError> {
        unsupported("move_writes")
    }

    fn standing(
        &self,
        _at: &crate::whose::change::CheckoutAt,
        _writes: &crate::whose::facts::Writes,
    ) -> Result<BTreeMap<crate::tree_path::TreePath, crate::whose::facts::Standing>, VcsError> {
        unsupported("standing")
    }

    fn differences_at(
        &self,
        _at: &crate::whose::change::CheckoutAt,
        _files_at: &CommitId,
        _paths: &std::collections::BTreeSet<crate::tree_path::TreePath>,
    ) -> Result<BTreeMap<crate::tree_path::TreePath, crate::whose::facts::PathTexts>, VcsError>
    {
        unsupported("differences_at")
    }

    fn recorded_of_each(
        &self,
        _at: &crate::whose::change::CheckoutAt,
        _paths: &[&str],
        _files_at: Option<&CommitId>,
    ) -> Result<Vec<crate::vcs::Recorded>, VcsError> {
        unsupported("recorded_of_each")
    }

    fn store_holds(
        &self,
        _store: &crate::whose::change::StoreAt,
    ) -> Result<crate::vcs::StoreHolds, VcsError> {
        unsupported("store_holds")
    }

    fn branches_held(
        &self,
        _store: &crate::whose::change::StoreAt,
    ) -> Result<crate::vcs::BranchesHeld, VcsError> {
        unsupported("branches_held")
    }

    fn repositories_inside(
        &self,
        _folder: &crate::whose::facts::Folder,
        _itself_too: bool,
    ) -> Result<crate::whose::facts::RepositoriesInside, VcsError> {
        unsupported("repositories_inside")
    }

    fn work_in(&self, _store: &crate::whose::change::StoreAt) -> crate::whose::facts::WorkInside {
        crate::whose::facts::WorkInside::Possible
    }

    fn logged(&self, _store: &crate::whose::change::StoreAt) -> Result<Vec<CommitId>, VcsError> {
        unsupported("logged")
    }

    fn made_from(&self, _store: &crate::whose::change::StoreAt) -> crate::vcs::MadeFrom {
        crate::vcs::MadeFrom::default()
    }

    fn record_holds(
        &self,
        _at: &crate::whose::change::CheckoutAt,
        _store: &crate::whose::change::StoreAt,
    ) -> Result<Option<crate::vcs::RecordHolds>, VcsError> {
        unsupported("record_holds")
    }

    fn own_in_store(
        &self,
        _store: &crate::whose::change::StoreAt,
    ) -> Result<crate::whose::facts::OwnInStore, VcsError> {
        unsupported("own_in_store")
    }

    fn borrows_from(
        &self,
        _at: &crate::whose::change::CheckoutAt,
        _lender: &crate::whose::change::StoreAt,
    ) -> Result<bool, VcsError> {
        unsupported("borrows_from")
    }

    fn branch_moved(
        &self,
        _at: &crate::whose::change::CheckoutAt,
    ) -> Result<crate::whose::facts::BranchMoved, VcsError> {
        unsupported("branch_moved")
    }

    fn submodule_recorded(
        &self,
        _at: &crate::whose::change::CheckoutAt,
        _path: &str,
    ) -> Result<Vec<CommitId>, VcsError> {
        unsupported("submodule_recorded")
    }

    fn texts_at(
        &self,
        _store: &crate::whose::change::StoreAt,
        _commits: &[CommitId],
        _path: &str,
    ) -> Result<Vec<Option<Vec<u8>>>, VcsError> {
        unsupported("texts_at")
    }

    fn who_set(
        &self,
        _at: &crate::whose::change::CheckoutAt,
        _commit: &CommitId,
        _path: &str,
        _key: &str,
        _is_it: &dyn Fn(&[u8]) -> bool,
    ) -> Result<crate::vcs::SetBy, VcsError> {
        unsupported("who_set")
    }

    fn recorded_under(
        &self,
        _at: &crate::whose::change::CheckoutAt,
        _commit: &CommitId,
        _key: &str,
    ) -> Result<crate::vcs::SetBy, VcsError> {
        unsupported("recorded_under")
    }

    fn held(
        &self,
        _store: &crate::whose::change::StoreAt,
        _ids: &[CommitId],
    ) -> Result<Vec<CommitId>, VcsError> {
        unsupported("held")
    }
}

impl Vcs for FakeVcs {
    fn identity(&self) -> &crate::vcs::Identity {
        static IDENTITY: std::sync::OnceLock<crate::vcs::Identity> = std::sync::OnceLock::new();
        IDENTITY.get_or_init(|| crate::vcs::Identity {
            name: "fake",
            minimum_release: "0".to_owned(),
            readiness: crate::vcs::ToolReadiness::Ready,
            updates_replace_files: false,
        })
    }

    /// No path this double is given is a checkout of a store: its refs live
    /// in a map keyed by the path a caller hands it, not in a store two paths
    /// could share, which is what keeps a branch keyed to the path under test.
    fn open(&self, dir: &Path) -> Result<crate::vcs::Checkout, VcsError> {
        self.enter(VcsCall::Open)?;
        Err(VcsError::not_a_checkout(dir.to_path_buf()))
    }

    fn mend_marked_bare(&self, _dir: &Path) -> Result<(), VcsError> {
        unsupported("mend_marked_bare")
    }

    /// Every path is a store, holding the branches put under it; its history
    /// knows only the ancestries declared so far.
    fn open_store(&self, at: &Path) -> Result<crate::vcs::Store, VcsError> {
        Ok(Arc::new(FakeStore {
            id: crate::vcs::StoreId::Spelling(crate::path_spelling::CanonicalPath::of(at)),
            at: at.to_path_buf(),
            state: Arc::clone(&self.state),
            history: FakeHistory {
                ancestries: self.ancestries.lock().unwrap().clone(),
            },
        }))
    }

    fn project_store(&self) -> Option<&dyn crate::vcs::ProjectStore> {
        None
    }

    fn untouched(&self) -> &dyn crate::vcs::Untouched {
        self
    }

    fn init_repo(&self, _dest: &Path) -> Result<(), VcsError> {
        unsupported("init_repo")
    }

    fn init_bare_repo(&self, _dest: &Path) -> Result<(), VcsError> {
        unsupported("init_bare_repo")
    }

    fn clone_repo(
        &self,
        _url: &CloneUrl,
        _dest: &Path,
        _checkout: crate::vcs::CloneCheckout,
    ) -> Result<RemoteHandle, VcsError> {
        unsupported("clone_repo")
    }

    fn checks_out_aside(
        &self,
        _dest: &Path,
        _branch: &RawRefName,
        _at: &crate::vcs::ResolvedRevisionId,
    ) -> Result<(), VcsError> {
        unsupported("checks_out_aside")
    }

    fn has_commit_identity(&self, _at: crate::vcs::CommitIn<'_>) -> Result<bool, VcsError> {
        unsupported("has_commit_identity")
    }

    fn advice(&self, _action: &crate::vcs::Action) -> Option<crate::vcs::Spelling> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rev(hex: char) -> ResolvedRevisionId {
        ResolvedRevisionId::from_canonical(
            crate::vcs::CommitId::parse(&hex.to_string().repeat(40)).unwrap(),
            None,
        )
    }

    #[test]
    fn a_hook_fires_between_the_two_calls_it_was_registered_between() {
        let fake = FakeVcs::new();
        let store = Path::new("/store");
        let name = RawRefName::new("p--w");

        fake.before_next(VcsCall::CreateCheckout, {
            let name = name.clone();
            move |vcs| vcs.put_branch(Path::new("/store"), &name, rev('a'))
        });

        assert_eq!(
            crate::views::Views::new()
                .store(&fake, store)
                .unwrap()
                .resolved_tip(&name),
            None
        );
        assert_eq!(
            crate::vcs::create_on(
                &fake,
                &crate::views::Views::new(),
                &FoundBranch::named(store.to_path_buf(), name.as_str(), rev('b')),
                Path::new("/dest"),
                crate::vcs::CheckoutFiles::Written,
                None,
            )
            .unwrap(),
            RefOrigin::Adopted
        );
        assert_eq!(fake.branch_tip(store, &name).unwrap(), rev('a'));
    }

    #[test]
    fn an_unscripted_materialize_authors_the_ref_at_its_start_point() {
        let fake = FakeVcs::new();
        let store = Path::new("/store");
        let name = RawRefName::new("p--w");

        assert_eq!(
            crate::vcs::create_on(
                &fake,
                &crate::views::Views::new(),
                &FoundBranch::named(store.to_path_buf(), name.as_str(), rev('b')),
                Path::new("/dest"),
                crate::vcs::CheckoutFiles::Written,
                None,
            )
            .unwrap(),
            RefOrigin::Authored
        );
        assert_eq!(fake.branch_tip(store, &name).unwrap(), rev('b'));
        assert_eq!(fake.calls(), vec![VcsCall::CreateCheckout]);
    }

    #[test]
    fn a_scripted_failure_is_returned_once_and_not_again() {
        let fake = FakeVcs::new();
        let store = Path::new("/store");
        fake.fail_next(
            VcsCall::ReadStore,
            VcsError::not_a_checkout(store.to_path_buf()),
        );

        assert!(crate::views::Views::new().store(&fake, store).is_err());
        assert!(crate::views::Views::new().store(&fake, store).is_ok());
    }

    #[test]
    #[should_panic(expected = "unconsumed")]
    fn dropping_with_a_scripted_failure_nothing_consumed_is_a_test_bug() {
        let fake = FakeVcs::new();
        fake.fail_next(
            VcsCall::DeleteBranch,
            VcsError::not_a_checkout(PathBuf::from("/store")),
        );
    }

    #[test]
    #[should_panic(expected = "unconsumed")]
    fn dropping_with_a_hook_nothing_ran_is_a_test_bug() {
        let fake = FakeVcs::new();
        fake.before_next(VcsCall::DeleteBranch, |_| {});
    }

    #[test]
    #[should_panic(expected = "`init_repo`")]
    fn an_unmodeled_method_names_itself() {
        let _ = FakeVcs::new().init_repo(Path::new("/store"));
    }

    /// The re-entrant call is what the hazard is about; the assertion before it
    /// is what keeps a regression reportable. Held guards make the call hang,
    /// and a hung suite prints nothing, so the cheap check has to run first.
    #[test]
    fn a_hook_can_re_enter_a_call_that_takes_the_locks_it_was_dispatched_from() {
        let fake = FakeVcs::new();
        let store = Path::new("/store");
        let name = RawRefName::new("p--w");

        fake.before_next(VcsCall::CreateCheckout, {
            let name = name.clone();
            move |vcs| {
                assert!(
                    vcs.locks_all_free(),
                    "a lock was held while the hook ran; re-entry deadlocks instead of failing"
                );
                vcs.put_branch(Path::new("/store"), &name, rev('a'));
                vcs.enter(VcsCall::ReadStore).unwrap();
                assert_eq!(vcs.branch_tip(Path::new("/store"), &name), Some(rev('a')));
            }
        });

        assert_eq!(
            crate::vcs::create_on(
                &fake,
                &crate::views::Views::new(),
                &FoundBranch::named(store.to_path_buf(), name.as_str(), rev('b')),
                Path::new("/dest"),
                crate::vcs::CheckoutFiles::Written,
                None,
            )
            .unwrap(),
            RefOrigin::Adopted
        );
        assert_eq!(
            fake.calls(),
            vec![VcsCall::CreateCheckout, VcsCall::ReadStore]
        );
    }

    #[test]
    fn a_poisoned_lock_does_not_turn_a_clean_drop_into_a_panic() {
        let fake = FakeVcs::new();

        let poisoner = std::thread::scope(|s| {
            s.spawn(|| {
                let _held = fake.failures.lock().unwrap();
                panic!("poisoning a queue that a clean drop still has to read");
            })
            .join()
        });

        assert!(poisoner.is_err());
    }

    /// No production code consumes the supertrait yet, so removing it from
    /// [`Vcs`] compiles clean and every other test stays green. Until the
    /// verbs thread a handle into `run_in_parallel`, this is the only thing
    /// holding it.
    #[test]
    fn the_seam_and_the_double_both_cross_threads() {
        fn require<T: Send + Sync + ?Sized>() {}
        require::<dyn Vcs>();
        require::<dyn crate::vcs::NestedCheckouts>();
        require::<FakeVcs>();
    }

    fn found(name: &str, at: ResolvedRevisionId) -> FoundBranch {
        FoundBranch::named(PathBuf::from("/store"), name, at)
    }

    #[test]
    fn an_unpopulated_create_authors_and_adopts_as_a_populated_one_does() {
        for unpopulated in [false, true] {
            let fake = FakeVcs::new();
            let create = |r: &FoundBranch, dest: &str| {
                let dest = Path::new(dest);
                if unpopulated {
                    crate::vcs::create_on(
                        &fake,
                        &crate::views::Views::new(),
                        r,
                        dest,
                        crate::vcs::CheckoutFiles::Placed(&mut PlacesNothing),
                        None,
                    )
                } else {
                    crate::vcs::create_on(
                        &fake,
                        &crate::views::Views::new(),
                        r,
                        dest,
                        crate::vcs::CheckoutFiles::Written,
                        None,
                    )
                }
            };

            assert_eq!(
                create(&found("p--w", rev('b')), "/one").unwrap(),
                RefOrigin::Authored
            );
            assert_eq!(
                create(&found("p--w", rev('c')), "/two").unwrap(),
                RefOrigin::Adopted
            );
            assert_eq!(
                fake.branch_tip(Path::new("/store"), &RawRefName::new("p--w")),
                Some(rev('b')),
                "adopting moved the ref"
            );

            let served = if unpopulated {
                VcsCall::CreatePlacedCheckout
            } else {
                VcsCall::CreateCheckout
            };
            assert_eq!(fake.calls(), vec![served, served]);
        }
    }

    #[test]
    fn a_failed_unpopulated_create_authors_nothing() {
        let fake = FakeVcs::new();
        fake.fail_next(
            VcsCall::CreatePlacedCheckout,
            VcsError::not_a_checkout(PathBuf::from("/store")),
        );

        let created = crate::vcs::create_on(
            &fake,
            &crate::views::Views::new(),
            &found("p--w", rev('b')),
            Path::new("/one"),
            crate::vcs::CheckoutFiles::Placed(&mut PlacesNothing),
            None,
        );

        assert!(created.is_err());
        assert_eq!(
            fake.branch_tip(Path::new("/store"), &RawRefName::new("p--w")),
            None
        );
    }

    struct PlacesNothing;

    impl crate::vcs::Placer for PlacesNothing {
        fn plan(
            &mut self,
            _dest: &Path,
            _wanted: &[&ShareableFile],
            _placing: crate::vcs::Placing,
            _holding: &crate::vcs::Holding<'_>,
        ) {
        }

        fn place(&mut self, _dest: &Path, _path: &str, _placing: crate::vcs::Placing) -> bool {
            false
        }
    }
}
