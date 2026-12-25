//! One jj session on a checkout: jj's state brought up to what git did since,
//! one transaction, and the checkout brought to what the transaction made.

use super::change::{CheckoutChange, Edits, Shown, Stand, Stop, StoreChange};
use super::changed_elsewhere::{Beside, Changed};
use super::checkout::Fill;
use super::hold::Hold;
use super::moved_elsewhere::conflicts_of;
use super::present::names::{self, Names};
use super::present::second_opinion::{self, Decides};
use super::present::unsettled::{self, Asked, AtOpen};
use super::present::{
    blobs, config, converting, dotjj, head, index, merges, modes, sparse, status, stops,
    unsupported,
};
use super::three::{self, Settled};
use super::write::Said;
use super::{
    changed_history, commit_id, failed, gix_at, long_paths, oid, other_versions, pending, reach,
    refit, write, OrFailed,
};
use crate::vcs::{CommitId, Edit, Held, HeldWhy, On, VcsError};
use jj_lib::backend::{
    BackendError, BackendResult, CopyId, FileId, MergedTreeValue, MillisSinceEpoch, Signature,
    SymlinkId, Timestamp, TreeValue,
};
use jj_lib::commit::Commit;
use jj_lib::config::{ConfigLayer, ConfigSource, StackedConfig};
use jj_lib::default_backend_factories::{
    default_working_copy_factories, default_working_copy_factory,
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
use jj_lib::repo::{MutableRepo, ReadonlyRepo, Repo};
use jj_lib::repo_path::{RepoPath, RepoPathBuf};
use jj_lib::settings::UserSettings;
use jj_lib::transaction::Transaction;
use jj_lib::working_copy::{LockedWorkingCopy, SnapshotOptions, WorkingCopyFactory as _};
use jj_lib::workspace::{
    DefaultWorkspaceLoaderFactory, LockedWorkspace, Workspace, WorkspaceLoaderFactory,
};
use pollster::FutureExt as _;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(super) const TAKE_IN: &str = "rwv: take in what git did";
pub(super) const HEAL: &str = "rwv: take in what jj did";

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
    /// The store's locks, let go with the last session on it. `None` in one
    /// that only reads.
    hold: Option<Hold>,
    /// Where its own checkout stood when opened, or last written.
    stood: Option<On>,
    /// What was staged then in a checkout stopped on a conflict, where it is
    /// the resolution.
    pub(super) resolved: Option<index::Entries>,
}

/// Where a session's own checkout goes.
pub(super) struct Settle {
    pub(super) to: On,
    pub(super) moves: Vec<head::RefMove>,
    /// The log entry; `None` for the one a checkout between branches writes.
    pub(super) message: Option<String>,
    /// The commit whose tree the files take where it is not the one HEAD
    /// stands on: a conflicted commit, or a merge not yet made. jj's working
    /// copy is that commit itself, so jj's own rule for HEAD, the first parent
    /// of the working copy, is git's for a stop.
    pub(super) files: Option<CommitId>,
    /// What the stop there shows git, where jj's own reading of `files` is not
    /// git's.
    pub(super) shows: Option<merges::Stop>,
    /// The commit the files were last brought to, where HEAD's branch moved
    /// on without them.
    pub(super) files_at: Option<CommitId>,
    /// Commits a rewrite left behind, hidden from jj where nothing holds them.
    pub(super) leaves: Vec<CommitId>,
    /// Commits on no branch that jj goes on listing.
    pub(super) lists: Vec<CommitId>,
    pub(super) copies: Vec<(CommitId, Option<CommitId>)>,
    pub(super) edits: Edits,
    pub(super) stop: Stop,
    pub(super) clears: Vec<String>,
    pub(super) takes: Option<CommitId>,
    /// It follows a move the user made.
    pub(super) unlogged: bool,
}

impl Settle {
    pub(super) fn at(to: On) -> Self {
        Self {
            to,
            moves: Vec::new(),
            message: None,
            files: None,
            shows: None,
            files_at: None,
            leaves: Vec::new(),
            lists: Vec::new(),
            copies: Vec::new(),
            edits: Edits::Carried,
            stop: Stop::Stays,
            clears: Vec::new(),
            takes: None,
            unlogged: false,
        }
    }

    fn of(self, dir: &Path, was: &On, unfilled: bool) -> StoreChange {
        StoreChange {
            refs: self.moves,
            checkouts: vec![CheckoutChange {
                dir: dir.to_path_buf(),
                from: Stand {
                    files: self.files_at,
                    unfilled,
                    ..Stand::of(was)
                },
                to: Stand {
                    files: self.files,
                    ..Stand::of(&self.to)
                },
                edits: self.edits,
                stop: self.stop,
                clears: self.clears,
                shows: self.shows.as_ref().map(Shown::of),
                takes: self.takes,
                leaves: None,
            }],
            copies: self.copies,
            hides: self.leaves,
            lists: self.lists,
            unlogged: self.unlogged,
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
    for (key, value) in config::signing(repo)? {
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
        Self::deciding(dir, Decides::Manifest)
    }

    /// [`Session::open`], whose merges ask rwv what `decides` says.
    pub(super) fn deciding(dir: &Path, decides: Decides) -> Result<Self, VcsError> {
        unsupported::at_open(&gix_at(dir)?, dir)?;
        let mut session = Self::held(dir, decides)?;
        session.wait_for_jj_files()?;
        refit::renew_unheld_record(&mut session.ws, &session.repo, &session.git)?;
        session.stood = Some(head::on(&session.git)?);
        let healed = session.heal()?;
        session.take_in()?;
        if healed {
            session.sign_off()?;
        }
        session.stands()?;
        Ok(session)
    }

    /// Bring the checkout to an operation of rwv's, so that the next session
    /// knows it as left by one.
    fn sign_off(&mut self) -> Result<(), VcsError> {
        self.repo = self.transaction().commit(HEAL).block_on().or_failed(HEAL)?;
        self.ws
            .start_working_copy_mutation()
            .block_on()
            .or_failed(HEAL)?
            .finish(self.repo.op_id().clone())
            .block_on()
            .or_failed(HEAL)
    }

    /// Open the store of the checkout `home` alone, for what moves no checkout:
    /// git's refs are taken in, and no checkout's HEAD or files are looked at.
    pub(super) fn of_store(home: &Path) -> Result<Self, VcsError> {
        let mut session = Self::held(home, Decides::Manifest)?;
        session.import_refs()?;
        Ok(session)
    }

    /// Open the store to read it as jj's last operation left it, with no lock
    /// taken. A store jj does not know yet is made its own first.
    pub(super) fn to_read(git: &gix::Repository) -> Result<Self, VcsError> {
        let home = home_of(git)?;
        let made = home.join(".jj").join("repo").exists();
        if !made || pending::is_half_made(git.common_dir()) {
            return Self::of_store(&home);
        }
        other_versions::refuse_a_newer(&home)?;
        let git = gix_at(&home)?;
        let ws = load(&settings(&git)?, &home)?;
        let loader = ws.repo_loader();
        let heads = loader
            .op_heads_store()
            .get_op_heads()
            .block_on()
            .or_failed("open jj's store")?;
        let [head, ..] = heads.as_slice() else {
            return Err(failed("open jj's store", "it names no operation"));
        };
        let op = loader
            .load_operation(head)
            .block_on()
            .or_failed("open jj's store")?;
        let repo = loader
            .load_at(&op)
            .block_on()
            .or_failed("open jj's store")?;
        Ok(Self {
            git,
            repo,
            ws,
            dir: home,
            hold: None,
            stood: None,
            resolved: None,
        })
    }

    /// The workspace at `dir`, the store's locks taken first: from here to the
    /// load, this may write to `.jj`.
    fn held(dir: &Path, decides: Decides) -> Result<Self, VcsError> {
        let hold = pending::enter(&gix_at(dir)?)?;
        let git = gix_at(dir)?;
        unsupported::at_open(&git, dir)?;
        let settings = settings(&git)?;
        let home = home_of(&git)?;
        other_versions::refuse_a_newer(&home)?;
        let name = workspace_name(&git);
        pending::unmake_half_made(&hold, &home, git.common_dir())?;
        pending::unmake_half_made(&hold, dir, git.git_dir())?;
        if !home.join(".jj").join("repo").exists() {
            let _making = pending::Making::begin(git.common_dir())?;
            long_paths::make_store(&settings, &home, git.common_dir())?;
            dotjj::hide(&home)?;
            dotjj::hide_keep_refs(git.common_dir())?;
        }
        hold.with_jj()?;
        changed_history::renew_index(&git, &home)?;
        if !dir.join(".jj").exists() {
            let _making = pending::Making::begin(git.git_dir())?;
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
        let ws = load_deciding(&settings, dir, decides)?;
        refit::record_place(ws.repo_loader(), &name, dir)?;
        let repo = latest(&ws, &git, &home)?;
        let repo = other_versions::put_heads_back(repo, &git)?;
        Ok(Self {
            git,
            repo,
            ws,
            dir: dir.to_path_buf(),
            hold: Some(hold),
            stood: None,
            resolved: None,
        })
    }

    pub(super) fn hold(&self) -> Result<Hold, VcsError> {
        self.hold
            .clone()
            .ok_or_else(|| failed("write to the store", "it was opened to be read"))
    }

    pub(super) fn import_refs(&mut self) -> Result<(), VcsError> {
        let mut tx = self.transaction();
        git::import_refs(tx.repo_mut(), &import_options())
            .block_on()
            .or_failed("take in git's refs")?;
        tx.repo_mut()
            .rebase_descendants()
            .block_on()
            .or_failed("take in git's refs")?;
        self.hide_let_go(tx.repo_mut(), None)?;
        if tx.repo().has_changes() {
            self.repo = tx
                .commit("rwv: take in git's refs")
                .block_on()
                .or_failed("take in git's refs")?;
        }
        Ok(())
    }

    fn stands(&mut self) -> Result<(), VcsError> {
        self.stood = Some(head::on(&self.git)?);
        self.resolved = match stops::kind(self.git.git_dir()) {
            Some(_) => Some(index::staged(&index::open(&self.git)?)),
            None => None,
        };
        Ok(())
    }

    /// Whether its checkout still stood where `seen` says when opened.
    pub(super) fn stood_on(&self, seen: &On) -> bool {
        self.stood.as_ref() == Some(seen)
    }

    /// Where its own checkout stood when opened, or last written.
    pub(super) fn on(&self) -> Option<&On> {
        self.stood.as_ref()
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
        let mut tx = self.transaction();
        git::import_refs(tx.repo_mut(), &import_options())
            .block_on()
            .or_failed("take in git's refs")?;
        let to = self.moved_elsewhere(tx.repo())?;
        let changed = self.changed_elsewhere()?;
        if let Some(to) = to {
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
            return self.follow(to, changed);
        }
        if changed.is_some() {
            drop(tx);
            self.snapshot_beside(changed)?;
            self.load_again()?;
            return self.take_in();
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
            write::step("head-taken-in", &self.dir)?;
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
        // One that does not read says so where the stop it is of still stands.
        let state = super::integrate::read_state(self.git.git_dir());
        let Some(stood) = state.ok().flatten().and_then(|state| state.stood) else {
            return Ok(false);
        };
        let copy = self.commit(&stood.copy)?;
        Ok(wc.change_id() == copy.change_id() && wc.parent_ids() == copy.parent_ids())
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
        self.snapshot_beside(None)
    }

    /// [`Self::snapshot`], and what jj changed of the files from elsewhere.
    pub(super) fn snapshot_beside(&mut self, changed: Option<Changed>) -> Result<(), VcsError> {
        self.wait_for_jj_files()?;
        let name = self.name();
        let wc = self.wc()?;
        let store = self.ws.repo_loader().store().clone();
        let changed = changed.map(|changed| changed.through(&store)).transpose()?;
        // After a move jj has a new commit for the files already.
        let own = match &changed {
            Some(changed) if changed.now.id() == wc.id() => changed.was.clone(),
            _ => wc.clone(),
        };
        let mut tx = self.transaction();
        let mut locked = self
            .ws
            .start_working_copy_mutation()
            .block_on()
            .or_failed("lock jj's working copy")?;
        let (files, amended) = read_files(&self.git, &mut locked, &own)?;
        let beside = match &changed {
            Some(changed) => Some(changed.beside(&self.git, &files)?),
            None => None,
        };
        let (from, tree) = match &beside {
            Some(Beside::Both(both)) => (wc.clone(), both),
            _ => (own, &files),
        };
        let is_joined = matches!(beside, Some(Beside::Both(_)));
        let parents = match (&beside, &changed) {
            (Some(Beside::Later), Some(changed)) => changed.now.parent_ids(),
            _ => from.parent_ids(),
        };
        let mut stands = from.clone();
        if tree.tree_ids_and_labels() != from.tree().tree_ids_and_labels()
            || parents != from.parent_ids()
        {
            tx.set_is_snapshot(!is_joined);
            // One made just now of jj's record of the files is in no index.
            let is_known = tx.repo().index().has_id(from.id()).block_on();
            if !is_known.or_failed("snapshot the files")? {
                tx.repo_mut()
                    .add_head(&from)
                    .block_on()
                    .or_failed("snapshot the files")?;
            }
            stands = written(tx.repo_mut(), &from, parents, tree.clone())
                .or_failed("snapshot the files")?;
        }
        let is_kept = beside.is_some() && !is_joined;
        if let (Some(changed), Some(beside)) = (&changed, &beside) {
            changed.tell(&self.dir, beside, &files, &stands)?;
        }
        let is_apart = changed
            .as_ref()
            .is_some_and(|c| ![wc.id(), stands.id()].contains(&c.now.id()));
        if stands.id() != wc.id() || is_kept || is_apart {
            let repo = tx.repo_mut();
            repo.add_head(&stands)
                .block_on()
                .or_failed("snapshot the files")?;
            repo.set_wc_commit(name, stands.id().clone())
                .or_failed("snapshot the files")?;
            match &changed {
                Some(changed) if is_kept => repo
                    .add_head(&changed.now)
                    .block_on()
                    .or_failed("snapshot the files")?,
                Some(changed) if is_apart => {
                    repo.set_rewritten_commit(changed.now.id().clone(), stands.id().clone());
                }
                _ => {}
            }
            repo.rebase_descendants()
                .block_on()
                .or_failed("snapshot the files")?;
            self.repo = tx
                .commit("rwv: snapshot the files")
                .block_on()
                .or_failed("snapshot the files")?;
            write::step("snapshot-published", &self.dir)?;
        }
        if is_joined {
            let stands = store
                .get_commit(stands.id())
                .or_failed("snapshot the files")?;
            Self::write_files(&self.git, locked.locked_wc(), &files, &stands)?;
            write::step("snapshot-written", &self.dir)?;
        } else if amended {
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

    /// Try jj's lock on the checkout's files, all else let go between two
    /// tries: a `jj` command that has it may be waiting for the store.
    pub(super) fn wait_for_jj_files(&mut self) -> Result<(), VcsError> {
        let hold = self.hold()?;
        let mut waited = false;
        write::patiently(&hold, || {
            write::try_jj_files(&self.dir).inspect_err(|_| waited = true)
        })?;
        if waited {
            self.load_again()?;
            self.catch_up()?;
        }
        Ok(())
    }

    /// The files' record and the store as they are now, both read through the
    /// store the session was opened with, whose merges ask rwv what it decides.
    pub(super) fn load_again(&mut self) -> Result<(), VcsError> {
        const WHAT: &str = "read jj's record of the files";
        self.reload()?;
        let jj = self.repo.loader().clone();
        let root = self.ws.workspace_root();
        let files = converting::Factory
            .load_working_copy(
                jj.store().clone(),
                root.to_owned(),
                root.join(".jj").join("working_copy"),
                jj.settings(),
            )
            .or_failed(WHAT)?;
        let shared = self.ws.repo_path().to_owned();
        self.ws = Workspace::new(root, shared, files, jj).or_failed(WHAT)?;
        Ok(())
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

    /// Those of `paths` that are no file in jj's record of the checkout.
    pub(super) fn has_no_record_of(&self, paths: &[String]) -> Result<Vec<String>, VcsError> {
        const WHAT: &str = "read jj's record of the files";
        let tree = self.wc()?.tree();
        let mut none = Vec::new();
        for path in paths {
            let at = RepoPathBuf::from_internal_string(path.as_str()).or_failed(WHAT)?;
            if tree.path_value(&at).block_on().or_failed(WHAT)?.is_absent() {
                none.push(path.clone());
            }
        }
        Ok(none)
    }

    pub(super) fn transaction(&self) -> Transaction {
        let mut tx = self.repo.start_transaction();
        tx.set_workspace_name(self.ws.workspace_name());
        label(&mut tx, crate::oplog::running::label());
        tx
    }

    /// Bring this checkout, and the branches named, to where `settle` says.
    pub(super) fn settle(&mut self, settle: Settle, said: Said<'_>) -> Result<(), VcsError> {
        let said = Said {
            log: settle.message.clone(),
            ..said
        };
        let stood = self.stood.as_ref();
        let stood = stood.ok_or_else(|| failed("move a checkout", "its store alone is open"))?;
        let change = settle.of(&self.dir, stood, index::never_written(&self.git));
        self.write(&change, said)?;
        self.stands()
    }

    /// Bring HEAD of the checkout at `dir`, which stands `on`, to where `settle`
    /// says. Its files are not read: it stands on the same commit before and
    /// after.
    pub(super) fn settle_head(
        dir: &Path,
        on: &On,
        settle: Settle,
        said: Said<'_>,
    ) -> Result<(), VcsError> {
        let settle = Settle {
            edits: Edits::Stay,
            ..settle
        };
        let said = Said {
            log: settle.message.clone(),
            ..said
        };
        let change = settle.of(dir, on, false);
        Ok(Self::of_store(&home_of(&gix_at(dir)?)?)?.write(&change, said)?)
    }

    /// Fill the empty checkout just made at `dir`, standing `on`: what `fill` can
    /// place, and the rest written.
    pub(super) fn born(dir: &Path, on: &On, fill: Option<Fill<'_>>) -> Result<(), VcsError> {
        let settle = Settle {
            edits: Edits::Dropped,
            ..Settle::at(on.clone())
        };
        let said = Said {
            fill,
            ..Said::of("rwv: make a checkout")
        };
        Self::open(dir)?.settle(settle, said)
    }

    /// Stand HEAD of the checkout at `dir`, which is on `on`'s commit, on `on`,
    /// `moves` made with it. Its files stay as they are.
    pub(super) fn stand(dir: &Path, on: &On, moves: Vec<head::RefMove>) -> Result<(), VcsError> {
        let settle = Settle {
            edits: Edits::Stay,
            moves,
            ..Settle::at(on.clone())
        };
        Self::open(dir)?.settle(settle, Said::of("rwv: make a checkout"))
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
        self.write(&StoreChange::of_refs(moves, leaves), Said::of(what))
            .map_err(Into::into)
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

/// Whether jj holds the commit in conflict. Git reads such a tree as files of
/// jj's own.
pub(super) fn is_conflicted(git: &gix::Repository, id: gix::ObjectId) -> Result<bool, VcsError> {
    let commit = git.find_commit(id).or_failed("read a commit")?;
    let read = commit.decode().or_failed("read a commit")?;
    Ok(read.extra_headers().find("jj:trees").is_some())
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
    let mut brought = vec![to.clone()];
    if let Some(from) = from {
        brought = reach::beyond(git, [oid(to)], [oid(from)], reach::Parents::All)?
            .map(|info| Ok(commit_id(info?.id)))
            .collect::<Result<_, VcsError>>()?;
        brought.reverse();
    }
    let brought: Vec<Asked> = brought.into_iter().map(Asked::alone).collect();
    unsettled::refuse(git, format!("put {} on {branch}", to.short()), &brought)
}

/// Have `tx` say which log entry and verb it is of.
pub(super) fn label(tx: &mut Transaction, by: Option<String>) {
    if let Some(by) = by {
        tx.set_attribute("rwv".to_owned(), by);
    }
}

/// What stands where a move from the files `have` to `gains` adds one, and is
/// no file git tracks: jj would leave each as it is and say only how many.
pub(super) fn in_the_way(
    git: &gix::Repository,
    state: &gix::index::File,
    have: &index::Entries,
    gains: &index::Entries,
) -> Result<Vec<Held>, VcsError> {
    let top = git.workdir().expect("a checkout has files");
    let staged = index::staged(state);
    let added = |path: &&String| {
        !have.contains_key(*path) && !staged.contains_key(*path) && names::occupied(top, path)
    };
    let added: Vec<&String> = gains.keys().filter(added).collect();
    if added.is_empty() {
        return Ok(Vec::new());
    }
    let mut files = index::Files::of(git, state)?;
    let mut held = BTreeSet::new();
    let names = Names::new(top, have.keys().chain(staged.keys()));
    for path in added {
        if files.entry(path)?.as_ref() == gains.get(path) {
            continue;
        }
        held.extend(names.in_the_way(path));
        // The path is to take the file of another that stays, whose edit nothing would hold.
        if let Some(other) = names.owner(path).filter(|other| gains.contains_key(*other)) {
            let edited = files.entry(other)?.as_ref() != have.get(other);
            if names.is_spelled(path) && edited {
                held.insert(path.clone());
            }
        }
    }
    let why = HeldWhy::InTheWay;
    let held = held.into_iter().map(|path| Held { path, why });
    status::telling_ignored(git, held.collect())
}

/// [`in_the_way`] of a move between two commits, `None` one with no files.
pub(super) fn in_the_way_between(
    git: &gix::Repository,
    state: &gix::index::File,
    from: Option<&CommitId>,
    to: Option<&CommitId>,
) -> Result<Vec<Held>, VcsError> {
    let (was, goes) = (
        blobs::tree_or_empty(git, from)?,
        blobs::tree_or_empty(git, to)?,
    );
    if !any_stands(git, blobs::added(git, Some(was), goes)?) {
        return Ok(Vec::new());
    }
    in_the_way(
        git,
        state,
        &index_entries(git, from)?,
        &index_entries(git, to)?,
    )
}

/// Whether anything stands at one of `paths`.
pub(super) fn any_stands(git: &gix::Repository, paths: impl IntoIterator<Item = String>) -> bool {
    let top = git.workdir().expect("a checkout has files");
    paths.into_iter().any(|path| names::occupied(top, &path))
}

/// The files as they stand, tracked as in `on` and as git's index says, and
/// whether that is other than jj's own state of them now holds.
fn read_files(
    git: &gix::Repository,
    locked: &mut LockedWorkspace<'_>,
    on: &Commit,
) -> Result<(MergedTree, bool), VcsError> {
    let state = index::open(git)?;
    let unresolved = index::unmerged(&state);
    let held = || match tree_id(&on.tree()) {
        Some(id) => index::entries_of_tree(git, id),
        None => Ok(index::Entries::new()),
    };
    let set = sparse::FileSet::of(git, &state, held, &unresolved, &Default::default())?;
    set.hold(locked.locked_wc(), on)?;
    let staged = index::staged(&state);
    let tree = snapshot_tracked(git, locked.locked_wc(), &staged)?;
    let of_on = match tree_id(&on.tree()) {
        Some(id) => index::staged_over(git, &state, &staged, id)?,
        None => Vec::new(),
    };
    let is_pointer = |entry: &(gix::index::entry::Mode, gix::ObjectId)| {
        entry.0 == gix::index::entry::Mode::COMMIT
    };
    let pointers = staged
        .iter()
        .chain(
            of_on
                .iter()
                .filter_map(|(path, was, _)| Some((path, was.as_ref()?))),
        )
        .filter(|(_, entry)| is_pointer(entry))
        .map(|(path, _)| path);
    let unread: Vec<&String> = pointers
        .chain(set.outside())
        .filter(|path| !unresolved.contains_key(*path))
        .collect();
    let read = as_staged(git, tree, unread, &state, &staged)?;
    Ok(match unedited_as_committed(git, on.store(), &read.0)? {
        Some(files) => {
            let other = files.tree_ids() != read.0.tree_ids();
            (files, read.1 || other)
        }
        None => read,
    })
}

/// `read`, the files as they stand, with each that git calls unedited as HEAD's
/// commit has it: where jj holds that in conflict, git shows and writes one
/// side of it, and files of its own beside it.
fn unedited_as_committed(
    git: &gix::Repository,
    store: &Arc<jj_lib::store::Store>,
    read: &MergedTree,
) -> Result<Option<MergedTree>, VcsError> {
    let head = head::on(git)?;
    let Some(at) = head.commit() else {
        return Ok(None);
    };
    if !is_conflicted(git, oid(at))? || stops::kind(git.git_dir()).is_some() {
        return Ok(None);
    }
    let edits = status::edits(git, Some(at), false)?.into_iter();
    let mut edits: BTreeSet<String> = edits.filter(Edit::is_tracked).map(|e| e.path).collect();
    edits.extend(AtOpen::of(git, Some(at), &[at])?.strangers());
    let made = store.get_commit(&jj_id(at)).or_failed("read a commit")?;
    let mut differ = write::paths_between(&made.tree(), read)?;
    let dir = git.workdir().expect("a checkout has files");
    let is_edit = |path: &String| !unsettled::meeting_here(git, dir, [path], &edits).is_empty();
    differ.retain(|(path, ..)| is_edit(path));
    let sides = made.tree().tree_ids().num_sides();
    let fits = |value: &MergedTreeValue| value.is_resolved() || value.num_sides() == sides;
    if !differ.iter().all(|(_, _, value)| fits(value)) {
        return Ok(None);
    }
    let edited = differ.into_iter().map(|(path, _, value)| (path, value));
    with_values(&made.tree(), edited).map(Some)
}

/// Have jj hold the files git's index of its checkout says it holds, on the
/// tree of `on`.
pub(super) fn hold_what_git_holds(
    git: &gix::Repository,
    files: &mut dyn LockedWorkingCopy,
    on: &Commit,
) -> Result<(), VcsError> {
    let state = index::open(git)?;
    let set = sparse::FileSet::of(
        git,
        &state,
        || Ok(split(git, &on.tree())?.0),
        &index::unmerged(&state),
        &Default::default(),
    )?;
    if set.hold(files, on)? {
        snapshot_tracked(git, files, &index::staged(&state))?;
    }
    Ok(())
}

/// jj's snapshot of the files it tracks and of those `staged`.
pub(super) fn snapshot_tracked(
    git: &gix::Repository,
    files: &mut dyn LockedWorkingCopy,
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
    let (tree, _) = files
        .snapshot(&options)
        .block_on()
        .or_failed("snapshot the files")?;
    Ok(tree)
}

/// `wc` rewritten to hold `tree`, on `parents`. The files as they stood before, seen again
/// within one second, are one commit, which jj's own `write` refuses where it
/// lists it already.
fn written(
    repo: &mut MutableRepo,
    wc: &Commit,
    parents: &[JjId],
    tree: MergedTree,
) -> BackendResult<Commit> {
    let mut new = repo.rewrite_commit(wc).block_on().detach();
    new.set_parents(parents.to_vec());
    new.set_tree(tree);
    let now = new.write_hidden().block_on()?;
    let known = repo.index().has_id(now.id()).block_on();
    if !known.map_err(|e| BackendError::Other(e.into()))? {
        return new.write(repo).block_on();
    }
    repo.add_head(&now).block_on()?;
    repo.set_rewritten_commit(wc.id().clone(), now.id().clone());
    Ok(now)
}

/// `tree` with each of `paths` as `staged` has it, and whether it differed.
fn as_staged(
    git: &gix::Repository,
    tree: MergedTree,
    mut paths: Vec<&String>,
    state: &gix::index::File,
    staged: &index::Entries,
) -> Result<(MergedTree, bool), VcsError> {
    if let Some(id) = tree_id(&tree).filter(|_| !paths.is_empty()) {
        let differ = index::staged_over(git, state, staged, id)?;
        let differ: BTreeSet<String> = differ.into_iter().map(|(path, ..)| path).collect();
        paths.retain(|path| differ.contains(*path));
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
    tx.set_workspace_name(name);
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
    load_deciding(settings, dir, Decides::Manifest)
}

fn load_deciding(
    settings: &UserSettings,
    dir: &Path,
    decides: Decides,
) -> Result<Workspace, VcsError> {
    let ws = load_asking_nobody(settings, dir)?;
    second_opinion::ask(ws.repo_loader().store(), &gix_at(dir)?, decides)?;
    Ok(ws)
}

/// The workspace at `dir` as a person's own jj opens it.
pub(super) fn load_asking_nobody(
    settings: &UserSettings,
    dir: &Path,
) -> Result<Workspace, VcsError> {
    load_or_why(settings, dir).or_failed("open jj's workspace")
}

/// [`load_asking_nobody`], failing with jj's own error.
pub(super) fn load_or_why(
    settings: &UserSettings,
    dir: &Path,
) -> Result<Workspace, jj_lib::workspace::WorkspaceLoadError> {
    let mut working_copies = default_working_copy_factories();
    working_copies.insert("local".to_owned(), Box::new(converting::Factory));
    DefaultWorkspaceLoaderFactory.create(dir)?.load(
        settings,
        &long_paths::stores(),
        &working_copies,
    )
}

/// Refuse a store that lacks what jj names, as [`Session::open`] does, for a
/// verb that only reads, and say what a write there would first put back or
/// refuse over. Where jj has no store yet, or a half-made one, the next write
/// makes it.
pub(super) fn read_store(git: &gix::Repository) -> Result<Option<String>, VcsError> {
    let Some(home) = home_unless_bare(git)?.filter(|home| home.join(".jj").exists()) else {
        return Ok(None);
    };
    if pending::is_half_made(git.common_dir()) {
        return Ok(None);
    }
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

/// `tree` with nothing at `paths`.
pub(super) fn without(tree: &MergedTree, paths: &BTreeSet<String>) -> Result<MergedTree, VcsError> {
    let none = paths.iter().map(|path| (path.clone(), Merge::absent()));
    let rest = with_values(tree, none)?;
    match rest.has_conflict() {
        true => rest.resolve().block_on().or_failed("read a tree"),
        false => Ok(rest),
    }
}

/// `tree` with these values, each settled or as `tree` has as many sides.
pub(super) fn with_values(
    tree: &MergedTree,
    values: impl IntoIterator<Item = (String, MergedTreeValue)>,
) -> Result<MergedTree, VcsError> {
    const WHAT: &str = "write a tree";
    let mut builder = MergedTreeBuilder::new(tree.clone());
    for (path, value) in values {
        let at = RepoPathBuf::from_internal_string(path).or_failed(WHAT)?;
        builder.set_or_remove_merge(at, value).or_failed(WHAT)?;
    }
    builder.write_tree().block_on().or_failed(WHAT)
}

/// What becomes of edits brought from one tree to another.
pub(super) enum Along {
    Made(MergedTree),
    /// These are at a file in conflict in one of the trees, or a folder over
    /// or under one: no merge keeps all it has there.
    Meet(BTreeSet<String>),
    /// What changed meets them here.
    Clash(Vec<String>),
}

/// The edits between `from` and `files`, on `to`.
pub(super) fn carry(
    files: &MergedTree,
    from: &MergedTree,
    to: &MergedTree,
) -> Result<Along, VcsError> {
    Ok(match along(files, from, to)? {
        Along::Made(tree) if tree.has_conflict() && !to.has_conflict() => {
            Along::Clash(conflicts_of(&tree))
        }
        done => done,
    })
}

/// The edits between `from` and `files`, on `to`, in conflict where they
/// overlap what changed and `to` is in none. A file in conflict that no edit
/// meets is left out of the merge, and is as `to` has it.
pub(super) fn along(
    files: &MergedTree,
    from: &MergedTree,
    to: &MergedTree,
) -> Result<Along, VcsError> {
    const WHAT: &str = "carry the edits";
    if files.tree_ids() == from.tree_ids() {
        return Ok(Along::Made(to.clone()));
    }
    if to.tree_ids() == from.tree_ids() {
        return Ok(Along::Made(files.clone()));
    }
    let open: BTreeSet<String> = [to, from, files]
        .into_iter()
        .flat_map(conflicts_of)
        .collect();
    let between = write::paths_between(from, files)?;
    let met = unsettled::meeting(between.iter().map(|(path, ..)| path), &open);
    if !met.is_empty() {
        return Ok(Along::Meet(met));
    }
    let settled =
        |tree| Settled::without(tree, &open)?.ok_or_else(|| failed(WHAT, "a tree is in conflict"));
    let terms = [settled(to)?, settled(from)?, settled(files)?];
    let labels = [
        "the checkout's new commit",
        "the commit the edits were made on",
        "the edits",
    ];
    let made = three::merge(terms.each_ref(), labels.map(str::to_owned), WHAT)?;
    if open.is_empty() {
        return Ok(Along::Made(made));
    }
    if to.has_conflict() {
        if made.has_conflict() {
            return Ok(Along::Clash(conflicts_of(&made)));
        }
        let edits = write::paths_between(terms[0].tree(), &made)?.into_iter();
        let edits = edits.map(|(path, _, value)| (path, value));
        return with_values(to, edits).map(Along::Made);
    }
    let as_there = write::paths_between(terms[0].tree(), to)?.into_iter();
    let as_there = as_there.map(|(path, _, value)| (path, value));
    with_values(&made, as_there).map(Along::Made)
}

/// The paths `files` has in conflict otherwise than `from` has them.
pub(super) fn unresolved(files: &MergedTree, from: &MergedTree) -> Result<Vec<String>, VcsError> {
    if !files.has_conflict() {
        return Ok(Vec::new());
    }
    let between = write::paths_between(from, files)?.into_iter();
    let held = between.filter(|(_, _, value)| !value.is_resolved());
    Ok(held.map(|(path, ..)| path).collect())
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

pub(super) fn index_entry(value: &TreeValue) -> Option<(gix::index::entry::Mode, gix::ObjectId)> {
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
    fn the_same_files_taken_in_twice_from_one_commit_within_one_second_are_one_commit() {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("f"), "base\n").unwrap();
        git(dir, &["add", "f"]);
        git(dir, &["commit", "-q", "-m", "base"]);
        let mut session = Session::open(dir).unwrap();
        session.snapshot().unwrap();
        let before = session.wc().unwrap();
        std::fs::write(dir.join("f"), "edited\n").unwrap();
        let mut again = Vec::new();
        for _ in 0..20 {
            session.snapshot().unwrap();
            again.push(session.wc().unwrap());
            let mut tx = session.transaction();
            let name = session.name();
            tx.repo_mut()
                .set_wc_commit(name, before.id().clone())
                .unwrap();
            tx.repo_mut().rebase_descendants().block_on().unwrap();
            session.repo = tx.commit("put back").block_on().unwrap();
        }
        assert!(again.windows(2).any(|two| two[0].id() == two[1].id()));
        assert!(again.iter().all(
            |now| now.tree_ids() == again[0].tree_ids() && now.tree_ids() != before.tree_ids()
        ));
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

        let (merged, conflicts) = split(&session.git, &octopus).unwrap();
        let blob = |at: &str| {
            gix::ObjectId::from_hex(git(dir, &["rev-parse", &format!("{at}:f")]).as_bytes())
                .unwrap()
        };
        assert!(merged.is_empty(), "{merged:?}");
        let [base_stage, ours_stage, theirs_stage] = conflicts["f"];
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
