//! What a rebase made of each commit it replayed, and copies of replayed
//! commits with a file rewritten.

use super::records::commit_id;
use super::GitVcs;
use crate::path_spelling::printed_path;
use crate::vcs::{CommitId, Replayed, VcsError};
use std::path::{Path, PathBuf};

/// The name, under the checkout's own git dir, of the record a replay of
/// `old` onto `onto` keeps.
pub(crate) const RECORD_PREFIX: &str = "rwv-replayed-";

/// The no-op every `exec` line rwv adds to a replay opens with, so that a
/// stop at one is told from a stop at the operator's.
pub(crate) const OWN_EXEC: &str = ": rwv;";

pub(crate) fn record_name(old: &CommitId, onto: &CommitId) -> String {
    format!("{RECORD_PREFIX}{}-{}", old.as_str(), onto.as_str())
}

/// The name of the record of what rwv made of that replay by rewriting it,
/// kept beside the replay's own so that either tip is described.
fn rewritten_record_name(old: &CommitId, onto: &CommitId) -> String {
    format!("{}.rewritten", record_name(old, onto))
}

/// The name of the copy of the todo git built for the same replay.
pub(crate) fn todo_name(old: &CommitId, onto: &CommitId) -> String {
    format!("{}.todo", record_name(old, onto))
}

/// `text` as one word of a POSIX shell command: in single quotes, each
/// single quote it holds closed, escaped and reopened.
pub(crate) fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The commits a todo git built schedules, each as the id it names them by,
/// abbreviated where git abbreviated it.
pub(crate) fn scheduled(todo: &str) -> Vec<String> {
    todo.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            match words.next()? {
                "pick" | "p" | "reword" | "r" | "edit" | "e" | "squash" | "s" | "fixup" | "f" => {
                    words.next().map(str::to_owned)
                }
                _ => None,
            }
        })
        .collect()
}

/// What a record's pairs, each replayed commit with the commit HEAD stood
/// at once its pick was done, say of `olds` replayed onto `onto` as
/// `written`, given the commits git's todo scheduled; `None` where a pair
/// names a commit of neither, where a scheduled commit has no pair, or where
/// a commit written is no pick's image: a replay whose recording did not run
/// for every commit, or that holds a commit it did not make, describes
/// nothing.
///
/// A pick that wrote nothing leaves HEAD at the image of the commit before
/// it or at `onto`: a commit noted against `onto` or against an earlier
/// commit's image was dropped. A commit of `olds` git's todo does not
/// schedule is one git left out as already upstream: dropped too.
fn read_pairs(
    pairs: &[(CommitId, CommitId)],
    scheduled: &[String],
    olds: &[CommitId],
    onto: &CommitId,
    written: &[CommitId],
) -> Option<Replayed> {
    if pairs.iter().any(|(old, _)| !olds.contains(old)) {
        return None;
    }
    let mut claimed: Vec<&CommitId> = Vec::new();
    let mut images = Vec::with_capacity(olds.len());
    for old in olds {
        let noted = pairs.iter().find(|(o, _)| o == old).map(|(_, new)| new);
        let image = match noted {
            Some(new) if new == onto || claimed.contains(&new) => None,
            Some(new) if written.contains(new) => {
                claimed.push(new);
                Some(new.clone())
            }
            None if !scheduled
                .iter()
                .any(|id| !id.is_empty() && old.as_str().starts_with(id.as_str())) =>
            {
                None
            }
            Some(_) | None => return None,
        };
        images.push((old.clone(), image));
    }
    if written.iter().any(|commit| !claimed.contains(&commit)) {
        return None;
    }
    Some(Replayed {
        images,
        written: written.to_vec(),
    })
}

/// Each line of a record's `text`, a commit and where HEAD stood once its pick
/// was done; `None` where a line does not read.
pub(crate) fn pairs(text: &str) -> Option<Vec<(CommitId, CommitId)>> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let mut ids = line.split_whitespace().map(CommitId::parse);
            match (ids.next(), ids.next()) {
                (Some(Ok(was)), Some(Ok(now))) => Some((was, now)),
                _ => None,
            }
        })
        .collect()
}

/// What the `record` of `olds` replayed onto `onto` as `written` says, beside
/// the copy of its `todo`, each `None` where the file is gone; `None` where
/// they do not account for every commit.
pub(crate) fn read(
    record: Option<&str>,
    todo: Option<&str>,
    olds: &[CommitId],
    onto: &CommitId,
    written: &[CommitId],
) -> Option<Replayed> {
    let of_nothing = || {
        olds.is_empty().then(|| Replayed {
            images: Vec::new(),
            written: written.to_vec(),
        })
    };
    let Some(record) = record else {
        return of_nothing();
    };
    let pairs = pairs(record)?;
    match todo.filter(|todo| !todo.trim().is_empty()) {
        Some(todo) => read_pairs(&pairs, &scheduled(todo), olds, onto, written),
        None => of_nothing(),
    }
}

/// The command a replay runs after each pick to add to `record` the last pick
/// among the steps `done` lists, and where `head` stands. Each path is one the
/// shell opens. Under a ref store that is not files, HEAD is read through git.
pub(crate) fn record_step(record: &str, done: &str, head: &str, refs_are_files: bool) -> String {
    let (record, done, head) = (quoted(record), quoted(done), quoted(head));
    let read_head = if refs_are_files {
        format!("h=; IFS= read -r h < {head}; case $h in ref:*) h=;; esac")
    } else {
        "h=$(git rev-parse --verify -q HEAD)".to_owned()
    };
    format!(
        "{OWN_EXEC} f() {{ p=; while IFS= read -r l || [ -n \"$l\" ]; do \
         case $l in pick\\ *|p\\ *|reword\\ *|r\\ *|edit\\ *|e\\ *|squash\\ *|s\\ *|fixup\\ *|f\\ *) p=$l;; esac; \
         done < {done}; set -f; set -- $p; case $2 in -[cC]) shift;; esac; \
         {read_head}; \
         printf '%s %s\\n' \"$2\" \"$h\" >> {record}; }} 2>/dev/null; f || :"
    )
}

/// Remove each file a replay's record keeps in `dir`, a checkout's own git
/// dir.
pub(crate) fn remove_records_in(dir: &Path) -> Result<(), VcsError> {
    let io = |source| {
        VcsError::io(
            format!("failed to clear the replay records in {}", dir.display()),
            source,
        )
    };
    for entry in std::fs::read_dir(dir).map_err(io)? {
        let entry = entry.map_err(io)?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(RECORD_PREFIX))
        {
            std::fs::remove_file(entry.path()).map_err(io)?;
        }
    }
    Ok(())
}

/// The text of the file at `path`, `what` a failure names it by; `None` where
/// there is none.
pub(crate) fn text_of(path: &Path, what: &str) -> Result<Option<String>, VcsError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(VcsError::io(format!("failed to read {what}"), source)),
    }
}

impl GitVcs {
    fn todo_path(repo: &Path, old: &CommitId, onto: &CommitId) -> Result<PathBuf, VcsError> {
        Self::run_trimmed(
            [
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                &todo_name(old, onto),
            ],
            repo,
        )
        .map(printed_path)
    }

    fn rewritten_record_path(
        repo: &Path,
        old: &CommitId,
        onto: &CommitId,
    ) -> Result<PathBuf, VcsError> {
        Self::run_trimmed(
            [
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                &rewritten_record_name(old, onto),
            ],
            repo,
        )
        .map(printed_path)
    }

    fn record_path(repo: &Path, old: &CommitId, onto: &CommitId) -> Result<PathBuf, VcsError> {
        Self::run_trimmed(
            [
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                &record_name(old, onto),
            ],
            repo,
        )
        .map(printed_path)
    }

    /// Whether the repository keeps its refs as files, where a detached
    /// HEAD's commit is the text of the checkout's HEAD file: every store but
    /// reftable. A git too old to know the option echoes it, and keeps files.
    fn refs_are_files(repo: &Path) -> bool {
        Self::run_trimmed(["rev-parse", "--show-ref-format"], repo)
            .map_or(true, |format| format != "reftable")
    }

    /// Where git keeps `name` for the checkout at `repo`, as git spells it:
    /// the spelling the checkout's shell opens.
    pub(super) fn git_path_spelled(repo: &Path, name: &str) -> Result<String, VcsError> {
        Self::run_trimmed(
            ["rev-parse", "--path-format=absolute", "--git-path", name],
            repo,
        )
    }

    /// Start the record of a replay of `old` onto `onto`, empty, and return
    /// the command the replay runs after each pick to add to it the commit of
    /// the last pick among the steps git has done, and where HEAD stands; and
    /// the sequence editor that keeps the todo git hands it, unchanged.
    ///
    /// Both run in the shell git starts and use its builtins alone, reading
    /// and writing files at paths spelled here: a shell that cannot start a
    /// program, or fork for a substitution, still records every pick.
    pub(super) fn start_replay_record(
        repo: &Path,
        old: &CommitId,
        onto: &CommitId,
    ) -> Result<(String, String), VcsError> {
        let path = Self::record_path(repo, old, onto)?;
        std::fs::write(&path, b"").map_err(|source| {
            VcsError::io(format!("failed to start {}", path.display()), source)
        })?;
        let todo = Self::todo_path(repo, old, onto)?;
        std::fs::write(&todo, b"").map_err(|source| {
            VcsError::io(format!("failed to start {}", todo.display()), source)
        })?;
        let record = Self::git_path_spelled(repo, &record_name(old, onto))?;
        let done = Self::git_path_spelled(repo, "rebase-merge/done")?;
        let head = Self::git_path_spelled(repo, "HEAD")?;
        let todo = quoted(&Self::git_path_spelled(repo, &todo_name(old, onto))?);
        Ok((
            record_step(&record, &done, &head, Self::refs_are_files(repo)),
            format!(
                "f() {{ while IFS= read -r l || [ -n \"$l\" ]; do printf '%s\\n' \"$l\"; \
                 done < \"$1\" > {todo}; }}; f"
            ),
        ))
    }

    fn commits_between(
        repo: &Path,
        from: &CommitId,
        to: &CommitId,
    ) -> Result<Vec<CommitId>, VcsError> {
        let range = format!("{}..{}", from.as_str(), to.as_str());
        let args = ["rev-list", "--reverse", "--topo-order", range.as_str()];
        Self::run(args, repo)?
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| commit_id(line, &args, repo))
            .collect()
    }

    pub(super) fn recorded_replay(
        repo: &Path,
        from: &CommitId,
        old: &CommitId,
        onto: &CommitId,
        new: &CommitId,
    ) -> Result<Option<Replayed>, VcsError> {
        let path = Self::record_path(repo, old, onto)?;
        if let Some(replayed) = Self::read_replay(repo, from, old, onto, new, &path)? {
            return Ok(Some(replayed));
        }
        let rewritten = Self::rewritten_record_path(repo, old, onto)?;
        if rewritten.exists() {
            return Self::read_replay(repo, from, old, onto, new, &rewritten);
        }
        Ok(None)
    }

    fn read_replay(
        repo: &Path,
        from: &CommitId,
        old: &CommitId,
        onto: &CommitId,
        new: &CommitId,
        path: &Path,
    ) -> Result<Option<Replayed>, VcsError> {
        let olds = Self::commits_between(repo, from, old)?;
        let written = Self::commits_between(repo, onto, new)?;
        let what = path.display().to_string();
        let record = text_of(path, &what)?;
        let todo = match record {
            Some(_) => text_of(
                &Self::todo_path(repo, old, onto)?,
                &format!("the todo of {what}"),
            )?,
            None => None,
        };
        Ok(read(
            record.as_deref(),
            todo.as_deref(),
            &olds,
            onto,
            &written,
        ))
    }

    /// Whether every commit from `onto` to `head` is the replay of one of
    /// `from..old`, as the record of a rebase still in progress notes it:
    /// the commits it has yet to replay are no evidence against it.
    pub(super) fn replaying_so_far(
        repo: &Path,
        from: &CommitId,
        old: &CommitId,
        onto: &CommitId,
        head: &CommitId,
    ) -> Result<bool, VcsError> {
        let olds = Self::commits_between(repo, from, old)?;
        let written = Self::commits_between(repo, onto, head)?;
        let path = Self::record_path(repo, old, onto)?;
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(written.is_empty()),
            Err(source) => {
                return Err(VcsError::io(
                    format!("failed to read {}", path.display()),
                    source,
                ))
            }
        };
        let mut images = Vec::new();
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let mut ids = line.split_whitespace().map(CommitId::parse);
            match (ids.next(), ids.next()) {
                (Some(Ok(was)), Some(Ok(now))) if olds.contains(&was) => images.push(now),
                _ => return Ok(false),
            }
        }
        Ok(written.iter().all(|commit| images.contains(commit)))
    }

    pub(super) fn remove_replay_records(repo: &Path) -> Result<(), VcsError> {
        let held = Self::run_trimmed(
            [
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                RECORD_PREFIX,
            ],
            repo,
        )
        .map(printed_path)?;
        held.parent().map_or(Ok(()), remove_records_in)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(n: u8) -> CommitId {
        CommitId::parse(&format!("{n:040x}")).unwrap()
    }

    fn ids(olds: &[CommitId]) -> Vec<String> {
        olds.iter().map(|c| c.as_str().to_owned()).collect()
    }

    fn pairs(of: &[(u8, u8)]) -> Vec<(CommitId, CommitId)> {
        of.iter().map(|(o, n)| (commit(*o), commit(*n))).collect()
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = crate::test_env::command("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn head(dir: &Path, rev: &str) -> CommitId {
        CommitId::parse(&git(dir, &["rev-parse", rev])).unwrap()
    }

    /// The git on this process's PATH, by its full path, so it can run with
    /// a PATH that holds no program.
    fn git_binary() -> PathBuf {
        std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join(if cfg!(windows) { "git.exe" } else { "git" }))
            .find(|candidate| candidate.is_file())
            .expect("git on PATH")
    }

    /// A directory for PATH where a shell is all that git can find. Git for
    /// Windows locates `sh` by PATH and dereferences a null when it finds
    /// none, so the directory holds the checkout's own `usr/bin/sh.exe` and
    /// the runtime libraries it loads, and no other program.
    #[cfg(windows)]
    fn path_holding_only_a_shell(git: &Path, dir: &Path) -> PathBuf {
        let usr_bin = git
            .ancestors()
            .map(|root| root.join("usr").join("bin"))
            .find(|bin| bin.join("sh.exe").is_file())
            .expect("usr/bin/sh.exe in the checkout of the git on PATH");
        let only = dir.join("usr").join("bin");
        std::fs::create_dir_all(&only).unwrap();
        for entry in std::fs::read_dir(&usr_bin).unwrap() {
            let from = entry.unwrap().path();
            let name = from.file_name().unwrap().to_string_lossy().to_lowercase();
            if name == "sh.exe" || (name.starts_with("msys-") && name.ends_with(".dll")) {
                std::fs::copy(&from, only.join(from.file_name().unwrap())).unwrap();
            }
        }
        only
    }

    #[cfg(not(windows))]
    fn path_holding_only_a_shell(_git: &Path, dir: &Path) -> PathBuf {
        dir.to_path_buf()
    }

    #[test]
    fn the_record_and_the_todo_copy_are_written_by_a_shell_that_can_start_no_program() {
        replays_and_records(&["init", "-q", "-b", "main"], true);
    }

    #[test]
    fn a_replay_in_a_reftable_store_records_where_head_stands() {
        for storage in crate::git::ref_storages()
            .into_iter()
            .filter(|s| !s.is_empty())
        {
            replays_and_records(&[&["init", "-q", "-b", "main"], storage].concat(), false);
        }
    }

    fn replays_and_records(init: &[&str], no_program: bool) {
        let t = crate::tempdir().unwrap();
        let d = t.path();
        git(d, init);
        git(d, &["config", "user.name", "t"]);
        git(d, &["config", "user.email", "t@t"]);
        let commit_file = |name: &str| {
            std::fs::write(d.join(name), name).unwrap();
            git(d, &["add", name]);
            git(d, &["commit", "-q", "-m", name]);
        };
        commit_file("base");
        let base = head(d, "HEAD");
        commit_file("main");
        let onto = head(d, "HEAD");
        git(d, &["switch", "-q", "-c", "topic", base.as_str()]);
        commit_file("t1");
        commit_file("t2");
        let start = head(d, "HEAD");
        let olds = [head(d, "HEAD~1"), start.clone()];

        let (record, todo) = GitVcs::start_replay_record(d, &start, &onto).unwrap();
        let mut rebase = crate::test_env::command(git_binary());
        rebase
            .args([
                "rebase",
                "--interactive",
                "--force-rebase",
                "--exec",
                &record,
            ])
            .args(["--onto", onto.as_str(), base.as_str()])
            .current_dir(d)
            .env("GIT_SEQUENCE_EDITOR", &todo);
        let no_programs = crate::tempdir().unwrap();
        if no_program {
            rebase.env(
                "PATH",
                path_holding_only_a_shell(&git_binary(), no_programs.path()),
            );
            if cfg!(windows) {
                rebase.env("MSYSTEM", "MINGW64");
            }
        }
        let out = rebase.output().unwrap();
        assert!(
            out.status.success(),
            "{} rebase exited {:?} with PATH {}\nstdout: {}\nstderr: {}",
            git_binary().display(),
            out.status.code(),
            if no_program {
                "holding no program but a shell"
            } else {
                "kept"
            },
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        let tip = head(d, "HEAD");
        let replayed = GitVcs::recorded_replay(d, &base, &start, &onto, &tip)
            .unwrap()
            .expect("every pick recorded");
        assert_eq!(replayed.image(&olds[1]), Some(&tip));
        assert_eq!(replayed.image(&olds[0]), Some(&head(d, "HEAD~1")));
        let copied = std::fs::read_to_string(GitVcs::todo_path(d, &start, &onto).unwrap()).unwrap();
        assert_eq!(scheduled(&copied).len(), 2, "{copied}");
    }

    #[test]
    fn a_commit_noted_against_onto_or_an_earlier_image_was_dropped() {
        let olds = [commit(1), commit(2), commit(3), commit(4)];
        let written = [commit(12), commit(14)];
        let replayed = read_pairs(
            &pairs(&[(1, 9), (2, 12), (3, 12), (4, 14)]),
            &ids(&olds),
            &olds,
            &commit(9),
            &written,
        )
        .unwrap();
        assert_eq!(replayed.image(&commit(1)), None);
        assert_eq!(replayed.image(&commit(2)), Some(&commit(12)));
        assert_eq!(replayed.image(&commit(3)), None);
        assert_eq!(replayed.image(&commit(4)), Some(&commit(14)));
    }

    #[test]
    fn a_record_missing_a_replayed_commit_describes_nothing() {
        let olds = [commit(1), commit(2)];
        let written = [commit(11)];
        assert_eq!(
            read_pairs(&pairs(&[(2, 11)]), &ids(&olds), &olds, &commit(9), &written),
            None
        );
        assert_eq!(
            read_pairs(&[], &ids(&olds), &olds, &commit(9), &written),
            None
        );
    }

    #[test]
    fn a_commit_written_that_the_record_does_not_note_makes_the_record_describe_nothing() {
        let olds = [commit(1), commit(2)];
        let written = [commit(11), commit(20)];
        assert_eq!(
            read_pairs(
                &pairs(&[(1, 9), (2, 11)]),
                &ids(&olds),
                &olds,
                &commit(9),
                &written,
            ),
            None
        );
    }

    #[test]
    fn a_commit_git_s_todo_does_not_schedule_was_dropped_as_already_upstream() {
        let olds = [commit(1), commit(2)];
        let written = [commit(11)];
        let replayed = read_pairs(
            &pairs(&[(2, 11)]),
            &ids(&olds[1..]),
            &olds,
            &commit(9),
            &written,
        )
        .unwrap();
        assert_eq!(replayed.image(&commit(1)), None);
        assert_eq!(replayed.image(&commit(2)), Some(&commit(11)));
    }

    #[test]
    fn the_scheduled_commits_are_the_picks_of_git_s_todo() {
        assert_eq!(
            scheduled("pick 0731fb9 # c2\nexec cp a b\np abc1234 x\n\n# Rebase da9613e..0731fb9\n"),
            vec!["0731fb9".to_owned(), "abc1234".to_owned()]
        );
    }

    #[test]
    fn a_record_naming_a_commit_the_branch_does_not_hold_describes_nothing() {
        let olds = [commit(1)];
        assert_eq!(
            read_pairs(
                &pairs(&[(1, 11)]),
                &ids(&olds),
                &olds,
                &commit(9),
                &[commit(12)]
            ),
            None
        );
        assert_eq!(
            read_pairs(
                &pairs(&[(5, 11)]),
                &ids(&olds),
                &olds,
                &commit(9),
                &[commit(11)]
            ),
            None
        );
    }

    fn replaced(message: &str, values: &[&str]) -> String {
        let annotations: Vec<crate::vcs::Annotation> = values
            .iter()
            .map(|value| crate::vcs::Annotation {
                key: "Rwv-Repin".into(),
                value: (*value).to_owned(),
            })
            .collect();
        String::from_utf8(super::super::with_trailers_replaced(
            message.as_bytes(),
            "Rwv-Repin",
            &annotations,
        ))
        .unwrap()
    }

    #[test]
    fn a_replaced_record_closes_the_trailer_block_it_was_in() {
        assert_eq!(
            replaced(
                "lock\n\nbody\n\nRwv-Repin: old\nCo-Authored-By: x\n",
                &["new"]
            ),
            "lock\n\nbody\n\nCo-Authored-By: x\nRwv-Repin: new\n"
        );
    }

    #[test]
    fn a_record_opens_a_trailer_block_where_the_message_has_none() {
        assert_eq!(
            replaced("lock\n\nbody\n", &["new"]),
            "lock\n\nbody\n\nRwv-Repin: new\n"
        );
    }

    #[test]
    fn a_prose_line_starting_with_the_key_outside_the_trailer_block_is_kept() {
        assert_eq!(
            replaced(
                "lock\n\nRwv-Repin: is how this is written up\nmore prose\n\nRwv-Repin: old\n",
                &["new"]
            ),
            "lock\n\nRwv-Repin: is how this is written up\nmore prose\n\nRwv-Repin: new\n"
        );
    }

    #[test]
    fn a_record_under_the_key_in_another_case_is_replaced_as_git_reads_it() {
        assert_eq!(
            replaced("lock\n\nrwv-repin: old\n", &["new"]),
            "lock\n\nRwv-Repin: new\n"
        );
    }

    #[test]
    fn a_record_dropped_with_nothing_in_its_place_takes_its_emptied_block_with_it() {
        assert_eq!(
            replaced("lock\n\nbody\n\nRwv-Repin: old\n", &[]),
            "lock\n\nbody\n"
        );
    }

    #[test]
    fn crlf_lines_keep_their_endings_and_the_new_record_takes_them() {
        assert_eq!(
            replaced("lock\r\n\r\nbody\r\n", &["new"]),
            "lock\r\n\r\nbody\r\n\r\nRwv-Repin: new\r\n"
        );
    }
}
