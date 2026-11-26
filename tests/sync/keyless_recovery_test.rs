//! A write rwv makes outside any operation, killed between its steps, is
//! finished by the next verb that makes writes of its row: `rwv switch` and
//! alignment for an advance, a switch or a detach, `rwv lock --commit` for a
//! commit. Every other verb about to write that checkout refuses it as
//! interrupted, naming the verb that finishes it and `--abandon-interrupted`.
//!
//! The fixture is one weave: project `app` on `main`, pinning `lib` at
//! `two`, with `lib`'s branch `main` one commit ahead at `three`.

use std::path::{Path, PathBuf};

use crate::common;

const LIB: &str = "github/acme/lib";
const PROJECT: &str = "app";

struct Fixture {
    _tmp: tempfile::TempDir,
    weave: PathBuf,
    lib: PathBuf,
    project: PathBuf,
    two: String,
    scratch: PathBuf,
}

fn commit_file(repo: &Path, file: &str, content: &str, msg: &str) -> String {
    std::fs::write(repo.join(file), content).unwrap();
    common::git_in(repo, &["add", file]);
    common::git_in(repo, &["commit", "-q", "-m", msg]);
    common::git_in(repo, &["rev-parse", "HEAD"])
}

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "-q", "-b", "main"]);
    common::git_in(path, &["config", "user.email", "test@test.com"]);
    common::git_in(path, &["config", "user.name", "Test"]);
    common::git_in(path, &["config", "core.autocrlf", "false"]);
}

fn fixture() -> Fixture {
    let tmp = common::tempdir().unwrap();
    let weave = tmp.path().join("weave");
    let lib = common::under(&weave, LIB);
    init_repo(&lib);
    commit_file(&lib, "README.md", "init\n", "init");
    let two = commit_file(&lib, "notes.txt", "two\n", "two");

    let project = weave.join("projects").join(PROJECT);
    init_repo(&project);
    common::set_up_lock_driver(&project);
    let url = common::file_url(&lib);
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\n\
             role = \"owned\"\n"
        ),
    )
    .unwrap();
    common::fixture_lock(&project, &[(LIB, &url, &two)]);
    common::git_in(&project, &["add", ".gitattributes", "rwv.toml", "rwv.lock"]);
    common::git_in(&project, &["commit", "-q", "-m", "lock: initial"]);
    common::record_trunk(&project);
    std::fs::write(weave.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    commit_file(&lib, "notes.txt", "three\n", "three");

    let scratch = tmp.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    Fixture {
        _tmp: tmp,
        weave,
        lib,
        project,
        two,
        scratch,
    }
}

impl Fixture {
    fn killed_at(&self, args: &[&str], point: &str) {
        let mut cmd = common::rwv_std();
        cmd.args(args).current_dir(&self.weave);
        common::pause::Paused::spawn(cmd, point, &self.scratch.join(format!("pause-{point}")))
            .unwrap_or_else(|e| panic!("rwv {args:?} reaches {point}: {e}"))
            .kill();
        assert!(
            marked(&self.project) || marked(&self.lib),
            "rwv {args:?} killed at {point} leaves its marker"
        );
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        common::cli::run(args, &self.weave)
    }

    fn lock_commits(&self) -> Vec<String> {
        common::git_in(&self.project, &["log", "--format=%s"])
            .lines()
            .filter(|l| *l != "lock: initial")
            .map(str::to_owned)
            .collect()
    }
}

fn head(repo: &Path) -> String {
    common::git_in(repo, &["rev-parse", "HEAD"])
}

fn branch(repo: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["symbolic-ref", "-q", "--short", "HEAD"])
        .current_dir(repo)
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn marked(repo: &Path) -> bool {
    Path::new(&common::git_in(
        repo,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "rwv-marker",
        ],
    ))
    .exists()
}

fn ok(out: &std::process::Output) -> String {
    let said = common::cli::describe(out);
    assert!(out.status.success(), "{said}");
    said
}

fn refused(out: &std::process::Output) -> String {
    let said = common::cli::describe(out);
    assert!(!out.status.success(), "{said}");
    said
}

/// A lock commit killed at `point` is finished by `rwv lock --commit` run
/// again: one commit, the pin moved, nothing left marked. Before that,
/// `rwv switch`, a verb of another row, refuses there naming
/// `rwv lock --commit`, and moves nothing.
fn a_lock_commit_killed_at(point: &str) {
    let f = fixture();
    f.killed_at(&["lock", "--commit"], point);
    let before = head(&f.project);

    let said = refused(&f.run(&["switch", "--detach", "HEAD"]));
    assert!(said.contains("rwv lock --commit"), "{said}");
    assert_eq!(head(&f.project), before, "{said}");
    assert_eq!(branch(&f.project).as_deref(), Some("main"), "{said}");
    assert!(marked(&f.project), "{said}");

    let said = ok(&f.run(&["lock", "--commit"]));
    assert!(!marked(&f.project), "{said}");
    assert_eq!(f.lock_commits().len(), 1, "{said}");
    assert_eq!(branch(&f.project).as_deref(), Some("main"), "{said}");
    let pinned = common::git_in(&f.project, &["show", "HEAD:rwv.lock"]);
    assert!(pinned.contains(&head(&f.lib)), "{pinned}");
    ok(&f.run(&["switch", "--detach", "HEAD"]));
}

#[test]
fn a_lock_commit_killed_once_committed_is_finished_by_lock_commit() {
    a_lock_commit_killed_at("commit-made");
}

#[test]
fn a_lock_commit_killed_before_committing_is_finished_by_lock_commit() {
    a_lock_commit_killed_at("commit-marked");
}

/// A detach of the project killed at `point` is finished by `rwv switch`:
/// back onto `main` with the members aligned, nothing left marked. Before
/// that, `rwv lock --commit` refuses there naming `rwv switch`, and writes
/// nothing, `rwv.lock` included.
fn a_switch_detach_killed_at(point: &str, then: &[&str]) {
    let f = fixture();
    f.killed_at(&["switch", "--detach", "HEAD"], point);
    let before = head(&f.project);

    let said = refused(&f.run(&["lock", "--commit"]));
    assert!(said.contains("rwv switch"), "{said}");
    assert!(f.lock_commits().is_empty(), "{said}");
    assert_eq!(
        common::git_in(&f.project, &["status", "--porcelain"]),
        "",
        "{said}"
    );
    assert_eq!(head(&f.project), before, "{said}");
    assert!(marked(&f.project), "{said}");

    let said = ok(&f.run(then));
    assert!(!marked(&f.project) && !marked(&f.lib), "{said}");
    match then {
        ["branch", "create", name, ..] => {
            assert_eq!(branch(&f.project).as_deref(), Some(*name), "{said}");
        }
        ["switch", "main"] => {
            assert_eq!(branch(&f.project).as_deref(), Some("main"), "{said}");
            assert_eq!(branch(&f.lib).as_deref(), Some("main"), "{said}");
        }
        _ => {
            assert_eq!(branch(&f.project), None, "{said}");
            assert_eq!(head(&f.lib), f.two, "{said}");
        }
    }
}

#[test]
fn a_detach_killed_once_moved_is_finished_by_switching_back() {
    a_switch_detach_killed_at("detach-moved", &["switch", "main"]);
}

#[test]
fn a_detach_killed_once_marked_is_finished_by_switching_back() {
    a_switch_detach_killed_at("detach-marked", &["switch", "main"]);
}

#[test]
fn a_detach_killed_once_moved_is_finished_by_creating_a_branch_there() {
    a_switch_detach_killed_at("detach-moved", &["branch", "create", "feat", "--declared"]);
}

#[test]
fn a_detach_killed_once_moved_is_finished_by_detaching_again() {
    a_switch_detach_killed_at("detach-moved", &["switch", "--detach", "HEAD"]);
}

/// Alignment outside any operation, killed while it switches or advances a
/// member, is finished by the next alignment: the member on its branch,
/// nothing left marked.
fn an_update_killed_at(point: &str) {
    let f = fixture();
    match point {
        "advance-marked" | "advance-moved" => {
            let url = common::file_url(&f.lib);
            common::git_in(&f.lib, &["remote", "add", "origin", &url]);
            common::git_in(&f.lib, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
            common::git_in(&f.lib, &["branch", "-q", "-u", "origin/main"]);
            common::git_in(&f.lib, &["reset", "-q", "--hard", "HEAD~2"]);
        }
        _ => {
            common::git_in(&f.lib, &["checkout", "-q", "--detach", &f.two]);
        }
    }
    f.killed_at(&["update"], point);
    assert!(marked(&f.lib));

    let said = ok(&f.run(&["update"]));
    assert!(!marked(&f.lib), "{said}");
    assert_eq!(branch(&f.lib).as_deref(), Some("main"), "{said}");
    if point.starts_with("advance-") {
        assert_eq!(head(&f.lib), f.two, "{said}");
    }
}

#[test]
fn an_alignment_killed_once_it_switched_a_member_is_finished_by_the_next() {
    an_update_killed_at("switch-moved");
}

#[test]
fn an_alignment_killed_once_it_marked_a_member_is_finished_by_the_next() {
    an_update_killed_at("switch-marked");
}

#[test]
fn an_alignment_killed_once_it_advanced_a_member_is_finished_by_the_next() {
    an_update_killed_at("advance-moved");
}

#[test]
fn an_alignment_killed_once_it_marked_an_advance_is_finished_by_the_next() {
    an_update_killed_at("advance-marked");
}
