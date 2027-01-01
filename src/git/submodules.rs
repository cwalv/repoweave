//! How the checkout of a submodule stands to the commit that is recorded, or is to
//! be, and what keeps it from moving there. No remote is asked but by [`fetch`].

use super::argv::{Argv, GitArg};
use super::handle::open_store;
use super::{
    canonical_copy_of, carry_plan, fetch_tags, git_command, is_held_by, read_now, topology, view,
    GitVcs,
};
use super::{commit_id_printed, LOCAL_BRANCH_NAMESPACE};
use super::{git_dir_link, GitDirLink};
use crate::path_spelling::CanonicalPath;
use crate::tree_path::TreePath;
use crate::vcs::{
    CommitId, LacksCommit, MidOperation, NestedStanding, StoppedKind, SubmoduleBehind, VcsError,
};
use crate::whose::change::StoreAt;
use std::collections::BTreeSet;
use std::path::Path;

/// What a move of a submodule would take from a person, the first in the order in
/// which they'd have to see to it.
pub(super) enum Keeps {
    Stopped(MidOperation),
    NoName,
    Branch(String),
    Edits,
}

pub(super) fn keeps(dest: &Path, standing: &NestedStanding) -> Result<Option<Keeps>, VcsError> {
    if let Some(stopped) = standing.stopped {
        return Ok(Some(Keeps::Stopped(stopped)));
    }
    if standing.would_lose_commits() {
        return Ok(Some(Keeps::NoName));
    }
    if let Ok(full) = GitVcs::run_trimmed(["symbolic-ref", "-q", "HEAD"], dest) {
        let branch = full.strip_prefix(LOCAL_BRANCH_NAMESPACE).unwrap_or(&full);
        return Ok(Some(Keeps::Branch(branch.to_owned())));
    }
    Ok(read_now(dest)?.reports_edits().then_some(Keeps::Edits))
}

/// A partial clone fetches a missing object from its promisor remote on read;
/// refusing every transport makes the absence the answer.
pub(super) fn has(store: &Path, commit: &CommitId) -> bool {
    let commit = format!("{commit}^{{commit}}");
    let args = ["-c", "protocol.allow=never", "cat-file", "-e", &commit];
    GitVcs::run(args, store).is_ok()
}

pub(super) fn standing(dest: &Path, commit: &CommitId) -> Result<Option<NestedStanding>, VcsError> {
    if dest.join(".git").symlink_metadata().is_err() {
        return Ok(None);
    }
    let of_head = ["rev-parse", "--verify", "-q", "HEAD"];
    let head = GitVcs::run_trimmed(of_head, dest)?;
    if head == commit.as_str() {
        return Ok(None);
    }
    let apart = match has(dest, commit) {
        true => {
            let sides = format!("{head}...{}", commit);
            let count = [
                "-c",
                "protocol.allow=never",
                "rev-list",
                "--left-right",
                "--count",
                &sides,
            ];
            let printed = GitVcs::run_trimmed(count, dest)?;
            let counts = printed
                .split_once('\t')
                .and_then(|(beyond, behind)| Some((beyond.parse().ok()?, behind.parse().ok()?)));
            Some(counts.ok_or_else(|| {
                let args = count.iter().map(|s| (*s).to_owned()).collect();
                VcsError::command_failed(args, dest, format!("no two counts in {printed:?}"))
            })?)
        }
        false => None,
    };
    let git_dir = git_dir_link(dest).map(|link| match link {
        GitDirLink::Owned(dir) | GitDirLink::Linked(dir) => dir,
    });
    let git_dir = git_dir.as_deref();
    let in_the_way = match apart {
        Some(_) => carry_plan::standing_in_the_way(dest, commit)?,
        None => BTreeSet::new(),
    };
    let is_named = is_held_by(&["refs/heads", "refs/tags", "refs/remotes"], &head, dest)?
        || git_dir
            .and_then(canonical_copy_of)
            .filter(|copy| copy.is_dir())
            .is_some_and(|copy| {
                is_held_by(&["refs/tags", "refs/remotes"], &head, &copy).unwrap_or(false)
            });
    Ok(Some(NestedStanding {
        at: commit_id_printed(&head, &of_head, dest)?,
        apart,
        in_the_way: in_the_way.into_iter().collect(),
        is_named,
        stopped: git_dir
            .and_then(view::marker)
            .and_then(StoppedKind::mid_operation),
    }))
}

/// Fetch what the remotes of `store` have, `commit` with it.
pub(super) fn fetch(store: &Path, commit: &CommitId) -> Result<(), VcsError> {
    let remotes = GitVcs::remote_names(store)?;
    GitVcs::run(fetch_tags::following(&remotes), store)?;
    if has(store, commit) {
        return Ok(());
    }
    // A commit no branch or tag of the remote reaches is fetched by name,
    // as `git submodule update` does, from whichever remote has it.
    let mut last = None;
    for remote in &remotes {
        match GitVcs::run(["fetch", "--quiet", remote, commit.as_str()], store) {
            Ok(_) => return Ok(()),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or(VcsError::command_failed(
        vec!["fetch".into(), commit.as_str().to_owned()],
        store,
        "the submodule's repository has no remote to fetch from",
    )))
}

/// Fetch `commit` into `store`, a submodule's, from that one's own remotes.
pub(crate) fn fetch_into(store: &Path, commit: &CommitId) -> Result<(), VcsError> {
    match has(store, commit) {
        true => Ok(()),
        false => fetch(store, commit),
    }
}

/// By the second protocol a store gives a commit that none of its refs has. A
/// partial copy would ask its own remote for what it lacks, but for the two
/// variables.
pub(super) fn bring_over(store: &Path, from: &Path, commit: &CommitId) -> Result<(), VcsError> {
    let from = GitArg::from_path(from, "the store it's brought from")?;
    let fetch = ["-c", "protocol.version=2", "-c", "gc.auto=0", "fetch"];
    let args = Argv::from(fetch)
        .text("--quiet")
        .text("--no-tags")
        .text("--no-write-fetch-head")
        .text("--no-recurse-submodules")
        .path(&from)
        .text(commit.as_str());
    let mut git = git_command();
    git.args(&args).current_dir(store);
    git.env("GIT_ALLOW_PROTOCOL", "file");
    git.env("GIT_NO_LAZY_FETCH", "1");
    let failed = |why: String| {
        let args = ["fetch", from.as_str(), commit.as_str()];
        VcsError::command_failed(args.map(str::to_owned).to_vec(), store, why)
    };
    let out = git.output().map_err(|e| failed(format!("{e:#}")))?;
    match out.status.success() {
        true => Ok(()),
        false => Err(failed(
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        )),
    }
}

/// Whether git's own update would move it too.
pub(super) fn is_to_be_updated(workspace: &Path, path: &TreePath) -> Result<bool, VcsError> {
    let path = path.to_lossy();
    let of = GitVcs::submodule_settings(workspace, true, "path")?;
    let Some((name, _)) = of.into_iter().find(|(_, at)| *at == path) else {
        return Ok(true);
    };
    let own = GitVcs::submodule_settings(workspace, false, "update")?;
    let update = match own.get(&name) {
        Some(update) => Some(update.clone()),
        None => GitVcs::submodule_settings(workspace, true, "update")?.remove(&name),
    };
    Ok(update.as_deref() != Some("none"))
}

/// The submodule checked out at `dest`, which was recorded at `was`, beside
/// `commit`. The one it was recorded at needs no other name.
pub(super) fn behind(
    dest: &Path,
    was: Option<&str>,
    commit: CommitId,
) -> Result<Option<SubmoduleBehind>, VcsError> {
    let Some(mut standing) = standing(dest, &commit)? else {
        return Ok(None);
    };
    standing.is_named |= was == Some(standing.at.as_str());
    let store = open_store(dest)?.shared_dir().to_path_buf();
    let copy = canonical_copy_of(&topology::of(dest)?.git_dir);
    let from = copy.filter(|copy| copy.is_dir());
    let from = from.unwrap_or_else(|| store.clone());
    let lacks = standing.apart.is_none();
    let is_there = lacks && has(&from, &commit);
    let in_it = format!("git -C {}", crate::workspace::quoted(dest));
    let to_move = format!(
        "To move it: {in_it} checkout --detach --no-recurse-submodules --no-overwrite-ignore {commit}"
    );
    let (stands, at) = (standing.distance(), &standing.at);
    let keeps = keeps(dest, &standing)?;
    let is_kept = keeps.is_some();
    let stays = match keeps {
        Some(Keeps::Stopped(stopped)) => Some(format!(
            "the submodule stays {stands}, for a {} is stopped in it. How it ends: {in_it} status",
            stopped.operation()
        )),
        Some(Keeps::NoName) => Some(format!(
            "the submodule stays {stands}, for no branch, tag or remote's copy holds {}. To name \
             it: {in_it} branch <branch> {at}",
            at.short()
        )),
        _ if lacks && !is_there => Some(format!(
            "the submodule stays at {}, for the recorded one, {}, is held nowhere here{}",
            at.short(),
            commit.short(),
            match GitVcs::remote_names(dest)?.as_slice() {
                // Without the id git fetches only what its branches have.
                [remote] => format!(
                    ". To fetch it: {in_it} fetch {} {commit}",
                    crate::workspace::quoted(Path::new(remote))
                ),
                _ => " and has to be fetched into it first".to_owned(),
            }
        )),
        Some(Keeps::Branch(branch)) => Some(format!(
            "the submodule stays on branch {branch}, {stands}. {to_move}"
        )),
        Some(Keeps::Edits) => Some(format!(
            "the submodule stays {stands}, for it holds edits. {to_move}"
        )),
        None => None,
    };
    Ok(Some(SubmoduleBehind {
        store: StoreAt(store),
        commit,
        stays,
        lacks: lacks.then(|| LacksCommit {
            from: StoreAt(CanonicalPath::of(&from).into_path_buf()),
            is_there,
            is_kept,
        }),
    }))
}
