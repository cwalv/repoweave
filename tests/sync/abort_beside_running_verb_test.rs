//! `rwv abort` and `rwv <verb> --continue`, run beside a `sync` or a `land`
//! that is alive and held at a pause point, refuse and change nothing; the
//! live verb then finishes as if they had not been run.
//!
//! The fixture is a primary weave and a workweave of three members and the
//! project, each a linked worktree of the primary's clone, with `main` moved
//! past the workweave's base in every repo. Each case holds the verb at one
//! pause point, runs the other command in the workweave or in the landing's
//! target, and compares every workweave repo's head and the workweave's op
//! record before and after.
#![cfg(feature = "test-pause")]

use std::path::{Path, PathBuf};

use crate::common;

const MEMBERS: [&str; 3] = ["github/acme/liba", "github/acme/libb", "github/acme/libc"];
const PROJECT: &str = "app";

struct Fixture {
    tmp: tempfile::TempDir,
    primary: PathBuf,
    ww: PathBuf,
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

fn fixture(workweave_commits: bool) -> Fixture {
    let tmp = common::tempdir().unwrap();
    let primary = tmp.path().join("primary");
    let primary_project = primary.join("projects").join(PROJECT);
    let mut pins = Vec::new();
    let mut toml = String::new();
    for member in MEMBERS {
        let dir = common::under(&primary, member);
        init_repo(&dir);
        commit_file(&dir, "README.md", "init\n", "init");
        let one = commit_file(&dir, "notes.txt", "one\n", "one");
        let url = common::file_url(&dir);
        toml.push_str(&format!(
            "[repositories.\"{member}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\n\
             role = \"owned\"\n"
        ));
        pins.push((member, url, one));
    }
    init_repo(&primary_project);
    common::set_up_lock_driver(&primary_project);
    std::fs::write(primary_project.join("rwv.toml"), toml).unwrap();
    let lock: Vec<(&str, &str, &str)> = pins
        .iter()
        .map(|(m, u, c)| (*m, u.as_str(), c.as_str()))
        .collect();
    common::fixture_lock(&primary_project, &lock);
    common::git_in(
        &primary_project,
        &["add", ".gitattributes", "rwv.toml", "rwv.lock"],
    );
    common::git_in(&primary_project, &["commit", "-q", "-m", "lock: initial"]);
    common::record_trunk(&primary_project);
    std::fs::write(primary.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();

    let ww = tmp.path().join("ww");
    std::fs::create_dir_all(ww.join("github/acme")).unwrap();
    std::fs::create_dir_all(ww.join("projects")).unwrap();
    for member in MEMBERS {
        common::git_in(
            common::under(&primary, member),
            &[
                "worktree",
                "add",
                "-q",
                common::under(&ww, member).to_str().unwrap(),
                "-b",
                "ww/project",
            ],
        );
    }
    let ww_project = ww.join("projects").join(PROJECT);
    common::git_in(
        &primary_project,
        &[
            "worktree",
            "add",
            "-q",
            ww_project.to_str().unwrap(),
            "-b",
            "ww/project",
        ],
    );
    common::record_feature(&primary_project, "ww/project", "main");
    std::fs::write(ww.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    if workweave_commits {
        for member in MEMBERS {
            commit_file(&common::under(&ww, member), "feature.txt", "f\n", "feature");
        }
    }
    let mut moved_pins = Vec::new();
    for (member, url, _) in &pins {
        let dir = common::under(&primary, member);
        let moved = commit_file(&dir, "notes.txt", "two\n", "two");
        moved_pins.push((*member, url.clone(), moved));
    }
    let lock: Vec<(&str, &str, &str)> = moved_pins
        .iter()
        .map(|(m, u, c)| (*m, u.as_str(), c.as_str()))
        .collect();
    common::fixture_lock(&primary_project, &lock);
    common::git_in(&primary_project, &["commit", "-q", "-am", "lock: moved"]);
    Fixture { tmp, primary, ww }
}

fn heads(f: &Fixture) -> Vec<String> {
    MEMBERS
        .iter()
        .map(|m| m.to_string())
        .chain([format!("projects/{PROJECT}")])
        .map(|repo| common::git_in(common::under(&f.ww, &repo), &["rev-parse", "HEAD"]))
        .collect()
}

fn beside(verb: &[&str], commits: bool, point: &str, other: &[&str], in_primary: bool) {
    let f = fixture(commits);
    let mut cmd = common::rwv_std();
    cmd.args(verb).current_dir(&f.ww);
    let held = common::pause::Paused::spawn(cmd, point, &f.tmp.path().join("pause"))
        .unwrap_or_else(|e| panic!("the verb reaches {point}: {e}"));
    let before = heads(&f);
    let at = if in_primary { &f.primary } else { &f.ww };
    let beside = common::cli::run(other, at);
    let after = heads(&f);
    let recorded = f.ww.join(".rwv-op").exists();
    let finished = held.release();
    assert!(
        !beside.status.success(),
        "{other:?} beside {verb:?} held at {point} succeeded:\n{}",
        common::cli::describe(&beside)
    );
    assert_eq!(before, after, "{other:?} moved a repo while {verb:?} ran");
    assert!(
        recorded,
        "{other:?} cleared the record of the running {verb:?}"
    );
    assert!(
        finished.status.success(),
        "{verb:?} did not finish after {other:?} beside it:\n{}",
        common::cli::describe(&finished)
    );
}

const SYNC: &[&str] = &["sync"];
const SYNC_AGAIN: &[&str] = &["sync", "--continue"];
const LAND: &[&str] = &["land", "--history", "linear"];
const LAND_AGAIN: &[&str] = &["land", "--continue"];
const SYNC_BEFORE_FIRST: &str = "op-savepoint-taken";
const SYNC_BETWEEN: &str = "advance-moved";
const LAND_BEFORE_FIRST: &str = "claimed";
const LAND_BETWEEN: &str = "integrate-recorded";

#[test]
fn abort_beside_a_sync_before_its_first_repo_is_refused() {
    beside(SYNC, false, SYNC_BEFORE_FIRST, &["abort"], false);
}

#[test]
fn continue_beside_a_sync_before_its_first_repo_is_refused() {
    beside(SYNC, false, SYNC_BEFORE_FIRST, SYNC_AGAIN, false);
}

#[test]
fn abort_beside_a_sync_between_two_repos_is_refused() {
    beside(SYNC, false, SYNC_BETWEEN, &["abort"], false);
}

#[test]
fn continue_beside_a_sync_between_two_repos_is_refused() {
    beside(SYNC, false, SYNC_BETWEEN, SYNC_AGAIN, false);
}

#[test]
fn abort_beside_a_landing_before_its_first_repo_is_refused() {
    beside(LAND, true, LAND_BEFORE_FIRST, &["abort"], false);
}

#[test]
fn continue_beside_a_landing_before_its_first_repo_is_refused() {
    beside(LAND, true, LAND_BEFORE_FIRST, LAND_AGAIN, false);
}

#[test]
fn abort_beside_a_landing_between_two_repos_is_refused_in_the_source() {
    beside(LAND, true, LAND_BETWEEN, &["abort"], false);
}

#[test]
fn abort_beside_a_landing_between_two_repos_is_refused_in_the_target() {
    beside(LAND, true, LAND_BETWEEN, &["abort"], true);
}

#[test]
fn continue_beside_a_landing_between_two_repos_is_refused_in_the_source() {
    beside(LAND, true, LAND_BETWEEN, LAND_AGAIN, false);
}

#[test]
fn continue_beside_a_landing_between_two_repos_is_refused_in_the_target() {
    beside(LAND, true, LAND_BETWEEN, LAND_AGAIN, true);
}

#[test]
fn abort_after_a_killed_landing_rolls_it_back() {
    let f = fixture(true);
    let before = heads(&f);
    let mut cmd = common::rwv_std();
    cmd.args(LAND).current_dir(&f.ww);
    let held = common::pause::Paused::spawn(cmd, LAND_BEFORE_FIRST, &f.tmp.path().join("pause"))
        .unwrap_or_else(|e| panic!("the landing reaches {LAND_BEFORE_FIRST}: {e}"));
    held.kill();
    let aborted = common::cli::run(&["abort"], &f.ww);
    assert!(
        aborted.status.success(),
        "abort after the landing was killed:\n{}",
        common::cli::describe(&aborted)
    );
    assert_eq!(before, heads(&f), "abort left a repo moved");
    assert!(!f.ww.join(".rwv-op").exists(), "abort kept the record");
    assert!(
        !f.ww.join(".rwv-op.running").exists(),
        "abort kept the lock file"
    );
}
