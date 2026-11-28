//! A landing killed part way and continued reports each move once, as one
//! run that was never killed reports it: the continue reads the moves the
//! killed run made back from its steps and never reports one twice.
//!
//! The fixture is a primary weave and a workweave whose member and project
//! checkouts are worktrees of the primary's. The workweave commits to `lib`
//! and `main` moves on in the primary, so the landing rebases `lib`.
#![cfg(feature = "test-pause")]

use std::path::{Path, PathBuf};

use crate::common;

const LIB: &str = "github/acme/lib";
const PROJECT: &str = "app";

struct Fixture {
    tmp: tempfile::TempDir,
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

/// The weave, with `main` in `lib` one commit past the pin the workweave
/// started from and the primary pinning it.
fn fixture() -> Fixture {
    let tmp = common::tempdir().unwrap();
    let primary = tmp.path().join("primary");
    let primary_lib = common::under(&primary, LIB);
    init_repo(&primary_lib);
    commit_file(&primary_lib, "README.md", "init\n", "init");
    let one = commit_file(&primary_lib, "notes.txt", "one\n", "one");

    let primary_project = primary.join("projects").join(PROJECT);
    init_repo(&primary_project);
    common::set_up_lock_driver(&primary_project);
    let url = common::file_url(&primary_lib);
    std::fs::write(
        primary_project.join("rwv.toml"),
        format!(
            "[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\n\
             role = \"owned\"\n"
        ),
    )
    .unwrap();
    common::fixture_lock(&primary_project, &[(LIB, &url, &one)]);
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
    let ww_lib = common::under(&ww, LIB);
    common::git_in(
        &primary_lib,
        &[
            "worktree",
            "add",
            "-q",
            ww_lib.to_str().unwrap(),
            "-b",
            "ww/project",
        ],
    );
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
    commit_file(&ww_lib, "feature.txt", "feature\n", "feature");

    let moved = commit_file(&primary_lib, "notes.txt", "two\n", "two");
    common::fixture_lock(&primary_project, &[(LIB, &url, &moved)]);
    common::git_in(&primary_project, &["commit", "-q", "-am", "lock: moved"]);
    Fixture { tmp, ww }
}

/// The `reports` of a landing's `--json`, each commit id and restore point name
/// read as one placeholder and the weave's root as another, so two weaves
/// built alike compare equal.
fn reports(out: &std::process::Output, root: &Path) -> Vec<String> {
    let json: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", common::cli::describe(out)));
    let root = root.to_str().unwrap();
    let hex = regex::Regex::new(r"[0-9a-f]{7,40}").unwrap();
    json["reports"]
        .as_array()
        .expect("a `reports` array")
        .iter()
        .map(|report| {
            let text = report.to_string().replace(root, "<root>");
            hex.replace_all(&text, "<id>").into_owned()
        })
        .collect()
}

#[test]
fn a_landing_killed_after_its_first_rebase_reports_that_rebase_once_when_continued() {
    let whole = fixture();
    let unkilled = common::cli::succeed(&["land", "--history", "linear", "--json"], &whole.ww);
    let expected = reports(&unkilled, whole.tmp.path());
    assert_eq!(
        expected
            .iter()
            .filter(|r| r.contains("\"kind\":\"rebased\""))
            .count(),
        1,
        "{expected:#?}"
    );

    for point in ["integrate-recorded", "relocking"] {
        let killed = fixture();
        let mut land = common::rwv_std();
        land.args(["land", "--history", "linear", "--json"])
            .current_dir(&killed.ww);
        common::pause::Paused::spawn(land, point, &killed.tmp.path().join("pause"))
            .unwrap_or_else(|e| panic!("the landing reaches {point}: {e}"))
            .kill();
        let continued = common::cli::succeed(&["land", "--continue", "--json"], &killed.ww);

        assert_eq!(reports(&continued, killed.tmp.path()), expected, "{point}");
    }
}
