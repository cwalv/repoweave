//! A checkout's `.jj` made to fit the store its `.git` names, where one of the
//! two was moved, or the store put back from a backup, without jj.

use super::OrFailed;
use crate::vcs::VcsError;
use jj_lib::file_util::{canonicalize, path_from_bytes, path_to_bytes, relative_path, slash_path};
use jj_lib::object_id::ObjectId as _;
use jj_lib::op_store::{OpStoreError, OperationId};
use jj_lib::ref_name::WorkspaceName;
use jj_lib::repo::{ReadonlyRepo, Repo as _, RepoLoader};
use jj_lib::workspace::Workspace;
use pollster::FutureExt as _;
use std::path::Path;

const RELINK: &str = "relink jj's workspace";
const RENEW: &str = "renew jj's record of the files";

/// Point the `.jj` of a linked `checkout` at the store of the checkout `home`.
pub(super) fn link_to_store(checkout: &Path, home: &Path) -> Result<(), VcsError> {
    let link = checkout.join(".jj").join("repo");
    if !link.is_file() {
        return Ok(());
    }
    let workspace = canonicalize(checkout.join(".jj")).or_failed(RELINK)?;
    let store = canonicalize(home.join(".jj").join("repo")).or_failed(RELINK)?;
    let linked = std::fs::read(&link).or_failed(RELINK)?;
    let linked = path_from_bytes(&linked).or_failed(RELINK)?;
    if canonicalize(workspace.join(linked)).is_ok_and(|at| at == store) {
        return Ok(());
    }
    let toward = relative_path(&workspace, &store);
    let toward = slash_path(&toward);
    let bytes = path_to_bytes(&toward).or_failed(RELINK)?;
    crate::durable_file::replace(&link, bytes).or_failed(RELINK)
}

/// Have the store record that the workspace `name` is at `checkout`.
pub(super) fn record_place(
    store: &RepoLoader,
    name: &WorkspaceName,
    checkout: &Path,
) -> Result<(), VcsError> {
    let checkout = canonicalize(checkout).or_failed(RELINK)?;
    let places = store.workspace_store();
    let recorded = places.get_workspace_path(name).or_failed(RELINK)?;
    if recorded.is_some_and(|at| canonicalize(at).is_ok_and(|at| at == checkout)) {
        return Ok(());
    }
    places.add(name, &checkout).or_failed(RELINK)
}

pub(super) fn holds(store: &RepoLoader, operation: &OperationId) -> Result<bool, VcsError> {
    match store.load_operation(operation).block_on() {
        Ok(_) => Ok(true),
        Err(OpStoreError::ObjectNotFound { .. }) => Ok(false),
        Err(e) => Err(e).or_failed(RENEW),
    }
}

/// Where jj's record of the files names an operation or a tree the store does
/// not hold, start it again from the commit the store has the checkout on. A
/// snapshot builds on the tree in that record, so it would commit the hole.
pub(super) fn renew_unheld_record(
    ws: &mut Workspace,
    repo: &ReadonlyRepo,
    git: &gix::Repository,
) -> Result<(), VcsError> {
    let name = ws.workspace_name().to_owned();
    let mut locked = ws
        .start_working_copy_mutation()
        .block_on()
        .or_failed(RENEW)?;
    let operation = locked.locked_wc().old_operation_id().clone();
    let operation_held = holds(repo.loader(), &operation)?;
    let tree_held = locked
        .locked_wc()
        .old_tree()
        .tree_ids()
        .iter()
        .all(|tree| git.has_object(gix::ObjectId::from_bytes_or_panic(tree.as_bytes())));
    if operation_held && tree_held {
        return Ok(());
    }
    let from = match repo.view().get_wc_commit_id(&name) {
        Some(at) => repo.store().get_commit(at).or_failed(RENEW)?,
        None => repo.store().root_commit().block_on(),
    };
    locked
        .locked_wc()
        .recover(&from)
        .block_on()
        .or_failed(RENEW)?;
    locked
        .finish(repo.op_id().clone())
        .block_on()
        .or_failed(RENEW)
}
