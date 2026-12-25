//! What jj does not do and git's own code does in its place, each by name.
//! Nothing else in this engine starts a git or opens a repository on the git
//! backend.

use super::OrFailed as _;
use crate::fetch_claim::FetchClaim;
use crate::git::shared::running_git::{self, GitVcs};
use crate::registry::CloneUrl;
use crate::vcs::{
    Action, CloneCheckout, CommitId, CommitIn, Effect, Identity, MovedTag, PruningFetch, Publish,
    RecordsPublish, RegistrationRepair, RemoteHandle, Repaired, ResolvedRevisionId, Spelling,
    Store, StoreOps, Vcs as _, VcsError,
};
use std::collections::{BTreeSet, HashSet};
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

/// The git started for what is by name here.
pub(super) fn git_itself() -> &'static Identity {
    GitVcs.identity()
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
) -> Result<(PruningFetch, Effect), VcsError> {
    running_git::fetch_pruning(at, only)
}

pub(super) fn fetched_from(
    at: &Path,
    remote: &RemoteHandle,
) -> Result<crate::vcs::FetchedFrom, VcsError> {
    running_git::fetched_from(at, remote)
}

pub(super) fn refs_of_remote(
    at: &Path,
    remote: &RemoteHandle,
    by: Option<std::time::Instant>,
) -> Result<crate::vcs::RemoteRefs, VcsError> {
    running_git::refs_of_remote(at, remote, by)
}

pub(super) fn bring_commits(
    at: &Path,
    remote: &RemoteHandle,
    ids: &[CommitId],
    by: Option<std::time::Instant>,
) -> Result<(), VcsError> {
    running_git::bring_commits(at, remote, ids, by)
}

pub(super) fn take_tags(
    at: &Path,
    _claim: &FetchClaim,
    tags: &[MovedTag],
) -> Result<Effect, VcsError> {
    running_git::take_tags(at, tags)
}

/// Fetch from `remote` the objects `ids` names, and those alone: no ref moves.
pub(super) fn fetch_promised(
    at: &Path,
    remote: &str,
    ids: &BTreeSet<gix::ObjectId>,
) -> Result<(), VcsError> {
    let asked: String = ids.iter().map(|id| format!("{id}\n")).collect();
    let args = [
        "-c",
        "fetch.negotiationAlgorithm=noop",
        "fetch",
        "--quiet",
        "--no-tags",
        "--no-write-fetch-head",
        "--recurse-submodules=no",
        "--filter=blob:none",
        "--stdin",
        remote,
    ];
    running_git::run_bytes(&args, at, asked.as_bytes(), &[]).map(drop)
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
    locked_for: &str,
) -> Result<(), VcsError> {
    let held = super::hold::told();
    let env: Vec<_> = held
        .iter()
        .map(|(name, held)| (*name, held.as_str()))
        .collect();
    running_git::add_worktree_without_files(store, dir, on, locked_for, &env)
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

/// Keep `bytes`, the file `path` of the checkout `top`, as git stores it.
pub(super) fn store_a_file(
    top: &Path,
    path: &str,
    bytes: &[u8],
) -> Result<gix::ObjectId, VcsError> {
    let path = format!("--path={path}");
    let args = ["hash-object", "-w", "--stdin", &path];
    let id = running_git::run_bytes(&args, top, bytes, &[])?;
    gix::ObjectId::from_hex(id.trim_ascii()).or_failed("read the name of a file's content")
}

/// What git writes to the file `path` of the checkout `top` where it stores
/// `id`.
pub(super) fn file_of(top: &Path, path: &str, id: gix::ObjectId) -> Result<Vec<u8>, VcsError> {
    let (path, id) = (format!("--path={path}"), id.to_string());
    let args = ["cat-file", "--filters", &path, &id];
    running_git::run_bytes(&args, top, &[], &[])
}

/// Those of `paths` the sparse rules of the checkout at `top` leave out.
pub(super) fn left_out_by_sparse_rules(
    top: &Path,
    paths: &[&str],
) -> Result<BTreeSet<String>, VcsError> {
    if paths.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut asked = paths.join("\0");
    asked.push('\0');
    let args = ["sparse-checkout", "check-rules", "-z"];
    let held = super::hold::told();
    let env: Vec<_> = held
        .iter()
        .map(|(name, held)| (*name, held.as_str()))
        .collect();
    let kept = running_git::run_bytes(&args, top, asked.as_bytes(), &env)?;
    let kept: HashSet<&[u8]> = kept.split(|b| *b == 0).collect();
    Ok(paths
        .iter()
        .filter(|path| !kept.contains(path.as_bytes()))
        .map(|path| (*path).to_owned())
        .collect())
}
