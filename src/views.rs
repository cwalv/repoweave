//! What one verb has read of the stores and checkouts it acts on: one
//! [`StoreView`] per store and one [`CheckoutView`] per checkout, each read
//! the first time the verb asks and kept from then on. A write the verb makes
//! through these views hands back the effect and the checkout's view after
//! it, and those replace what is held; nothing is read again behind the
//! verb's back.
//!
//! A verb that waits (a claim, a lease, a hold) starts a new `Views` after
//! the wait, since another process may have acted meanwhile.

use crate::alignment::Departure;
use crate::path_spelling::CanonicalPath;
use crate::vcs::{
    Annotation, BackupSource, BackupWitness, BringPlan, BringTo, Brought, Checkout, CheckoutView,
    CommitId, CommitInfo, CommitSummary, CommitWhat, Committed, Effect, FoundBranch, HeldAlone,
    Integrated, Integration, ListedBackup, Now, On, OpRecord, Operation, Range, RawRefName,
    RecordKey, RecoverHow, Recovered, RemoteTracking, ResolvedRevisionId, RestoreConsent,
    RestorePlan, RestorePointMark, RestoreWhat, Restored, Resumed, Store, StoreId, StoreView, Vcs,
    VcsError,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Default)]
pub struct Views {
    held: Mutex<Held>,
    /// The operation these views run a step of, once it has begun or been
    /// taken up again; a verb outside any operation has none.
    op: Mutex<Option<crate::op_state::OpId>>,
}

#[derive(Default, Clone)]
struct Held {
    checkouts: HashMap<CanonicalPath, HeldCheckout>,
    stores: HashMap<StoreId, HeldStore>,
    store_of: HashMap<CanonicalPath, StoreId>,
}

#[derive(Clone)]
struct HeldCheckout {
    handle: Checkout,
    seen: Seen,
}

#[derive(Clone)]
enum Seen {
    /// Opened, not yet read.
    Unread,
    /// Opened and found at rest: HEAD is known and the rest is not read.
    AtRest(crate::vcs::On),
    Read(Arc<CheckoutView>),
    /// Core wrote the file at this path in the checkout and has not
    /// committed or re-read it: no view of its edits stands.
    Written(String),
}

#[derive(Clone)]
struct HeldStore {
    handle: Store,
    seen: Arc<StoreView>,
    records: HashMap<RecordKey, Option<OpRecord>>,
}

impl HeldStore {
    /// Take in a write's effect: a record it wrote is read again when next
    /// asked.
    fn apply(&mut self, effect: &Effect) {
        Arc::make_mut(&mut self.seen).apply(effect);
        let mut written = Vec::new();
        records_written(effect, &mut written);
        for key in written {
            self.records.remove(key);
        }
    }
}

impl Views {
    pub fn new() -> Self {
        Self::default()
    }

    /// Views of its own for work that runs beside other work, since calls on one
    /// `Views` wait for each other. They hold what these have read so far; what is read
    /// or written through either from then on is not in the other.
    pub(crate) fn beside(&self) -> Self {
        let op = self.op.lock().unwrap_or_else(|e| e.into_inner()).clone();
        Self {
            held: Mutex::new(self.lock().clone()),
            op: Mutex::new(op),
        }
    }

    /// Read the stores of the checkouts at `dirs` side by side, each that isn't held
    /// yet. What can't be read is an error of whoever asks for it.
    pub(crate) fn read_ahead(&self, dirs: &[(Box<dyn Vcs>, PathBuf)]) {
        let jobs = crate::parallel::resolve_jobs(None);
        let read = crate::parallel::run_in_parallel(dirs, jobs, |_, (vcs, dir)| {
            let views = self.beside();
            if views.handle(vcs.as_ref(), dir).is_ok() {
                let _ = views.store(vcs.as_ref(), dir);
            }
            views.held.into_inner().unwrap_or_else(|e| e.into_inner())
        });
        let mut held = self.lock();
        for read in read {
            for (at, checkout) in read.checkouts {
                held.checkouts.entry(at).or_insert(checkout);
            }
            for (id, store) in read.stores {
                held.stores.entry(id).or_insert(store);
            }
            held.store_of.extend(read.store_of);
        }
    }

    /// From here on the views run steps of the operation `op`, whose writes
    /// carry its key.
    pub fn enter_operation(&self, op: crate::op_state::OpId) {
        *self.op.lock().unwrap_or_else(|e| e.into_inner()) = Some(op);
    }

    /// The operation's record is gone: what these views write from here on
    /// is no step of it.
    pub fn leave_operation(&self) {
        *self.op.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// The key the running operation writes the checkout at `dir` under;
    /// `None` outside any operation, whatever records stand nearby.
    pub fn step_key(&self, dir: &Path) -> Option<RecordKey> {
        self.op
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|op| crate::vcs::op_step_key(op, dir))
    }

    /// The checkout at `dir`, opened the first time it is asked for.
    pub fn handle(&self, vcs: &dyn Vcs, dir: &Path) -> Result<Checkout, VcsError> {
        let mut held = self.lock();
        Ok(held.checkout(vcs, dir)?.handle.clone())
    }

    /// Whether `dir` is a checkout: known without reading anything where a
    /// store this verb holds lives in it.
    pub fn is_checkout(&self, vcs: &dyn Vcs, dir: &Path) -> bool {
        let homes_a_held_store = self.lock().home_at(&CanonicalPath::of(dir)).is_some();
        homes_a_held_store || self.handle(vcs, dir).is_ok()
    }

    /// The checkout at `dir` as this verb read it, or as its own last write
    /// there left it.
    pub fn checkout(&self, vcs: &dyn Vcs, dir: &Path) -> Result<Arc<CheckoutView>, VcsError> {
        let mut held = self.lock();
        let checkout = held.checkout(vcs, dir)?;
        if let Seen::Unread | Seen::AtRest(_) = checkout.seen {
            checkout.seen = Seen::Read(Arc::new(checkout.handle.view()?));
        }
        match &checkout.seen {
            Seen::Read(view) => Ok(view.clone()),
            Seen::Unread | Seen::AtRest(_) => unreachable!("read above"),
            Seen::Written(path) => Err(VcsError::unreadable(
                dir.to_path_buf(),
                format!(
                    "rwv wrote {path} here and has not committed it, so no view of the \
                     checkout's edits stands until it does"
                ),
            )),
        }
    }

    /// Whether the VCS reports an edit in the checkout at `dir`: what
    /// [`CheckoutView::reports_edits`] answers, read alone where this verb
    /// does not hold the view.
    pub fn reports_edits(&self, vcs: &dyn Vcs, dir: &Path) -> Result<bool, VcsError> {
        let mut held = self.lock();
        let checkout = held.checkout(vcs, dir)?;
        match &checkout.seen {
            Seen::Read(view) => Ok(view.reports_edits()),
            Seen::Unread | Seen::AtRest(_) | Seen::Written(_) => checkout.handle.reports_edits(),
        }
    }

    /// Where HEAD stands in the checkout at `dir` where it is at rest, read
    /// without its edits; `None` where it is not, or where this verb already
    /// holds the whole view.
    pub fn at_rest(&self, vcs: &dyn Vcs, dir: &Path) -> Result<Option<On>, VcsError> {
        let mut held = self.lock();
        let checkout = held.checkout(vcs, dir)?;
        match &checkout.seen {
            Seen::AtRest(on) => Ok(Some(on.clone())),
            Seen::Unread => {
                let on = checkout.handle.at_rest()?;
                if let Some(on) = &on {
                    checkout.seen = Seen::AtRest(on.clone());
                }
                Ok(on)
            }
            Seen::Read(_) | Seen::Written(_) => Ok(None),
        }
    }

    /// Whether the checkout at `dir` is at rest with its files brought to
    /// the commit it stands on, as its own record says, read without its
    /// edits. `false` leaves the question to the whole view.
    pub fn files_stand_at_head(&self, vcs: &dyn Vcs, dir: &Path) -> bool {
        if self.at_rest(vcs, dir).ok().flatten().is_none() {
            return false;
        }
        self.handle(vcs, dir)
            .and_then(|handle| handle.files_stand_at_head())
            .unwrap_or(false)
    }

    /// The commit the checkout at `dir` stands on.
    pub fn head(&self, vcs: &dyn Vcs, dir: &Path) -> Result<ResolvedRevisionId, VcsError> {
        match self.at_rest(vcs, dir)? {
            Some(on) => on.head(dir),
            None => self.checkout(vcs, dir)?.head(dir),
        }
    }

    /// [`Views::head`], carrying the name display text shows for it where
    /// its store has one. For printing only: a name can move, the id cannot.
    pub fn named_head(&self, vcs: &dyn Vcs, dir: &Path) -> Result<ResolvedRevisionId, VcsError> {
        let head = self.head(vcs, dir)?;
        let seen = self.store(vcs, dir)?;
        let name = self
            .handle(vcs, dir)?
            .store()
            .display_names(&seen, std::slice::from_ref(head.id()))
            .remove(head.id());
        Ok(ResolvedRevisionId::from_canonical(head.id().clone(), name))
    }

    /// What the checkout at `dir` stands on.
    pub fn on(&self, vcs: &dyn Vcs, dir: &Path) -> Result<On, VcsError> {
        match self.at_rest(vcs, dir)? {
            Some(on) => Ok(on),
            None => Ok(self.checkout(vcs, dir)?.on.clone()),
        }
    }

    /// Of `paths`, those the VCS does not compare with what the checkout at
    /// `dir` records, asked against the view held.
    pub fn uncompared(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        paths: &[String],
    ) -> Result<crate::vcs::UncomparedPaths, VcsError> {
        let handle = self.handle(vcs, dir)?;
        handle.uncompared(&*self.checkout(vcs, dir)?, paths)
    }

    /// The store at `dir`, a checkout of it or its home, as this verb read
    /// it with every effect of its own writes applied.
    pub fn store(&self, vcs: &dyn Vcs, dir: &Path) -> Result<Arc<StoreView>, VcsError> {
        let mut held = self.lock();
        Ok(held.store(vcs, dir)?.seen.clone())
    }

    /// The store at `dir` where this verb already holds it; reads nothing.
    pub fn store_if_held(&self, dir: &Path) -> Option<Arc<StoreView>> {
        let held = self.lock();
        let id = held.store_of.get(&CanonicalPath::of(dir))?;
        Some(held.stores.get(id)?.seen.clone())
    }

    /// [`crate::vcs::stray_commits`] in the store `dir` belongs to.
    pub fn stray_commits(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        tip: &CommitId,
        leaving: Option<&RawRefName>,
        onto: Option<&CommitId>,
    ) -> Result<Vec<CommitSummary>, VcsError> {
        let (store, view) = self.store_and_view(vcs, dir)?;
        crate::vcs::stray_commits(&store, &view, tip, leaving, onto)
    }

    /// [`crate::vcs::reached_by_no_branch`] in the store `dir` belongs to.
    pub fn reached_by_no_branch(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        tip: &CommitId,
        remote_tracking: RemoteTracking,
    ) -> Result<Vec<CommitSummary>, VcsError> {
        let (store, view) = self.store_and_view(vcs, dir)?;
        crate::vcs::reached_by_no_branch(&store, &view, tip, remote_tracking)
    }

    /// Keep what the checkout at `dir`'s detached HEAD holds as a restore point when
    /// no branch reaches it, from the views held; `None` when HEAD is
    /// attached or a branch holds its commits.
    pub fn keep_unpreserved_head(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
    ) -> Result<Option<crate::vcs::BackupWitness>, VcsError> {
        let crate::vcs::On::Detached { at } = self.checkout(vcs, dir)?.on.clone() else {
            return Ok(None);
        };
        if self
            .reached_by_no_branch(vcs, dir, &at, RemoteTracking::Counted)?
            .is_empty()
        {
            return Ok(None);
        }
        self.store_write(vcs, dir, |store, _| {
            store
                .keep(&crate::vcs::BackupSource::DetachedHead, &at, None)
                .map(|(kept, effect)| (Some(kept), effect))
        })
    }

    /// [`crate::vcs::unpushed_on`] in the store `dir` belongs to.
    pub fn unpushed_on(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        branch: &RawRefName,
    ) -> Result<Vec<CommitSummary>, VcsError> {
        let (store, view) = self.store_and_view(vcs, dir)?;
        crate::vcs::unpushed_on(&store, &view, branch)
    }

    /// The commits `tip` reaches that `branch` never held, newest first: none
    /// where `branch` ever stood at `tip` or above it, by its log here and the
    /// restore points of its rebases. No other restore point is a witness: an
    /// unmarked one may hold what only a remote's branch stood at, and abort's
    /// holds what an operation put there and abort took back.
    pub fn never_held_by(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        branch: &RawRefName,
        tip: &CommitId,
    ) -> Result<Vec<CommitInfo>, VcsError> {
        let (store, view) = self.store_and_view(vcs, dir)?;
        let of_branch = BackupSource::Branch(branch.clone());
        let mut held = store.stood_at(branch)?;
        held.extend(view.branches.get(branch).map(|facts| facts.tip.clone()));
        held.extend(
            view.kept
                .backups
                .iter()
                .filter(|kept| kept.source == of_branch)
                .filter(|kept| kept.mark == Some(RestorePointMark::Rebased))
                .map(|kept| kept.tip.id().clone()),
        );
        store.history().commits(&Range {
            to: vec![tip.clone()],
            excluding: held,
            ..Range::default()
        })
    }

    /// [`crate::vcs::unpushed_on_each`] in the store `dir` belongs to.
    pub fn unpushed_on_each(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        branches: &[RawRefName],
    ) -> Result<Vec<Vec<CommitSummary>>, VcsError> {
        let (store, view) = self.store_and_view(vcs, dir)?;
        crate::vcs::unpushed_on_each(&store, &view, branches)
    }

    /// [`crate::vcs::held_by_no_remote`] in the store `dir` belongs to.
    pub fn held_by_no_remote(&self, vcs: &dyn Vcs, dir: &Path) -> Result<Vec<HeldAlone>, VcsError> {
        let (store, view) = self.store_and_view(vcs, dir)?;
        crate::vcs::held_by_no_remote(&store, &view)
    }

    /// Every restore point the store of `dir` holds, with the commits each keeps that
    /// no branch reaches.
    pub fn listed_backups(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        remote_tracking: RemoteTracking,
    ) -> Result<Vec<ListedBackup>, VcsError> {
        let (store, view) = self.store_and_view(vcs, dir)?;
        crate::vcs::listed_backups(&store, &view, remote_tracking)
    }

    fn store_and_view(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
    ) -> Result<(Store, Arc<StoreView>), VcsError> {
        let mut held = self.lock();
        let store = held.store(vcs, dir)?;
        Ok((store.handle.clone(), store.seen.clone()))
    }

    /// The store handle `dir` belongs to.
    pub fn store_handle(&self, vcs: &dyn Vcs, dir: &Path) -> Result<Store, VcsError> {
        let mut held = self.lock();
        Ok(held.store(vcs, dir)?.handle.clone())
    }

    /// Apply the effect of a write to the store `dir` belongs to, where it
    /// is held; one not yet read reads with the write in it.
    pub fn applied(&self, vcs: &dyn Vcs, dir: &Path, effect: &Effect) -> Result<(), VcsError> {
        let mut held = self.lock();
        let key = CanonicalPath::of(dir);
        let id = match held.store_of.get(&key) {
            Some(id) => id.clone(),
            None => {
                let handle = match held.checkouts.get(&key) {
                    Some(checkout) => checkout.handle.store().clone(),
                    None => vcs.open_store(dir)?,
                };
                let id = handle.id().clone();
                if !held.stores.contains_key(&id) {
                    return Ok(());
                }
                held.store_of.insert(key, id.clone());
                id
            }
        };
        if let Some(store) = held.stores.get_mut(&id) {
            store.apply(effect);
        }
        let mut moved = Vec::new();
        branches_moved(effect, &mut moved);
        for checkout in held.checkouts.values_mut() {
            let on = match &checkout.seen {
                Seen::Read(view) => &view.on,
                Seen::AtRest(on) => on,
                _ => continue,
            };
            let stale = match on {
                crate::vcs::On::Branch { name, tip } => moved
                    .iter()
                    .any(|(branch, to)| *branch == name && tip.as_ref() != *to),
                crate::vcs::On::Detached { .. } => false,
            };
            if stale && checkout.handle.store().id() == &id {
                checkout.seen = Seen::Unread;
            }
        }
        Ok(())
    }

    /// Run a write of the store `dir` belongs to against the view held, and
    /// apply its effect.
    pub fn store_write<T>(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        write: impl FnOnce(&Store, &StoreView) -> Result<(T, Effect), VcsError>,
    ) -> Result<T, VcsError> {
        let handle = self.store_handle(vcs, dir)?;
        let seen = self.store(vcs, dir)?;
        let (out, effect) = match write(&handle, &seen) {
            Ok(written) => written,
            Err(e) => {
                match &e {
                    VcsError::Refused { refusal, .. } if refusal.effect.is_some() => {
                        self.applied(vcs, dir, refusal.effect.as_ref().expect("matched"))?;
                    }
                    _ => self.forget(dir),
                }
                return Err(e);
            }
        };
        self.applied(vcs, dir, &effect)?;
        Ok(out)
    }

    /// Run `write` on the linked checkouts of the store `store` belongs to
    /// and apply its effect; a failed write leaves nothing held of the store.
    pub fn linked<T>(
        &self,
        vcs: &dyn Vcs,
        store: &Path,
        write: impl FnOnce(&dyn crate::vcs::LinkedCheckouts) -> Result<(T, Effect), VcsError>,
    ) -> Result<T, VcsError> {
        match vcs.linked_in(store, write) {
            Ok((out, effect)) => {
                self.applied(vcs, store, &effect)?;
                Ok(out)
            }
            Err(e) => {
                self.forget(store);
                Err(e)
            }
        }
    }

    /// [`Views::linked`] for a write that makes the checkout at `dest`: a
    /// failed one leaves nothing held of `dest` either.
    pub fn linked_creating<T>(
        &self,
        vcs: &dyn Vcs,
        store: &Path,
        dest: &Path,
        write: impl FnOnce(&dyn crate::vcs::LinkedCheckouts) -> Result<(T, Effect), VcsError>,
    ) -> Result<T, VcsError> {
        let made = self.linked(vcs, store, write);
        if made.is_err() {
            self.forget_checkout(dest);
        }
        made
    }

    /// Repair the record of one checkout in the store `store` belongs to,
    /// taking the store's checkouts after; a checkout the repair relinked is
    /// opened again when next asked.
    pub fn repair_registrations(
        &self,
        vcs: &dyn Vcs,
        store: &Path,
        repair: crate::vcs::RegistrationRepair<'_>,
    ) -> Result<crate::vcs::Repaired, VcsError> {
        let repaired = self.linked(vcs, store, |linked| linked.repair_registrations(repair))?;
        if let crate::vcs::RegistrationRepair::Reattach { checkout }
        | crate::vcs::RegistrationRepair::RegisterInPlace { checkout, .. }
        | crate::vcs::RegistrationRepair::RecordMoved { checkout } = repair
        {
            self.forget_checkout(checkout);
        }
        Ok(repaired)
    }

    /// Finish the create or remove of the checkout at `dir` a kill
    /// interrupted, taking the store's checkouts after; what is held of the
    /// checkout itself is read again when next asked.
    pub fn recover_linked(
        &self,
        vcs: &dyn Vcs,
        store: &Path,
        dir: &Path,
        how: crate::vcs::RecoverHow,
    ) -> Result<crate::vcs::LinkedRecovered, VcsError> {
        self.recovered_linked(vcs, store, dir, |linked| linked.recover(dir, how))
    }

    /// [`Self::recover_linked`] finishing it, with consent to lose what the
    /// stores `let_go`, nested in the checkout, were judged to hold.
    pub fn recover_linked_letting_go(
        &self,
        vcs: &dyn Vcs,
        store: &Path,
        dir: &Path,
        let_go: &[crate::vcs::NestedHolds],
    ) -> Result<crate::vcs::LinkedRecovered, VcsError> {
        self.recovered_linked(vcs, store, dir, |linked| {
            linked.recover_letting_go(dir, let_go)
        })
    }

    fn recovered_linked(
        &self,
        vcs: &dyn Vcs,
        store: &Path,
        dir: &Path,
        recover: impl FnOnce(
            &dyn crate::vcs::LinkedCheckouts,
        ) -> Result<(crate::vcs::LinkedRecovered, Effect), VcsError>,
    ) -> Result<crate::vcs::LinkedRecovered, VcsError> {
        let recovered = self.linked(vcs, store, recover);
        if !matches!(
            recovered,
            Ok(crate::vcs::LinkedRecovered::NothingInterrupted)
        ) {
            self.forget_checkout(dir);
        }
        recovered
    }

    /// [`crate::vcs::CheckoutOps::release_unreachable`] in the checkout at
    /// `dir`, taking the view it reads after; whether it released `holder`.
    pub fn release_unreachable(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        holder: &crate::vcs::Holder,
    ) -> Result<bool, VcsError> {
        match self.handle(vcs, dir)?.release_unreachable(holder) {
            Ok(Some(view)) => {
                self.lock().checkout(vcs, dir)?.seen = Seen::Read(Arc::new(view));
                Ok(true)
            }
            Ok(None) => Ok(false),
            Err(e) => {
                self.forget(dir);
                Err(e)
            }
        }
    }

    /// Core wrote files in the checkout at `dir` itself, not through the
    /// VCS: what is held of the checkout is read again when next asked. The
    /// store is not touched.
    pub fn wrote_files(&self, dir: &Path) {
        self.forget_checkout(dir);
    }

    /// Core deleted the directory `dir`: nothing is held of a checkout or a
    /// store at or inside it.
    pub fn deleted(&self, dir: &Path) {
        let under = CanonicalPath::of(dir);
        let mut held = self.lock();
        held.checkouts.retain(|at, _| !under.contains(at));
        let gone: Vec<_> = held
            .stores
            .iter()
            .filter(|(_, store)| under.contains(&CanonicalPath::of(store.handle.shared_dir())))
            .map(|(id, _)| id.clone())
            .collect();
        held.stores.retain(|id, _| !gone.contains(id));
        held.store_of
            .retain(|at, id| !under.contains(at) && !gone.contains(id));
    }

    /// The checkout at `dir` was removed: nothing stands there to hold.
    pub fn removed_checkout(&self, dir: &Path) {
        self.forget_checkout(dir);
    }

    /// The checkout at `dir` was made or removed by a write that hands back
    /// no view of it.
    fn forget_checkout(&self, dir: &Path) {
        self.lock().checkouts.remove(&CanonicalPath::of(dir));
    }

    /// [`crate::vcs::CheckoutOps::discard_captured`] in the checkout at `dir`,
    /// taking the view it reads after.
    pub fn discard_captured(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        changes: &[(&Path, &[u8])],
    ) -> Result<Vec<crate::vcs::DiscardOutcome>, VcsError> {
        let handle = self.handle(vcs, dir)?;
        match handle.discard_captured(changes) {
            Ok((outcomes, view)) => {
                self.lock().checkout(vcs, dir)?.seen = Seen::Read(Arc::new(view));
                Ok(outcomes)
            }
            Err(e) => {
                self.forget(dir);
                Err(e)
            }
        }
    }

    /// What the checkout at `dir` tracks: each file it records, and each
    /// path an operation left unresolved there.
    pub fn tracked(&self, vcs: &dyn Vcs, dir: &Path) -> Result<Tracked, VcsError> {
        self.handle(vcs, dir)?.recorded_paths().map(Tracked)
    }

    /// Write `staging` in the checkout at `dir`, taking the view it reads
    /// after.
    pub fn stage(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        staging: crate::vcs::Staging<'_>,
    ) -> Result<(), VcsError> {
        let handle = self.handle(vcs, dir)?;
        match handle.stage(staging) {
            Ok(view) => {
                self.lock().checkout(vcs, dir)?.seen = Seen::Read(Arc::new(view));
                Ok(())
            }
            Err(e) => {
                self.forget(dir);
                Err(e)
            }
        }
    }

    /// Place, with `placer`, each of `only` in the checkout at `dir` that
    /// holds what it records: the checkout read after, and a restore point of any
    /// placed path written again taken into the store's view.
    pub fn place(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        placer: &mut dyn crate::vcs::Placer,
        only: &[String],
    ) -> Result<crate::vcs::Placed, VcsError> {
        let handle = self.handle(vcs, dir)?;
        match handle.place(placer, only) {
            Ok((placed, view)) => {
                self.lock().checkout(vcs, dir)?.seen = Seen::Read(Arc::new(view));
                if let Some(entry) = placed.backup.clone() {
                    self.applied(vcs, dir, &Effect::Backup { entry, kept: true })?;
                }
                Ok(placed)
            }
            Err(e) => {
                self.forget(dir);
                Err(e)
            }
        }
    }

    /// The verb waited (a claim, a lease, a hold) and another process may
    /// have acted meanwhile: everything is read again when next asked.
    pub fn waited(&self) {
        let mut held = self.lock();
        held.checkouts.clear();
        held.stores.clear();
        held.store_of.clear();
    }

    /// The verb waited, as [`Views::waited`] says, and only the checkouts at
    /// `dirs` are read again next: it decides nothing afterwards from any
    /// other.
    pub fn waited_over(&self, dirs: &[PathBuf]) {
        for dir in dirs {
            self.forget(dir);
        }
    }

    /// A population write placed files and submodule checkouts in the
    /// checkout at `dir` through no view: what is held of it and of its store
    /// is read again when next asked.
    pub fn populated(&self, dir: &Path) {
        self.forget(dir);
    }

    /// Another process may have written the checkout at `dir` since it was
    /// read: what is held of it and of its store is read again when next
    /// asked.
    pub fn may_have_moved(&self, dir: &Path) {
        self.forget(dir);
    }

    fn forget(&self, dir: &Path) {
        let mut held = self.lock();
        let key = CanonicalPath::of(dir);
        held.checkouts.remove(&key);
        if let Some(id) = held.store_of.get(&key).cloned() {
            held.stores.remove(&id);
            held.store_of.retain(|_, of| *of != id);
        }
    }

    /// Take `view`, read after a write in the checkout at `dir`, and the
    /// write's effect on its store.
    pub fn wrote(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        view: CheckoutView,
        effect: &Effect,
    ) -> Result<(), VcsError> {
        let mut held = self.lock();
        held.checkout(vcs, dir)?.seen = Seen::Read(Arc::new(view));
        held.store(vcs, dir)?.apply(effect);
        Ok(())
    }

    /// What the write keyed `key` left in the store `dir` belongs to, read
    /// once for this verb; a keyed write through these views reads it again.
    pub fn record(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        key: &RecordKey,
    ) -> Result<Option<OpRecord>, VcsError> {
        let mut held = self.lock();
        let store = held.store(vcs, dir)?;
        if let Some(record) = store.records.get(key) {
            return Ok(record.clone());
        }
        let record = store.handle.record(key)?;
        store.records.insert(key.clone(), record.clone());
        Ok(record)
    }

    /// Release what stands under `key` in the store `dir` belongs to.
    pub fn release(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        key: &RecordKey,
        which: crate::vcs::RecordRelease,
    ) -> Result<(), VcsError> {
        let mut held = self.lock();
        let store = held.store(vcs, dir)?;
        let effect = store.handle.release(key, which)?;
        store.apply(&effect);
        store.records.insert(key.clone(), None);
        Ok(())
    }

    /// What bringing the checkout at `dir` to `to` would write, planned from
    /// the view held.
    pub fn plan_bring(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        to: BringTo,
    ) -> Result<BringPlan, VcsError> {
        let handle = self.handle(vcs, dir)?;
        handle.plan_bring(&*self.checkout(vcs, dir)?, to)
    }

    /// What a move of the checkout at `dir` to `to` finds in its way, as the
    /// view held has it.
    pub fn in_the_way(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        to: &CommitId,
        files: Option<&crate::whose::parts::ProjectFiles>,
    ) -> Result<crate::vcs::OnTheWay, VcsError> {
        let handle = self.handle(vcs, dir)?;
        handle.in_the_way(&*self.checkout(vcs, dir)?, to, files)
    }

    /// Carry out `plan` in the checkout at `dir`.
    pub fn bring(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        plan: BringPlan,
        key: Option<&RecordKey>,
    ) -> Result<Brought, VcsError> {
        self.anchor_backups(vcs, dir)?;
        let handle = self.handle(vcs, dir)?;
        let brought = handle.bring(plan, key);
        self.forget_record(vcs, dir, key)?;
        let brought = self.took_refusal(vcs, dir, brought)?;
        self.wrote(vcs, dir, brought.view.clone(), &brought.effect)?;
        Ok(brought)
    }

    /// Plan `to` from the view held of the checkout at `dir` and carry it
    /// out; a refusal only over untracked files in the way reads as that.
    pub fn bring_to(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        to: BringTo,
        key: Option<&RecordKey>,
    ) -> Result<Brought, VcsError> {
        let key = match (&to, key) {
            (_, Some(key)) => Some(key.clone()),
            (BringTo::BranchTip { .. } | BringTo::TakeFilesAsEdits, None) => None,
            (BringTo::Advance { .. } | BringTo::Switch { .. } | BringTo::Detach { .. }, None) => {
                self.step_key(dir)
            }
            (BringTo::Rewritten { key, .. }, None) => Some(key.clone()),
        };
        self.finish_interrupted(vcs, dir, key.as_ref())?;
        let writing = match (&to, &key) {
            (BringTo::Advance { .. }, None) => Operation::Advance,
            (BringTo::Switch { .. }, None) => Operation::Switch,
            (BringTo::Detach { .. }, None) => Operation::Detach,
            _ => Operation::BringUp,
        };
        self.finish_keyless(vcs, dir, writing)?;
        let plan = self.plan_bring(vcs, dir, to)?;
        self.bring(vcs, dir, plan, key.as_ref())
    }

    /// [`Views::bring_to`] onto `branch`, which stands in the checkout's
    /// store at `tip`.
    pub fn switch_to(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        branch: &RawRefName,
        tip: &ResolvedRevisionId,
        departure: Departure,
    ) -> Result<Brought, VcsError> {
        self.bring_to(
            vcs,
            dir,
            BringTo::Switch {
                branch: FoundBranch::existing(dir.to_path_buf(), branch.clone(), tip.clone()),
                departure,
            },
            None,
        )
    }

    /// Finish the write of rwv's own a kill cut short in the checkout at
    /// `dir` under `key`, the operation's own, as that operation's next write
    /// there does before its own. A write under another key, or none, is left
    /// for the verb that recovers it.
    pub fn finish_interrupted(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        key: Option<&RecordKey>,
    ) -> Result<Arc<CheckoutView>, VcsError> {
        let seen = self.checkout(vcs, dir)?;
        let ours = match (&seen.interrupted, key) {
            (Some(interrupted), Some(RecordKey::Op { op, .. })) => matches!(
                &interrupted.key,
                Some(RecordKey::Op { op: theirs, .. }) if theirs == op
            ),
            _ => false,
        };
        if !ours {
            return Ok(seen);
        }
        self.recover(vcs, dir, RecoverHow::Resolve)?;
        self.checkout(vcs, dir)
    }

    /// Finish the keyless write a kill cut short in the checkout at `dir`
    /// where [`crate::vcs::recovers_keyless`] says a `writing` write outside
    /// any operation finishes it.
    pub fn finish_keyless(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        writing: Operation,
    ) -> Result<Arc<CheckoutView>, VcsError> {
        let seen = self.checkout(vcs, dir)?;
        let finishes = seen
            .interrupted
            .as_ref()
            .is_some_and(|i| i.key.is_none() && crate::vcs::recovers_keyless(i.operation, writing));
        if !finishes {
            return Ok(seen);
        }
        self.recover(vcs, dir, RecoverHow::Resolve)?;
        self.checkout(vcs, dir)
    }

    /// Finish the write a kill cut short in the checkout at `dir` that this
    /// call's own place finishes: inside an operation, that operation's keyed
    /// write; outside one, the keyless write of `writing`'s row.
    pub fn finish_own_in(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        writing: Operation,
    ) -> Result<Arc<CheckoutView>, VcsError> {
        match self.step_key(dir) {
            Some(key) => self.finish_interrupted(vcs, dir, Some(&key)),
            None => self.finish_keyless(vcs, dir, writing),
        }
    }

    /// Take `how` into the checkout at `dir`, from the view held.
    pub fn integrate(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        how: Integration,
    ) -> Result<Integrated, VcsError> {
        let key = how.key().clone();
        let handle = self.handle(vcs, dir)?;
        let integrated = handle.integrate(&*self.checkout(vcs, dir)?, how);
        self.forget_record(vcs, dir, Some(&key))?;
        let integrated = self.took_refusal(vcs, dir, integrated)?;
        self.took_integrated(vcs, dir, &integrated)?;
        Ok(integrated)
    }

    /// Continue the stop the held view of the checkout at `dir` shows.
    pub fn resume(&self, vcs: &dyn Vcs, dir: &Path) -> Result<Resumed, VcsError> {
        self.anchor_backups(vcs, dir)?;
        let handle = self.handle(vcs, dir)?;
        let seen = self.checkout(vcs, dir)?;
        let key = seen.stopped.as_ref().and_then(|s| s.record.clone());
        let resumed = handle.resume(&seen);
        self.forget_record(vcs, dir, key.as_ref())?;
        match self.took_refusal(vcs, dir, resumed)? {
            Resumed::Integration(integrated) => {
                self.took_integrated(vcs, dir, &integrated)?;
                Ok(Resumed::Integration(integrated))
            }
            Resumed::Carry(brought) => {
                self.wrote(vcs, dir, brought.view.clone(), &brought.effect)?;
                Ok(Resumed::Carry(brought))
            }
        }
    }

    /// Make again the name of each restore point the held view of the checkout at
    /// `dir` lists as unanchored, and say which.
    pub fn anchor_backups(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
    ) -> Result<Vec<crate::vcs::BackupName>, VcsError> {
        let seen = self.checkout(vcs, dir)?;
        if seen.unanchored.is_empty() {
            return Ok(Vec::new());
        }
        let (view, effect) = self.handle(vcs, dir)?.anchor_backups(&seen)?;
        self.wrote(vcs, dir, view, &effect)?;
        Ok(seen.unanchored.clone())
    }

    /// Finish or put back the interrupted write the held view of the
    /// checkout at `dir` shows.
    pub fn recover(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        how: RecoverHow,
    ) -> Result<Recovered, VcsError> {
        self.anchor_backups(vcs, dir)?;
        let handle = self.handle(vcs, dir)?;
        let recovered = handle.recover(&*self.checkout(vcs, dir)?, how);
        let recovered = self.took_refusal(vcs, dir, recovered)?;
        let effect = match &recovered {
            Recovered::Finished { effect, .. }
            | Recovered::LeftStopped { effect, .. }
            | Recovered::Abandoned { effect, .. } => effect.clone(),
            Recovered::NothingWritten { .. } => Effect::none(),
        };
        self.wrote(vcs, dir, recovered.view().clone(), &effect)?;
        Ok(recovered)
    }

    /// Commit `what` in the checkout at `dir`, onto the tip the held view
    /// shows.
    pub fn commit(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        what: CommitWhat,
        message: &str,
        notes: &[Annotation],
        key: Option<&RecordKey>,
    ) -> Result<Committed, VcsError> {
        let handle = self.handle(vcs, dir)?;
        let committed = handle.commit(&*self.checkout(vcs, dir)?, what, message, notes, key);
        self.forget_record(vcs, dir, key)?;
        let committed = self.took_refusal(vcs, dir, committed)?;
        self.wrote(vcs, dir, committed.view.clone(), &committed.effect)?;
        Ok(committed)
    }

    /// Keep the whole state of the checkout at `dir` as a restore point, as the held
    /// view shows it; `None` where nothing differs from its commit.
    pub fn keep_edits(&self, vcs: &dyn Vcs, dir: &Path) -> Result<Option<BackupWitness>, VcsError> {
        let handle = self.handle(vcs, dir)?;
        let kept = handle.keep_edits(&*self.checkout(vcs, dir)?);
        self.kept(vcs, dir, kept)
    }

    fn kept(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        kept: Result<Option<(BackupWitness, Effect)>, VcsError>,
    ) -> Result<Option<BackupWitness>, VcsError> {
        match self.took_refusal(vcs, dir, kept)? {
            Some((witness, effect)) => {
                self.applied(vcs, dir, &effect)?;
                Ok(Some(witness))
            }
            None => Ok(None),
        }
    }

    /// Keep what stands at `paths` of the checkout at `dir`, generated files,
    /// as a restore point marked as one of those; `None` where none differs from
    /// its commit.
    pub fn keep_generated(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        paths: &[String],
    ) -> Result<Option<BackupWitness>, VcsError> {
        let handle = self.handle(vcs, dir)?;
        let kept = handle.keep_generated(&*self.checkout(vcs, dir)?, paths);
        self.kept(vcs, dir, kept)
    }

    /// Carry out `plan` in the store `dir` belongs to, taking the view of
    /// each checkout it restored and its effect on the store.
    pub fn restore(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        plan: RestorePlan,
        consent: &RestoreConsent,
    ) -> Result<Restored, VcsError> {
        let store = self.store_handle(vcs, dir)?;
        let touched: Vec<PathBuf> = plan
            .lines
            .iter()
            .filter_map(|(what, _)| match what {
                RestoreWhat::Checkout { checkout, .. } => Some(checkout.dir().to_path_buf()),
                RestoreWhat::Branch(_) => None,
            })
            .collect();
        let restored = match store.restore(plan, consent) {
            Ok(restored) => restored,
            Err(e) => {
                self.forget(dir);
                for at in &touched {
                    self.forget(at);
                }
                return Err(e);
            }
        };
        let mut held = self.lock();
        for (at, view) in &restored.views {
            held.checkout(vcs, at)?.seen = Seen::Read(Arc::new(view.clone()));
        }
        held.store(vcs, dir)?.apply(&restored.effect);
        Ok(restored)
    }

    /// Write `bytes` to `path`, relative to the checkout at `dir`, as core's
    /// own write. The checkout's view is given up until the write is
    /// committed or the checkout read again.
    pub fn write_in_checkout(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        path: &str,
        bytes: &[u8],
    ) -> anyhow::Result<Written> {
        let seen = self.checkout(vcs, dir)?;
        let mut held = self.lock();
        let checkout = held.checkout(vcs, dir)?;
        match std::mem::replace(&mut checkout.seen, Seen::Written(path.to_owned())) {
            Seen::Read(_) => {}
            Seen::Unread | Seen::AtRest(_) | Seen::Written(_) => {
                return Err(crate::untokened!(
                    InternalInvariant,
                    "{} holds a write of core's not yet committed",
                    dir.display()
                ))
            }
        }
        if let Err(e) = crate::durable_file::replace(&dir.join(path), bytes) {
            checkout.seen = Seen::Read(seen);
            return Err(e);
        }
        Ok(Written {
            dir: dir.to_path_buf(),
            seen,
            path: path.to_owned(),
        })
    }

    fn took_integrated(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        integrated: &Integrated,
    ) -> Result<(), VcsError> {
        let (Integrated::Done { view, effect }
        | Integrated::Stopped { view, effect, .. }
        | Integrated::Composed { view, effect }) = integrated;
        self.wrote(vcs, dir, view.clone(), effect)
    }

    /// A refused write hands back what the backend read when it refused, and
    /// whatever it did before refusing: those replace what is held. A refusal
    /// with no view of the checkout leaves nothing held of it: the backend
    /// may have written before refusing, as a step that failed part way has.
    fn took_refusal<T>(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        outcome: Result<T, VcsError>,
    ) -> Result<T, VcsError> {
        if let Err(e) = &outcome {
            if !matches!(e, VcsError::Refused { .. }) {
                self.forget(dir);
                return outcome;
            }
        }
        if let Err(VcsError::Refused { refusal, .. }) = &outcome {
            if refusal.now.is_none() {
                self.forget(dir);
            }
            let mut held = self.lock();
            match &refusal.now {
                Some(Now::Checkout(view)) => {
                    held.checkout(vcs, dir)?.seen = Seen::Read(Arc::new((**view).clone()))
                }
                Some(Now::Store(view)) => held.store(vcs, dir)?.seen = Arc::new((**view).clone()),
                None => {}
            }
            if let Some(effect) = &refusal.effect {
                held.store(vcs, dir)?.apply(effect);
            }
        }
        outcome
    }

    fn forget_record(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        key: Option<&RecordKey>,
    ) -> Result<(), VcsError> {
        if let Some(key) = key {
            self.lock().store(vcs, dir)?.records.remove(key);
        }
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Held {
    fn checkout(&mut self, vcs: &dyn Vcs, dir: &Path) -> Result<&mut HeldCheckout, VcsError> {
        let key = CanonicalPath::of(dir);
        if !self.checkouts.contains_key(&key) {
            let handle = vcs.open(dir)?;
            let seen = Seen::Unread;
            self.checkouts
                .insert(key.clone(), HeldCheckout { handle, seen });
        }
        Ok(self.checkouts.get_mut(&key).expect("inserted above"))
    }

    /// The held store whose view names `dir` as the checkout it lives in.
    fn home_at(&self, dir: &CanonicalPath) -> Option<&HeldStore> {
        self.stores.values().find(|held| {
            held.seen
                .home()
                .is_some_and(|home| CanonicalPath::of(home) == *dir)
        })
    }

    fn store(&mut self, vcs: &dyn Vcs, dir: &Path) -> Result<&mut HeldStore, VcsError> {
        let key = CanonicalPath::of(dir);
        let id = match self.store_of.get(&key) {
            Some(id) => id.clone(),
            None => {
                let handle = match (self.checkouts.get(&key), self.home_at(&key)) {
                    (Some(held), _) => held.handle.store().clone(),
                    (None, Some(home)) => home.handle.clone(),
                    (None, None) => vcs.open_store(dir)?,
                };
                let id = handle.id().clone();
                if !self.stores.contains_key(&id) {
                    let seen = Arc::new(handle.view()?);
                    self.stores.insert(
                        id.clone(),
                        HeldStore {
                            handle,
                            seen,
                            records: HashMap::new(),
                        },
                    );
                }
                self.store_of.insert(key, id.clone());
                id
            }
        };
        Ok(self.stores.get_mut(&id).expect("inserted above"))
    }
}

/// The branches `effect` moves, each with where it goes.
fn records_written<'a>(effect: &'a Effect, out: &mut Vec<&'a RecordKey>) {
    match effect {
        Effect::Record { key, .. } => out.push(key),
        Effect::Many(effects) => {
            for effect in effects {
                records_written(effect, out);
            }
        }
        _ => {}
    }
}

fn branches_moved<'a>(effect: &'a Effect, out: &mut Vec<(&'a RawRefName, Option<&'a CommitId>)>) {
    match effect {
        Effect::Branch { name, to, .. } => out.push((name, to.as_ref())),
        Effect::Many(effects) => {
            for effect in effects {
                branches_moved(effect, out);
            }
        }
        _ => {}
    }
}

/// The paths a checkout tracks, as [`Views::tracked`] reads them.
pub struct Tracked(std::collections::BTreeSet<String>);

impl Tracked {
    /// Whether `path`, relative to the checkout and `/`-separated, is a
    /// tracked file or a directory holding one.
    pub fn holds(&self, path: &str) -> bool {
        let dir = format!("{}/", path.trim_end_matches('/'));
        self.0.contains(path)
            || self
                .0
                .range(dir.clone()..)
                .next()
                .is_some_and(|first| first.starts_with(&dir))
    }
}

/// A file core wrote in a checkout, not yet committed. It offers no view of
/// the checkout's edits: what core wrote is core's, not the operator's.
#[must_use]
pub struct Written {
    dir: PathBuf,
    seen: Arc<CheckoutView>,
    path: String,
}

impl Written {
    /// Commit the file written, onto the tip the checkout stood on before
    /// the write.
    pub fn commit_paths(
        self,
        views: &Views,
        vcs: &dyn Vcs,
        message: &str,
        notes: &[Annotation],
        key: Option<&RecordKey>,
    ) -> Result<Committed, VcsError> {
        let handle = views.handle(vcs, &self.dir)?;
        handle.stage(crate::vcs::Staging::Add(&[self.path.as_str()]))?;
        let committed = handle.commit(
            &self.seen,
            CommitWhat::Paths(vec![self.path.clone()]),
            message,
            notes,
            key,
        );
        if committed.is_err() {
            let _ = handle.stage(crate::vcs::Staging::Unstage(&[self.path.as_str()]));
        }
        views.forget_record(vcs, &self.dir, key)?;
        let committed = views.took_refusal(vcs, &self.dir, committed)?;
        views.wrote(vcs, &self.dir, committed.view.clone(), &committed.effect)?;
        Ok(committed)
    }
}
