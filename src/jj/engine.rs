//! One jj session on a checkout: jj's state brought up to what git did since,
//! one transaction, and the checkout brought to what the transaction made.

use super::present::{config, dotjj, head, index, merges, sparse};
use super::records::Stored;
use super::{failed, gix_at, refit, OrFailed};
use crate::vcs::{CommitId, Held, HeldWhy, On, RecordKey, VcsError, Why};
use jj_lib::backend::{MillisSinceEpoch, Signature, Timestamp, TreeValue};
use jj_lib::commit::Commit;
use jj_lib::config::{ConfigLayer, ConfigSource, StackedConfig};
use jj_lib::default_backend_factories::{
    default_backend_factories, default_working_copy_factories, default_working_copy_factory,
};
use jj_lib::git::{self, GitImportOptions};
use jj_lib::gitignore::GitIgnoreFile;
use jj_lib::matchers::{FilesMatcher, NothingMatcher};
use jj_lib::merge::Merge;
use jj_lib::merged_tree::MergedTree;
use jj_lib::merged_tree_builder::MergedTreeBuilder;
use jj_lib::object_id::ObjectId as _;
use jj_lib::op_store::RefTarget;
use jj_lib::ref_name::{RefName, WorkspaceName, WorkspaceNameBuf};
use jj_lib::repo::{ReadonlyRepo, Repo};
use jj_lib::repo_path::{RepoPath, RepoPathBuf};
use jj_lib::settings::UserSettings;
use jj_lib::transaction::Transaction;
use jj_lib::working_copy::SnapshotOptions;
use jj_lib::workspace::{
    DefaultWorkspaceLoaderFactory, LockedWorkspace, Workspace, WorkspaceLoaderFactory,
};
use pollster::FutureExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(super) const TAKE_IN: &str = "rwv: take in what git did";

pub(super) type JjId = jj_lib::backend::CommitId;

pub(super) fn jj_id(id: &CommitId) -> JjId {
    JjId::try_from_hex(id.as_str()).expect("a commit id is hex")
}

pub(super) fn rwv_id(id: &JjId) -> CommitId {
    CommitId::parse(&id.hex()).expect("a jj commit on git is a git commit")
}

pub(super) struct Session {
    pub(super) git: gix::Repository,
    pub(super) repo: Arc<ReadonlyRepo>,
    pub(super) ws: Workspace,
    dir: PathBuf,
}

/// Where a transaction leaves the checkout it was made in.
pub(super) struct Settle {
    pub(super) to: On,
    pub(super) moves: Vec<head::RefMove>,
    /// The log entry; `None` for the one a checkout between branches writes.
    pub(super) message: Option<String>,
    /// The commit whose tree the files take where it is not the one HEAD
    /// stands on: a conflicted commit, or a merge not yet made. jj's working
    /// copy is that commit itself, so jj's own rule for HEAD, the first parent
    /// of the working copy, is git's for a stop.
    pub(super) files: Option<Commit>,
    /// The commit the files were last brought to, where HEAD's branch moved
    /// on without them.
    pub(super) files_at: Option<CommitId>,
    /// Commits a rewrite left behind, hidden from jj where nothing holds them.
    pub(super) leaves: Vec<CommitId>,
}

impl Settle {
    pub(super) fn at(to: On) -> Self {
        Self {
            to,
            moves: Vec::new(),
            message: None,
            files: None,
            files_at: None,
            leaves: Vec::new(),
        }
    }
}

fn settings(repo: &gix::Repository) -> Result<UserSettings, VcsError> {
    let who = config::signature(repo);
    let mut stack = StackedConfig::with_defaults();
    let mut layer = ConfigLayer::empty(ConfigSource::User);
    for (key, value) in [
        ("user.name", who.name.as_str()),
        ("user.email", who.email.as_str()),
        ("operation.username", "rwv"),
        ("ui.conflict-marker-style", "git"),
        ("working-copy.eol-conversion", config::eol_conversion(repo)),
    ] {
        layer
            .set_value(key, value)
            .map_err(|e| failed("set jj up", e))?;
    }
    for (key, value) in config::signing(repo) {
        layer
            .set_value(key, value)
            .map_err(|e| failed("set jj up", e))?;
    }
    stack.add_layer(layer);
    UserSettings::from_config_and_home_dir(stack, None).or_failed("set jj up")
}

fn import_options() -> GitImportOptions {
    GitImportOptions {
        abandon_unreachable_commits: false,
        record_synthetic_predecessors: false,
        remote_auto_track_bookmarks: Default::default(),
    }
}

/// The checkout the store of `repo` lives in, which holds jj's own store.
pub(super) fn home_of(repo: &gix::Repository) -> Result<PathBuf, VcsError> {
    let main = repo
        .main_repo()
        .or_failed("open the store's own checkout")?;
    main.workdir()
        .map(Path::to_path_buf)
        .ok_or_else(|| failed("open the store's own checkout", "the store is bare"))
}

/// Serializes this process's sessions on one store; jj merges what other
/// processes do meanwhile.
pub(super) fn workspace_name(repo: &gix::Repository) -> WorkspaceNameBuf {
    match repo.git_dir() == repo.common_dir() {
        true => WorkspaceName::DEFAULT.to_owned(),
        false => WorkspaceNameBuf::from(
            repo.git_dir()
                .file_name()
                .expect("a worktree's git dir is named")
                .to_string_lossy()
                .into_owned(),
        ),
    }
}

impl Session {
    /// Open the checkout at `dir`, making it a jj workspace where it is none,
    /// and take in what git did since jj last looked.
    pub(super) fn open(dir: &Path) -> Result<Self, VcsError> {
        let git = gix_at(dir)?;
        config::refuse_files_jj_stores_otherwise(&git, dir)?;
        let settings = settings(&git)?;
        let home = home_of(&git)?;
        let name = workspace_name(&git);
        super::pending::unmake_half_made(&home, git.common_dir())?;
        super::pending::unmake_half_made(dir, git.git_dir())?;
        if !home.join(".jj").join("repo").exists() {
            let _making = super::pending::Making::begin(git.common_dir())?;
            Workspace::init_external_git(
                &settings,
                &home,
                WorkspaceName::DEFAULT,
                git.common_dir(),
            )
            .block_on()
            .or_failed("make the store jj's too")?;
            dotjj::hide(&home)?;
            dotjj::hide_keep_refs(git.common_dir())?;
        }
        if !dir.join(".jj").exists() {
            let _making = super::pending::Making::begin(git.git_dir())?;
            let at_home = load(&settings, &home)?;
            let repo = at_home
                .load_at_head()
                .block_on()
                .or_failed("open jj's store")?;
            let repo = forget_gone(repo, &name)?;
            Workspace::init_workspace_with_existing_repo(
                dir,
                &home.join(".jj").join("repo"),
                &repo,
                default_working_copy_factory().as_ref(),
                name.clone(),
                None,
            )
            .block_on()
            .or_failed("make the checkout a jj workspace")?;
            dotjj::hide(dir)?;
        } else {
            refit::link_to_store(dir, &home)?;
        }
        let mut ws = load(&settings, dir)?;
        refit::record_place(ws.repo_loader(), &name, dir)?;
        let repo = ws.load_at_head().block_on().or_failed("open jj's store")?;
        refit::renew_unheld_record(&mut ws, &repo, &git)?;
        let mut session = Self {
            git,
            repo,
            ws,
            dir: dir.to_path_buf(),
        };
        session.take_in()?;
        Ok(session)
    }

    pub(super) fn dir(&self) -> &Path {
        &self.dir
    }

    pub(super) fn name(&self) -> WorkspaceNameBuf {
        self.ws.workspace_name().to_owned()
    }

    /// Import git's refs and this checkout's HEAD, and snapshot its files.
    fn take_in(&mut self) -> Result<(), VcsError> {
        let name = self.name();
        let mut tx = self.repo.start_transaction();
        git::import_refs(tx.repo_mut(), &import_options())
            .block_on()
            .or_failed("take in git's refs")?;
        if let Some(to) = self.moved_elsewhere(tx.repo())? {
            tx.repo_mut()
                .rebase_descendants()
                .block_on()
                .or_failed("take in git's refs")?;
            if tx.repo().has_changes() {
                self.repo = tx
                    .commit("rwv: take in git's refs")
                    .block_on()
                    .or_failed("take in git's refs")?;
            }
            return self.follow(to);
        }
        git::import_head(tx.repo_mut(), &name, &self.dir)
            .block_on()
            .or_failed("take in git's HEAD")?;
        let stands_on = tx.repo().view().git_head(&name).as_normal().cloned();
        let wc = tx.repo().view().get_wc_commit_id(&name).cloned();
        let parents = match &wc {
            Some(wc) => self.commit_by(tx.repo(), wc)?.parent_ids().to_vec(),
            None => Vec::new(),
        };
        let on_root = stands_on.is_none() && parents.is_empty();
        let moved = match &stands_on {
            Some(at) => parents.first() != Some(at),
            None => on_root,
        };
        let mut replaced = None;
        if moved {
            let at = match &stands_on {
                Some(at) => self.commit_by(tx.repo(), at)?,
                None => self.repo.store().root_commit().block_on(),
            };
            let made = tx
                .repo_mut()
                .check_out(name.clone(), &at)
                .block_on()
                .or_failed("stand jj where git stands")?;
            replaced = Some(made);
        }
        tx.repo_mut()
            .rebase_descendants()
            .block_on()
            .or_failed("take in git's refs")?;
        if tx.repo().has_changes() {
            self.repo = tx
                .commit(TAKE_IN)
                .block_on()
                .or_failed("take in what git did")?;
        }
        if let Some(wc) = replaced {
            let mut locked = self
                .ws
                .start_working_copy_mutation()
                .block_on()
                .or_failed("lock jj's working copy")?;
            locked
                .locked_wc()
                .reset(&wc)
                .block_on()
                .or_failed("stand jj where git stands")?;
            locked
                .finish(self.repo.op_id().clone())
                .block_on()
                .or_failed("stand jj where git stands")?;
        }
        self.snapshot()
    }

    pub(super) fn commit_by(&self, repo: &dyn Repo, id: &JjId) -> Result<Commit, VcsError> {
        repo.store()
            .get_commit(id)
            .or_failed(&format!("read commit {}", id.hex()))
    }

    pub(super) fn commit(&self, id: &CommitId) -> Result<Commit, VcsError> {
        self.commit_by(self.repo.as_ref(), &jj_id(id))
    }

    /// The files as they are now, tracked as in `from`; jj's own state of
    /// them is left as it was unless `keep`.
    pub(super) fn files_since(
        &mut self,
        from: &Commit,
        keep: bool,
    ) -> Result<MergedTree, VcsError> {
        let mut locked = self
            .ws
            .start_working_copy_mutation()
            .block_on()
            .or_failed("lock jj's working copy")?;
        locked
            .locked_wc()
            .reset(from)
            .block_on()
            .or_failed("snapshot the files")?;
        let tree =
            outside_the_sparse_set_as_was(&self.git, read_files(&self.git, &mut locked)?, from)?;
        if keep {
            let op = locked.locked_wc().old_operation_id().clone();
            locked
                .finish(op)
                .block_on()
                .or_failed("snapshot the files")?;
        }
        Ok(tree)
    }

    /// The files as jj tracks them: HEAD's, and those a git user staged.
    pub(super) fn snapshot(&mut self) -> Result<(), VcsError> {
        let name = self.name();
        let wc = self.wc()?;
        let mut locked = self
            .ws
            .start_working_copy_mutation()
            .block_on()
            .or_failed("lock jj's working copy")?;
        let tree =
            outside_the_sparse_set_as_was(&self.git, read_files(&self.git, &mut locked)?, &wc)?;
        if tree.tree_ids_and_labels() != wc.tree().tree_ids_and_labels() {
            let mut tx = self.repo.start_transaction();
            tx.set_is_snapshot(true);
            let now = tx
                .repo_mut()
                .rewrite_commit(&wc)
                .block_on()
                .set_tree(tree)
                .write()
                .block_on()
                .or_failed("snapshot the files")?;
            tx.repo_mut()
                .set_wc_commit(name, now.id().clone())
                .or_failed("snapshot the files")?;
            tx.repo_mut()
                .rebase_descendants()
                .block_on()
                .or_failed("snapshot the files")?;
            self.repo = tx
                .commit("rwv: snapshot the files")
                .block_on()
                .or_failed("snapshot the files")?;
        }
        locked
            .finish(self.repo.op_id().clone())
            .block_on()
            .or_failed("snapshot the files")
    }

    /// jj's commit of the checkout's files.
    pub(super) fn wc(&self) -> Result<Commit, VcsError> {
        let id = self
            .repo
            .view()
            .get_wc_commit_id(self.ws.workspace_name())
            .ok_or_else(|| failed("read jj's working copy", "the workspace has none"))?;
        self.commit_by(self.repo.as_ref(), id)
    }

    pub(super) fn transaction(&self) -> Transaction {
        self.repo.start_transaction()
    }

    /// [`Session::write_files`], written down first so that a kill part way is
    /// finished by whoever opens the checkout next. The caller ends it with
    /// [`super::pending::end`] once what it records is written too.
    pub(super) fn settle(
        &mut self,
        tx: Transaction,
        what: &str,
        settle: Settle,
        record: Option<(RecordKey, Stored)>,
    ) -> Result<(), VcsError> {
        let was = head::on(&self.git)?;
        super::pending::begin(
            self.git.git_dir(),
            Some((&was, &settle.to)),
            &settle.moves,
            settle.files.is_some(),
            record,
        )?;
        let git_dir = self.git.git_dir().to_path_buf();
        let written = self.write_files(tx, what, settle);
        if written.is_err() {
            super::pending::end(&git_dir);
        }
        written
    }

    /// Put git, then jj, then the files where `settle` says, all of it under
    /// `what` in jj's operation log.
    ///
    /// The order is the `jj` command's: refs, the operation, the files, and
    /// the index last, so its stat data is that of the files written.
    pub(super) fn write_files(
        &mut self,
        mut tx: Transaction,
        what: &str,
        settle: Settle,
    ) -> Result<(), VcsError> {
        let name = self.name();
        let was = head::on(&self.git)?;
        let before = self.wc()?;
        let files_at = settle.files_at.as_ref().or(was.commit()).cloned();
        let old_head = match &files_at {
            Some(at) => self.commit(at)?.tree(),
            None => self.repo.store().empty_merged_tree(),
        };
        let new_head = match settle.to.commit() {
            Some(at) => self.commit_by(tx.repo(), &jj_id(at))?,
            None => self.repo.store().root_commit().block_on(),
        };
        let stands_on = settle.files.clone().unwrap_or_else(|| new_head.clone());
        let carried = carry(&before.tree(), &old_head, &stands_on.tree())?;
        let Some(carried) = carried else {
            return Err(VcsError::refused(&self.dir, Why::Moved));
        };
        let in_the_way = self.in_the_way(&files_at, &settle)?;
        if !in_the_way.is_empty() {
            return Err(VcsError::refused(&self.dir, Why::EditsHeld(in_the_way)));
        }
        let index_from = index_entries(&self.git, files_at.as_ref())?;
        let outside = sparse::absent(&self.git)?;

        let repo = tx.repo_mut();
        let wc = match carried.tree_ids() == stands_on.tree_ids() {
            true if settle.files.is_some() && stands_on.id() != new_head.id() => {
                repo.edit(name.clone(), &stands_on)
                    .block_on()
                    .or_failed("stand jj on the conflict")?;
                stands_on.clone()
            }
            true => repo
                .check_out(name.clone(), &stands_on)
                .block_on()
                .or_failed("stand jj on the result")?,
            false => {
                let wc = repo
                    .new_commit(vec![stands_on.id().clone()], carried)
                    .set_change_id(before.change_id().clone())
                    .set_predecessors(vec![before.id().clone()])
                    .write()
                    .block_on()
                    .or_failed("carry the edits")?;
                repo.record_abandoned_commit(&before);
                repo.set_wc_commit(name.clone(), wc.id().clone())
                    .or_failed("carry the edits")?;
                wc
            }
        };
        for m in &settle.moves {
            self.tell_jj(repo, m)?;
        }
        repo.set_git_head_target(
            &name,
            match settle.to.commit() {
                Some(at) => RefTarget::normal(jj_id(at)),
                None => RefTarget::absent(),
            },
        );
        repo.rebase_descendants()
            .block_on()
            .or_failed("settle jj's view")?;
        for left in &settle.leaves {
            hide(repo, &jj_id(left));
        }
        git::export_refs(repo).or_failed("settle jj's view")?;

        let moves_in_place = settle.to.branch().is_some() && settle.to.branch() == was.branch();
        let message = settle.message.as_deref().unwrap_or(what);
        head::move_refs(&self.dir, &settle.moves, message)?;
        if !moves_in_place {
            let from = head::on(&self.git)?;
            let from = match was.branch() == from.branch() {
                true => was.clone(),
                false => from,
            };
            head::attach(&self.git, &from, &settle.to, settle.message.as_deref())?;
        }
        self.repo = tx
            .commit(what)
            .block_on()
            .or_failed("commit jj's operation")?;
        let stats = self
            .ws
            .check_out(self.repo.op_id().clone(), None, &wc)
            .block_on()
            .or_failed("write the files")?;
        if stats.skipped_files > 0 {
            return Err(failed(
                "write the files",
                format!("{} files stand in the way", stats.skipped_files),
            ));
        }
        sparse::take_back(self.git.workdir().expect("a checkout has files"), &outside)?;
        self.git = gix_at(&self.dir)?;
        match &settle.files {
            None => index::bring(
                &self.git,
                &index_from,
                &index_entries(&self.git, settle.to.commit())?,
            ),
            Some(files) => {
                let (merged, conflicts) = split(&self.git, &files.tree(), self.repo.as_ref())?;
                self.write_conflict_text(files, &conflicts)?;
                index::reset(&self.git, &merged)?;
                index::mark_unmerged(&self.git, &conflicts)
            }
        }
    }

    /// Rewrite each file jj left conflict markers in as git writes it, where
    /// the conflict has two sides; more sides keep jj's text, which
    /// shows every side.
    fn write_conflict_text(
        &self,
        files: &Commit,
        conflicts: &std::collections::BTreeMap<String, index::Stages>,
    ) -> Result<(), VcsError> {
        let two_sided: std::collections::BTreeSet<String> = {
            use futures::StreamExt as _;
            let mut found = std::collections::BTreeSet::new();
            let tree = files.tree();
            let mut entries = tree.entries();
            while let Some((path, value)) = entries.next().block_on() {
                let value = value.or_failed("read a merged tree")?;
                if !value.is_resolved() && value.simplify().as_slice().len() == 3 {
                    found.insert(path.as_internal_file_string().to_owned());
                }
            }
            found
        };
        let subject = files.description().lines().next().unwrap_or_default();
        let top = self.git.workdir().expect("a checkout has files");
        for (path, stages) in conflicts.iter().filter(|(p, _)| two_sided.contains(*p)) {
            let regular = |s: &Option<(gix::index::entry::Mode, gix::ObjectId)>| {
                s.is_none_or(|(mode, _)| {
                    mode == gix::index::entry::Mode::FILE
                        || mode == gix::index::entry::Mode::FILE_EXECUTABLE
                })
            };
            let [base, ours, theirs] = stages;
            if !(regular(base) && regular(ours) && regular(theirs)) {
                continue;
            }
            let Some(text) = merges::conflict_text(&self.git, path, *stages, subject)? else {
                continue;
            };
            let at = top.join(path);
            if at.is_file() {
                std::fs::write(&at, text).or_failed("write a conflicted file")?;
            }
        }
        Ok(())
    }

    /// The files the move adds that something git does not track stands in
    /// place of: jj would leave each as it is and say only how many.
    pub(super) fn in_the_way(
        &self,
        from: &Option<CommitId>,
        settle: &Settle,
    ) -> Result<Vec<Held>, VcsError> {
        match (&settle.files, settle.to.commit()) {
            (None, Some(at)) => self.in_the_way_of(from, index_entries(&self.git, Some(at))?),
            _ => Ok(Vec::new()),
        }
    }

    /// [`Session::in_the_way`], of a move to the files `gains`.
    pub(super) fn in_the_way_of(
        &self,
        from: &Option<CommitId>,
        gains: index::Entries,
    ) -> Result<Vec<Held>, VcsError> {
        let have = index_entries(&self.git, from.as_ref())?;
        let state = index::open(&self.git)?;
        let staged = index::staged(&state);
        let mut held = Vec::new();
        for (path, entry) in gains {
            if have.contains_key(&path) || staged.contains_key(&path) {
                continue;
            }
            let at = self.dir.join(&path);
            let stands = match index::cut_off_by(&self.dir, &path) {
                Some(above) => !have.contains_key(above),
                None => {
                    let replaced_whole = at.is_dir()
                        && index::files_under(&self.dir, &path)
                            .iter()
                            .all(|file| have.contains_key(file));
                    at.symlink_metadata().is_ok()
                        && !replaced_whole
                        && index::stored(&self.git, &state, &path)? != Some(entry)
                }
            };
            if stands {
                held.push(Held {
                    path,
                    why: HeldWhy::InTheWay,
                });
            }
        }
        Ok(held)
    }

    /// Advance the branch the checkout is on to `id`, a commit of what it
    /// already holds: no file is written, and what else is staged stays.
    pub(super) fn committed(
        &mut self,
        id: &CommitId,
        moved: &head::RefMove,
        message: &str,
        record: Option<(RecordKey, Stored)>,
    ) -> Result<(), VcsError> {
        let name = self.name();
        let was = head::on(&self.git)?;
        let to = match was.branch() {
            Some(branch) => On::Branch {
                name: branch.clone(),
                tip: Some(id.clone()),
            },
            None => On::Detached { at: id.clone() },
        };
        super::pending::begin(
            self.git.git_dir(),
            Some((&was, &to)),
            std::slice::from_ref(moved),
            false,
            record,
        )?;
        let before = self.wc()?;
        let made = self.commit(id)?;
        let mut tx = self.transaction();
        let repo = tx.repo_mut();
        self.tell_jj(repo, moved)?;
        let wc = repo
            .new_commit(vec![made.id().clone()], before.tree())
            .set_change_id(before.change_id().clone())
            .set_predecessors(vec![before.id().clone()])
            .write()
            .block_on()
            .or_failed("commit")?;
        repo.record_abandoned_commit(&before);
        repo.set_wc_commit(name.clone(), wc.id().clone())
            .or_failed("commit")?;
        repo.set_git_head_target(&name, RefTarget::normal(made.id().clone()));
        repo.rebase_descendants()
            .block_on()
            .or_failed("settle jj's view")?;
        git::export_refs(repo).or_failed("settle jj's view")?;
        head::move_refs(&self.dir, std::slice::from_ref(moved), message)?;
        self.repo = tx
            .commit("rwv: commit")
            .block_on()
            .or_failed("commit jj's operation")?;
        let locked = self
            .ws
            .start_working_copy_mutation()
            .block_on()
            .or_failed("lock jj's working copy")?;
        locked
            .finish(self.repo.op_id().clone())
            .block_on()
            .or_failed("commit")
    }

    /// Take the files back to HEAD's commit, tracked edits discarded.
    pub(super) fn discard_edits(&mut self) -> Result<(), VcsError> {
        let name = self.name();
        let wc = self.wc()?;
        let at = head::on(&self.git)?;
        let onto = match at.commit() {
            Some(at) => self.commit(at)?,
            None => self.repo.store().root_commit().block_on(),
        };
        let mut tx = self.transaction();
        tx.repo_mut().record_abandoned_commit(&wc);
        let clean = tx
            .repo_mut()
            .check_out(name, &onto)
            .block_on()
            .or_failed("discard the edits")?;
        tx.repo_mut()
            .rebase_descendants()
            .block_on()
            .or_failed("discard the edits")?;
        self.repo = tx
            .commit("rwv: discard the edits")
            .block_on()
            .or_failed("discard the edits")?;
        self.ws
            .check_out(self.repo.op_id().clone(), None, &clean)
            .block_on()
            .or_failed("discard the edits")?;
        Ok(())
    }

    /// Fill the empty checkout just made at `dir`, standing `on`.
    pub(super) fn born(dir: &Path, on: &On) -> Result<(), VcsError> {
        let git = gix_at(dir)?;
        let was = head::on(&git)?;
        if was != *on {
            head::attach(&git, &was, on, None)?;
        }
        let mut session = Self::open(dir)?;
        session.discard_edits()?;
        let entries = index_entries(&git, on.commit())?;
        index::reset(&gix_at(dir)?, &entries)
    }

    /// Forget this checkout as a jj workspace; its directory goes next.
    pub(super) fn forget_workspace(mut self) -> Result<(), VcsError> {
        let name = self.name();
        let mut tx = self.transaction();
        tx.repo_mut()
            .remove_workspace(&name)
            .block_on()
            .or_failed("forget the jj workspace")?;
        tx.repo_mut()
            .rebase_descendants()
            .block_on()
            .or_failed("forget the jj workspace")?;
        self.repo = tx
            .commit("rwv: remove a checkout")
            .block_on()
            .or_failed("forget the jj workspace")?;
        Ok(())
    }

    /// Move refs no checkout stands on, as one jj operation.
    pub(super) fn move_refs(
        &mut self,
        what: &str,
        moves: &[head::RefMove],
        leaves: &[CommitId],
    ) -> Result<(), VcsError> {
        let mut tx = self.transaction();
        let repo = tx.repo_mut();
        for m in moves {
            self.tell_jj(repo, m)?;
        }
        repo.rebase_descendants()
            .block_on()
            .or_failed("settle jj's view")?;
        for left in leaves {
            hide(repo, &jj_id(left));
        }
        git::export_refs(repo).or_failed("settle jj's view")?;
        head::move_refs_marked(&self.dir, moves, what)?;
        if tx.repo().has_changes() {
            self.repo = tx
                .commit(what)
                .block_on()
                .or_failed("commit jj's operation")?;
        }
        Ok(())
    }

    /// Record in jj's view a branch this session moves in git itself, so that
    /// an export finds nothing left to do.
    pub(super) fn tell_jj(
        &self,
        repo: &mut jj_lib::repo::MutableRepo,
        m: &head::RefMove,
    ) -> Result<(), VcsError> {
        let Some(branch) = m.name.strip_prefix(head::HEADS) else {
            return Ok(());
        };
        let target = match &m.to {
            Some(to) => {
                let commit = self.commit_by(repo, &jj_id(to))?;
                repo.add_head(&commit)
                    .block_on()
                    .or_failed("record a branch's move")?;
                RefTarget::normal(commit.id().clone())
            }
            None => RefTarget::absent(),
        };
        repo.set_local_bookmark_target(RefName::new(branch), target.clone());
        repo.set_git_ref_target(m.name.as_str().as_ref(), target);
        Ok(())
    }
}

fn read_files(
    git: &gix::Repository,
    locked: &mut LockedWorkspace<'_>,
) -> Result<MergedTree, VcsError> {
    let staged = index::staged(&index::open(git)?);
    let tracked: Vec<RepoPathBuf> = staged
        .iter()
        .filter(|(_, (mode, _))| *mode != gix::index::entry::Mode::COMMIT)
        .filter_map(|(path, _)| RepoPathBuf::from_internal_string(path.as_str()).ok())
        .collect();
    let tracked = FilesMatcher::new(&tracked);
    let base_ignores = GitIgnoreFile::empty()
        .chain_with_file(
            RepoPath::root(),
            git.common_dir().join("info").join("exclude"),
        )
        .or_failed("read the ignore rules")?;
    let options = SnapshotOptions {
        base_ignores,
        progress: None,
        start_tracking_matcher: &tracked,
        force_tracking_matcher: &NothingMatcher,
        max_new_file_size: u64::MAX,
    };
    let (tree, _) = locked
        .locked_wc()
        .snapshot(&options)
        .block_on()
        .or_failed("snapshot the files")?;
    Ok(tree)
}

/// Take a commit nothing refers to any more out of jj's view, as an abandon
/// would, without the bookmark moves an abandon brings.
pub(super) fn hide(repo: &mut jj_lib::repo::MutableRepo, left: &JjId) {
    let held = repo
        .view()
        .local_bookmarks()
        .any(|(_, t)| t.present_adds().any(|id| id == left))
        || repo.view().wc_commit_ids().values().any(|id| id == left);
    if !held {
        repo.remove_head(left);
    }
}

/// `repo` without a workspace `name` left by a worktree git removed: jj-lib
/// panics on making a workspace of a name it holds.
fn forget_gone(
    repo: Arc<ReadonlyRepo>,
    name: &WorkspaceName,
) -> Result<Arc<ReadonlyRepo>, VcsError> {
    if repo.view().get_wc_commit_id(name).is_none() {
        return Ok(repo);
    }
    let mut tx = repo.start_transaction();
    tx.repo_mut()
        .remove_workspace(name)
        .block_on()
        .or_failed("forget a gone workspace")?;
    tx.repo_mut()
        .rebase_descendants()
        .block_on()
        .or_failed("forget a gone workspace")?;
    tx.commit("rwv: forget a gone checkout")
        .block_on()
        .or_failed("forget a gone workspace")
}

fn load(settings: &UserSettings, dir: &Path) -> Result<Workspace, VcsError> {
    DefaultWorkspaceLoaderFactory
        .create(dir)
        .or_failed("open jj's workspace")?
        .load(
            settings,
            &default_backend_factories(),
            &default_working_copy_factories(),
        )
        .or_failed("open jj's workspace")
}

/// The edits between `from` and `files`, on `to`; `None` where they overlap
/// what changed.
pub(super) fn carry(
    files: &MergedTree,
    from: &MergedTree,
    to: &MergedTree,
) -> Result<Option<MergedTree>, VcsError> {
    let resolved_in_the_index = files.has_conflict() && !to.has_conflict();
    if files.tree_ids() == from.tree_ids() || resolved_in_the_index {
        return Ok(Some(to.clone()));
    }
    let merged = MergedTree::merge(Merge::from_vec(vec![
        (to.clone(), "the checkout's new commit".to_owned()),
        (from.clone(), "the commit the edits were made on".to_owned()),
        (files.clone(), "the edits".to_owned()),
    ]))
    .block_on()
    .or_failed("carry the edits")?;
    Ok((!merged.has_conflict() || to.has_conflict()).then_some(merged))
}

pub(super) fn index_entries(
    repo: &gix::Repository,
    at: Option<&CommitId>,
) -> Result<index::Entries, VcsError> {
    match at {
        Some(at) => index::entries_of(repo, at),
        None => Ok(index::Entries::new()),
    }
}

fn index_entry(value: &TreeValue) -> Option<(gix::index::entry::Mode, gix::ObjectId)> {
    use gix::index::entry::Mode;
    let id = |bytes: &[u8]| gix::ObjectId::from_bytes_or_panic(bytes);
    Some(match value {
        TreeValue::File {
            id: file,
            executable,
            ..
        } => (
            match executable {
                true => Mode::FILE_EXECUTABLE,
                false => Mode::FILE,
            },
            id(file.as_bytes()),
        ),
        TreeValue::Symlink(link) => (Mode::SYMLINK, id(link.as_bytes())),
        TreeValue::GitSubmodule(at) => (Mode::COMMIT, id(at.as_bytes())),
        TreeValue::Tree(_) => return None,
    })
}

/// A tree as git's index holds it: what merged, and the stages of what did
/// not.
pub(super) fn split(
    git: &gix::Repository,
    tree: &MergedTree,
    _repo: &dyn Repo,
) -> Result<
    (
        index::Entries,
        std::collections::BTreeMap<String, index::Stages>,
    ),
    VcsError,
> {
    use futures::StreamExt as _;
    if let Some(resolved) = tree.tree_ids().as_resolved() {
        let entries =
            index::entries_of_tree(git, gix::ObjectId::from_bytes_or_panic(resolved.as_bytes()))?;
        return Ok((entries, Default::default()));
    }
    let mut merged = index::Entries::new();
    let mut conflicts = std::collections::BTreeMap::new();
    let mut entries = tree.entries();
    while let Some((path, value)) = entries.next().block_on() {
        let value = value.or_failed("read a merged tree")?;
        let path = path.as_internal_file_string().to_owned();
        match value.as_resolved() {
            Some(Some(value)) => {
                if let Some(entry) = index_entry(value) {
                    merged.insert(path, entry);
                }
            }
            Some(None) => {}
            None => {
                let sides = value.simplify();
                // Git's index holds three stages, so a conflict of more sides is shown as its
                // first pair, from the first base; the jj commit keeps every side.
                let [ours, base, theirs, ..] = sides.as_slice() else {
                    return Err(failed(
                        "read a merged tree",
                        "a conflict of fewer than two sides",
                    ));
                };
                let at = |side: &Option<TreeValue>| side.as_ref().and_then(index_entry);
                conflicts.insert(path, [at(base), at(ours), at(theirs)]);
            }
        }
    }
    Ok((merged, conflicts))
}

pub(super) fn signature(who: &config::Who) -> Signature {
    Signature {
        name: who.name.clone(),
        email: who.email.clone(),
        timestamp: Timestamp {
            timestamp: MillisSinceEpoch(who.seconds * 1000),
            tz_offset: who.offset_minutes,
        },
    }
}

pub(super) fn author_of(commit: &Commit) -> [String; 3] {
    let by = commit.author();
    let m = by.timestamp.tz_offset;
    let sign = if m < 0 { '-' } else { '+' };
    [
        by.name.clone(),
        by.email.clone(),
        format!(
            "{} {sign}{:02}{:02}",
            by.timestamp.timestamp.0.div_euclid(1000),
            m.abs() / 60,
            m.abs() % 60
        ),
    ]
}

/// A resolved jj tree, by git's id for it.
pub(super) fn tree_at(session: &Session, id: gix::ObjectId) -> MergedTree {
    MergedTree::resolved(
        session.repo.store().clone(),
        jj_lib::backend::TreeId::from_bytes(id.as_bytes()),
    )
}

pub(super) fn tree_id(tree: &MergedTree) -> Option<gix::ObjectId> {
    tree.tree_ids()
        .as_resolved()
        .map(|id| gix::ObjectId::from_bytes_or_panic(id.as_bytes()))
}

/// `tree` with each path the sparse set leaves out as `wc` has it: no file
/// stands there, which a snapshot reads as a deletion.
fn outside_the_sparse_set_as_was(
    git: &gix::Repository,
    tree: MergedTree,
    wc: &Commit,
) -> Result<MergedTree, VcsError> {
    let outside = sparse::absent(git)?;
    if outside.is_empty() {
        return Ok(tree);
    }
    let mut builder = MergedTreeBuilder::new(tree.clone());
    for path in outside {
        let Ok(path) = RepoPathBuf::from_internal_string(path.as_str()) else {
            continue;
        };
        let was = wc
            .tree()
            .path_value(&path)
            .block_on()
            .or_failed("read a tree")?;
        if builder.set_or_remove_merge(path, was).is_err() {
            return Ok(tree);
        }
    }
    builder
        .write_tree()
        .block_on()
        .or_failed("snapshot the files")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = crate::git::git_command_in_test()
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn commit_editing(dir: &Path, line: &str) -> CommitId {
        git(dir, &["checkout", "-q", "--detach", "base"]);
        std::fs::write(dir.join("f"), format!("{line}\n")).unwrap();
        git(dir, &["commit", "-q", "-am", line]);
        CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap()
    }

    #[test]
    fn an_octopus_of_three_edits_to_one_line_shows_git_its_first_pair_and_the_commit_keeps_all_three(
    ) {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("f"), "base\n").unwrap();
        git(dir, &["add", "f"]);
        git(dir, &["commit", "-q", "-m", "base"]);
        git(dir, &["tag", "base"]);
        let sides: Vec<CommitId> = ["a", "b", "c"]
            .iter()
            .map(|line| commit_editing(dir, line))
            .collect();

        let session = Session::open(dir).unwrap();
        let trees: Vec<MergedTree> = sides
            .iter()
            .map(|side| session.commit(side).unwrap().tree())
            .collect();
        let base = session.commit(&CommitId::parse(&git(dir, &["rev-parse", "base"])).unwrap());
        let base = base.unwrap().tree();
        let label = |what: &str| what.to_owned();
        let octopus = MergedTree::merge(Merge::from_vec(vec![
            (trees[0].clone(), label("a")),
            (base.clone(), label("base")),
            (trees[1].clone(), label("b")),
            (base.clone(), label("base")),
            (trees[2].clone(), label("c")),
        ]))
        .block_on()
        .unwrap();

        let (merged, conflicts) = split(&session.git, &octopus, session.repo.as_ref()).unwrap();
        let blob = |at: &str| {
            gix::ObjectId::from_hex(git(dir, &["rev-parse", &format!("{at}:f")]).as_bytes())
                .unwrap()
        };
        assert!(merged.is_empty(), "{merged:?}");
        let [base_stage, ours_stage, theirs_stage] = conflicts["f"].clone();
        assert_eq!(base_stage.unwrap().1, blob("base"));
        assert_eq!(ours_stage.unwrap().1, blob(sides[0].as_str()));
        assert_eq!(theirs_stage.unwrap().1, blob(sides[1].as_str()));

        let mut tx = session.transaction();
        let written = tx
            .repo_mut()
            .new_commit(sides.iter().map(jj_id).collect(), octopus)
            .write()
            .block_on()
            .unwrap();
        let kept = tx.repo().store().get_commit(written.id()).unwrap().tree();
        let kept_trees: Vec<_> = kept.tree_ids().iter().collect();
        for side in &trees {
            let held = side.tree_ids().as_resolved().unwrap();
            assert!(kept_trees.contains(&held), "{kept_trees:?} lacks {held:?}");
        }
        assert_eq!(kept_trees.len(), 5);
    }
    fn conflicted_file_of(lines: &[&str]) -> String {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("f"), "base\n").unwrap();
        git(dir, &["add", "f"]);
        git(dir, &["commit", "-q", "-m", "base"]);
        git(dir, &["tag", "base"]);
        let sides: Vec<CommitId> = lines.iter().map(|line| commit_editing(dir, line)).collect();
        git(dir, &["checkout", "-q", "--detach", "base"]);

        let mut session = Session::open(dir).unwrap();
        let base = session
            .commit(&CommitId::parse(&git(dir, &["rev-parse", "base"])).unwrap())
            .unwrap()
            .tree();
        let mut terms = Vec::new();
        for (n, side) in sides.iter().enumerate() {
            if n > 0 {
                terms.push((base.clone(), "base".to_owned()));
            }
            terms.push((session.commit(side).unwrap().tree(), format!("side {n}")));
        }
        let tree = MergedTree::merge(Merge::from_vec(terms))
            .block_on()
            .unwrap();
        let mut tx = session.transaction();
        let conflicted = tx
            .repo_mut()
            .new_commit(sides.iter().map(jj_id).collect(), tree)
            .set_description("the incoming subject\n\nand its body\n")
            .write()
            .block_on()
            .unwrap();
        session.repo = tx.commit("test").block_on().unwrap();
        session
            .ws
            .check_out(session.repo.op_id().clone(), None, &conflicted)
            .block_on()
            .unwrap();
        let (_, conflicts) =
            split(&session.git, &conflicted.tree(), session.repo.as_ref()).unwrap();
        session
            .write_conflict_text(&conflicted, &conflicts)
            .unwrap();
        std::fs::read_to_string(dir.join("f")).unwrap()
    }

    #[test]
    fn a_conflict_of_two_sides_is_written_as_git_writes_it() {
        let text = conflicted_file_of(&["a", "b"]);
        assert!(text.starts_with("<<<<<<< HEAD\n"), "{text}");
        assert!(text.contains(">>>>>>> the incoming subject\n"), "{text}");
        assert!(!text.contains("|||||||"), "{text}");
    }

    #[test]
    fn a_conflict_of_three_sides_keeps_every_side_in_the_file() {
        let text = conflicted_file_of(&["a", "b", "c"]);
        for side in ["a", "b", "c"] {
            assert!(
                text.lines().any(|l| l.ends_with(side) || l == side),
                "{side}: {text}"
            );
        }
    }

    #[test]
    fn a_store_hides_jjs_keep_refs_from_decorations_and_transfers() {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("f"), "base\n").unwrap();
        git(dir, &["add", "f"]);
        git(dir, &["commit", "-q", "-m", "base"]);

        Session::open(dir).unwrap();

        for key in ["log.excludeDecoration", "transfer.hideRefs"] {
            assert_eq!(git(dir, &["config", "--get", key]), "refs/jj/keep");
        }
    }
}
