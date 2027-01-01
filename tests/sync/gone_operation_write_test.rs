//! A write of a sync or a landing whose record no workspace holds any more:
//! `rwv status`, `rwv doctor`, `rwv abort` and the verb that meets it each print
//! the one line that ends it, which works as printed; the discard of a record
//! ends the operation's writes with it; and a write whose operation stands in any
//! workspace is left to that operation.
//!
//! The fixture is a primary weave of one member and two workweaves, with `main`
//! one commit past `s1` in the member and the project, and `s1` with a commit of
//! its own in the one repo its sync rebases.
#![cfg(feature = "test-pause")]

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;
use common::cli::{describe, run, succeed};
use common::keyless::{commit_left_by_an_earlier_release, marker};

const PROJECT: &str = "app";
const LIB: &str = "local/owner/lib";
const ENDS: &str = "doctor --fix --abandon-interrupted";

struct Weave {
    _tmp: tempfile::TempDir,
    primary: PathBuf,
    s1: PathBuf,
    s2: PathBuf,
}

fn commit_file(repo: &Path, file: &str, text: &str) {
    std::fs::write(repo.join(file), text).unwrap();
    common::git_in(repo, &["add", file]);
    common::git_in(repo, &["commit", "-q", "-m", file]);
}

fn project(workspace: &Path) -> PathBuf {
    workspace.join("projects").join(PROJECT)
}

fn lib(workspace: &Path) -> PathBuf {
    common::under(workspace, LIB)
}

fn head(repo: &Path) -> String {
    common::git_in(repo, &["rev-parse", "HEAD"])
}

fn weave(of: fn(&Path) -> PathBuf, history: &str) -> Weave {
    let tmp = common::tempdir().unwrap();
    let upstream = tmp.path().join("upstream/owner/lib");
    std::fs::create_dir_all(&upstream).unwrap();
    common::git_in(&upstream, &["init", "-q", "-b", "main"]);
    commit_file(&upstream, "README.md", "init\n");
    let url = common::file_url(&upstream);
    let primary = tmp.path().join("ws");
    let (lib_dir, project_dir) = (lib(&primary), project(&primary));
    common::git_in(
        tmp.path(),
        &["clone", "-q", &url, &lib_dir.to_string_lossy()],
    );
    std::fs::create_dir_all(&project_dir).unwrap();
    common::git_in(&project_dir, &["init", "-q", "-b", "main"]);
    common::set_up_lock_driver(&project_dir);
    std::fs::write(project_dir.join(".gitignore"), "*.code-workspace\n").unwrap();
    std::fs::write(
        project_dir.join("rwv.toml"),
        format!(
            "history = \"{history}\"\n[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{url}\"\n\
             branch = \"main\"\nrole = \"owned\"\n"
        ),
    )
    .unwrap();
    std::fs::write(primary.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    common::record_trunk(&project_dir);
    common::pin_every_member(&primary);
    common::git_in(&project_dir, &["add", "-A"]);
    common::git_in(&project_dir, &["commit", "-q", "-m", "initial"]);
    for name in ["s1", "s2"] {
        succeed(
            &["workweave", "create", "--project", PROJECT, name],
            &primary,
        );
    }
    let seat = |name: &str| {
        tmp.path()
            .join(".workweaves")
            .join(format!("{PROJECT}--{name}"))
    };
    let (s1, s2) = (seat("s1"), seat("s2"));
    commit_file(&of(&s1), "own.txt", "own\n");
    commit_file(&lib_dir, "ahead.txt", "ahead\n");
    succeed(&["lock", "--commit"], &primary);
    Weave {
        _tmp: tmp,
        primary,
        s1,
        s2,
    }
}

impl Weave {
    fn record(&self) -> PathBuf {
        self.s1.join(".rwv-op")
    }

    /// `verb` of `s1` killed at `point` in `repo`, with a file of the person's
    /// own beside it.
    fn killed(&self, verb: &str, point: &str, repo: &Path) {
        let mut rwv = common::rwv_std();
        rwv.arg(verb).current_dir(&self.s1);
        let held = common::pause::Paused::spawn(rwv, point, &self._tmp.path().join("pause"))
            .unwrap_or_else(|e| panic!("{verb} reaches {point}: {e}"));
        let pid = held.pid();
        held.kill();
        common::wait_until_gone(pid);
        assert!(marker(repo).exists(), "{} is not marked", repo.display());
        std::fs::write(repo.join("mine.txt"), "mine\n").unwrap();
    }

    /// The landing of `s1` killed at `point`, as it moves the primary's project.
    fn landing_killed(&self, point: &str) -> PathBuf {
        succeed(&["sync"], &self.s1);
        let repo = project(&self.primary);
        self.killed("land", point, &repo);
        repo
    }

    /// The record taken away with its lease, and its write left.
    fn drops_the_record(&self) {
        std::fs::remove_file(self.record()).unwrap();
        let _ = std::fs::remove_file(self.primary.join(common::OP_LEASE));
    }
}

/// Where the killed operation left its write.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Member,
    Project,
    ProjectThatMerges,
    PrimarysProject,
    LockCommit,
}

const PLACES: [Place; 5] = [
    Place::Member,
    Place::Project,
    Place::ProjectThatMerges,
    Place::PrimarysProject,
    Place::LockCommit,
];

/// A write left cut short: its checkout, the workspace a person meets it in, and
/// the verb that met it there.
struct Left {
    w: Weave,
    repo: PathBuf,
    here: PathBuf,
    verb: &'static [&'static str],
}

fn left_in(place: Place) -> Left {
    let of = match place {
        Place::Member | Place::LockCommit => lib,
        _ => project,
    };
    let history = match place {
        Place::ProjectThatMerges => "merge",
        _ => "linear",
    };
    let w = weave(of, history);
    if place == Place::PrimarysProject {
        let repo = w.landing_killed("advance-marked");
        let here = w.primary.clone();
        return Left {
            w,
            repo,
            here,
            verb: &["update"],
        };
    }
    if place == Place::LockCommit {
        let (repo, here) = (project(&w.s1), w.s1.clone());
        w.killed("sync", "commit-marked", &repo);
        return Left {
            w,
            repo,
            here,
            verb: &["lock", "--commit"],
        };
    }
    let (repo, here) = (of(&w.s1), w.s1.clone());
    w.killed("sync", "integrate-marked", &repo);
    Left {
        w,
        repo,
        here,
        verb: &["sync"],
    }
}

/// The printed line that has `words`, as the arguments of a run.
fn printed(said: &str, words: &str) -> Vec<String> {
    let line = said
        .split('`')
        .find(|span| span.starts_with("rwv ") && span.contains(words))
        .unwrap_or_else(|| panic!("no line with {words} in:\n{said}"));
    line.split_whitespace().skip(1).map(str::to_owned).collect()
}

fn types(line: &[String], dir: &Path) -> Output {
    run(&line.iter().map(String::as_str).collect::<Vec<_>>(), dir)
}

/// What `line`, typed in `dir`, leaves of the write in `repo`: ended, the
/// checkout as it stood, and what it held in the restore point named.
fn ends(line: &[String], dir: &Path, repo: &Path) {
    let before = head(repo);
    let out = types(line, dir);
    let said = describe(&out);
    assert!(!marker(repo).exists(), "{said}");
    assert_eq!(head(repo), before, "{said}");
    assert_eq!(
        std::fs::read_to_string(repo.join("mine.txt")).unwrap(),
        "mine\n"
    );
    let kept = said
        .split("kept as restore point ")
        .nth(1)
        .and_then(|rest| rest.split([' ', ',', '\n']).next())
        .unwrap_or_else(|| panic!("no restore point is named:\n{said}"));
    let listed = describe(&run(&["restore-point", "list"], dir));
    assert!(listed.contains(kept), "{kept} in:\n{listed}");
}

impl Left {
    /// The verb that met the write goes through, and then a landing.
    fn goes_through(&self) {
        succeed(self.verb, &self.here);
        succeed(&["land"], &self.w.s1);
        for of in [lib, project] as [fn(&Path) -> PathBuf; 2] {
            let landed = head(&of(&self.w.s1));
            let args = ["merge-base", "--is-ancestor", &landed, "HEAD"];
            common::git_in(of(&self.w.primary), &args);
        }
    }
}

#[test]
fn status_and_doctor_print_the_line_that_ends_a_gone_operations_write() {
    for place in PLACES {
        for verb in ["status", "doctor"] {
            let left = left_in(place);
            left.w.drops_the_record();
            let line = printed(&describe(&run(&[verb], &left.here)), ENDS);
            ends(&line, &left.here, &left.repo);
            left.goes_through();
        }
    }
}

#[test]
fn the_line_printed_in_the_primary_names_the_workweave_and_works_from_there() {
    let left = left_in(Place::Member);
    left.w.drops_the_record();
    let primary = &left.w.primary;
    let line = printed(&describe(&run(&["doctor", "--all"], primary)), ENDS);
    assert_eq!(line[0], "-C", "{line:?}");
    ends(&line, primary, &left.repo);
    left.goes_through();
}

#[test]
fn the_verb_that_meets_a_gone_operations_write_prints_the_line_that_ends_it() {
    for place in PLACES {
        let left = left_in(place);
        left.w.drops_the_record();
        let met = run(left.verb, &left.here);
        assert!(!met.status.success(), "{}", describe(&met));
        ends(&printed(&describe(&met), ENDS), &left.here, &left.repo);
        if left.verb == ["sync"] {
            succeed(&["sync", "--continue"], &left.here);
        }
        left.goes_through();
    }
}

#[test]
fn the_abort_of_a_sync_prints_the_line_that_ends_a_gone_operations_write() {
    for place in [Place::Member, Place::Project, Place::ProjectThatMerges] {
        let left = left_in(place);
        left.w.drops_the_record();
        let met = run(&["sync"], &left.here);
        assert!(!met.status.success(), "{}", describe(&met));
        let said = describe(&run(&["abort"], &left.here));
        ends(&printed(&said, ENDS), &left.here, &left.repo);
        succeed(&["abort"], &left.here);
        left.goes_through();
    }
}

/// The verb that finishes a commit of no operation refuses while a sync stands
/// there, so the abort of that sync names the line that doesn't.
#[test]
fn an_abort_over_a_keyless_commit_prints_a_line_that_runs_beside_the_operation() {
    let w = weave(project, "linear");
    let repo = project(&w.s1);
    std::fs::write(repo.join("mine.txt"), "mine\n").unwrap();
    let manifest = std::fs::read_to_string(repo.join("rwv.toml")).unwrap();
    std::fs::write(repo.join("rwv.toml"), manifest + "# set\n").unwrap();
    commit_left_by_an_earlier_release(&repo, "commit-made");
    let sync = run(&["sync"], &w.s1);
    assert!(!sync.status.success(), "{}", describe(&sync));
    let line = printed(&describe(&run(&["abort"], &w.s1)), ENDS);
    ends(&line, &w.s1, &repo);
    succeed(&["abort"], &w.s1);
    succeed(&["sync"], &w.s1);
}

#[test]
fn the_discard_of_a_record_ends_the_writes_of_its_operation() {
    let of_another_schema = |text: &str| {
        let mut record: serde_json::Value = serde_json::from_str(text).unwrap();
        record["schema"] = 9999.into();
        record.to_string()
    };
    let damaged = |_: &str| "{ not json".to_owned();
    for place in PLACES {
        for unreadable in [&of_another_schema as &dyn Fn(&str) -> String, &damaged] {
            let left = left_in(place);
            let record = left.w.record();
            let text = std::fs::read_to_string(&record).unwrap();
            std::fs::write(&record, unreadable(&text)).unwrap();
            let line = ["abort", "--discard-unreadable-record"].map(str::to_owned);
            ends(&line, &left.here, &left.repo);
            assert!(!record.exists());
            left.goes_through();
        }
    }
}

/// The landing is killed once the primary's branch moved and before its files
/// did, which reads as drift that `--fix` refreshes, beside the write.
#[test]
fn a_moved_checkout_whose_landing_stands_is_left_to_the_landing() {
    let w = weave(project, "linear");
    let repo = w.landing_killed("advance-moved");
    let said = describe(&run(
        &["doctor", "--fix", "--abandon-interrupted"],
        &w.primary,
    ));
    assert!(marker(&repo).exists(), "{said}");
    succeed(&["land", "--continue"], &w.s1);
    assert_eq!(head(&project(&w.s1)), head(&repo));
}

/// The record of the sync stands in `s2`, readable, in a schema this release
/// does not read, or naming nothing it reads, and then in a folder that is not
/// there: the write is left each time, and ended once that workweave is deleted
/// by the line printed.
#[test]
fn a_write_whose_operation_may_stand_in_any_workspace_is_left_to_it() {
    let Left { w, repo, .. } = left_in(Place::Member);
    let text = std::fs::read_to_string(w.record()).unwrap();
    let stands = w.s2.join(".rwv-op");
    std::fs::rename(w.record(), &stands).unwrap();
    let here = ["doctor", "--fix", "--abandon-interrupted"];
    let all = [&here[..], &["--all"]].concat();
    let left = |names: &str| {
        for (args, dir) in [(&["status"][..], &w.s1), (&all, &w.primary), (&here, &w.s1)] {
            let said = describe(&run(args, dir));
            assert!(marker(&repo).exists(), "{args:?} ended it: {said}");
            assert!(said.contains(names), "{names} in {args:?}: {said}");
        }
    };
    left("`rwv -C ");
    left("sync --continue`");
    for unread in [
        text.replacen("\"schema\": ", "\"schema\": 99", 1),
        "{".into(),
    ] {
        assert_ne!(unread, text);
        std::fs::write(&stands, unread).unwrap();
        left("abort --discard-unreadable-record`");
    }
    std::fs::write(&stands, &text).unwrap();
    std::fs::rename(&w.s2, w._tmp.path().join("away")).unwrap();
    let delete = "workweave delete s2";
    left(delete);

    let status = || describe(&run(&["status"], &w.s1));
    let deleted = types(&printed(&status(), delete), &w.s1);
    assert!(deleted.status.success(), "{}", describe(&deleted));
    ends(&printed(&status(), ENDS), &w.s1, &repo);
    succeed(&["sync"], &w.s1);
}
