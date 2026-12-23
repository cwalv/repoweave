//! One jj session on a checkout: jj's state brought up to what git did since,
//! one transaction, and the checkout brought to what the transaction made.

use super::present::merges::Stop;
use super::present::names::{self, Names};
use super::present::{
    config, converting, dotjj, head, index, modes, sparse, status, stops, unsupported,
};
use super::records::Stored;
use super::{changed_history, commit_id, failed, gix_at, oid, other_versions, refit, OrFailed};
use crate::vcs::{CommitId, Held, HeldWhy, On, RecordKey, VcsError, Why};
use jj_lib::backend::{
    CopyId, FileId, MillisSinceEpoch, Signature, SymlinkId, Timestamp, TreeValue,
};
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
use std::collections::{BTreeMap, BTreeSet};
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
    pub(super) stop: Option<Stop>,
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
            stop: None,
            files_at: None,
            leaves: Vec::new(),
        }
    }
}

pub(super) fn settings(repo: &gix::Repository) -> Result<UserSettings, VcsError> {
    let who = config::signature(repo);
    let mut stack = StackedConfig::with_defaults();
    let mut layer = ConfigLayer::empty(ConfigSource::User);
    for (key, value) in [
        ("user.name", who.name.as_str()),
        ("user.email", who.email.as_str()),
        ("operation.username", converting::OPERATOR),
        ("ui.conflict-marker-style", "git"),
        ("working-copy.eol-conversion", "none"),
    ] {
        layer
            .set_value(key, value)
            .map_err(|e| failed("set jj up", e))?;
    }
    if modes::are_ignored(repo) {
        layer
            .set_value("working-copy.exec-bit-change", "ignore")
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
    home_unless_bare(repo)?.ok_or_else(|| match config::marked_bare(repo) {
        Some(home) => VcsError::marked_bare(home),
        None => failed("open the store's own checkout", "the store is bare"),
    })
}

/// [`home_of`]. A store that sits apart from its checkout does not name it:
/// `repo` is then known to have one only where it was opened there.
pub(super) fn home_unless_bare(repo: &gix::Repository) -> Result<Option<PathBuf>, VcsError> {
    let main = repo
        .main_repo()
        .or_failed("open the store's own checkout")?;
    Ok(main.workdir().map(Path::to_path_buf))
}

/// Serializes this process's sessions on one store; jj merges what other
/// processes do meanwhile.
pub(super) fn workspace_name(repo: &gix::Repository) -> WorkspaceNameBuf {
    match repo.git_dir() == repo.common_dir() {
        true => WorkspaceName::DEFAULT.to_owned(),
        false => linked_workspace_name(repo.git_dir()),
    }
}

/// The jj workspace of the linked checkout registered in `private_dir`.
pub(super) fn linked_workspace_name(private_dir: &Path) -> WorkspaceNameBuf {
    WorkspaceNameBuf::from(
        private_dir
            .file_name()
            .expect("a worktree's git dir is named")
            .to_string_lossy()
            .into_owned(),
    )
}

impl Session {
    /// Open the checkout at `dir`, making it a jj workspace where it is none,
    /// and take in what git did since jj last looked.
    pub(super) fn open(dir: &Path) -> Result<Self, VcsError> {
        let git = gix_at(dir)?;
        unsupported::at_open(&git, dir)?;
        let settings = settings(&git)?;
        let home = home_of(&git)?;
        other_versions::refuse_a_newer(&home)?;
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
        changed_history::renew_index(&git, &home)?;
        if !dir.join(".jj").exists() {
            let _making = super::pending::Making::begin(git.git_dir())?;
            let repo = latest(&load(&settings, &home)?, &git, &home)?;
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
        let repo = latest(&ws, &git, &home)?;
        let repo = other_versions::put_heads_back(repo, &git)?;
        refit::renew_unheld_record(&mut ws, &repo, &git)?;
        let healed = converting::heal(&mut ws, dir)?;
        let mut session = Self {
            git,
            repo,
            ws,
            dir: dir.to_path_buf(),
        };
        session.take_in()?;
        if healed {
            session.sign_off()?;
        }
        Ok(session)
    }

    /// Bring the checkout to an operation of rwv's, so that the next session
    /// knows it as left by one.
    fn sign_off(&mut self) -> Result<(), VcsError> {
        const WHAT: &str = "take in what jj did";
        self.repo = self
            .transaction()
            .commit(format!("rwv: {WHAT}"))
            .block_on()
            .or_failed(WHAT)?;
        self.ws
            .start_working_copy_mutation()
            .block_on()
            .or_failed(WHAT)?
            .finish(self.repo.op_id().clone())
            .block_on()
            .or_failed(WHAT)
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
        let left_stop = self.left_stop(tx.repo(), wc.as_ref(), stands_on.as_ref())?;
        let on_root = stands_on.is_none() && parents.is_empty();
        let moved = match &stands_on {
            Some(at) => parents.first() != Some(at),
            None => on_root,
        } || left_stop.is_some();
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
        if let Some(copy) = &left_stop {
            hide(tx.repo_mut(), copy);
        }
        self.hide_let_go(tx.repo_mut(), wc.as_ref().filter(|_| moved))?;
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

    /// Whether `wc` is the commit a stop put in jj, as a snapshot may have
    /// rewritten it: its change, on its parent.
    fn is_copy_of_a_stop(&self, wc: &Commit) -> Result<bool, VcsError> {
        let state = super::integrate::read_state(self.git.git_dir());
        let Some(stood) = state.and_then(|state| state.stood) else {
            return Ok(false);
        };
        let copy = self.commit(&stood.copy)?;
        Ok(wc.change_id() == copy.change_id() && wc.parent_ids() == copy.parent_ids())
    }

    fn hide_copy_of_a_stop(
        &self,
        repo: &mut jj_lib::repo::MutableRepo,
        wc: &Commit,
    ) -> Result<(), VcsError> {
        if self.is_copy_of_a_stop(wc)? {
            hide(repo, wc.id());
        }
        Ok(())
    }

    /// The working copy `wc`, where it is a stop's copy and the stop ended
    /// outside rwv: git's files of it are gone, or HEAD is on another commit.
    fn left_stop(
        &self,
        repo: &dyn Repo,
        wc: Option<&JjId>,
        head: Option<&JjId>,
    ) -> Result<Option<JjId>, VcsError> {
        let Some(wc) = wc else {
            return Ok(None);
        };
        let wc = self.commit_by(repo, wc)?;
        let stands = stops::kind(self.git.git_dir()).is_some() && wc.parent_ids().first() == head;
        Ok(match !stands && self.is_copy_of_a_stop(&wc)? {
            true => Some(wc.id().clone()),
            false => None,
        })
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
        let (tree, _) = read_files(&self.git, &mut locked, from)?;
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
        let (tree, amended) = read_files(&self.git, &mut locked, &wc)?;
        let mut stands = wc.clone();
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
            stands = now;
        }
        if amended {
            locked
                .locked_wc()
                .reset(&stands)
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
        let files_at = match index::never_written(&self.git) {
            true => None,
            false => settle.files_at.as_ref().or(was.commit()).cloned(),
        };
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
        self.hold_file_set(&settle)?;
        converting::prepare(&self.ws, &before.tree(), &carried)?;
        let index_from = index_entries(&self.git, files_at.as_ref())?;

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
        self.hide_copy_of_a_stop(repo, &before)?;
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
        self.git = gix_at(&self.dir)?;
        match &settle.files {
            None => index::bring(
                &self.git,
                &index_from,
                &index_entries(&self.git, settle.to.commit())?,
            ),
            Some(files) => match &settle.stop {
                None => index::reset(
                    &self.git,
                    &split(&self.git, &files.tree(), self.repo.as_ref())?.0,
                ),
                Some(stop) => {
                    super::checkout::leave(&self.git, &self.dir, stop)?;
                    let merged = index::entries_of_tree(&self.git, stop.tree)?;
                    index::reset_unmerged(&self.git, &merged, &stop.stages)
                }
            },
        }
    }

    /// Have jj write, of the files `settle` brings, those git would write.
    pub(super) fn hold_file_set(&mut self, settle: &Settle) -> Result<(), VcsError> {
        let (gains, conflicts) = self.brought(settle)?;
        self.hold_files(&gains, &conflicts)
    }

    /// What `settle` leaves in the checkout: the files that are merged, and
    /// the versions of each path in conflict.
    fn brought(
        &self,
        settle: &Settle,
    ) -> Result<(index::Entries, BTreeMap<String, index::Stages>), VcsError> {
        match (&settle.files, &settle.stop) {
            (Some(_), Some(stop)) => Ok((
                index::entries_of_tree(&self.git, stop.tree)?,
                stop.stages.clone(),
            )),
            (Some(files), None) => split(&self.git, &files.tree(), self.repo.as_ref()),
            (None, _) => Ok((
                index_entries(&self.git, settle.to.commit())?,
                Default::default(),
            )),
        }
    }

    fn hold_files(
        &mut self,
        gains: &index::Entries,
        conflicts: &BTreeMap<String, index::Stages>,
    ) -> Result<(), VcsError> {
        let state = index::open(&self.git)?;
        let set = sparse::FileSet::of(&self.git, &state, gains, conflicts)?;
        let stands = self.wc()?;
        let mut locked = self
            .ws
            .start_working_copy_mutation()
            .block_on()
            .or_failed("lock jj's working copy")?;
        if !set.hold(locked.locked_wc(), &stands)? {
            return Ok(());
        }
        // Whatever jj has no record of, its command reads again, unconverted.
        snapshot_tracked(&self.git, &mut locked, &index::staged(&state))?;
        let op = locked.locked_wc().old_operation_id().clone();
        locked.finish(op).block_on().or_failed("write the files")
    }

    /// The files the move adds that something git does not track stands in
    /// place of: jj would leave each as it is and say only how many.
    pub(super) fn in_the_way(
        &self,
        from: &Option<CommitId>,
        settle: &Settle,
    ) -> Result<Vec<Held>, VcsError> {
        let (mut gains, conflicts) = self.brought(settle)?;
        // No file that stands there holds what a stop leaves.
        let written = (gix::index::entry::Mode::FILE, self.git.object_hash().null());
        gains.extend(conflicts.into_keys().map(|path| (path, written)));
        self.in_the_way_of(from, gains)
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
        let added = |path: &&String| {
            !have.contains_key(*path)
                && !staged.contains_key(*path)
                && names::occupied(&self.dir, path)
        };
        let added: Vec<&String> = gains.keys().filter(added).collect();
        if added.is_empty() {
            return Ok(Vec::new());
        }
        let mut held = BTreeSet::new();
        let names = Names::new(&self.dir, have.keys().chain(staged.keys()));
        for path in added {
            if index::stored(&self.git, &state, path)?.as_ref() == gains.get(path) {
                continue;
            }
            held.extend(names.in_the_way(path));
            // The path is to take the file of another that stays, whose edit nothing would hold.
            if let Some(other) = names.owner(path).filter(|other| gains.contains_key(*other)) {
                let edited = index::stored(&self.git, &state, other)?.as_ref() != have.get(other);
                if names.is_spelled(path) && edited {
                    held.insert(path.clone());
                }
            }
        }
        let why = HeldWhy::InTheWay;
        let held = held.into_iter().map(|path| Held { path, why });
        status::telling_ignored(&self.git, held.collect())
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
        let gains = index_entries(&self.git, at.commit())?;
        let state = index::open(&self.git)?;
        let mut unresolved = index::unmerged(&state);
        sparse::clear_left_out(&self.git, unresolved.keys())?;
        unresolved.retain(|_, stages| sparse::is_pointer(stages));
        self.hold_files(&gains, &unresolved)?;
        converting::prepare(&self.ws, &wc.tree(), &onto.tree())?;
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

    /// Forget the jj workspace `name`, whose checkout git no longer registers.
    pub(super) fn forget_gone(&mut self, name: &WorkspaceName) -> Result<(), VcsError> {
        self.repo = forget_gone(self.repo.clone(), name)?;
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

/// Refuse to put `to` on `branch`, now at `from`, where a commit that brings
/// is in conflict in jj: git reads its tree as jj's own `.jjconflict-*`
/// directories.
pub(super) fn refuse_conflicted(
    git: &gix::Repository,
    branch: &str,
    from: Option<&CommitId>,
    to: &CommitId,
) -> Result<(), VcsError> {
    let mut brought = vec![oid(to)];
    if let Some(from) = from {
        let walk = git.rev_walk([oid(to)]).with_hidden([oid(from)]).all();
        brought = walk
            .or_failed("walk history")?
            .map(|info| info.map(|info| info.id))
            .collect::<Result<_, _>>()
            .or_failed("walk history")?;
    }
    for id in brought {
        let commit = git.find_commit(id).or_failed("read a commit")?;
        let read = commit.decode().or_failed("read a commit")?;
        if read.extra_headers().find("jj:trees").is_some() {
            return Err(failed(
                format!("put {} on {branch}", commit_id(id).short()),
                "jj holds it in conflict; resolve it, and put the resolution into it with \
                 `jj squash`",
            ));
        }
    }
    Ok(())
}

/// The files as they stand, tracked as in `on` and as git's index says, and
/// whether that is other than jj's own state of them now holds.
fn read_files(
    git: &gix::Repository,
    locked: &mut LockedWorkspace<'_>,
    on: &Commit,
) -> Result<(MergedTree, bool), VcsError> {
    let state = index::open(git)?;
    let held = match tree_id(&on.tree()) {
        Some(id) => index::entries_of_tree(git, id)?,
        None => index::Entries::new(),
    };
    let unresolved = index::unmerged(&state);
    let set = sparse::FileSet::of(git, &state, &held, &unresolved)?;
    set.hold(locked.locked_wc(), on)?;
    let staged = index::staged(&state);
    let tree = snapshot_tracked(git, locked, &staged)?;
    let pointers = staged
        .iter()
        .chain(&held)
        .filter(|(_, (mode, _))| *mode == gix::index::entry::Mode::COMMIT)
        .map(|(path, _)| path);
    let unread: Vec<&String> = pointers
        .chain(set.outside())
        .filter(|path| !unresolved.contains_key(*path))
        .collect();
    as_staged(git, tree, unread, &staged)
}

/// jj's snapshot of the files it tracks and of those `staged`.
fn snapshot_tracked(
    git: &gix::Repository,
    locked: &mut LockedWorkspace<'_>,
    staged: &index::Entries,
) -> Result<MergedTree, VcsError> {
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

/// `tree` with each of `paths` as `staged` has it, and whether it differed.
fn as_staged(
    git: &gix::Repository,
    tree: MergedTree,
    mut paths: Vec<&String>,
    staged: &index::Entries,
) -> Result<(MergedTree, bool), VcsError> {
    if let Some(id) = tree_id(&tree).filter(|_| !paths.is_empty()) {
        let held = index::entries_of_tree(git, id)?;
        paths.retain(|path| held.get(*path) != staged.get(*path));
    }
    let mut builder = MergedTreeBuilder::new(tree.clone());
    let mut differs = false;
    for path in paths {
        let Ok(at) = RepoPathBuf::from_internal_string(path.as_str()) else {
            continue;
        };
        let held = tree.path_value(&at).block_on().or_failed("read a tree")?;
        if matches!(held.as_normal(), Some(TreeValue::Tree(_))) {
            continue;
        }
        let value = Merge::resolved(staged.get(path).and_then(tree_value));
        if value != held {
            differs = true;
            builder
                .set_or_remove_merge(at, value)
                .or_failed("snapshot the files")?;
        }
    }
    let tree = match differs {
        true => builder
            .write_tree()
            .block_on()
            .or_failed("snapshot the files")?,
        false => tree,
    };
    Ok((tree, differs))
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

pub(super) fn load(settings: &UserSettings, dir: &Path) -> Result<Workspace, VcsError> {
    let mut working_copies = default_working_copy_factories();
    working_copies.insert("local".to_owned(), Box::new(converting::Factory));
    DefaultWorkspaceLoaderFactory
        .create(dir)
        .or_failed("open jj's workspace")?
        .load(settings, &default_backend_factories(), &working_copies)
        .or_failed("open jj's workspace")
}

/// Refuse a store that lacks what jj names, as [`Session::open`] does, for a
/// verb that only reads, and say what a write there would first put back or
/// refuse over. Where jj has no store yet, or a half-made one, the next write
/// makes it.
pub(super) fn read_store(git: &gix::Repository) -> Result<Option<String>, VcsError> {
    let Some(home) = home_unless_bare(git)?.filter(|home| home.join(".jj").exists()) else {
        return Ok(None);
    };
    if let Some(newer) = other_versions::written_by_a_newer(&home) {
        return Ok(Some(newer));
    }
    let Ok(ws) = load(&settings(git)?, &home) else {
        return Ok(None);
    };
    changed_history::refuse_commits_git_lacks(ws.repo_loader(), git, &home)?;
    other_versions::heads_to_put_back(ws.repo_loader(), git, &home)
}

/// The store of `ws`, whose checkout is `home`, at jj's latest operation.
fn latest(
    ws: &Workspace,
    git: &gix::Repository,
    home: &Path,
) -> Result<Arc<ReadonlyRepo>, VcsError> {
    changed_history::refuse_commits_git_lacks(ws.repo_loader(), git, home)?;
    other_versions::load_at_head(ws.repo_loader(), Some(ws.workspace_name()), home)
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

pub(super) fn tree_value(
    (mode, id): &(gix::index::entry::Mode, gix::ObjectId),
) -> Option<TreeValue> {
    use gix::index::entry::Mode;
    let file = |executable| TreeValue::File {
        id: FileId::from_bytes(id.as_bytes()),
        executable,
        copy_id: CopyId::placeholder(),
    };
    Some(match *mode {
        Mode::FILE => file(false),
        Mode::FILE_EXECUTABLE => file(true),
        Mode::SYMLINK => TreeValue::Symlink(SymlinkId::from_bytes(id.as_bytes())),
        Mode::COMMIT => TreeValue::GitSubmodule(JjId::from_bytes(id.as_bytes())),
        _ => return None,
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
        std::fs::read_to_string(dir.join("f")).unwrap()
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
    fn a_users_own_hide_refs_and_exclusions_stay_beside_the_keep_refs() {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("f"), "base\n").unwrap();
        git(dir, &["add", "f"]);
        git(dir, &["commit", "-q", "-m", "base"]);
        git(dir, &["config", "transfer.hideRefs", "refs/mine"]);
        git(dir, &["config", "log.excludeDecoration", "refs/theirs"]);

        Session::open(dir).unwrap();
        dotjj::hide_keep_refs(dir.join(".git").as_path()).unwrap();

        for (key, own) in [
            ("transfer.hideRefs", "refs/mine"),
            ("log.excludeDecoration", "refs/theirs"),
        ] {
            let held = git(dir, &["config", "--get-all", key]);
            assert_eq!(held.lines().collect::<Vec<_>>(), [own, "refs/jj/keep"]);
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
