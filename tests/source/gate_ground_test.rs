//! A gate stage that changes what a run stands on says so in `RWV_GATE_GROUND`,
//! and the run itself shows the change reached its tests: a stage that
//! changed nothing would be green. A ground no test asks about is refused, and
//! so is a stage of the scripts that changes the ground and names none.

use std::path::PathBuf;

use crate::common::{self, cleared_env, lays_ground, proved};

const GROUNDS: &[&str] = &[
    "autocrlf",
    "git-floor",
    "no-test-pause",
    "engine-jj",
    "engine-git",
    "installer",
    "links",
];

fn git_says(args: &[&str]) -> String {
    let seen = cleared_env::command("git").args(args).output().unwrap();
    String::from_utf8_lossy(&seen.stdout).trim().to_owned()
}

#[test]
fn every_ground_a_stage_names_is_one_a_test_asks_about() {
    let named = std::env::var("RWV_GATE_GROUND").unwrap_or_default();
    for ground in named.split(',').filter(|g| !g.is_empty()) {
        assert!(GROUNDS.contains(&ground), "no test asks about {ground}");
    }
}

#[test]
fn the_autocrlf_ground_gives_its_tests_a_git_that_converts() {
    if !lays_ground("autocrlf") {
        return common::report_skip("not an autocrlf run");
    }
    let config = std::env::var_os("RWV_GATE_AMBIENT_GIT_CONFIG").unwrap();
    assert_eq!(std::env::var_os("GIT_CONFIG_SYSTEM"), Some(config));
    let repo = common::tempdir().unwrap();
    let file = repo.path().join("f");
    std::fs::write(&file, "a\nb\n").unwrap();
    for args in [
        &["init", "-q", "."][..],
        &["add", "f"],
        &["commit", "-q", "-m", "m"],
    ] {
        let done = cleared_env::command("git")
            .current_dir(repo.path())
            .args(args)
            .status()
            .unwrap();
        assert!(done.success(), "git {args:?}");
    }
    std::fs::remove_file(&file).unwrap();
    let done = cleared_env::command("git")
        .current_dir(repo.path())
        .args(["checkout", "--", "f"])
        .status()
        .unwrap();
    assert!(done.success());
    assert_eq!(
        std::fs::read(&file).unwrap(),
        b"a\r\nb\r\n",
        "git did not write CRLF where this run says it converts"
    );
    proved("autocrlf");
}

#[test]
fn the_git_floor_ground_runs_its_tests_on_the_floor_git() {
    if !lays_ground("git-floor") {
        return common::report_skip("not the git-floor run");
    }
    let release = std::env::var("RWV_GATE_GIT_FLOOR").unwrap();
    assert_eq!(git_says(&["version"]), format!("git version {release}"));
    proved("git-floor");
}

#[test]
fn an_engine_ground_runs_its_tests_on_that_engine() {
    for engine in ["jj", "git"] {
        if lays_ground(&format!("engine-{engine}")) {
            assert_eq!(common::ENGINE, engine);
            proved(&format!("engine-{engine}"));
        }
    }
}

#[test]
fn the_installer_ground_gives_its_tests_the_installers_git_settings() {
    if !lays_ground("installer") {
        return common::report_skip("not a run with the installer's git settings");
    }
    assert_eq!(git_says(&["config", "--get", "core.autocrlf"]), "true");
    assert_eq!(git_says(&["config", "--get", "core.symlinks"]), "false");
    proved("installer");
}

#[test]
fn the_links_ground_gives_its_tests_a_git_that_makes_links() {
    if !lays_ground("links") {
        return common::report_skip("not a run where git makes links");
    }
    let repo = common::tempdir().unwrap();
    common::git_in(repo.path(), &["init", "-q"]);
    std::fs::write(repo.path().join("to"), "a/b").unwrap();
    let blob = common::git_in(repo.path(), &["hash-object", "-w", "to"]);
    let entry = format!("120000,{blob},link");
    common::git_in(
        repo.path(),
        &["update-index", "--add", "--cacheinfo", &entry],
    );
    common::git_in(repo.path(), &["checkout-index", "link"]);
    assert!(repo.path().join("link").is_symlink());
    proved("links");
}

fn script(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("scripts")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn a_stage_that_changes_the_ground_names_its_ground() {
    let changes = [
        "RWV_GATE_AMBIENT_GIT_CONFIG=",
        "RWV_GATE_GIT_FLOOR=",
        "--test test_pause_build",
    ];
    let gate = script("ci-local.sh");
    for block in gate.split("\nif run_stage ").skip(1) {
        let block = block.split("\nfi\n").next().unwrap();
        if changes.iter().any(|change| block.contains(change)) {
            let stage = block.split(';').next().unwrap();
            assert!(
                block.contains("with_ground ") || block.contains("RWV_GATE_GROUND="),
                "ci-local.sh's {stage} stage changes the ground and names none"
            );
        }
    }
    let suite = script("jj-suite.sh");
    let autocrlf = suite.split("if [ -n \"$autocrlf\" ]").nth(1).unwrap();
    assert!(
        autocrlf
            .split("\nfi\n")
            .next()
            .unwrap()
            .contains("ground+=,autocrlf"),
        "jj-suite.sh's --autocrlf names no ground"
    );
    assert!(
        suite.contains("ground=engine-$engine"),
        "jj-suite.sh names no engine"
    );
}
