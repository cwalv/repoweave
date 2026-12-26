//! `rwv abort` and `rwv <verb> --continue`, run beside a `sync` or a `land`
//! that is alive and held at a pause point, refuse and change nothing; the
//! live verb then finishes as if they had not been run. So do both beside an
//! abort that is held.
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

/// Each entry of the operation log, which only the jj engine writes, with its
/// text. The workweave, made by git alone, is a weave of its own to rwv.
fn logged(f: &Fixture) -> Vec<(PathBuf, String)> {
    let Ok(files) = std::fs::read_dir(f.ww.join(".rwv/log")) else {
        return Vec::new();
    };
    let mut entries: Vec<_> = files
        .map(|file| file.unwrap().path())
        .filter(|file| file.extension().is_some_and(|e| e == "json"))
        .map(|file| (file.clone(), std::fs::read_to_string(&file).unwrap()))
        .collect();
    entries.sort();
    entries
}

fn beside(verb: &[&str], commits: bool, point: &str, other: &[&str], in_primary: bool) {
    let f = fixture(commits);
    let mut cmd = common::rwv_std();
    cmd.args(verb).current_dir(&f.ww);
    if point == WRITING {
        cmd.env("RWV_TEST_PAUSE_IN", common::under(&f.ww, MEMBERS[1]));
    }
    let held = common::pause::Paused::spawn(cmd, point, &f.tmp.path().join("pause"))
        .unwrap_or_else(|e| panic!("the verb reaches {point}: {e}"));
    let before = heads(&f);
    let logged_before = logged(&f);
    let at = if in_primary { &f.primary } else { &f.ww };
    let beside = common::cli::run(other, at);
    let after = heads(&f);
    let logged_after = logged(&f);
    let recorded = f.ww.join(".rwv-op").exists();
    let finished = held.release();
    assert!(
        !beside.status.success(),
        "{other:?} beside {verb:?} held at {point} succeeded:\n{}",
        common::cli::describe(&beside)
    );
    assert_eq!(before, after, "{other:?} moved a repo while {verb:?} ran");
    if common::ENGINE == "git" || point == WRITING {
        assert_eq!(
            logged_before.is_empty(),
            common::ENGINE == "git",
            "a verb that writes a member has an entry where the engine keeps a log"
        );
    }
    assert_eq!(
        logged_before, logged_after,
        "{other:?} was logged beside the running {verb:?}"
    );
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
const SYNC_BETWEEN: &str = on_engine("advance-moved", WRITING);
const LAND_BEFORE_FIRST: &str = "claimed";
const LAND_BETWEEN: &str = on_engine("integrate-recorded", WRITING);
/// On jj, held in the second member as the verb writes it.
const WRITING: &str = "store-index";

const fn on_engine(git: &'static str, jj: &'static str) -> &'static str {
    match common::ENGINE.as_bytes() {
        b"jj" => jj,
        _ => git,
    }
}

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
fn abort_and_continue_beside_an_abort_are_refused() {
    for other in [&["abort"][..], LAND_AGAIN] {
        for point in ["abort-begun", "abort-executed"] {
            let f = fixture(true);
            let before = heads(&f);
            let mut land = common::rwv_std();
            land.args(LAND).current_dir(&f.ww);
            common::pause::Paused::spawn(land, "landed", &f.tmp.path().join("landing"))
                .unwrap_or_else(|e| panic!("{e}"))
                .kill();
            let mut abort = common::rwv_std();
            abort.arg("abort").current_dir(&f.ww);
            let held = common::pause::Paused::spawn(abort, point, &f.tmp.path().join("abort"))
                .unwrap_or_else(|e| panic!("{e}"));
            let stood = heads(&f);

            let beside = common::cli::run(other, &f.ww);

            let said = common::cli::describe(&beside);
            common::cli::refused(&beside, repoweave::refusal::RefusalKind::OpInProgress);
            assert_eq!(heads(&f), stood, "{other:?} at {point}: {said}");
            let ended = held.release();
            let ended_said = common::cli::describe(&ended);
            assert!(
                ended.status.success(),
                "{other:?} at {point}: {said}\n{ended_said}"
            );
            assert_eq!(heads(&f), before, "{other:?} at {point}: {ended_said}");
            assert!(!f.ww.join(".rwv-op.running").exists(), "{point}");
        }
    }
}

#[test]
fn abort_after_a_killed_landing_rolls_it_back() {
    let f = fixture(true);
    let before = heads(&f);
    let mut cmd = common::rwv_std();
    cmd.args(LAND).current_dir(&f.ww);
    if LAND_BETWEEN == WRITING {
        cmd.env("RWV_TEST_PAUSE_IN", common::under(&f.ww, MEMBERS[1]));
    }
    let held = common::pause::Paused::spawn(cmd, LAND_BETWEEN, &f.tmp.path().join("pause"))
        .unwrap_or_else(|e| panic!("the landing reaches {LAND_BETWEEN}: {e}"));
    let pid = held.pid();
    let mut marked: Vec<PathBuf> = logged(&f).into_iter().map(|(entry, _)| entry).collect();
    assert_eq!(marked.is_empty(), common::ENGINE == "git");
    marked.push(f.ww.join(".rwv-op"));
    for state in &marked {
        assert!(
            matches!(
                repoweave::Running::asks_beside(state),
                repoweave::Runs::Yes(Some(repoweave::Who { pid: by, .. })) if by == pid
            ),
            "{} does not read as run by the landing",
            state.display()
        );
    }
    held.kill();
    for state in &marked {
        assert_eq!(
            repoweave::Running::asks_beside(state),
            repoweave::Runs::No,
            "{} reads as run by a killed landing",
            state.display()
        );
    }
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
