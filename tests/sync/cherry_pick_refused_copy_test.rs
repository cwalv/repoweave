//! A copy git refuses to begin, over what stands in its way, is not one whose
//! change is already here.

use crate::common::{self, cli};
use repoweave::refusal::RefusalKind;
use std::path::{Path, PathBuf};

const LIB: &str = "local/org/lib";

struct Port {
    _ws: common::PushWorkspace,
    seat: PathBuf,
    lib: PathBuf,
    /// The commits to copy, oldest first: `one` changes `README`, `two`
    /// changes `NOTES` and adds `two.txt`, `three` adds `three.txt`.
    commits: Vec<String>,
}

impl Port {
    /// A seat to port the three commits to, `README` changed there as well
    /// where the first of them is to stop.
    fn new(stops: bool) -> Self {
        Self::with(stops, |main| commit(main, "one", &[("README", "one\n")]))
    }

    fn with(stops: bool, one: impl Fn(&Path)) -> Self {
        let ws = common::build_workspace("app", &[(LIB, "owned")]);
        let root = ws.workspace.clone();
        let main = root.join(LIB);
        commit(&main, "notes", &[("NOTES", "notes\n"), ("old", "old\n")]);
        cli::succeed(&["lock", "--commit"], &root);
        cli::succeed(&["branch", "create", "stable", "--declared"], &root);
        cli::succeed(&["switch", "main"], &root);
        one(&main);
        commit(&main, "two", &[("NOTES", "two\n"), ("two.txt", "two\n")]);
        let earlier = "--date=2001-02-03T04:05:06Z";
        common::git_in(&main, &["commit", "-q", "--amend", "--no-edit", earlier]);
        commit(&main, "three", &[("three.txt", "three\n")]);
        let commits = common::git_in(&main, &["rev-parse", "HEAD~2", "HEAD~1", "HEAD"]);
        cli::succeed(&["lock", "--commit"], &root);
        cli::succeed(&["switch", "stable"], &root);
        cli::succeed(&["workweave", "create", "--project", "app", "p"], &root);
        let seat = root.parent().unwrap().join(".workweaves/app--p");
        let lib = seat.join(LIB);
        if stops {
            commit(&lib, "own", &[("README", "own\n")]);
            cli::succeed(&["lock", "--commit"], &seat);
        }
        Self {
            _ws: ws,
            seat,
            lib,
            commits: commits.lines().map(str::to_owned).collect(),
        }
    }

    /// The port stopped at `one`, its answer staged.
    fn answered() -> Self {
        let port = Self::new(true);
        port.refused(&["cherry-pick", "main"]);
        port.answer("answer\n");
        port
    }

    fn answer(&self, text: &str) {
        std::fs::write(self.lib.join("README"), text).unwrap();
        common::git_in(&self.lib, &["add", "README"]);
    }

    fn refused(&self, args: &[&str]) -> String {
        cli::refused(&cli::run(args, &self.seat), RefusalKind::OpParked)
    }

    /// Run a git command that stops, or refuses.
    fn git_stops(&self, args: &[&str]) {
        let out = common::git().args(args).current_dir(&self.lib).output();
        assert!(!out.unwrap().status.success(), "{args:?}");
    }

    /// Go on to `three`, `two` standing under `subject`: the end names `two`.
    fn goes_on_over(&self, subject: &str) {
        let out = cli::describe(&cli::succeed(&["cherry-pick", "--continue"], &self.seat));
        assert_eq!(self.subjects(3), ["three", subject, "one"], "{out}");
        let line = format!("no copy of {} was made", &self.commits[1][..12]);
        assert!(out.contains(&line), "{out}");
        assert!(!out.contains("dropped"), "{out}");
    }

    /// Run `args`, which stops before `two`, and again with `--continue`,
    /// which says the same and leaves all as it stands.
    fn stops_before_two(&self, args: &[&str], in_the_way: &str) -> String {
        let said = self.refused(args);
        let two = &self.commits[1][..12];
        assert!(
            said.contains(&format!("did not begin to copy {two}")),
            "{said}"
        );
        assert!(said.contains(in_the_way), "{said}");
        assert!(!said.contains("already here"), "{said}");
        assert_eq!(self.subjects(1), ["one"], "{said}");
        self.says_again(&said);
        said
    }

    fn says_again(&self, said: &str) {
        let stands = || {
            let of = |args: &[&str]| common::git_in(&self.lib, args);
            (
                of(&["rev-parse", "HEAD"]),
                of(&["status", "--porcelain"]),
                of(&["diff", "HEAD"]),
            )
        };
        let before = stands();
        assert_eq!(self.refused(&["cherry-pick", "--continue"]), said);
        assert_eq!(stands(), before);
    }

    /// Abort, after which `file` holds `text`, or does once the printed command
    /// has brought it back.
    fn abort_keeps(&self, file: &str, text: &str) {
        let out = cli::describe(&cli::succeed(&["abort"], &self.seat));
        if self.holds(file).as_deref() == Some(text) {
            return;
        }
        let (_, restore) = out
            .split_once("brings the discarded edits back: rwv ")
            .unwrap_or_else(|| panic!("{file} is gone, and nothing says where to:\n{out}"));
        let restore = restore.lines().next().unwrap();
        let restore: Vec<&str> = restore.split_whitespace().collect();
        cli::succeed(&restore, &self.seat);
        assert_eq!(self.holds(file).as_deref(), Some(text), "{out}");
    }

    fn subjects(&self, n: usize) -> Vec<String> {
        let log = common::git_in(&self.lib, &["log", &format!("-{n}"), "--format=%s"]);
        log.lines().map(str::to_owned).collect()
    }

    fn holds(&self, file: &str) -> Option<String> {
        let text = std::fs::read_to_string(self.lib.join(file)).ok()?;
        Some(text.replace("\r\n", "\n"))
    }
}

fn commit(repo: &Path, subject: &str, files: &[(&str, &str)]) {
    for (file, text) in files {
        std::fs::write(repo.join(file), text).unwrap();
        common::git_in(repo, &["add", file]);
    }
    common::commit_staged(repo, subject);
}

/// The words of the line `said` prints that starts with `start`.
fn printed<'a>(said: &'a str, start: &str) -> Vec<&'a str> {
    let line = said.lines().map(str::trim).find(|l| l.starts_with(start));
    let line = line.unwrap_or_else(|| panic!("no `{start}` is printed:\n{said}"));
    line.split_whitespace().collect()
}

#[test]
fn a_copy_an_untracked_file_is_in_the_way_of_is_not_called_already_here() {
    let port = Port::new(false);
    let start = common::git_in(&port.lib, &["rev-parse", "HEAD"]);
    std::fs::write(port.lib.join("two.txt"), "mine\n").unwrap();
    let said = port.stops_before_two(&["cherry-pick", "main"], "two.txt");
    assert!(!said.contains("your answer"), "{said}");
    assert_eq!(port.holds("two.txt").as_deref(), Some("mine\n"));

    std::fs::rename(port.lib.join("two.txt"), port.seat.join("scratch.txt")).unwrap();
    port.says_again(&said);
    cli::succeed(&printed(&said, "rwv abort")[1..], &port.seat);
    assert_eq!(common::git_in(&port.lib, &["rev-parse", "HEAD"]), start);
    cli::succeed(&printed(&said, "rwv cherry-pick")[1..], &port.seat);
    assert_eq!(port.subjects(3), ["three", "two", "one"]);
}

#[test]
fn an_answer_given_before_a_copy_git_refused_comes_back_by_the_printed_line() {
    let port = Port::answered();
    std::fs::write(port.lib.join("NOTES"), "mine\n").unwrap();
    let said = port.stops_before_two(&["cherry-pick", "--continue"], "NOTES");
    assert_eq!(port.holds("NOTES").as_deref(), Some("mine\n"));

    common::git_in(&port.lib, &["checkout", "--", "NOTES"]);
    port.says_again(&said);
    cli::succeed(&printed(&said, "rwv abort")[1..], &port.seat);
    assert_eq!(port.subjects(1), ["own"]);
    common::git_in(&port.lib, &["gc", "--quiet", "--prune=now"]);
    let stopped = port.refused(&printed(&said, "rwv cherry-pick")[1..]);
    assert!(
        stopped.contains("stopped on a conflict (README)"),
        "{stopped}"
    );
    common::git_in(&port.seat, &printed(&said, "git -C")[1..]);
    assert_eq!(port.holds("README").as_deref(), Some("answer\n"));
    cli::succeed(&["cherry-pick", "--continue"], &port.seat);
    assert_eq!(port.subjects(3), ["three", "two", "one"]);
    assert_eq!(port.holds("README").as_deref(), Some("answer\n"));
}

#[test]
fn a_commit_made_where_git_refused_a_copy_does_not_pass_over_it() {
    let port = Port::answered();
    std::fs::write(port.lib.join("NOTES"), "mine\n").unwrap();
    port.stops_before_two(&["cherry-pick", "--continue"], "NOTES");
    common::git_in(&port.lib, &["add", "NOTES"]);
    common::commit_staged(&port.lib, "mine");
    let said = port.refused(&["cherry-pick", "--continue"]);
    assert!(said.contains("did not begin to copy"), "{said}");
    assert_eq!(port.subjects(2), ["mine", "one"]);

    port.says_again(&said);
    common::git_in(&port.seat, &printed(&said, "git -C")[1..]);
    port.goes_on_over("mine");
}

#[test]
fn a_stop_gits_own_continue_met_goes_on_once_the_operator_committed_it() {
    let port = Port::new(true);
    commit(&port.lib, "notes here", &[("NOTES", "here\n")]);
    cli::succeed(&["lock", "--commit"], &port.seat);
    port.refused(&["cherry-pick", "main"]);
    port.answer("answer\n");
    port.git_stops(&["cherry-pick", "--continue"]);
    std::fs::write(port.lib.join("NOTES"), "both\n").unwrap();
    common::git_in(&port.lib, &["add", "NOTES"]);
    common::commit_staged(&port.lib, "my own words");
    port.goes_on_over("my own words");
    assert_eq!(port.holds("NOTES").as_deref(), Some("both\n"));
}

#[test]
fn a_refused_copy_the_operator_made_by_hand_goes_on() {
    let port = Port::answered();
    std::fs::write(port.lib.join("two.txt"), "mine\n").unwrap();
    port.stops_before_two(&["cherry-pick", "--continue"], "two.txt");
    std::fs::remove_file(port.lib.join("two.txt")).unwrap();
    common::git_in(&port.lib, &["cherry-pick", &port.commits[1]]);
    port.goes_on_over("two");
}

#[test]
fn a_copy_refused_after_gits_own_skip_names_the_file_in_the_way() {
    let port = Port::answered();
    std::fs::write(port.lib.join("two.txt"), "mine\n").unwrap();
    port.git_stops(&["cherry-pick", "--skip"]);
    let said = port.refused(&["cherry-pick", "--continue"]);
    let two = &port.commits[1][..12];
    let named = format!("{two} changes what has edits here: two.txt");
    assert!(said.contains(&named), "{said}");
    assert!(
        said.contains("in its way after a `git cherry-pick --skip`"),
        "{said}"
    );
    port.says_again(&said);
    port.abort_keeps("two.txt", "mine\n");
}

#[test]
fn a_commit_gits_own_continue_passed_over_is_named_at_the_end() {
    let port = Port::answered();
    std::fs::write(port.lib.join("NOTES"), "mine\n").unwrap();
    port.stops_before_two(&["cherry-pick", "--continue"], "NOTES");
    common::git_in(&port.lib, &["checkout", "--", "NOTES"]);
    common::git_in(&port.lib, &["cherry-pick", "--continue"]);
    let out = cli::describe(&cli::succeed(&["cherry-pick", "--continue"], &port.seat));
    let two = &port.commits[1][..12];
    assert!(out.contains(&format!("no copy of {two} was made")), "{out}");
    assert!(!out.contains(&format!("dropped {two}")), "{out}");
    assert_eq!(port.subjects(2), ["three", "one"]);
}

/// At a stop that is answered, git's own commands take from git which commit it
/// had stopped at. Its `cherry-pick --continue` goes on without that one.
#[test]
fn an_answer_git_no_longer_ties_to_its_commit_is_not_left_out() {
    let ways: &[&[&[&str]]] = &[
        &[&["reset", "--quiet"], &["add", "README"]],
        &[&["reset", "--quiet"]],
        &[&["reset", "--quiet", "--hard"]],
        &[&["stash", "--quiet"], &["stash", "pop", "--quiet"]],
        &[
            &["commit", "--quiet", "--no-edit"],
            &["reset", "--quiet", "--soft", "HEAD~1"],
        ],
    ];
    for way in ways {
        let port = Port::answered();
        for args in *way {
            common::git_in(&port.lib, args);
        }
        let said = port.refused(&["cherry-pick", "--continue"]);
        let one = &port.commits[0][..12];
        assert!(
            said.contains(&format!("{one} is not copied")),
            "{way:?}: {said}"
        );
        assert!(!said.contains("did not begin"), "{way:?}: {said}");
        assert_eq!(port.subjects(1), ["own"], "{way:?}: {said}");
        port.says_again(&said);
        let stands = match way.last() {
            Some(["reset", "--quiet", "--hard"]) => "own\n",
            _ => "answer\n",
        };
        port.abort_keeps("README", stands);
        assert_eq!(port.subjects(1), ["own"], "{way:?}");
    }
}

#[test]
fn a_stash_taken_at_a_stop_is_there_after_the_refusal_and_the_abort() {
    let port = Port::answered();
    common::git_in(&port.lib, &["stash", "--quiet"]);
    let stash = common::git_in(&port.lib, &["stash", "list"]);
    port.refused(&["cherry-pick", "--continue"]);
    cli::succeed(&["abort"], &port.seat);
    assert_eq!(common::git_in(&port.lib, &["stash", "list"]), stash);
    let kept = common::git_in(&port.lib, &["show", "stash@{0}:README"]);
    assert_eq!(kept.trim(), "answer");
}

/// Each way past a stop that leaves the operator's own commit there, or leaves
/// the commit out on purpose.
#[test]
fn a_stop_the_operator_settled_with_git_goes_on() {
    let own: &[&[&str]] = &[&["commit", "--quiet", "--message", "mine"]];
    let amended: &[&[&str]] = &[
        &["commit", "--quiet", "--message", "first"],
        &["commit", "--quiet", "--amend", "--message", "mine"],
    ];
    let skipped: &[&[&str]] = &[&["cherry-pick", "--skip"]];
    let skipped_late: &[&[&str]] = &[&["reset", "--quiet"], &["cherry-pick", "--skip"]];
    let by_git: &[&[&str]] = &[&["cherry-pick", "--continue"]];
    for (deeds, below, one_is_named) in [
        (own, "mine", true),
        (amended, "mine", true),
        (skipped, "own", true),
        (skipped_late, "own", true),
        (by_git, "one", false),
    ] {
        let port = Port::answered();
        port.answer("another answer\n");
        for args in deeds {
            common::git_in(&port.lib, args);
        }
        let out = cli::describe(&cli::succeed(&["cherry-pick", "--continue"], &port.seat));
        assert_eq!(
            port.subjects(3),
            ["three", "two", below],
            "{deeds:?}: {out}"
        );
        let line = format!("no copy of {} was made", &port.commits[0][..12]);
        assert_eq!(out.contains(&line), one_is_named, "{deeds:?}: {out}");
        assert!(!out.contains("dropped"), "{deeds:?}: {out}");
        if below != "own" {
            assert_eq!(port.holds("README").as_deref(), Some("another answer\n"));
        }
    }
}

/// The port stopped where `one` meets `README`, answered with `answer`, `None`
/// its deletion: the lines the refusal prints, `verb` among them, make the
/// next stop stand as the answer did.
fn comes_back_by_the_printed_lines(one: impl Fn(&Path), answer: Option<&str>, verb: &str) {
    let port = Port::with(true, one);
    port.refused(&["cherry-pick", "main"]);
    match answer {
        Some(text) => port.answer(text),
        None => drop(common::git_in(&port.lib, &["rm", "--quiet", "README"])),
    }
    let stands = || common::git_in(&port.lib, &["ls-files", "--stage"]);
    let answered = stands();
    std::fs::write(port.lib.join("NOTES"), "mine\n").unwrap();
    let said = port.stops_before_two(&["cherry-pick", "--continue"], "NOTES");
    common::git_in(&port.lib, &["checkout", "--", "NOTES"]);
    cli::succeed(&["abort"], &port.seat);
    port.refused(&printed(&said, "rwv cherry-pick")[1..]);
    assert_ne!(stands(), answered);

    let lines = said.lines().map(str::trim);
    let lines: Vec<Vec<&str>> = lines
        .filter(|line| line.starts_with("git -C"))
        .map(|line| line.split_whitespace().collect())
        .collect();
    assert!(lines.iter().any(|line| line.contains(&verb)), "{said}");
    for line in &lines {
        assert_ne!(line.last(), Some(&"--"), "{said}");
        common::git_in(&port.seat, &line[1..]);
    }
    assert_eq!(stands(), answered, "{said}");
    assert_eq!(port.holds("README").as_deref(), answer, "{said}");
    cli::succeed(&["cherry-pick", "--continue"], &port.seat);
    assert_eq!(port.subjects(3), ["three", "two", "one"]);
}

#[test]
fn an_answer_beside_a_renamed_file_comes_back_by_the_printed_lines() {
    let renames = |main: &Path| {
        common::git_in(main, &["mv", "old", "new"]);
        commit(main, "one", &[("README", "one\n")]);
    };
    comes_back_by_the_printed_lines(renames, Some("answer\n"), "checkout");
}

/// A file answered as the branch has it is none the copy changes.
#[test]
fn an_answer_that_keeps_the_branchs_side_comes_back_by_the_printed_line() {
    let two_files = |main: &Path| commit(main, "one", &[("README", "one\n"), ("new", "new\n")]);
    comes_back_by_the_printed_lines(two_files, Some("own\n"), "README");
}

#[test]
fn an_answer_that_deletes_the_file_comes_back_by_the_printed_line() {
    let deletes = |main: &Path| {
        common::git_in(main, &["rm", "--quiet", "README"]);
        common::commit_staged(main, "one");
    };
    comes_back_by_the_printed_lines(deletes, None, "rm");
}

/// Typed straight away, what is in the way still there: `abort` leaves it, or
/// says where it keeps it.
#[test]
fn an_abort_where_git_refused_a_copy_loses_nothing_that_was_in_the_way() {
    for (stops, file, tracked) in [
        (false, "two.txt", true),
        (true, "NOTES", true),
        (true, "NOTES", false),
    ] {
        let port = match stops {
            true => Port::answered(),
            false => Port::new(false),
        };
        if !tracked {
            common::git_in(&port.lib, &["rm", "--quiet", "--cached", file]);
        }
        std::fs::write(port.lib.join(file), "mine\n").unwrap();
        let args: &[&str] = match stops {
            true => &["cherry-pick", "--continue"],
            false => &["cherry-pick", "main"],
        };
        port.stops_before_two(args, file);
        port.abort_keeps(file, "mine\n");
    }
}

#[test]
fn a_picture_that_differs_is_not_already_here_whatever_a_textconv_shows_of_both() {
    let port = Port::with(false, |main| {
        commit(
            main,
            "one",
            &[("b.pic", "PIC\0px=THEIRS\0"), ("note", "n\n")],
        )
    });
    let attributes = common::git_in(
        &port.lib,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "info/attributes",
        ],
    );
    std::fs::create_dir_all(Path::new(&attributes).parent().unwrap()).unwrap();
    std::fs::write(attributes, "*.pic diff=pic\n").unwrap();
    common::git_in(
        &port.lib,
        &["config", "--global", "diff.pic.textconv", "echo camera #"],
    );
    commit(
        &port.lib,
        "mine",
        &[("b.pic", "PIC\0px=MINE\0"), ("note", "n\n")],
    );
    cli::succeed(&["lock", "--commit"], &port.seat);

    let said = port.refused(&["cherry-pick", "main"]);

    assert!(said.contains("stopped on a conflict (b.pic)"), "{said}");
    assert!(!said.contains("already here"), "{said}");
}
