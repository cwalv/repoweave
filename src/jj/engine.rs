//! One jj session on a checkout: jj's state brought up to what git did since,
//! one transaction, and the checkout brought to what the transaction made.

use super::change::{CheckoutChange, Edits, Stand, Stop, StoreChange};
use super::hold::Hold;
use super::present::{config, dotjj, head, index, stops};
use super::write::Said;
use super::{failed, gix_at, pending, write, OrFailed};
use crate::vcs::{CommitId, Held, HeldWhy, On, VcsError};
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
    /// The commit the files were last brought to, where HEAD's branch moved
    /// on without them.
    pub(super) files_at: Option<CommitId>,
    /// Commits a rewrite left behind, hidden from jj where nothing holds them.
    pub(super) leaves: Vec<CommitId>,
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
            files_at: None,
            leaves: Vec::new(),
            copies: Vec::new(),
            edits: Edits::Carried,
            stop: Stop::Stays,
            clears: Vec::new(),
            takes: None,
            unlogged: false,
        }
    }

    fn of(self, dir: &Path, was: &On) -> StoreChange {
        StoreChange {
            refs: self.moves,
            checkouts: vec![CheckoutChange {
                dir: dir.to_path_buf(),
                from: Stand {
                    files: self.files_at,
                    ..Stand::of(was)
                },
                to: Stand {
                    files: self.files,
                    ..Stand::of(&self.to)
                },
                edits: self.edits,
                stop: self.stop,
                clears: self.clears,
                takes: self.takes,
            }],
            copies: self.copies,
            hides: self.leaves,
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
        let mut session = Self::held(dir)?;
        session.stood = Some(head::on(&session.git)?);
        session.take_in()?;
        session.stands()?;
        Ok(session)
    }

    /// Open the store alone, for what moves no checkout: git's refs are taken
    /// in, and no checkout's HEAD or files are looked at.
    pub(super) fn of_store(common_dir: &Path) -> Result<Self, VcsError> {
        let mut session = Self::held(&home_of(&gix_at(common_dir)?)?)?;
        session.import_refs()?;
        Ok(session)
    }

    /// Open the store to read it as jj's last operation left it, with no lock
    /// taken. A store jj does not know yet is made its own first.
    pub(super) fn to_read(common_dir: &Path) -> Result<Self, VcsError> {
        let git = gix_at(common_dir)?;
        let home = home_of(&git)?;
        let made = home.join(".jj").join("repo").exists();
        if !made || git.common_dir().join(pending::MAKING).exists() {
            return Self::of_store(common_dir);
        }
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
    fn held(dir: &Path) -> Result<Self, VcsError> {
        let hold = pending::enter(gix_at(dir)?.common_dir())?;
        let git = gix_at(dir)?;
        let settings = settings(&git)?;
        let home = home_of(&git)?;
        let name = workspace_name(&git);
        pending::unmake_half_made(&hold, &home, git.common_dir())?;
        pending::unmake_half_made(&hold, dir, git.git_dir())?;
        if !home.join(".jj").join("repo").exists() {
            let _making = pending::Making::begin(git.common_dir())?;
            Workspace::init_external_git(
                &settings,
                &home,
                WorkspaceName::DEFAULT,
                git.common_dir(),
            )
            .block_on()
            .or_failed("make the store jj's too")?;
            dotjj::hide(&home)?;
        }
        hold.with_jj()?;
        if !dir.join(".jj").exists() {
            let _making = pending::Making::begin(git.git_dir())?;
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
        }
        let ws = load(&settings, dir)?;
        let repo = ws.load_at_head().block_on().or_failed("open jj's store")?;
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
        let tree = read_files(&self.git, &mut locked)?;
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
        self.wait_for_jj_files()?;
        let name = self.name();
        let wc = self.wc()?;
        let mut tx = self.transaction();
        let mut locked = self
            .ws
            .start_working_copy_mutation()
            .block_on()
            .or_failed("lock jj's working copy")?;
        let tree = read_files(&self.git, &mut locked)?;
        if tree.tree_ids_and_labels() != wc.tree().tree_ids_and_labels() {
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

    /// Try jj's lock on the checkout's files, all else let go between two
    /// tries: a `jj` command that has it may be waiting for the store.
    fn wait_for_jj_files(&mut self) -> Result<(), VcsError> {
        let hold = self.hold()?;
        let mut waited = false;
        write::patiently(&hold, || {
            write::try_jj_files(&self.dir).inspect_err(|_| waited = true)
        })?;
        match waited {
            true => self.catch_up(),
            false => Ok(()),
        }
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
        let change = settle.of(&self.dir, stood);
        self.write(&change, said)?;
        self.stands()
    }

    /// Fill the empty checkout just made at `dir`, standing `on`.
    pub(super) fn born(dir: &Path, on: &On) -> Result<(), VcsError> {
        let settle = Settle {
            edits: Edits::Dropped,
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

/// Have `tx` say which log entry and verb it is of.
pub(super) fn label(tx: &mut Transaction, by: Option<String>) {
    if let Some(by) = by {
        tx.set_attribute("rwv".to_owned(), by);
    }
}

/// The files among `gains`, new since `from`, that something git does not
/// track stands in place of.
pub(super) fn in_the_way(
    git: &gix::Repository,
    state: &gix::index::File,
    from: &index::Entries,
    gains: index::Entries,
) -> Result<Vec<Held>, VcsError> {
    let top = git.workdir().expect("a checkout has files");
    let staged = index::staged(state);
    let mut files = index::Files::of(git)?;
    let mut stands = Vec::new();
    for (path, entry) in gains {
        if from.contains_key(&path) || staged.contains_key(&path) {
            continue;
        }
        let at = top.join(&path);
        let standing: Vec<String> = match index::cut_off_by(top, &path) {
            Some(above) if !from.contains_key(above) => vec![above.to_owned()],
            Some(_) => Vec::new(),
            None if at.is_dir() => index::files_under(top, &path)
                .into_iter()
                .filter(|file| !from.contains_key(file))
                .collect(),
            None if at.symlink_metadata().is_ok() && files.entry(state, &path)? != Some(entry) => {
                vec![path.clone()]
            }
            None => Vec::new(),
        };
        if !standing.is_empty() {
            stands.push((path, standing));
        }
    }
    let mut rules = match stands.is_empty() {
        true => None,
        false => git
            .excludes(
                state,
                None,
                gix::worktree::stack::state::ignore::Source::WorktreeThenIdMappingIfNotSkipped,
            )
            .ok(),
    };
    Ok(stands
        .into_iter()
        .map(|(path, standing)| {
            let hidden = rules
                .as_mut()
                .is_some_and(|rules| standing.iter().all(|file| ignored(rules, top, file)));
            Held {
                path,
                why: match hidden {
                    true => HeldWhy::InTheWayIgnored,
                    false => HeldWhy::InTheWay,
                },
            }
        })
        .collect())
}

/// Whether an ignore rule hides `file` or a directory above it; a rule that
/// cannot be read hides nothing.
fn ignored(rules: &mut gix::AttributeStack<'_>, top: &Path, file: &str) -> bool {
    let parts: Vec<&str> = file.split('/').collect();
    let mut walked = String::new();
    for (n, part) in parts.iter().enumerate() {
        if !walked.is_empty() {
            walked.push('/');
        }
        walked.push_str(part);
        let mode = match n + 1 == parts.len() && !top.join(file).is_dir() {
            true => gix::index::entry::Mode::FILE,
            false => gix::index::entry::Mode::DIR,
        };
        if rules
            .at_entry(walked.as_str(), Some(mode))
            .is_ok_and(|at| at.is_excluded())
        {
            return true;
        }
    }
    false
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
}
