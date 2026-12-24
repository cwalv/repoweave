//! How a person takes out a landing that others have or have built on, which no
//! undo does.

use crate::jj::present::head::HEADS;
use crate::jj::recording::{repos_of, store_of};
use crate::jj::revert::{copied_branch, holds, named};
use crate::jj::{commit_id, gix_at, oid, reach, OrFailed};
use crate::manifest::LockFile;
use crate::oplog::{Change, Entry};
use crate::vcs::{CommitId, VcsError};
use crate::workspace::rwv_line;
use std::path::Path;

const PROJECTS: &str = "projects/";

/// The branch of `repo` the landing `of` went into, and its commits there,
/// newest first, without those its upstream had and without merges, which have
/// nothing of their own to revert. A landing moves its target last, after its
/// own branch and the dependents it carries, and only forward.
fn landed(
    git: &gix::Repository,
    of: &Entry,
    repo: &str,
) -> Result<Option<(String, Vec<CommitId>)>, VcsError> {
    let Some(seen) = of.seen.iter().find(|seen| seen.repo == repo) else {
        return Ok(None);
    };
    let parsed = |id: &String| CommitId::parse(id).or_failed("read a log entry");
    let changes = of.changes();
    let moves = changes.iter().filter_map(|change| match change {
        Change::Ref {
            repo: of,
            name,
            old: Some(old),
            new: Some(new),
        } if of == repo => Some((name, old, new)),
        _ => None,
    });
    let others = moves.filter(|(name, ..)| {
        let branch = name.strip_prefix(HEADS);
        branch.is_some() && branch != seen.branch.as_deref()
    });
    let others: Vec<_> = others.collect();
    let Some((target, _, tip)) = others.last() else {
        return Ok(None);
    };
    let first = others.iter().find(|(name, ..)| name == target);
    let (old, tip) = (parsed(first.map_or(tip, |(_, old, _)| old))?, parsed(tip)?);
    if !holds(git, &tip, &old)? {
        return Ok(None);
    }
    let copies = seen.upstream.iter();
    let copies = copies.filter(|(remote, _)| copied_branch(remote).as_ref() == Some(*target));
    let mut theirs = copies
        .map(|(_, at)| parsed(at))
        .collect::<Result<Vec<_>, _>>()?;
    theirs.push(old);
    let its = reach::beyond(
        git,
        [oid(&tip)],
        theirs.iter().map(oid),
        reach::Parents::All,
    )?;
    let mut its = its.collect::<Result<Vec<_>, _>>()?;
    its.retain(|info| info.parent_ids.len() < 2);
    let its = its.iter().map(|info| commit_id(info.id)).collect();
    Ok(Some((target.replacen(HEADS, "", 1), its)))
}

/// The commits of the landing `of` in each repo, and how they are taken out.
pub(crate) fn by_hand(primary: &Path, of: &Entry) -> anyhow::Result<String> {
    let mut repos = repos_of(&of.changes());
    repos.sort_by_key(|repo| repo.starts_with(PROJECTS));
    let (mut commits, mut create) = (String::new(), String::new());
    for repo in &repos {
        let git = gix_at(&store_of(primary, repo)?)?;
        let Some((target, its)) = landed(&git, of, repo)? else {
            continue;
        };
        for commit in named(&git, &its)? {
            commits.push_str(&format!("\n  {repo}: {commit}"));
        }
        if let Some(project) = repo.strip_prefix(PROJECTS) {
            let id = of.head.id.rsplit('-').next().unwrap_or_default();
            let line = format!("workweave create --project {project} undo-{id} --target {target}");
            create = rwv_line(primary, &line);
        }
    }
    if create.is_empty() {
        return Ok(create);
    }
    Ok(format!(
        "\nThe landing's commits, newest first:{commits}\nTo take them out by hand, `git revert` \
         them in a new workweave, keep the target's {} where that stops on it, and land the \
         workweave:\n  {create}",
        LockFile::FILE_NAME
    ))
}
