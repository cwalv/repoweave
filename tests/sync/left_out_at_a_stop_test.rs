//! A commit left out where a rebase stopped is named and kept, though the
//! operation and the workweave are gone.

use crate::common::{self, cli, git_in, under};
use std::path::{Path, PathBuf};

const APP: &str = "github/acme/app";

struct Stopped {
    _w: common::PushWorkspace,
    primary: PathBuf,
    seat: PathBuf,
    /// What the verb said.
    said: String,
    /// The commits of the workweave's branch: `one` meets `f` on the branch it
    /// lands on, `two` meets nothing.
    commits: Vec<String>,
}

fn commit(repo: &Path, subject: &str, file: &str, text: &str) {
    std::fs::write(repo.join(file), text).unwrap();
    git_in(repo, &["add", file]);
    git_in(repo, &["commit", "-q", "-m", subject]);
}

impl Stopped {
    fn new(verb: &[&str]) -> Self {
        Self::with(verb, |primary, _| {
            commit(&primary.join(APP), "main", "f", "main\n");
            cli::succeed(&["lock", "--commit"], primary);
        })
    }

    /// `prepare` is given the primary and the workweave before `verb` runs.
    fn with(verb: &[&str], prepare: impl Fn(&Path, &Path)) -> Self {
        let w = common::build_workspace("proj", &[(APP, "owned")]);
        let primary = w.workspace.clone();
        commit(&primary.join(APP), "base", "f", "base\n");
        cli::succeed(&["lock", "--commit"], &primary);
        let create = ["workweave", "create", "--project", "proj", "seat"];
        cli::succeed(&create, &primary);
        let seat = under(primary.parent().unwrap(), ".workweaves/proj--seat");
        commit(&seat.join(APP), "one", "f", "one\n");
        commit(&seat.join(APP), "two", "two", "two\n");
        cli::succeed(&["lock", "--commit"], &seat);
        let commits = git_in(seat.join(APP), &["rev-parse", "HEAD~1", "HEAD"]);
        prepare(&primary, &seat);
        let said = cli::describe(&cli::run(verb, &seat));
        Self {
            said,
            _w: w,
            primary,
            seat,
            commits: commits.lines().map(str::to_owned).collect(),
        }
    }

    fn git(&self, args: &[&str]) -> String {
        git_in(self.seat.join(APP), args)
    }

    fn goes_on(&self, verb: &str) -> String {
        cli::describe(&cli::succeed(&[verb, "--continue"], &self.seat))
    }

    /// The restore points of the member that hold the workweave's old tip.
    fn kept(&self) -> Vec<String> {
        let args = [
            "for-each-ref",
            "--format=%(refname)",
            "--contains",
            &self.commits[1],
            "refs/rwv/",
        ];
        let refs = git_in(self.primary.join(APP), &args);
        refs.lines().map(str::to_owned).collect()
    }
}

/// The command a line about `one` prints, less its `git`.
fn brings_back<'a>(out: &'a str, one: &str) -> Vec<&'a str> {
    let named = format!("the rebase left out {} \"one\"", &one[..12]);
    let lines: Vec<&str> = out.lines().filter(|l| l.contains(&named)).collect();
    let [line] = lines[..] else {
        panic!("not one line names it:\n{out}");
    };
    let (_, command) = line.split_once("brings it back: git ").unwrap();
    command.split_whitespace().collect()
}

#[test]
fn a_commit_left_out_at_a_stop_is_named_kept_and_brought_back_by_the_printed_line() {
    let resets: &[&str] = &["reset", "-q", "--hard"];
    let skips: &[&str] = &["rebase", "--skip"];
    for verb in [&["sync"][..], &["land"], &["land", "--retire"]] {
        for deed in [resets, skips] {
            let at = Stopped::new(verb);
            at.git(deed);
            let out = at.goes_on(verb[0]);
            let retired = verb.len() == 2;
            assert_eq!(at.seat.exists(), !retired, "{verb:?} {deed:?}: {out}");
            let kept = format!("refs/rwv/backup/proj--seat/{}", &at.commits[1][..12]);
            assert_eq!(at.kept(), [kept], "{verb:?} {deed:?}: {out}");

            let command = brings_back(&out, &at.commits[0]);
            let copied = common::git().args(&command).output().unwrap();
            assert!(!copied.status.success(), "{command:?} met no conflict");
            let workspace = match verb[0] {
                "sync" => &at.seat,
                _ => &at.primary,
            };
            let app = workspace.join(APP);
            std::fs::write(app.join("f"), "both\n").unwrap();
            git_in(&app, &["add", "f"]);
            git_in(&app, &["cherry-pick", "--continue"]);
            assert_eq!(git_in(&app, &["log", "-1", "--format=%s"]), "one");
        }
    }
}

#[test]
fn a_commit_is_named_only_where_neither_its_answer_nor_the_branch_holds_its_change() {
    let at = Stopped::new(&["sync"]);
    std::fs::write(at.seat.join(APP).join("f"), "both\n").unwrap();
    at.git(&["add", "f"]);
    let out = at.goes_on("sync");
    assert!(!out.contains("left out"), "{out}");
    assert_eq!(at.kept(), [""; 0], "{out}");

    let at = Stopped::new(&["sync"]);
    std::fs::write(at.seat.join(APP).join("f"), "main\n").unwrap();
    at.git(&["add", "f"]);
    let out = at.goes_on("sync");
    brings_back(&out, &at.commits[0]);
    assert_eq!(at.kept().len(), 1, "{out}");

    let at = Stopped::with(&["lock"], |primary, seat| {
        let one = git_in(seat.join(APP), &["rev-parse", "HEAD~1"]);
        commit(&primary.join(APP), "main", "main", "main\n");
        git_in(primary.join(APP), &["cherry-pick", &one]);
        cli::succeed(&["lock", "--commit"], primary);
    });
    let out = cli::describe(&cli::succeed(&["sync"], &at.seat));
    let log = at.git(&["log", "-3", "--format=%s"]);
    assert_eq!(log, "two\none\nmain", "{out}");
    assert!(!out.contains("left out"), "{out}");
    assert_eq!(at.kept(), [""; 0], "{out}");
}

/// Of the same author, second and subject, but of another change.
#[test]
fn a_commit_the_target_holds_altered_is_named_where_it_was_left_out_at_a_stop() {
    for deed in [&["rebase", "--skip"][..], &["reset", "-q", "--hard"]] {
        let at = Stopped::with(&["sync"], |primary, seat| {
            let one = git_in(seat.join(APP), &["rev-parse", "HEAD~1"]);
            let main = primary.join(APP);
            git_in(&main, &["cherry-pick", &one]);
            std::fs::write(main.join("f"), "altered\n").unwrap();
            git_in(&main, &["commit", "-q", "-a", "--amend", "--no-edit"]);
            cli::succeed(&["lock", "--commit"], primary);
        });
        at.git(deed);
        let out = at.goes_on("sync");
        brings_back(&out, &at.commits[0]);
        assert_eq!(at.kept().len(), 1, "{deed:?}: {out}");
    }
}

#[test]
fn an_empty_commit_and_one_of_derived_content_alone_are_not_named() {
    for deed in [&[][..], &["reset", "-q", "--hard"]] {
        let at = Stopped::with(&["sync"], |primary, seat| {
            let (theirs, ours) = (primary.join(APP), seat.join(APP));
            for (repo, text) in [(&theirs, "main"), (&ours, "ours")] {
                commit(repo, "declare", ".gitattributes", "gen merge=rwv-ours\n");
                commit(repo, "generated", "gen", text);
            }
            for repo in [ours, seat.join("projects/proj")] {
                git_in(&repo, &["commit", "-q", "--allow-empty", "-m", "empty"]);
            }
            cli::succeed(&["lock", "--commit"], seat);
            let main = if deed.is_empty() { "main" } else { "f" };
            commit(&theirs, "main", main, "main\n");
            commit(&primary.join("projects/proj"), "note", "note", "note\n");
            cli::succeed(&["lock", "--commit"], primary);
        });
        let out = match deed {
            [] => at.said.clone(),
            deed => {
                at.git(deed);
                at.goes_on("sync")
            }
        };
        let named: Vec<&str> = out
            .lines()
            .filter(|l| l.contains("brings it back"))
            .collect();
        assert_eq!(named.len(), deed.len().min(1), "{deed:?}: {out}");
        assert!(named.iter().all(|l| l.contains("\"one\", and no")), "{out}");
        assert_eq!(at.kept().len(), named.len(), "{deed:?}: {out}");
    }
}

/// `file` of main merged into the branch of `seat`, its conflict answered.
fn take_main_in(primary: &Path, seat: &Path, file: &str) {
    commit(primary, "of main", file, "of main\n");
    let main = git_in(primary, &["rev-parse", "HEAD"]);
    let merge = ["merge", "-q", "--no-edit", "-X", "ours", &main];
    git_in(seat, &merge);
}

#[test]
fn a_run_that_never_stopped_names_no_commit_its_rebase_dropped() {
    for verb in [&["sync"][..], &["land"], &["land", "--retire"]] {
        let at = Stopped::with(verb, |primary, seat| {
            for (root, text) in [(primary, "main"), (seat, "ours")] {
                let app = root.join(APP);
                commit(&app, "declare", ".gitattributes", "gen merge=rwv-ours\n");
                std::fs::write(app.join("gen"), text).unwrap();
                git_in(&app, &["add", "gen"]);
                commit(&app, "both", "same", "same\n");
                cli::succeed(&["lock", "--commit"], root);
            }
        });
        let root = if verb == ["sync"] {
            &at.seat
        } else {
            &at.primary
        };
        let log = git_in(root.join(APP), &["log", "-4", "--format=%s"]);
        assert_eq!(log, "two\none\nboth\ndeclare", "{verb:?}: {}", at.said);
        assert!(!at.said.contains("brings it back"), "{}", at.said);
        assert_eq!(at.kept(), [""; 0], "{}", at.said);
    }
}

#[test]
fn a_merge_of_main_in_the_branch_is_not_named() {
    let runs = [
        ("sync", "other"),
        ("sync", "f"),
        ("land", "other"),
        ("land", "f"),
    ];
    for (verb, file) in runs {
        let at = Stopped::with(&[verb], |primary, seat| {
            take_main_in(&primary.join(APP), &seat.join(APP), file);
            cli::succeed(&["lock", "--commit"], seat);
            commit(&primary.join(APP), "main", "main", "main\n");
            cli::succeed(&["lock", "--commit"], primary);
        });
        assert!(at.said.starts_with("status Some(0)"), "{}", at.said);
        assert_eq!(at.kept(), [""; 0], "{verb} {file}: {}", at.said);

        let at = Stopped::with(&[verb], |primary, seat| {
            let own = |root: &Path| root.join("projects/proj");
            commit(&own(seat), "own", "other", "own\n");
            take_main_in(&own(primary), &own(seat), file);
            commit(&primary.join(APP), "main", "f", "main\n");
            cli::succeed(&["lock", "--commit"], seat);
            cli::succeed(&["lock", "--commit"], primary);
        });
        at.git(&["reset", "-q", "--hard"]);
        let out = at.goes_on(verb);
        assert_eq!(
            out.matches("brings it back").count(),
            1,
            "{verb} {file}: {out}"
        );
        brings_back(&out, &at.commits[0]);
    }
}

/// The project's own commit and a member's, each left out in its own repo.
#[test]
fn each_repo_that_left_a_commit_out_has_a_line_of_its_own() {
    let note = |root: &Path, subject: &str| {
        commit(&root.join("projects/proj"), subject, "note", subject);
    };
    let at = Stopped::with(&["sync"], |primary, seat| {
        note(primary, "main's note");
        note(seat, "the note");
        commit(&primary.join(APP), "main", "f", "main\n");
        cli::succeed(&["lock", "--commit"], primary);
        cli::succeed(&["lock", "--commit"], seat);
    });
    let project = at.seat.join("projects/proj");
    let mut shown = String::new();
    for _ in 0..2 {
        for repo in [&project, &at.seat.join(APP)] {
            if !git_in(repo, &["ls-files", "-u"]).is_empty() {
                git_in(repo, &["reset", "-q", "--hard"]);
            }
        }
        shown = cli::describe(&cli::run(&["sync", "--continue"], &at.seat));
    }
    let lines: Vec<&str> = shown.lines().filter(|l| l.contains("left out")).collect();
    let [one, two] = lines[..] else {
        panic!("not two lines:\n{shown}");
    };
    let member = [one, two].into_iter().find(|l| l.contains("\"one\""));
    assert!(member.is_some_and(|l| l.contains(APP)), "{shown}");
    let own = [one, two].into_iter().find(|l| l.contains("\"the note\""));
    assert!(
        own.is_some_and(|l| l.contains("projects/proj: ")),
        "{shown}"
    );
}

/// Killed once the restore point is made, before the workweave goes.
#[cfg(feature = "test-pause")]
#[test]
fn a_kill_after_the_commit_is_kept_neither_doubles_it_nor_holds_an_abort() {
    for ends in ["--continue", "abort"] {
        let at = Stopped::new(&["land", "--retire"]);
        at.git(&["reset", "-q", "--hard"]);
        let mut land = common::rwv_std();
        land.args(["land", "--continue"]).current_dir(&at.seat);
        let pause = at.primary.parent().unwrap().join("pause");
        common::pause::Paused::spawn(land, "retire", &pause)
            .unwrap_or_else(|e| panic!("{e}"))
            .kill();
        let point = format!("refs/rwv/backup/proj--seat/{}", &at.commits[1][..12]);
        if ends == "--continue" {
            let out = at.goes_on("land");
            brings_back(&out, &at.commits[0]);
            assert!(!at.seat.exists(), "{out}");
            assert_eq!(at.kept(), [point], "{out}");
            continue;
        }
        cli::succeed(&["abort"], &at.seat);
        assert_eq!(at.git(&["rev-parse", "HEAD"]), at.commits[1]);
        cli::run(&["land", "--retire"], &at.seat);
        std::fs::write(at.seat.join(APP).join("f"), "both\n").unwrap();
        at.git(&["add", "f"]);
        let out = at.goes_on("land");
        assert!(!at.seat.exists(), "{out}");
        assert!(!out.contains("left out"), "{out}");
    }
}

/// The refs of restore points cannot be written, as on a full disk, once the
/// landing has moved the branch it lands on.
#[cfg(unix)]
#[test]
fn a_landing_that_cannot_keep_the_commit_stops_and_ends_once_it_can() {
    use std::os::unix::fs::PermissionsExt;
    for (verb, ends) in [
        (&["land"][..], "--continue"),
        (&["land", "--retire"], "--continue"),
        (&["land"], "abort"),
        (&["land", "--retire"], "abort"),
        (&["sync"], "--continue"),
    ] {
        let at = Stopped::new(verb);
        at.git(&["reset", "-q", "--hard"]);
        let main = git_in(at.primary.join(APP), &["rev-parse", "HEAD"]);
        let refs = at.primary.join(APP).join(".git/refs/rwv/backup/proj--seat");
        let mode =
            |mode| std::fs::set_permissions(&refs, std::fs::Permissions::from_mode(mode)).unwrap();
        mode(0o555);
        let stopped = cli::run(&[verb[0], "--continue"], &at.seat);
        let said = cli::describe(&stopped);
        mode(0o755);
        assert_eq!(stopped.status.code(), Some(1), "{verb:?}: {said}");
        assert!(at.seat.exists(), "{verb:?}: {said}");
        assert!(said.contains("could not keep a commit"), "{verb:?}: {said}");
        if ends == "abort" {
            cli::succeed(&["abort"], &at.seat);
            assert_eq!(at.git(&["rev-parse", "HEAD"]), at.commits[1], "{verb:?}");
            assert_eq!(git_in(at.primary.join(APP), &["rev-parse", "HEAD"]), main);
            continue;
        }
        let landed = || {
            let at = match verb[0] {
                "sync" => &at.seat,
                _ => &at.primary,
            };
            git_in(at.join(APP), &["log", "-2", "--format=%s"])
        };
        assert_eq!(landed(), "two\nmain", "{verb:?}: {said}");

        let out = at.goes_on(verb[0]);
        brings_back(&out, &at.commits[0]);
        assert_eq!(at.seat.exists(), verb.len() == 1, "{verb:?}: {out}");
        assert!(!said.contains("left out "), "{verb:?}: {said}");
        assert_eq!(at.kept().len(), 1, "{verb:?}: {out}");
        assert_eq!(landed(), "two\nmain", "{verb:?}: {out}");
    }
}
