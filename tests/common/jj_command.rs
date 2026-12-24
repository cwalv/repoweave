//! What a `jj` command does to a store and the checkouts of it, made with
//! jj-lib: the hosts the suite runs on have no `jj`.

use jj_lib::commit::Commit;
use jj_lib::config::StackedConfig;
use jj_lib::content_hash::blake2b_hash;
use jj_lib::default_backend_factories::{
    default_backend_factories, default_working_copy_factories,
};
use jj_lib::git::{self, GitImportOptions};
use jj_lib::gitignore::GitIgnoreFile;
use jj_lib::matchers::{EverythingMatcher, NothingMatcher};
use jj_lib::object_id::ObjectId as _;
use jj_lib::op_store::{Operation, OperationId, View, ViewId};
use jj_lib::ref_name::WorkspaceName;
use jj_lib::repo::{MutableRepo, ReadonlyRepo, Repo as _};
use jj_lib::rewrite::{rebase_commit, squash_commits, CommitWithSelection};
use jj_lib::settings::UserSettings;
use jj_lib::working_copy::SnapshotOptions;
use jj_lib::workspace::{DefaultWorkspaceLoaderFactory, Workspace, WorkspaceLoaderFactory};
use pollster::FutureExt as _;
use std::path::Path;
use std::sync::Arc;

fn settings() -> UserSettings {
    UserSettings::from_config_and_home_dir(StackedConfig::with_defaults(), None).unwrap()
}

/// `jj git init --colocate`, in the git checkout at `dir`.
pub fn colocate(dir: &Path) {
    Workspace::init_external_git(&settings(), dir, WorkspaceName::DEFAULT, &dir.join(".git"))
        .block_on()
        .unwrap();
    std::fs::write(dir.join(".jj/.gitignore"), "/*\n").unwrap();
}

pub fn jj_workspace(dir: &Path) -> Workspace {
    DefaultWorkspaceLoaderFactory
        .create(dir)
        .unwrap()
        .load(
            &settings(),
            &default_backend_factories(),
            &default_working_copy_factories(),
        )
        .unwrap()
}

/// What a `jj` command run in the checkout at `dir` does around its `edit`,
/// under the lock it takes for that: git's refs in, descendants rebased, git's HEAD and refs out, the operation,
/// and this checkout's own files.
pub fn jj(dir: &Path, edit: impl FnOnce(&mut MutableRepo)) {
    run(dir, false, edit);
}

/// [`jj`], git's HEAD and then the files taken in first: where HEAD moved, the
/// files are read as edits of its commit.
pub fn jj_with_edits(dir: &Path, edit: impl FnOnce(&mut MutableRepo)) {
    run(dir, true, edit);
}

fn take_in_head(ws: &mut Workspace, repo: &Arc<ReadonlyRepo>, dir: &Path) -> Arc<ReadonlyRepo> {
    let name = ws.workspace_name().to_owned();
    let mut tx = repo.start_transaction();
    let view = tx.repo_mut();
    git::import_head(view, &name, dir).block_on().unwrap();
    if !view.has_changes() {
        return repo.clone();
    }
    let head = view.view().git_head(&name).as_normal().unwrap().clone();
    let head = view.store().get_commit(&head).unwrap();
    let wc = view.check_out(name, &head).block_on().unwrap();
    let mut locked = ws.start_working_copy_mutation().block_on().unwrap();
    locked.locked_wc().reset(&wc).block_on().unwrap();
    view.rebase_descendants().block_on().unwrap();
    let repo = tx.commit("import git head").block_on().unwrap();
    locked.finish(repo.op_id().clone()).block_on().unwrap();
    repo
}

fn take_in_files(ws: &mut Workspace, repo: &Arc<ReadonlyRepo>, wc: &Commit) -> Arc<ReadonlyRepo> {
    let options = SnapshotOptions {
        base_ignores: GitIgnoreFile::empty(),
        progress: None,
        start_tracking_matcher: &EverythingMatcher,
        force_tracking_matcher: &NothingMatcher,
        max_new_file_size: u64::MAX,
    };
    let name = ws.workspace_name().to_owned();
    let mut locked = ws.start_working_copy_mutation().block_on().unwrap();
    let (tree, _) = locked.locked_wc().snapshot(&options).block_on().unwrap();
    let mut tx = repo.start_transaction();
    let now = tx.repo_mut().rewrite_commit(wc).block_on().set_tree(tree);
    let now = now.write().block_on().unwrap();
    let view = tx.repo_mut();
    view.set_wc_commit(name, now.id().clone()).unwrap();
    view.rebase_descendants().block_on().unwrap();
    let repo = tx.commit("snapshot").block_on().unwrap();
    locked.finish(repo.op_id().clone()).block_on().unwrap();
    repo
}

fn run(dir: &Path, with_edits: bool, edit: impl FnOnce(&mut MutableRepo)) {
    let mut ws = jj_workspace(dir);
    let _lock =
        jj_lib::lock::FileLock::lock(ws.repo_path().join("git_import_export.lock")).unwrap();
    let name = ws.workspace_name().to_owned();
    let mut repo = ws.load_at_head().block_on().unwrap();
    let stands = |repo: &dyn jj_lib::repo::Repo| -> Commit {
        let id = repo.view().get_wc_commit_id(&name).unwrap().clone();
        repo.store().get_commit(&id).unwrap()
    };
    if with_edits {
        repo = take_in_head(&mut ws, &repo, dir);
        repo = take_in_files(&mut ws, &repo, &stands(repo.as_ref()));
    }
    let mut tx = repo.start_transaction();
    let options = GitImportOptions {
        abandon_unreachable_commits: false,
        record_synthetic_predecessors: false,
        remote_auto_track_bookmarks: Default::default(),
    };
    git::import_refs(tx.repo_mut(), &options)
        .block_on()
        .unwrap();
    tx.repo_mut().rebase_descendants().block_on().unwrap();
    if tx.repo().has_changes() {
        repo = tx.commit("import git refs").block_on().unwrap();
    }
    let was = stands(repo.as_ref());
    let mut tx = repo.start_transaction();
    edit(tx.repo_mut());
    tx.repo_mut().rebase_descendants().block_on().unwrap();
    let now = stands(tx.repo());
    git::reset_head(tx.repo_mut(), &name, dir, (Some(&was), &now))
        .block_on()
        .unwrap();
    git::export_refs(tx.repo_mut()).unwrap();
    let repo = tx.commit("a jj command").block_on().unwrap();
    ws.check_out(repo.op_id().clone(), None, &now)
        .block_on()
        .unwrap();
}

/// `jj rebase -r <commit> -d <onto>`, run in the checkout at `dir`.
pub fn rebase(dir: &Path, commit: &str, onto: &str) {
    jj(dir, |repo| {
        let commit = commit_at(repo, commit);
        let onto = commit_at(repo, onto);
        rebase_commit(repo, commit, vec![onto.id().clone()])
            .block_on()
            .unwrap();
    });
}

/// `jj squash --from <from> --into <into>`: `into` as it is then, or `None`
/// where there is nothing to move.
pub fn squash(repo: &mut MutableRepo, from: &Commit, into: &Commit) -> Option<Commit> {
    let all = CommitWithSelection {
        commit: from.clone(),
        selected_tree: from.tree(),
        parent_tree: from.parent_tree(repo.index()).block_on().unwrap(),
    };
    let squashed = squash_commits(repo, &[all], into, false).block_on();
    let squashed = squashed.unwrap()?;
    Some(squashed.commit_builder.write().block_on().unwrap())
}

pub fn commit_at(repo: &dyn jj_lib::repo::Repo, id: &str) -> Commit {
    let id = jj_lib::backend::CommitId::try_from_hex(id).unwrap();
    repo.store().get_commit(&id).unwrap()
}

/// An operation on the latest one of the store in `dir`, as a jj of another
/// release writes it: the bytes of `view` with `in_view` after them, and its
/// own with `in_operation`, each filed under a name that is not our jj's hash.
pub fn written_by_another_jj(
    dir: &Path,
    view: &View,
    in_view: &[u8],
    in_operation: &[u8],
) -> OperationId {
    let ws = jj_workspace(dir);
    let (operations, heads) = (
        ws.repo_loader().op_store(),
        ws.repo_loader().op_heads_store(),
    );
    let before = heads.get_op_heads().block_on().unwrap();
    let last = operations.read_operation(&before[0]).block_on().unwrap();
    let store = dir.join(".jj/repo/op_store");
    let file_as_another = |kind: &str, ours: String, more: &[u8]| {
        let mut bytes = std::fs::read(store.join(kind).join(ours)).unwrap();
        bytes.extend(more);
        let name = blake2b_hash(&bytes).to_vec();
        let file = store.join(kind).join(ViewId::new(name.clone()).hex());
        std::fs::write(file, bytes).unwrap();
        name
    };
    let ours = operations.write_view(view).block_on().unwrap();
    let mut operation = Operation {
        view_id: ViewId::new(file_as_another("views", ours.hex(), in_view)),
        parents: before[..1].to_vec(),
        metadata: last.metadata,
        commit_predecessors: None,
    };
    operation.metadata.description = "a jj of another release".to_owned();
    let ours = operations.write_operation(&operation).block_on().unwrap();
    let made = OperationId::new(file_as_another("operations", ours.hex(), in_operation));
    heads
        .update_op_heads(&before[..1], &made)
        .block_on()
        .unwrap();
    made
}

/// What a jj before 0.45 leaves in the store of the checkout at `dir`: of
/// git's HEADs its views hold the primary's alone, in a field of its own, and
/// none where the primary was never opened.
pub fn write_as_a_jj_before_0_45(dir: &Path) {
    let repo = jj_workspace(dir).load_at_head().block_on().unwrap();
    let mut view = repo.view().store_view().clone();
    let heads = std::mem::take(&mut view.git_heads);
    let Some(head) = heads.get(WorkspaceName::DEFAULT) else {
        written_by_another_jj(dir, &view, &[], &[]);
        return;
    };
    let mut field = head.as_normal().unwrap().to_bytes();
    for tag in [0x0a, 0x12, 0x1a, 0x4a] {
        field.insert(0, u8::try_from(field.len()).unwrap());
        field.insert(0, tag);
    }
    written_by_another_jj(dir, &view, &field, &[]);
}
