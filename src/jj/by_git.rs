//! What jj does not do and git's own code does in its place, each by name.
//! `capture` keeps what it stores as git objects with git too; nothing else in
//! this engine starts a git or opens a repository on the git backend.

use crate::fetch_claim::FetchClaim;
use crate::git::shared::running_git::{self, GitVcs};
use crate::registry::CloneUrl;
use crate::vcs::{
    Action, CloneCheckout, CommitId, CommitIn, Effect, PruningFetch, Publish, RecordsPublish,
    RegistrationRepair, RemoteHandle, Repaired, ResolvedRevisionId, Spelling, Store, StoreOps,
    Superseded, Vcs as _, VcsError,
};
use std::path::Path;

pub(super) fn make_a_repo(dest: &Path) -> Result<(), VcsError> {
    GitVcs.init_repo(dest)
}

pub(super) fn make_a_bare_repo(dest: &Path) -> Result<(), VcsError> {
    GitVcs.init_bare_repo(dest)
}

pub(super) fn clone(
    url: &CloneUrl,
    dest: &Path,
    checkout: CloneCheckout,
) -> Result<RemoteHandle, VcsError> {
    GitVcs.clone_repo(url, dest, checkout)
}

/// Whether git has an identity to commit under in a repository not yet made.
pub(super) fn has_an_identity_for_a_new_repo() -> Result<bool, VcsError> {
    GitVcs.has_commit_identity(CommitIn::NewRepo)
}

/// The command an operator types: a member is a git repository to them.
pub(super) fn command_for(action: &Action) -> Option<Spelling> {
    GitVcs.advice(action)
}

/// `at` is a checkout of the store, or the store itself where it is bare.
pub(super) fn fetch(
    at: &Path,
    _claim: &FetchClaim,
    only: Option<&[RemoteHandle]>,
    superseded: Superseded,
) -> Result<(PruningFetch, Effect), VcsError> {
    running_git::fetch_pruning(at, only, superseded)
}

pub(super) fn push(at: &Path, publish: Publish) -> Result<Effect, VcsError> {
    GitVcs.open_store(at)?.push(publish)
}

pub(super) fn publish_records(
    at: &Path,
    remote: &RemoteHandle,
    commit: &CommitId,
) -> Result<RecordsPublish, VcsError> {
    running_git::publish_records(at, remote, commit)
}

/// Copy the commits `tips` reach out of another store on this machine.
pub(super) fn take_commits(
    at: &Path,
    from: &dyn StoreOps,
    tips: &[CommitId],
) -> Result<(), VcsError> {
    GitVcs.open_store(at)?.take_from(from, tips)
}

/// Register a checkout at `dir`, detached at `on`, with none of its files.
pub(super) fn register_a_checkout(
    store: &Path,
    dir: &Path,
    on: &ResolvedRevisionId,
) -> Result<(), VcsError> {
    running_git::add_worktree_without_files(store, dir, on)
}

pub(super) fn repair_a_registration(
    at: &Path,
    repair: RegistrationRepair<'_>,
) -> Result<Repaired, VcsError> {
    let store = GitVcs.open_store(at)?;
    let linked = store
        .linked()
        .ok_or_else(|| super::failed("repair registrations", "the store has no checkouts"))?;
    linked
        .repair_registrations(repair)
        .map(|(repaired, _)| repaired)
}

/// The store as git's backend opens it, for the submodules of its checkouts.
pub(super) fn submodules_of(common_dir: &Path) -> Option<Store> {
    GitVcs.open_store(common_dir).ok()
}
