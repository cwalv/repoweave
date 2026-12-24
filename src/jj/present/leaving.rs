//! What rwv and jj keep in git's own directories beside the user's refs, found
//! by its name and taken away when a repository is left.

use super::config;
use super::dotjj::{shown_by, HIDDEN};
use super::head::{self, RefMove, HEADS};
use crate::git::shared::restore_backup::checkouts;
use crate::git::shared::{RwvRef, RWV_REF_ROOT};
use crate::jj::engine::is_conflicted;
use crate::jj::moved_elsewhere::{log_of, EXPORTED};
use crate::jj::{commit_id, failed, gix_at, oid, pending, records, OrFailed};
use crate::state_file::StateFile;
use crate::vcs::{InConflict, LeaveHeld, RawRefName, Stays, VcsError};
use std::path::{Path, PathBuf};

const JJS_REFS: &str = "refs/jj/";
const KEEP: &str = "refs/jj/keep/";

/// Where a `.jj` stands between its place and its end, so that a kill never
/// leaves half a store under the name jj opens.
const ASIDE: &str = ".jj-leaving";

/// What the names begin with that the jj engine alone gives files in a git
/// directory. Those of the last three are never whole.
const OWN_PREFIXES: [&str; 4] = ["rwv-jj-", "rwv-index", "rwv-new-", "rwv-store-writing.tmp."];

fn is_own_file(name: &str) -> bool {
    OWN_PREFIXES.iter().any(|own| name.starts_with(own))
}

/// The repository jj keeps inside its own directory, which it does unless
/// it was told to use one that stands beside.
pub(in crate::jj) fn inside_jj(home: &Path) -> Option<PathBuf> {
    let inside = home.join(".jj").join("repo").join("store").join("git");
    inside.symlink_metadata().is_ok().then_some(inside)
}

/// Whether jj took HEAD off its branch since a checkout last put it anywhere.
pub(in crate::jj) fn is_off_its_branch_by_jj(checkout: &Path) -> Result<bool, VcsError> {
    let repo = gix_at(checkout)?;
    if head::symbolic(&head::head_text(repo.git_dir())?).is_some() {
        return Ok(false);
    }
    Ok(log_of(&repo, "HEAD")?
        .iter()
        .rev()
        .take_while(|line| !line.message.starts_with("checkout: moving"))
        .any(|line| line.message == EXPORTED))
}

pub(in crate::jj) fn in_conflict(git: &gix::Repository) -> Result<Vec<InConflict>, VcsError> {
    let mut found = Vec::new();
    for (name, commit) in records::own_refs(git, HEADS)? {
        if !is_conflicted(git, oid(&commit))? {
            continue;
        }
        let branch = RawRefName::new(&name[HEADS.len()..]);
        let mut before = None;
        for (back, line) in log_of(git, &name)?.iter().rev().enumerate() {
            let at = oid(&line.to);
            if git.has_object(at) && !is_conflicted(git, at)? {
                before = Some((line.to.clone(), format!("{branch}@{{{back}}}")));
                break;
            }
        }
        found.push(InConflict {
            branch,
            commit,
            before,
        });
    }
    Ok(found)
}

/// What writes that were cut short were replacing in the checkouts of the
/// store at `common_dir`. No note stands that would have it put back, so it is
/// for the operator to look at.
pub(in crate::jj) fn set_aside_by_writes(common_dir: &Path) -> Vec<Stays> {
    let private = checkouts(common_dir)
        .into_iter()
        .map(|(_, private)| private);
    let mut found = vec![common_dir.join(pending::GIVEN_UP)];
    found.extend(private.map(|private| private.join(pending::ASIDE)));
    found.retain(|dir| dir.symlink_metadata().is_ok());
    let stays = |dir: PathBuf| Stays {
        what: dir.display().to_string(),
        why: "what a write that was cut short was replacing, each file as it was before; delete \
              it once you need none of it"
            .to_owned(),
    };
    found.into_iter().map(stays).collect()
}

/// The refs of rwv's that are neither of its log nor restore points.
pub(in crate::jj) fn kept_for_operations(git: &gix::Repository) -> Result<Option<Stays>, VcsError> {
    let others = [RwvRef::Log, RwvRef::Backup].map(RwvRef::prefix);
    let refs = records::own_refs(git, &format!("{RWV_REF_ROOT}/"))?;
    let refs = refs.into_iter().map(|(name, _)| name);
    let refs = refs.filter(|name| !others.iter().any(|other| name.starts_with(other)));
    Ok(Stays::kept_for_operations(&refs.collect::<Vec<_>>()))
}

/// Whether the store holds commits for a jj store that nobody read.
pub(in crate::jj) fn kept_unread(
    git: &gix::Repository,
    home: &Path,
    why: &str,
) -> Result<Option<Stays>, VcsError> {
    let kept = records::own_refs(git, KEEP)?;
    Ok((!kept.is_empty()).then(|| Stays {
        what: KEEP.trim_end_matches('/').to_owned(),
        why: format!(
            "{why}, so what only it listed is not named; these refs keep it, thrown-away edits \
             among it, and this shows them: {}",
            shown_by(home)
        ),
    }))
}

pub(in crate::jj) fn drop_refs_and_settings(
    git: &gix::Repository,
    held: &LeaveHeld,
) -> Result<(), VcsError> {
    let mut moves = Vec::new();
    for (name, from) in records::own_refs(git, JJS_REFS)? {
        if !held.keeping_refs_stay || !name.starts_with(KEEP) {
            moves.push(RefMove {
                name,
                from: Some(from),
                to: None,
            });
        }
    }
    let common_dir = git.common_dir();
    head::move_refs_marked(common_dir, &moves, "rwv: leave the repository")?;
    if held.keeping_refs_stay {
        return Ok(());
    }
    for (key, value) in HIDDEN {
        config::drop_local_value(common_dir, key, value)?;
    }
    Ok(())
}

fn delete(dir: &Path) -> Result<(), VcsError> {
    match dir.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).or_failed("remove what jj keeps"),
        Ok(found) if found.is_dir() => crate::workweave::remove_tree_outlasting_child_handles(dir)
            .or_failed("remove what jj keeps"),
        Ok(_) => std::fs::remove_file(dir).or_failed("remove what jj keeps"),
    }
}

/// Remove the `.jj` of `checkout`, whole or not at all by that name, and what
/// a killed run left of it. The `.jj`, where there was either.
pub(in crate::jj) fn remove_dotjj(checkout: &Path) -> Result<Option<PathBuf>, VcsError> {
    let (dotjj, aside) = (checkout.join(".jj"), checkout.join(ASIDE));
    let was_left = aside.symlink_metadata().is_ok();
    delete(&aside)?;
    match std::fs::rename(&dotjj, &aside) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(was_left.then_some(dotjj));
        }
        moved => moved.or_failed("remove what jj keeps")?,
    }
    crate::test_pause::point("leave-jj-aside");
    delete(&aside)?;
    Ok(Some(dotjj))
}

/// Remove what rwv wrote for the jj engine in `git_dir`, a store's or one
/// checkout's.
pub(in crate::jj) fn remove_own_files(git_dir: &Path) -> Result<(), VcsError> {
    let entries = std::fs::read_dir(git_dir).or_failed("list a git directory")?;
    let own: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| is_own_file(&entry.file_name().to_string_lossy()))
        .map(|entry| entry.path())
        .collect();
    own.iter().try_for_each(|file| delete(file))
}

/// Remove the lock of the store at `common_dir`, which the caller holds. Whoever
/// waits for it has the store from then on.
pub(in crate::jj) fn remove_lock(common_dir: &Path) -> Result<(), VcsError> {
    match StateFile::StoreLock.in_dir(common_dir).remove() {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).or_failed("remove the store's lock")
        }
        _ => Ok(()),
    }
}

/// The empty directories git's own deletion of refs leaves below `refs/jj`.
pub(in crate::jj) fn remove_empty_ref_dirs(common_dir: &Path) {
    let jj = common_dir.join("refs").join("jj");
    let _ = std::fs::remove_dir(jj.join("keep"));
    let _ = std::fs::remove_dir(jj);
}

/// Put each commit on a new branch named for it.
pub(in crate::jj) fn make_branches(
    git: &gix::Repository,
    commits: &[crate::vcs::CommitId],
) -> Result<Vec<RawRefName>, VcsError> {
    let mut made: Vec<RawRefName> = Vec::new();
    let mut moves = Vec::new();
    for commit in commits {
        let plain = format!("kept-{}", commit.short());
        let mut name = plain.clone();
        for n in 2.. {
            let taken = head::tip(git, &format!("{HEADS}{name}"))?.is_some()
                || made.iter().any(|other| other.as_str() == name);
            if !taken {
                break;
            }
            name = format!("{plain}-{n}");
        }
        let name = RawRefName::new(name);
        moves.push(RefMove::branch(&name, None, Some(commit)));
        made.push(name);
    }
    head::move_refs_marked(
        git.common_dir(),
        &moves,
        "branch: Created by rwv leave for a commit only jj listed",
    )?;
    Ok(made)
}

/// The commits `tips` reach that `held` does not, each with its parents.
pub(in crate::jj) fn region(
    git: &gix::Repository,
    tips: &[crate::vcs::CommitId],
    held: &[crate::vcs::CommitId],
) -> Result<Vec<(crate::vcs::CommitId, Vec<crate::vcs::CommitId>)>, VcsError> {
    use crate::jj::reach;
    let (tips, held) = (tips.iter().map(oid), held.iter().map(oid));
    let walked = reach::beyond(git, tips, held, reach::Parents::All)?;
    walked
        .map(|info| {
            let info = info.map_err(|e| failed("walk history", e))?;
            let parents = info.parent_ids.iter().map(commit_id).collect();
            Ok((commit_id(info.id), parents))
        })
        .collect()
}
