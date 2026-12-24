//! Operations stopped for the operator, in git's own state files: the guard
//! that sees one a git user left, and the writer that leaves rwv's own stop
//! as one git's commands continue and cancel.

use super::head::{self, HEADS};
use crate::git::shared::replay;
use crate::jj::OrFailed;
use crate::path_spelling::{command_word, wire_path};
use crate::vcs::{CommitId, RawRefName, StoppedKind, VcsError};
use std::path::{Path, PathBuf};

/// A stop as git's files tell it.
#[derive(Debug, Clone)]
pub(in crate::jj) struct GitStop {
    pub(in crate::jj) kind: StoppedKind,
    pub(in crate::jj) label: &'static str,
    pub(in crate::jj) moves: Option<RawRefName>,
    pub(in crate::jj) at: Option<CommitId>,
    /// What a replay goes onto, or where a copy of several commits began.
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
    let at_file = |name: &str| commit_in(&git_dir.join(name));
    let (label, moves, at) = match kind {
        StoppedKind::Replay => (
            "rebase",
            rebasing(git_dir),
            at_file("rebase-merge/stopped-sha"),
        ),
        StoppedKind::Merge => ("merge", on()?, at_file("MERGE_HEAD")),
        StoppedKind::Copy => ("cherry-pick", on()?, at_file("CHERRY_PICK_HEAD")),
        StoppedKind::Undo => ("revert", on()?, at_file("REVERT_HEAD")),
        StoppedKind::Search => {
            let start = std::fs::read_to_string(git_dir.join("BISECT_START")).unwrap_or_default();
            let start = start.trim();
            let branch = !start.is_empty() && CommitId::parse(start).is_err();
            ("bisect", branch.then(|| RawRefName::new(start)), None)
        }
        StoppedKind::Carry | StoppedKind::Other => return Ok(None),
    };
    let onto = match kind {
        StoppedKind::Copy => at_file("sequencer/head"),
        _ => at_file("rebase-merge/onto"),
    };
    Ok(Some(GitStop {
        kind,
        label,
        moves,
        at,
        onto,
    }))
}

/// A commit a stopped replay has still to copy, or has copied.
#[derive(Debug, Clone)]
pub(in crate::jj) struct Pick {
    pub(in crate::jj) commit: CommitId,
    pub(in crate::jj) summary: String,
}

/// A line of a replay's plan: a commit to copy, or the command after it that
/// adds to the replay's record what the last commit copied became.
#[derive(Debug, Clone)]
pub(in crate::jj) enum Step {
    Pick(Pick),
    Record,
}

/// A replay stopped at `at`, as `git rebase --interactive` leaves one.
#[derive(Debug)]
pub(in crate::jj) struct ReplayStop<'a> {
    pub(in crate::jj) branch: Option<&'a RawRefName>,
    pub(in crate::jj) start: &'a CommitId,
    pub(in crate::jj) onto: &'a CommitId,
    /// The steps run since the replay started or was last stopped.
    pub(in crate::jj) done: &'a [Step],
    pub(in crate::jj) at: &'a Pick,
    pub(in crate::jj) todo: &'a [Step],
    pub(in crate::jj) keeps_emptied: bool,
    pub(in crate::jj) signs: bool,
    pub(in crate::jj) message: &'a str,
    /// Name, email and `<seconds> <zone>` of the commit stopped at.
    pub(in crate::jj) author: [String; 3],
    pub(in crate::jj) recorded: &'a Recorded,
}

/// What a replay keeps of which commit became which: a line for each pick
/// done, and the plan it started with; `None` where someone removed it.
#[derive(Debug, Clone, Default)]
pub(in crate::jj) struct Recorded {
    pub(in crate::jj) record: Option<String>,
    pub(in crate::jj) plan: Option<String>,
}

impl Recorded {
    fn files(git_dir: &Path, start: &CommitId, onto: &CommitId) -> [PathBuf; 2] {
        [
            replay::record_name(start, onto),
            replay::todo_name(start, onto),
        ]
        .map(|name| git_dir.join(name))
    }

    pub(in crate::jj) fn read(
        git_dir: &Path,
        start: &CommitId,
        onto: &CommitId,
    ) -> Result<Self, VcsError> {
        let [record, plan] = Self::files(git_dir, start, onto)
            .map(|path| replay::text_of(&path, &path.display().to_string()));
        Ok(Self {
            record: record?,
            plan: plan?,
        })
    }

    fn write(&self, git_dir: &Path, start: &CommitId, onto: &CommitId) -> Result<(), VcsError> {
        let files = Self::files(git_dir, start, onto);
        for (path, text) in files.iter().zip([&self.record, &self.plan]) {
            if let Some(text) = text {
                std::fs::write(path, text).or_failed("write the stop")?;
            }
        }
        Ok(())
    }

    pub(in crate::jj) fn add(&mut self, was: &CommitId, stands: &CommitId) {
        let record = self.record.get_or_insert_default();
        record.push_str(&format!("{was} {stands}\n"));
    }

    /// Where the replay onto `onto` stands, and the steps of its plan from the
    /// first pick not recorded on; `None` where the files do not say.
    pub(in crate::jj) fn position(
        &self,
        git: &gix::Repository,
        onto: &CommitId,
    ) -> Result<Option<(CommitId, Vec<Step>)>, VcsError> {
        let pairs = self.record.as_deref().and_then(replay::pairs);
        let (Some(mut pairs), Some(plan)) = (pairs, &self.plan) else {
            return Ok(None);
        };
        let mut steps = steps_in(git, git.git_dir(), plan)?;
        let is_pick = |step: &Step, of: &CommitId| matches!(step, Step::Pick(p) if p.commit == *of);
        let (stands, done) = match pairs.pop() {
            None => (onto.clone(), 0),
            Some((was, now)) => match steps.iter().position(|step| is_pick(step, &was)) {
                Some(n) => (now, n + 1),
                None => return Ok(None),
            },
        };
        steps.drain(..done);
        let next = steps.iter().position(|step| matches!(step, Step::Pick(_)));
        Ok(next.map(|n| (stands, steps.split_off(n))))
    }

    /// Each commit recorded that was not dropped, and what it became.
    pub(in crate::jj) fn rewritten(&self, onto: &CommitId) -> Vec<(CommitId, CommitId)> {
        let mut kept: Vec<(CommitId, CommitId)> = Vec::new();
        let pairs = self.record.as_deref().and_then(replay::pairs);
        for (was, now) in pairs.unwrap_or_default() {
            if now != *onto && kept.iter().all(|(_, known)| *known != now) {
                kept.push((was, now));
            }
        }
        kept
    }
}

/// The plan of a replay of `start` onto `onto` as git reads one.
pub(in crate::jj) fn plan(
    git_dir: &Path,
    start: &CommitId,
    onto: &CommitId,
    steps: &[Step],
) -> String {
    let at = |name: &str| wire_path(&git_dir.join(name));
    let record = replay::record_step(
        &at(&replay::record_name(start, onto)),
        &at("rebase-merge/done"),
        &at("HEAD"),
        true,
    );
    steps
        .iter()
        .map(|step| match step {
            Step::Pick(pick) => lines(std::slice::from_ref(pick)),
            Step::Record => format!("exec {record}\n"),
        })
        .collect()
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
    let mut done = std::fs::read_to_string(dir.join("done")).unwrap_or_default();
    done.push_str(&plan(git_dir, stop.start, stop.onto, stop.done));
    done.push_str(&lines(std::slice::from_ref(stop.at)));
    let todo = plan(git_dir, stop.start, stop.onto, stop.todo);
    let (msgnum, left) = (done.lines().count(), todo.lines().count());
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
        (
            match stop.keeps_emptied {
                true => "keep_redundant_commits",
                false => "drop_redundant_commits",
            },
            String::new(),
        ),
        ("done", done),
        ("git-rebase-todo", todo),
        ("msgnum", format!("{msgnum}\n")),
        ("end", format!("{}\n", msgnum + left)),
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
            stop.recorded
                .rewritten(stop.onto)
                .iter()
                .map(|(was, now)| format!("{was} {now}\n"))
                .collect(),
        ),
    ];
    for (name, text) in files {
        std::fs::write(dir.join(name), text).or_failed("write the stop")?;
    }
    if stop.signs {
        std::fs::write(dir.join("gpg_sign_opt"), "-S\n").or_failed("write the stop")?;
    }
    stop.recorded.write(git_dir, stop.start, stop.onto)?;
    std::fs::write(git_dir.join("REBASE_HEAD"), format!("{}\n", stop.at.commit))
        .or_failed("write the stop")?;
    std::fs::write(git_dir.join("ORIG_HEAD"), format!("{}\n", stop.start))
        .or_failed("write the stop")?;
    std::fs::write(git_dir.join("MERGE_MSG"), stop.message).or_failed("write the stop")
}

/// What a stopped replay of the checkout at `dir` has left to do, read from
/// git's own list, which a `git rebase --continue` of the operator's shortens.
/// A line only git runs is refused.
pub(in crate::jj) fn todo(git: &gix::Repository, dir: &Path) -> Result<Vec<Step>, VcsError> {
    let list = git.git_dir().join("rebase-merge").join("git-rebase-todo");
    let text = std::fs::read(list).unwrap_or_default();
    steps_in(git, dir, &String::from_utf8_lossy(&text))
}

fn steps_in(git: &gix::Repository, dir: &Path, list: &str) -> Result<Vec<Step>, VcsError> {
    let mut steps = Vec::new();
    for line in list.lines().map(str::trim) {
        let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim_start();
        match word {
            "pick" | "p" => {
                let (commit, summary) = rest.split_once(' ').unwrap_or((rest, ""));
                let commit = git
                    .rev_parse_single(commit)
                    .or_failed("read the rebase's plan")?;
                steps.push(Step::Pick(Pick {
                    commit: crate::jj::commit_id(commit.detach()),
                    summary: summary.trim_start_matches("# ").to_owned(),
                }));
            }
            "exec" | "x" if rest.starts_with(replay::OWN_EXEC) => steps.push(Step::Record),
            "" | "drop" | "d" | "noop" => {}
            _ if word.starts_with('#') => {}
            _ => {
                return Err(crate::jj::failed(
                    format!("rwv did not continue the rebase in {}", dir.display()),
                    format!(
                        "its plan holds a line only git runs, `{line}`; run it with `git -C {} \
                         rebase --continue`, then continue with rwv",
                        command_word(dir)
                    ),
                ))
            }
        }
    }
    Ok(steps)
}

/// The commit a stopped replay last picked.
pub(in crate::jj) fn last_picked(git_dir: &Path) -> Option<CommitId> {
    let done = std::fs::read_to_string(git_dir.join("rebase-merge").join("done")).ok()?;
    CommitId::parse(replay::scheduled(&done).last()?).ok()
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

/// A copy standing uncommitted, as `git cherry-pick -x` leaves one.
#[derive(Debug)]
pub(in crate::jj) struct CopyStop<'a> {
    pub(in crate::jj) at: &'a CommitId,
    pub(in crate::jj) message: &'a str,
    pub(in crate::jj) conflicts: &'a [String],
    /// `None` for a copy of one commit, which git keeps no list for.
    pub(in crate::jj) sequence: Option<CopySequence<'a>>,
}

#[derive(Debug)]
pub(in crate::jj) struct CopySequence<'a> {
    pub(in crate::jj) start: &'a CommitId,
    pub(in crate::jj) tip: &'a CommitId,
    /// The commit stopped at, then those after it.
    pub(in crate::jj) todo: &'a [Pick],
    pub(in crate::jj) mainline: Option<usize>,
}

pub(in crate::jj) fn write_copy(git_dir: &Path, stop: &CopyStop<'_>) -> Result<(), VcsError> {
    let dir = git_dir.join("sequencer");
    gone(std::fs::remove_dir_all(&dir))?;
    if let Some(sequence) = &stop.sequence {
        std::fs::create_dir_all(&dir).or_failed("write the stop")?;
        let mut options =
            "[options]\n\trecord-origin = true\n\tallow-empty-message = true\n".to_owned();
        if let Some(n) = sequence.mainline {
            options.push_str(&format!("\tmainline = {n}\n"));
        }
        for (name, text) in [
            ("head", format!("{}\n", sequence.start)),
            ("todo", lines(sequence.todo)),
            ("opts", options),
            ("abort-safety", format!("{}\n", sequence.tip)),
        ] {
            std::fs::write(dir.join(name), text).or_failed("write the stop")?;
        }
    }
    for (name, text) in [
        ("MERGE_MSG", with_conflicts(stop.message, stop.conflicts)),
        ("CHERRY_PICK_HEAD", format!("{}\n", stop.at)),
    ] {
        std::fs::write(git_dir.join(name), text).or_failed("write the stop")?;
    }
    Ok(())
}

/// The commits a copy of several has left, the one it stopped at first.
pub(in crate::jj) fn left_to_copy(git_dir: &Path) -> Vec<CommitId> {
    picks(&git_dir.join("sequencer").join("todo"))
}

/// Say the commit a copy of several stopped at is copied, as a `git commit`
/// of the resolution does: its line in the list stays until the next pick.
pub(in crate::jj) fn copied_one(git_dir: &Path, tip: &CommitId) -> Result<(), VcsError> {
    std::fs::write(
        git_dir.join("sequencer").join("abort-safety"),
        format!("{tip}\n"),
    )
    .or_failed("write the stop")?;
    for name in ["CHERRY_PICK_HEAD", "MERGE_MSG"] {
        gone(std::fs::remove_file(git_dir.join(name)))?;
    }
    Ok(())
}

const CONFLICTS: &str = "\n# Conflicts:\n";

fn with_conflicts(message: &str, conflicts: &[String]) -> String {
    let mut text = format!("{}\n", message.trim_end());
    if !conflicts.is_empty() {
        text.push_str(CONFLICTS);
        for path in conflicts {
            text.push_str(&format!("#\t{path}\n"));
        }
    }
    text
}

/// The message prepared for the commit that ends a merge or a copy, without
/// the list of conflicts git's own commit strips.
pub(in crate::jj) fn message(git_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(git_dir.join("MERGE_MSG")).ok()?;
    let kept = text
        .rfind(CONFLICTS)
        .map_or(text.as_str(), |at| &text[..at]);
    Some(format!("{}\n", kept.trim_end()))
}

/// A merge of `with` standing uncommitted, as `git merge` leaves one.
pub(in crate::jj) fn write_merge(
    git_dir: &Path,
    start: &CommitId,
    with: &CommitId,
    message: &str,
    conflicts: &[String],
) -> Result<(), VcsError> {
    let text = with_conflicts(message, conflicts);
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

/// Every name git keeps a stopped operation's state under.
pub(in crate::jj) const NAMES: [&str; 12] = [
    "MERGE_HEAD",
    "MERGE_MODE",
    "MERGE_MSG",
    "MERGE_RR",
    "AUTO_MERGE",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "REBASE_HEAD",
    "SQUASH_MSG",
    "rebase-merge",
    "rebase-apply",
    "sequencer",
];

/// End every stopped operation's state.
pub(in crate::jj) fn clear(git_dir: &Path) -> Result<(), VcsError> {
    for name in NAMES {
        let at = git_dir.join(name);
        gone(match at.is_dir() {
            true => std::fs::remove_dir_all(at),
            false => std::fs::remove_file(at),
        })?;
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
