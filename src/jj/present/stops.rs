//! Operations stopped for the operator, in git's own state files: the guard
//! that sees one a git user left, and the writer that leaves rwv's own stop
//! as one git's commands continue and cancel.

use super::head::{self, HEADS};
use crate::jj::{OrFailed};
use crate::vcs::{CommitId, RawRefName, StoppedKind, VcsError};
use std::path::Path;

/// A stop as git's files tell it.
#[derive(Debug, Clone)]
pub(in crate::jj) struct GitStop {
    pub(in crate::jj) kind: StoppedKind,
    pub(in crate::jj) label: &'static str,
    pub(in crate::jj) moves: Option<RawRefName>,
    pub(in crate::jj) at: Option<CommitId>,
    pub(in crate::jj) onto: Option<CommitId>,
}

fn commit_in(path: &Path) -> Option<CommitId> {
    CommitId::parse(std::fs::read_to_string(path).ok()?.lines().next()?.trim()).ok()
}

pub(in crate::jj) fn rebasing(git_dir: &Path) -> Option<RawRefName> {
    ["rebase-merge", "rebase-apply"].iter().find_map(|state| {
        std::fs::read_to_string(git_dir.join(state).join("head-name"))
            .ok()?
            .trim()
            .strip_prefix(HEADS)
            .map(RawRefName::new)
    })
}

pub(in crate::jj) fn kind(git_dir: &Path) -> Option<StoppedKind> {
    let has = |name: &str| git_dir.join(name).exists();
    if has("rebase-merge") || has("rebase-apply") {
        Some(StoppedKind::Replay)
    } else if has("MERGE_HEAD") {
        Some(StoppedKind::Merge)
    } else if has("CHERRY_PICK_HEAD") {
        Some(StoppedKind::Copy)
    } else if has("REVERT_HEAD") {
        Some(StoppedKind::Undo)
    } else if has("BISECT_LOG") {
        Some(StoppedKind::Search)
    } else {
        let todo = std::fs::read_to_string(git_dir.join("sequencer").join("todo")).ok()?;
        match todo.split_whitespace().next()? {
            "pick" | "p" => Some(StoppedKind::Copy),
            "revert" => Some(StoppedKind::Undo),
            _ => None,
        }
    }
}

pub(in crate::jj) fn read(git_dir: &Path) -> Result<Option<GitStop>, VcsError> {
    let Some(kind) = kind(git_dir) else {
        return Ok(None);
    };
    let on = || head::head_text(git_dir).map(|text| head::symbolic(&text));
    let at = |name: &str| commit_in(&git_dir.join(name));
    let (label, moves, at) = match kind {
        StoppedKind::Replay => ("rebase", rebasing(git_dir), at("rebase-merge/stopped-sha")),
        StoppedKind::Merge => ("merge", on()?, at("MERGE_HEAD")),
        StoppedKind::Copy => ("cherry-pick", on()?, at("CHERRY_PICK_HEAD")),
        StoppedKind::Undo => ("revert", on()?, at("REVERT_HEAD")),
        StoppedKind::Search => {
            let start = std::fs::read_to_string(git_dir.join("BISECT_START")).unwrap_or_default();
            let start = start.trim();
            let branch = !start.is_empty() && CommitId::parse(start).is_err();
            ("bisect", branch.then(|| RawRefName::new(start)), None)
        }
        StoppedKind::Carry | StoppedKind::Other => return Ok(None),
    };
    Ok(Some(GitStop {
        kind,
        label,
        moves,
        at,
        onto: commit_in(&git_dir.join("rebase-merge/onto")),
    }))
}

/// A commit a stopped replay has still to copy, or has copied.
#[derive(Debug, Clone)]
pub(in crate::jj) struct Pick {
    pub(in crate::jj) commit: CommitId,
    pub(in crate::jj) summary: String,
}

/// A replay stopped at `at`, as `git rebase --interactive` leaves one.
#[derive(Debug)]
pub(in crate::jj) struct ReplayStop<'a> {
    pub(in crate::jj) branch: Option<&'a RawRefName>,
    pub(in crate::jj) start: &'a CommitId,
    pub(in crate::jj) onto: &'a CommitId,
    pub(in crate::jj) done: &'a [Pick],
    pub(in crate::jj) at: &'a Pick,
    pub(in crate::jj) todo: &'a [Pick],
    pub(in crate::jj) message: &'a str,
    /// Name, email and `<seconds> <zone>` of the commit stopped at.
    pub(in crate::jj) author: [String; 3],
    /// Each commit copied, and what it became.
    pub(in crate::jj) rewritten: &'a [(CommitId, CommitId)],
}

fn lines(picks: &[Pick]) -> String {
    picks
        .iter()
        .map(|p| format!("pick {} # {}\n", p.commit, p.summary))
        .collect()
}

fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

pub(in crate::jj) fn write_replay(git_dir: &Path, stop: &ReplayStop<'_>) -> Result<(), VcsError> {
    let dir = git_dir.join("rebase-merge");
    std::fs::create_dir_all(&dir).or_failed("write the stop")?;
    let mut done = stop.done.to_vec();
    done.push(stop.at.clone());
    let head_name = match stop.branch {
        Some(branch) => format!("{HEADS}{branch}"),
        None => "detached HEAD".to_owned(),
    };
    let [name, email, date] = &stop.author;
    let files = [
        ("head-name", format!("{head_name}\n")),
        ("onto", format!("{}\n", stop.onto)),
        ("orig-head", format!("{}\n", stop.start)),
        ("interactive", String::new()),
        ("no-reschedule-failed-exec", String::new()),
        ("drop_redundant_commits", String::new()),
        ("done", lines(&done)),
        ("git-rebase-todo", lines(stop.todo)),
        ("msgnum", format!("{}\n", done.len())),
        ("end", format!("{}\n", done.len() + stop.todo.len())),
        ("message", stop.message.to_owned()),
        ("stopped-sha", format!("{}\n", stop.at.commit)),
        (
            "author-script",
            format!(
                "GIT_AUTHOR_NAME={}\nGIT_AUTHOR_EMAIL={}\nGIT_AUTHOR_DATE={}\n",
                quoted(name),
                quoted(email),
                quoted(&format!("@{date}"))
            ),
        ),
        (
            "rewritten-list",
            stop.rewritten
                .iter()
                .map(|(was, now)| format!("{was} {now}\n"))
                .collect(),
        ),
    ];
    for (name, text) in files {
        std::fs::write(dir.join(name), text).or_failed("write the stop")?;
    }
    std::fs::write(git_dir.join("REBASE_HEAD"), format!("{}\n", stop.at.commit))
        .or_failed("write the stop")?;
    std::fs::write(git_dir.join("ORIG_HEAD"), format!("{}\n", stop.start))
        .or_failed("write the stop")?;
    std::fs::write(git_dir.join("MERGE_MSG"), stop.message).or_failed("write the stop")
}

/// What a stopped replay still has to copy, read from git's own list, which a
/// `git rebase --continue` of the operator's shortens.
pub(in crate::jj) fn todo(git_dir: &Path) -> Vec<CommitId> {
    picks(&git_dir.join("rebase-merge").join("git-rebase-todo"))
}

pub(in crate::jj) fn done(git_dir: &Path) -> Vec<CommitId> {
    picks(&git_dir.join("rebase-merge").join("done"))
}

fn picks(list: &Path) -> Vec<CommitId> {
    std::fs::read_to_string(list)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            matches!(words.next()?, "pick" | "p").then_some(())?;
            CommitId::parse(words.next()?).ok()
        })
        .collect()
}

pub(in crate::jj) fn rewritten(git_dir: &Path) -> Vec<(CommitId, CommitId)> {
    std::fs::read_to_string(git_dir.join("rebase-merge").join("rewritten-list"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (was, now) = line.split_once(' ')?;
            Some((CommitId::parse(was).ok()?, CommitId::parse(now).ok()?))
        })
        .collect()
}

/// A merge of `with` standing uncommitted, as `git merge` leaves one.
pub(in crate::jj) fn write_merge(
    git_dir: &Path,
    start: &CommitId,
    with: &CommitId,
    message: &str,
    conflicts: &[String],
) -> Result<(), VcsError> {
    let mut text = format!("{}\n", message.trim_end());
    if !conflicts.is_empty() {
        text.push_str("\n# Conflicts:\n");
        for path in conflicts {
            text.push_str(&format!("#\t{path}\n"));
        }
    }
    for (name, text) in [
        ("MERGE_HEAD", format!("{with}\n")),
        ("MERGE_MODE", "no-ff".to_owned()),
        ("MERGE_MSG", text),
        ("ORIG_HEAD", format!("{start}\n")),
    ] {
        std::fs::write(git_dir.join(name), text).or_failed("write the stop")?;
    }
    Ok(())
}

/// End every stopped operation's state.
pub(in crate::jj) fn clear(git_dir: &Path) -> Result<(), VcsError> {
    for name in [
        "MERGE_HEAD",
        "MERGE_MODE",
        "MERGE_MSG",
        "MERGE_RR",
        "AUTO_MERGE",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "REBASE_HEAD",
        "SQUASH_MSG",
    ] {
        gone(std::fs::remove_file(git_dir.join(name)))?;
    }
    for name in ["rebase-merge", "rebase-apply", "sequencer"] {
        gone(std::fs::remove_dir_all(git_dir.join(name)))?;
    }
    Ok(())
}

fn gone(removed: std::io::Result<()>) -> Result<(), VcsError> {
    match removed {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(VcsError::io("failed to end a stop", e))
        }
        _ => Ok(()),
    }
}
