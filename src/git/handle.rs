use super::history::GitHistory;
use super::{git_dir_link, store_path_in, GitDirLink, GitVcs, RESTORED};
use crate::op_state::SavepointKey;
use crate::path_spelling::CanonicalPath;
use crate::vcs::{
    BackupSource, BackupWitness, BranchMove, CheckoutView, CommitId, Effect, History, LinkedWrite,
    Named, On, OtherKind, Publish, Pushed, RawRefName, RestorePointMark, SavepointDrop,
    SavepointFiling, Spelled, StoreView, Upstream,
};
use crate::vcs::{Checkout, CheckoutOps, Store, StoreId, StoreOps, VcsError};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

#[derive(Debug)]
pub(super) struct GitStore {
    id: StoreId,
    common_dir: PathBuf,
    objects: StoreId,
    /// Where git runs to answer for the store as a whole. Inside a separate
    /// git dir git names that dir as the main worktree, so the store's home
    /// is preferred once a handle to it has been opened.
    run_in: Mutex<PathBuf>,
    history: GitHistory,
}

impl StoreOps for GitStore {
    fn id(&self) -> &StoreId {
        &self.id
    }

    fn shared_dir(&self) -> &Path {
        &self.common_dir
    }

    fn own_hooks(&self) -> Result<Vec<String>, VcsError> {
        let dir = self.common_dir.join("hooks");
        let unread = |e| VcsError::io(format!("failed to read {}", dir.display()), e);
        let entries = match std::fs::read_dir(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries.map_err(unread)?,
        };
        let mut names = Vec::new();
        for entry in entries {
            let name = entry.map_err(unread)?.file_name();
            names.push(name.to_string_lossy().into_owned());
        }
        names.retain(|name| !name.ends_with(".sample"));
        names.sort();
        Ok(names)
    }

    fn view(&self) -> Result<StoreView, VcsError> {
        let mut view = GitVcs::store_view(&self.run_in())?;
        view.linked_writes = self.linked_writes()?;
        Ok(view)
    }

    fn linked_writes(&self) -> Result<Vec<LinkedWrite>, VcsError> {
        super::linked::writes(&self.common_dir)
    }

    fn history(&self) -> &dyn History {
        &self.history
    }

    fn display_names(&self, seen: &StoreView, at: &[CommitId]) -> BTreeMap<CommitId, String> {
        let mut candidates: BTreeMap<CommitId, Vec<&str>> = BTreeMap::new();
        for tag in seen.others.values().filter(|o| o.kind == OtherKind::Tag) {
            if let Named::Commit(commit) = &tag.names {
                if at.contains(commit) && !super::is_transient_tag(&tag.name) {
                    candidates
                        .entry(commit.clone())
                        .or_default()
                        .push(&tag.name);
                }
            }
        }
        candidates
            .into_iter()
            .map(|(commit, names)| {
                let chosen = names
                    .iter()
                    .find(|name| crate::vcs::is_release_shape_name(name))
                    .unwrap_or(&names[0]);
                (commit, (*chosen).to_owned())
            })
            .collect()
    }

    fn stood_at(&self, branch: &RawRefName) -> Result<Vec<CommitId>, VcsError> {
        let refname = format!("refs/heads/{branch}");
        let args = [
            "log",
            "--walk-reflogs",
            "--no-show-signature",
            "--format=%H %gs",
            refname.as_str(),
            "--",
        ];
        let log = GitVcs::run_bytes_in(&args, &self.run_in(), &[], &[])?;
        let log = String::from_utf8_lossy(&log);
        // Newest first: from an abort's entry down to the older one standing where
        // it went back to, the log holds only what the abort took back.
        let (mut stood, mut back_at) = (Vec::new(), Vec::new());
        for (id, message) in log.lines().filter_map(|line| line.split_once(' ')) {
            let Ok(id) = CommitId::parse(id) else {
                continue;
            };
            back_at.pop_if(|at| *at == id);
            if back_at.is_empty() {
                stood.push(id.clone());
            }
            if message == RESTORED {
                back_at.push(id);
            }
        }
        Ok(stood)
    }

    fn move_branch(&self, m: BranchMove) -> Result<Effect, VcsError> {
        GitVcs::move_branch(&self.id, &self.run_in(), m)
    }

    fn push(&self, p: Publish) -> Result<(Pushed, Effect), VcsError> {
        GitVcs::push(&self.run_in(), p)
    }

    fn tags_with(&self, p: &Publish) -> Result<Vec<String>, VcsError> {
        GitVcs::tags_with(&self.run_in(), p)
    }

    fn set_takes_in_from(
        &self,
        branch: &RawRefName,
        expect: Option<&Upstream>,
        to: Option<&Upstream>,
    ) -> Result<Effect, VcsError> {
        GitVcs::set_takes_in_from(&self.run_in(), branch, expect, to)
    }

    fn rename_branch(
        &self,
        from: &RawRefName,
        to: &RawRefName,
        expect: &CommitId,
    ) -> Result<Effect, VcsError> {
        GitVcs::rename_branch(&self.run_in(), from, to, expect)
    }

    fn keep(
        &self,
        source: &BackupSource,
        tip: &CommitId,
        mark: Option<RestorePointMark>,
    ) -> Result<(BackupWitness, Effect), VcsError> {
        let entry = GitVcs::write_backup_ref(&self.run_in(), source, &tip.clone().into(), mark)?;
        let effect = Effect::Backup {
            entry: entry.clone(),
            kept: true,
        };
        Ok((BackupWitness::written(self.id.clone(), entry), effect))
    }

    fn name_kept_as(
        &self,
        source: &BackupSource,
        tip: &CommitId,
        mark: Option<RestorePointMark>,
    ) -> Result<crate::vcs::BackupName, VcsError> {
        GitVcs::name_for(&self.run_in(), source, &tip.clone().into(), mark).map(|(name, _)| name)
    }

    fn drop_backup(
        &self,
        w: BackupWitness,
        proof: &crate::vcs::DestroyProof,
    ) -> Result<Effect, VcsError> {
        super::restore_backup::drop_backup(&self.run_in(), &self.id, w, proof)
    }

    fn guard_backups(
        &self,
        names: &[crate::vcs::BackupName],
    ) -> Result<Vec<crate::vcs::BackupGuard>, VcsError> {
        super::restore_backup::guard_backups(&self.run_in(), names)
    }

    fn file_savepoints(
        &self,
        key: &SavepointKey,
        filing: &[SavepointFiling],
    ) -> Result<Effect, VcsError> {
        GitVcs::file_savepoints(&self.id, &self.run_in(), key, filing)
    }

    fn drop_savepoints(
        &self,
        key: &SavepointKey,
        which: SavepointDrop,
    ) -> Result<Effect, VcsError> {
        GitVcs::drop_savepoints(
            &self.run_in(),
            key,
            super::store_view::Dropped::Every(which),
        )
    }

    fn fetch(
        &self,
        _claim: &crate::fetch_claim::FetchClaim,
        only: Option<&[crate::vcs::RemoteHandle]>,
        tags: crate::vcs::Tags,
    ) -> Result<(crate::vcs::PruningFetch, Effect), VcsError> {
        GitVcs::fetch_pruning(&self.run_in(), only, tags)
    }

    fn fetched_from(
        &self,
        remote: &crate::vcs::RemoteHandle,
    ) -> Result<crate::vcs::FetchedFrom, VcsError> {
        super::fetched_from::where_now(&self.asks_in(), remote)
    }

    fn ask_remote(
        &self,
        remote: &crate::vcs::RemoteHandle,
        by: Option<std::time::Instant>,
    ) -> Result<crate::vcs::RemoteRefs, VcsError> {
        GitVcs::refs_of_remote(&self.asks_in(), remote, by)
    }

    fn branches_at(
        &self,
        remote: &crate::vcs::RemoteHandle,
        names: Option<&[RawRefName]>,
    ) -> Result<Result<BTreeMap<RawRefName, crate::vcs::BranchAtRemote>, String>, VcsError> {
        GitVcs::branches_at(&self.asks_in(), remote, names)
    }

    fn bring_commits(
        &self,
        remote: &crate::vcs::RemoteHandle,
        ids: &[CommitId],
        by: Option<std::time::Instant>,
    ) -> Result<(), VcsError> {
        GitVcs::bring_commits(&self.asks_in(), remote, ids, by)
    }

    fn take_tags(
        &self,
        _claim: &crate::fetch_claim::FetchClaim,
        tags: &[crate::vcs::MovedTag],
    ) -> Result<(BTreeMap<String, crate::vcs::Backup>, Effect), VcsError> {
        GitVcs::take_tags(&self.run_in(), tags)
    }

    fn take_from(&self, from: &dyn StoreOps, tips: &[CommitId]) -> Result<(), VcsError> {
        if from.id() == &self.id || tips.is_empty() {
            return Ok(());
        }
        let source = super::argv::GitArg::from_path(from.shared_dir(), "source store path")?;
        let mut argv =
            super::argv::Argv::from(["fetch", "--no-tags", "--no-write-fetch-head"]).path(&source);
        for tip in tips {
            argv = argv.text(tip.as_str());
        }
        GitVcs::run(argv, &self.run_in()).map(|_| ())
    }

    fn drop_unclaimed(&self, unclaimed: &crate::vcs::Unclaimed) -> Result<Effect, VcsError> {
        GitVcs::drop_unclaimed(&self.run_in(), unclaimed)
    }

    fn record(
        &self,
        key: &crate::vcs::RecordKey,
    ) -> Result<Option<crate::vcs::OpRecord>, VcsError> {
        super::bring::record(&self.run_in(), key)
    }

    fn release(
        &self,
        key: &crate::vcs::RecordKey,
        which: crate::vcs::RecordRelease,
    ) -> Result<Effect, VcsError> {
        super::bring::release(&self.run_in(), key, which)
    }

    fn plan_restore(
        &self,
        targets: Vec<crate::vcs::RestoreTarget>,
    ) -> Result<crate::vcs::RestorePlan, VcsError> {
        super::restore::plan(&self.run_in(), targets)
    }

    fn restore(
        &self,
        plan: crate::vcs::RestorePlan,
        consent: &crate::vcs::RestoreConsent,
    ) -> Result<crate::vcs::Restored, VcsError> {
        super::restore::restore(&self.run_in(), plan, consent)
    }

    fn write_commit(
        &self,
        commit: crate::vcs::NewCommit<'_>,
    ) -> Result<crate::vcs::CommitId, VcsError> {
        super::integrate::write_commit(&self.run_in(), commit, true)
    }

    fn compose_rewrites(
        &self,
        key: &crate::vcs::RecordKey,
        rewrites: &[(crate::vcs::CommitId, Option<crate::vcs::CommitId>)],
        tip: &crate::vcs::CommitId,
    ) -> Result<Effect, VcsError> {
        super::integrate::compose_rewrites(&self.run_in(), key, rewrites, tip)
    }

    fn linked(&self) -> Option<&dyn crate::vcs::LinkedCheckouts> {
        Some(self)
    }

    fn nested(&self) -> Option<&dyn crate::vcs::NestedCheckouts> {
        Some(self)
    }

    fn url_remote(
        &self,
        seen: &crate::vcs::StoreView,
        url: &crate::registry::CloneUrl,
    ) -> crate::vcs::UrlRemote {
        super::url_remote(seen, url)
    }

    fn add_remote(
        &self,
        absent: &crate::vcs::AbsentRemote,
    ) -> Result<(crate::vcs::RemoteHandle, Effect), VcsError> {
        let url = absent.url().as_str();
        GitVcs::run(
            ["remote", "add", absent.remote().name(), url],
            &self.run_in(),
        )?;
        Ok((
            absent.remote().clone(),
            Effect::RemoteAdded(crate::vcs::RemoteFacts {
                handle: absent.remote().clone(),
                urls: vec![url.to_owned()],
                copies: std::collections::BTreeMap::new(),
                default: None,
            }),
        ))
    }

    fn repoint_remote(
        &self,
        seen: &crate::vcs::RemoteFacts,
        url: &crate::registry::CloneUrl,
    ) -> Result<Effect, VcsError> {
        GitVcs::run(
            ["remote", "set-url", seen.handle.name(), url.as_str()],
            &self.run_in(),
        )?;
        Ok(Effect::RemoteAdded(crate::vcs::RemoteFacts {
            handle: seen.handle.clone(),
            urls: vec![url.as_str().to_owned()],
            copies: seen.copies.clone(),
            default: seen.default.clone(),
        }))
    }
}

impl crate::vcs::LinkedCheckouts for GitStore {
    fn create_checkout(
        &self,
        dir: &Path,
        on: crate::vcs::Birth<'_>,
        files: crate::vcs::CheckoutFiles,
        key: Option<&crate::vcs::RecordKey>,
    ) -> Result<crate::vcs::Born, VcsError> {
        let born = super::linked::create(
            &GitVcs,
            &self.run_in(),
            &self.common_dir,
            dir,
            on,
            files,
            key,
        );
        super::topology::forget(dir);
        born
    }

    fn remove_checkout(
        &self,
        c: Checkout,
        seen: &CheckoutView,
        key: Option<&crate::vcs::RecordKey>,
    ) -> Result<crate::vcs::Removed, VcsError> {
        self.remove_checkout_letting_go(c, seen, &[], None, key)
    }

    fn remove_checkout_letting_go(
        &self,
        c: Checkout,
        seen: &CheckoutView,
        let_go: &[crate::vcs::NestedHolds],
        mark: Option<crate::vcs::RestorePointMark>,
        key: Option<&crate::vcs::RecordKey>,
    ) -> Result<crate::vcs::Removed, VcsError> {
        let dir = c.dir().to_path_buf();
        let nested = super::nested::removed_with(&dir)?;
        let nested = crate::vcs::refuse_over_nested(&GitVcs, &dir, &nested, let_go)?;
        let (run_in, common_dir) = (self.run_in(), &self.common_dir);
        let removed = super::linked::remove(&run_in, common_dir, c, seen, nested, mark, key);
        super::topology::forget(&dir);
        removed
    }

    fn keep_of_gone(&self, dir: &Path) -> Result<(Option<crate::vcs::Backup>, Effect), VcsError> {
        let kept = super::linked::keep_of_gone(&self.run_in(), dir)?;
        let effect = match &kept {
            Some(entry) => Effect::Backup {
                entry: entry.clone(),
                kept: true,
            },
            None => Effect::none(),
        };
        Ok((kept, effect))
    }

    fn repair_registrations(
        &self,
        repair: crate::vcs::RegistrationRepair<'_>,
    ) -> Result<(crate::vcs::Repaired, Effect), VcsError> {
        let repaired = super::linked::repair(&self.run_in(), repair);
        super::topology::forget_all();
        let repaired = repaired?;
        Ok((repaired, self.checkouts_now()?))
    }

    fn recover(
        &self,
        dir: &Path,
        how: crate::vcs::RecoverHow,
    ) -> Result<(crate::vcs::LinkedRecovered, Effect), VcsError> {
        self.recovered(dir, how, &[])
    }

    fn recover_letting_go(
        &self,
        dir: &Path,
        let_go: &[crate::vcs::NestedHolds],
    ) -> Result<(crate::vcs::LinkedRecovered, Effect), VcsError> {
        self.recovered(dir, crate::vcs::RecoverHow::Resolve, let_go)
    }
}

impl GitStore {
    fn recovered(
        &self,
        dir: &Path,
        how: crate::vcs::RecoverHow,
        let_go: &[crate::vcs::NestedHolds],
    ) -> Result<(crate::vcs::LinkedRecovered, Effect), VcsError> {
        let recovered = super::linked::recover(&self.run_in(), &self.common_dir, dir, how, let_go);
        if !matches!(
            recovered,
            Ok(crate::vcs::LinkedRecovered::NothingInterrupted)
        ) {
            super::topology::forget_all();
        }
        let recovered = recovered?;
        if matches!(recovered, crate::vcs::LinkedRecovered::NothingInterrupted) {
            return Ok((recovered, Effect::Many(Vec::new())));
        }
        let mut effects = vec![self.checkouts_now()?];
        if let crate::vcs::LinkedRecovered::Finished {
            kept: Some(entry), ..
        } = &recovered
        {
            effects.push(Effect::Backup {
                entry: entry.clone(),
                kept: true,
            });
        }
        Ok((recovered, Effect::Many(effects)))
    }

    /// The store's checkouts as it records them now.
    fn checkouts_now(&self) -> Result<Effect, VcsError> {
        Ok(Effect::Checkouts(GitVcs::registered(&self.run_in())?))
    }
}

impl GitStore {
    /// Where a remote is asked from: the store's own checkout, since each
    /// checkout reads a relative url from its own top.
    fn asks_in(&self) -> PathBuf {
        match GitVcs::work_dir_for_store(&self.common_dir) {
            home if home != self.common_dir => home,
            _ => self.run_in(),
        }
    }

    /// Where git runs for the store: the checkout it was opened through,
    /// while that stands.
    pub(super) fn run_in(&self) -> PathBuf {
        let run_in = self
            .run_in
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        match run_in.exists() {
            true => run_in,
            false => self.common_dir.clone(),
        }
    }
}

#[derive(Debug)]
struct GitCheckout {
    dir: PathBuf,
    private_dir: PathBuf,
    link: GitDirLink,
    store: Store,
    is_home: bool,
}

impl GitCheckout {
    fn at(&self) -> Result<super::bring::At<'_>, VcsError> {
        Ok(super::bring::At {
            dir: &self.dir,
            private_dir: self.private_dir()?,
            common_dir: self.store.shared_dir(),
        })
    }
}

impl CheckoutOps for GitCheckout {
    fn discard_captured(
        &self,
        changes: &[(&Path, &[u8])],
    ) -> Result<(Vec<crate::vcs::DiscardOutcome>, CheckoutView), VcsError> {
        if !changes.is_empty() {
            super::bracket::nobody_writes(&self.dir, self.private_dir()?)?;
        }
        let outcomes = changes
            .iter()
            .map(|(path, captured)| GitVcs::discard_captured_change(&self.dir, path, captured))
            .collect::<Result<Vec<_>, _>>()?;
        Ok((outcomes, self.view()?))
    }

    fn stage(&self, staging: crate::vcs::Staging<'_>) -> Result<CheckoutView, VcsError> {
        GitVcs::stage_in(&self.dir, staging)?;
        self.view()
    }

    fn tracked(&self) -> Result<Vec<crate::vcs::TrackedFile>, VcsError> {
        GitVcs::tracked_in(&self.dir)
    }

    fn reports_edits(&self) -> Result<bool, VcsError> {
        super::view::reports_edits(&self.dir)
    }

    fn recorded_paths(&self) -> Result<std::collections::BTreeSet<String>, VcsError> {
        let listing = GitVcs::run_with_stdin(["ls-files", "-z"], &self.dir, &[])?;
        Ok(super::nul_terminated_fields(&listing).into_iter().collect())
    }

    fn next_commit_version(&self, path: &str) -> Result<Option<String>, VcsError> {
        GitVcs::staged(&self.dir, path)
    }

    fn place(
        &self,
        placer: &mut dyn crate::vcs::Placer,
        only: &[String],
    ) -> Result<(crate::vcs::Placed, CheckoutView), VcsError> {
        let placed = GitVcs::populate(
            &self.dir,
            placer,
            crate::vcs::Placing::OverIntact,
            Some(only),
            super::place::Within::Checkout,
        )?;
        Ok((placed, self.view()?))
    }

    fn dir(&self) -> &Path {
        &self.dir
    }

    fn store(&self) -> &Store {
        &self.store
    }

    fn is_store_home(&self) -> bool {
        self.is_home
    }

    fn private_dir(&self) -> Result<&Path, VcsError> {
        if git_dir_link(&self.dir).as_ref() != Some(&self.link) {
            return Err(VcsError::refused(
                self.dir.clone(),
                crate::vcs::Why::Replaced,
            ));
        }
        Ok(&self.private_dir)
    }

    fn resolve(&self, spelled: &Spelled) -> Result<Option<CommitId>, VcsError> {
        if let Ok(id) = CommitId::parse(spelled.as_str()) {
            if self
                .at_rest()
                .ok()
                .flatten()
                .and_then(|on| on.commit().cloned())
                .is_some_and(|head| head == id)
            {
                return Ok(Some(id));
            }
        }
        GitHistory::resolve(&self.dir, spelled)
    }

    fn view(&self) -> Result<CheckoutView, VcsError> {
        super::view::read(&super::view::Layout {
            dir: &self.dir,
            private_dir: self.private_dir()?,
            common_dir: self.store.shared_dir(),
        })
    }

    fn files_stand_at_head(&self) -> Result<bool, VcsError> {
        super::view::files_stand_at_head(&super::view::Layout {
            dir: &self.dir,
            private_dir: self.private_dir()?,
            common_dir: self.store.shared_dir(),
        })
    }

    fn settled(&self) -> Option<crate::vcs::Settled> {
        super::view::settled(&super::view::Layout {
            dir: &self.dir,
            private_dir: self.private_dir().ok()?,
            common_dir: self.store.shared_dir(),
        })
    }

    fn at_rest(&self) -> Result<Option<On>, VcsError> {
        super::view::at_rest(&super::view::Layout {
            dir: &self.dir,
            private_dir: self.private_dir()?,
            common_dir: self.store.shared_dir(),
        })
    }

    fn plan_bring(
        &self,
        seen: &CheckoutView,
        to: crate::vcs::BringTo,
    ) -> Result<crate::vcs::BringPlan, VcsError> {
        super::bring::plan(self.at()?, seen, to)
    }

    fn in_the_way(
        &self,
        seen: &CheckoutView,
        to: &CommitId,
        files: Option<&crate::whose::parts::ProjectFiles>,
    ) -> Result<crate::vcs::OnTheWay, VcsError> {
        super::bring::in_the_way(self.at()?, seen, to, files)
    }

    fn bring(
        &self,
        plan: crate::vcs::BringPlan,
        key: Option<&crate::vcs::RecordKey>,
    ) -> Result<crate::vcs::Brought, VcsError> {
        super::bring::bring(self.at()?, plan, key)
    }

    fn commit(
        &self,
        seen: &CheckoutView,
        what: crate::vcs::CommitWhat,
        message: &str,
        notes: &[crate::vcs::Annotation],
        key: Option<&crate::vcs::RecordKey>,
    ) -> Result<crate::vcs::Committed, VcsError> {
        super::bring::commit(self.at()?, seen, what, message, notes, key)
    }

    fn recover(
        &self,
        seen: &CheckoutView,
        how: crate::vcs::RecoverHow,
    ) -> Result<crate::vcs::Recovered, VcsError> {
        super::bring::recover(self.at()?, seen, how)
    }

    fn keep_edits(&self, seen: &CheckoutView) -> Result<Option<(BackupWitness, Effect)>, VcsError> {
        super::restore_backup::keep_edits(self.at()?, seen)
    }

    fn keep_generated(
        &self,
        seen: &CheckoutView,
        paths: &[String],
    ) -> Result<Option<(BackupWitness, Effect)>, VcsError> {
        super::restore_backup::keep_generated(self.at()?, seen, paths)
    }

    fn uncompared(
        &self,
        _seen: &CheckoutView,
        paths: &[String],
    ) -> Result<crate::vcs::UncomparedPaths, VcsError> {
        super::carry_edits::uncompared(&self.dir, paths)
    }

    fn ignored(&self) -> Result<Vec<String>, VcsError> {
        GitVcs::ignored_in(&self.dir)
    }

    fn hidden_edits(&self) -> Result<Vec<String>, VcsError> {
        Ok(super::unwatched_entries(&self.dir)?.into_keys().collect())
    }

    fn conflicts(&self, seen: &CheckoutView) -> Result<Vec<crate::vcs::Conflict>, VcsError> {
        super::restore_backup::conflicts(self.at()?, seen)
    }

    fn picks(&self, path: &str, text: &str) -> Result<Option<[String; 2]>, VcsError> {
        GitVcs.picks_in(&self.dir, path, text)
    }

    fn read_backup(
        &self,
        seen: &CheckoutView,
        name: &crate::vcs::BackupName,
        read: crate::vcs::BackupRead,
    ) -> Result<crate::vcs::BackupReading, VcsError> {
        super::restore_backup::read_backup(self.at()?, seen, name, read)
    }

    fn anchor_backups(&self, _seen: &CheckoutView) -> Result<(CheckoutView, Effect), VcsError> {
        let at = self.at()?;
        let made = super::restore_backup::anchor(at.dir, at.private_dir)?;
        let effect = Effect::Many(
            made.into_iter()
                .map(|entry| Effect::Backup { entry, kept: true })
                .collect(),
        );
        Ok((self.view()?, effect))
    }

    fn integrate(
        &self,
        seen: &CheckoutView,
        how: crate::vcs::Integration,
    ) -> Result<crate::vcs::Integrated, VcsError> {
        super::integrate::integrate(self.at()?, seen, how)
    }

    fn resume(&self, seen: &CheckoutView) -> Result<crate::vcs::Resumed, VcsError> {
        super::integrate::resume(self.at()?, seen)
    }

    fn release_unreachable(
        &self,
        holder: &crate::vcs::Holder,
    ) -> Result<Option<CheckoutView>, VcsError> {
        match super::bracket::release_unreachable(self.private_dir()?, holder)? {
            true => Ok(Some(self.view()?)),
            false => Ok(None),
        }
    }
}

/// One `GitStore` per store directory while any handle holds it, so every
/// checkout of a store opened in this process shares its answers.
fn registered(common_dir: &Path, run_in: &Path, is_home: bool) -> Result<Arc<GitStore>, VcsError> {
    static STORES: OnceLock<Mutex<HashMap<StoreId, Weak<GitStore>>>> = OnceLock::new();
    let id = StoreId::of(common_dir)?;
    let mut stores = STORES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    stores.retain(|_, store| store.strong_count() > 0);
    let objects = StoreId::of(&common_dir.join("objects"))?;
    if let Some(store) = stores.get(&id).and_then(Weak::upgrade).filter(|store| {
        store.objects == objects && CanonicalPath::of(&store.common_dir).same_directory(common_dir)
    }) {
        if is_home {
            *store.run_in.lock().unwrap_or_else(PoisonError::into_inner) = run_in.to_path_buf();
        }
        return Ok(store);
    }
    let store = Arc::new(GitStore {
        id: id.clone(),
        common_dir: common_dir.to_path_buf(),
        objects,
        run_in: Mutex::new(run_in.to_path_buf()),
        history: GitHistory::new(run_in, common_dir),
    });
    stores.insert(id, Arc::downgrade(&store));
    Ok(store)
}

pub(super) fn open(dir: &Path) -> Result<Checkout, VcsError> {
    match store_path_in(dir).symlink_metadata() {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(VcsError::not_a_checkout(dir.to_path_buf()))
        }
        Err(source) => {
            return Err(VcsError::io(
                format!("failed to read {}", store_path_in(dir).display()),
                source,
            ))
        }
    }
    let unreadable = |detail: String| VcsError::unreadable(dir.to_path_buf(), detail);
    let Some(link) = git_dir_link(dir) else {
        return Err(unreadable(format!(
            "{} names no git directory",
            store_path_in(dir).display()
        )));
    };
    let topology = super::topology::of(dir).map_err(|e| match e {
        VcsError::Failed { ran: false, .. } => e,
        _ if marked_bare(dir, &link) => VcsError::marked_bare(dir),
        e => unreadable(format!("{e:#}")),
    })?;
    let Some(top) = &topology.top else {
        return Err(unreadable(format!(
            "{} names no checkout root",
            dir.display()
        )));
    };
    let (private_dir, common_dir) = (topology.git_dir.clone(), topology.common_dir.clone());
    if !CanonicalPath::of(dir).same_directory(top) {
        return Err(unreadable(format!(
            "git answers for the enclosing checkout at {}",
            top.display()
        )));
    }
    let is_home = CanonicalPath::of(&private_dir) == CanonicalPath::of(&common_dir);
    let store = registered(&common_dir, dir, is_home)?;
    Ok(Arc::new(GitCheckout {
        dir: dir.to_path_buf(),
        private_dir,
        link,
        store,
        is_home,
    }))
}

fn marked_bare(dir: &Path, link: &super::GitDirLink) -> bool {
    matches!(link, super::GitDirLink::Owned(_))
        && super::GitVcs::run_trimmed_or_absent(
            ["config", "--local", "--type=bool", "--get", "core.bare"],
            dir,
            super::Absent::ConfigKey,
        )
        .is_ok_and(|value| value.as_deref() == Some("true"))
}

pub(in crate::git) fn open_store(at: &Path) -> Result<Store, VcsError> {
    let run_in = GitVcs::work_dir_for_store(at);
    let common_dir = super::topology::of(&run_in)
        .map(|topology| topology.common_dir.clone())
        .map_err(|e| match (e, at.exists()) {
            (e @ VcsError::Failed { ran: false, .. }, _) => e,
            (_, true) if git_dir_link(&run_in).is_some_and(|link| marked_bare(&run_in, &link)) => {
                VcsError::marked_bare(&run_in)
            }
            (e, true) => VcsError::unreadable(at.to_path_buf(), format!("{e:#}")),
            (_, false) => VcsError::not_a_checkout(at.to_path_buf()),
        })?;
    Ok(registered(&common_dir, &run_in, false)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let out = crate::test_env::command("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn a_path_that_a_merge_left_unresolved_is_among_the_recorded_ones() {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path().join("main");
        std::fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q", "--initial-branch=main"]);
        let commit = |branch: &[&str], text: &str| {
            git(&dir, branch);
            std::fs::write(dir.join("both"), text).unwrap();
            git(&dir, &["add", "both"]);
            let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
            git(&dir, &[&who[..], &["commit", "-q", "-m", text]].concat());
        };
        std::fs::write(dir.join("kept"), "").unwrap();
        git(&dir, &["add", "kept"]);
        commit(&["status"], "base");
        commit(&["checkout", "-q", "-b", "theirs"], "theirs");
        commit(&["checkout", "-q", "main"], "ours");
        let merge = crate::test_env::command("git")
            .args(["merge", "-q", "theirs"])
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(!merge.status.success());
        std::fs::write(dir.join("untracked"), "").unwrap();

        let checkout = open(&dir).unwrap();

        let recorded: Vec<_> = checkout.recorded_paths().unwrap().into_iter().collect();
        assert_eq!(recorded, ["both", "kept"]);
        let whole: Vec<_> = checkout.tracked().unwrap();
        assert_eq!(whole.len(), 1, "{whole:?}");
    }

    fn clone_with_linked(root: &Path) -> (PathBuf, PathBuf) {
        let main = root.join("main");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "--initial-branch=main"]);
        git(
            &main,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "x",
            ],
        );
        let linked = root.join("linked");
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                linked.to_str().unwrap(),
            ],
        );
        (main, linked)
    }

    #[test]
    fn a_clone_recorded_bare_with_a_working_copy_opens_as_marked_bare_and_its_linked_checkout_opens(
    ) {
        let tmp = crate::tempdir().unwrap();
        let (main, linked) = clone_with_linked(tmp.path());
        git(&main, &["config", "core.bare", "true"]);

        assert!(open(&main).unwrap_err().is_marked_bare());
        assert!(open_store(&main).unwrap_err().is_marked_bare());
        assert!(open(&linked).is_ok());
    }

    #[test]
    fn a_clone_that_fails_to_open_for_another_reason_is_not_marked_bare() {
        let tmp = crate::tempdir().unwrap();
        let (main, _) = clone_with_linked(tmp.path());
        std::fs::write(main.join(".git").join("HEAD"), "garbage\n").unwrap();

        assert!(!open(&main).unwrap_err().is_marked_bare());
    }

    #[test]
    fn a_store_reads_its_history_after_the_checkout_it_was_opened_through_is_gone() {
        let tmp = crate::tempdir().unwrap();
        let (main, linked) = clone_with_linked(tmp.path());
        let store = open_store(&linked).unwrap();
        git(&main, &["worktree", "remove", linked.to_str().unwrap()]);
        let tip = store.view().unwrap().resolved_tip(&RawRefName::new("side"));
        let tip = tip.expect("side stands").id().clone();
        assert!(store.history().commit(&tip).unwrap().is_some());
    }

    #[test]
    fn checkouts_of_one_store_share_one_store_handle_and_know_its_home() {
        let tmp = crate::tempdir().unwrap();
        let (main, linked) = clone_with_linked(tmp.path());
        let a = open(&main).unwrap();
        let b = open(&linked).unwrap();
        assert!(Arc::ptr_eq(a.store(), b.store()));
        assert!(a.is_store_home());
        assert!(!b.is_store_home());
        let view = b.store().view().unwrap();
        assert!(CanonicalPath::of(view.home().unwrap()).same_directory(&main));
        let by_store = open_store(a.store().shared_dir()).unwrap();
        assert!(Arc::ptr_eq(a.store(), &by_store));
    }

    #[test]
    fn a_store_reached_through_two_spellings_is_one_store() {
        let tmp = crate::tempdir().unwrap();
        let (main, _) = clone_with_linked(tmp.path());
        let held = open(&main).unwrap();
        let other_spelling = tmp.path().join("main").join("..").join("main");
        let again = open(&other_spelling).unwrap();
        assert!(Arc::ptr_eq(held.store(), again.store()));
    }

    #[test]
    fn a_directory_inside_a_checkout_is_not_one() {
        let tmp = crate::tempdir().unwrap();
        let (main, _) = clone_with_linked(tmp.path());
        let inner = main.join("sub");
        std::fs::create_dir(&inner).unwrap();
        assert!(matches!(
            open(&inner),
            Err(VcsError::Open {
                failure: crate::vcs::OpenFailure::NotACheckout,
                ..
            })
        ));
    }

    #[test]
    fn an_empty_git_directory_reads_as_unreadable_never_as_the_enclosing_checkout() {
        let tmp = crate::tempdir().unwrap();
        let (main, _) = clone_with_linked(tmp.path());
        let inner = main.join("sub");
        std::fs::create_dir_all(inner.join(".git")).unwrap();
        assert!(matches!(
            open(&inner),
            Err(VcsError::Open {
                failure: crate::vcs::OpenFailure::Unreadable { .. },
                ..
            })
        ));
    }

    #[test]
    fn a_linked_checkout_whose_pointer_changed_refuses_as_replaced() {
        let tmp = crate::tempdir().unwrap();
        let (main, linked) = clone_with_linked(tmp.path());
        let other = tmp.path().join("other");
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "third",
                other.to_str().unwrap(),
            ],
        );
        let held = open(&linked).unwrap();
        held.private_dir().unwrap();
        std::fs::copy(other.join(".git"), linked.join(".git")).unwrap();
        assert!(matches!(held.private_dir(), Err(VcsError::Refused { .. })));
    }
}
