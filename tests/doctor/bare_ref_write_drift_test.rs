//! A member's checked-out branch moved by `git update-ref` run in that same
//! checkout. Git logs the move in the checkout's own `HEAD` log, with no
//! message, and writes no file: the files and the index stay at the commit
//! the branch moved from, so `git status` lists the move's reverse as staged.

use assert_cmd::Command as AssertCommand;
use predicates::prelude::*;
use std::path::{Path, PathBuf};

use crate::common;

const SERVER: &str = "github/chatly/server";
const SERVER_URL: &str = "https://github.com/chatly/server.git";

struct Weave {
    root: PathBuf,
    server: PathBuf,
    project: PathBuf,
    stood: String,
    moved_to: String,
}

fn rwv(root: &Path) -> AssertCommand {
    let mut cmd = common::rwv();
    cmd.current_dir(root);
    cmd
}

/// A primary weave whose one member is on `main`, moved two commits forward
/// by bare ref writes run in the member's checkout.
fn moved_in_place(parent: &Path) -> Weave {
    let root = parent.join("ws");
    let server = root.join(SERVER);
    std::fs::create_dir_all(&server).unwrap();
    common::git_in(&server, &["init", "-b", "main"]);
    std::fs::write(server.join("a.txt"), "one\n").unwrap();
    common::git_in(&server, &["add", "."]);
    common::git_in(&server, &["commit", "-m", "one"]);
    let stood = common::git_in(&server, &["rev-parse", "HEAD"]);
    common::git_in(&server, &["switch", "-c", "side"]);
    for (file, content) in [("a.txt", "two\n"), ("b.txt", "three\n")] {
        std::fs::write(server.join(file), content).unwrap();
        common::git_in(&server, &["add", "."]);
        common::git_in(&server, &["commit", "-m", content.trim()]);
    }
    let moved_to = common::git_in(&server, &["rev-parse", "HEAD"]);
    common::git_in(&server, &["switch", "main"]);

    let project = root.join("projects/web-app");
    std::fs::create_dir_all(&project).unwrap();
    common::git_in(&project, &["init", "-b", "main"]);
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "[repositories.\"{SERVER}\"]\ntype = \"git\"\nurl = \"{SERVER_URL}\"\n\
             branch = \"main\"\nrole = \"owned\"\n"
        ),
    )
    .unwrap();
    common::fixture_lock(&project, &[(SERVER, SERVER_URL, &stood)]);
    common::git_in(&project, &["add", "rwv.toml", "rwv.lock"]);
    common::git_in(&project, &["commit", "-m", "lock"]);
    common::record_trunk(&project);
    std::fs::write(root.join(".rwv-active"), "web-app\n").unwrap();

    common::git_in(&server, &["update-ref", "refs/heads/main", "side~1"]);
    common::git_in(&server, &["update-ref", "refs/heads/main", "side"]);
    assert_eq!(
        common::git_in(&server, &["diff", "--cached", "--name-only"]),
        "a.txt\nb.txt",
        "the checkout's index still holds the commit the branch moved from"
    );
    Weave {
        root,
        server,
        project,
        stood,
        moved_to,
    }
}

fn caught_up(weave: &Weave) {
    assert_eq!(
        common::git_in(&weave.server, &["status", "--porcelain"]),
        "",
        "the checkout holds its branch's tip"
    );
    assert_eq!(
        common::read_normalized(weave.server.join("b.txt")),
        "three\n"
    );
}

#[test]
fn doctor_names_where_the_files_stand_and_fix_catches_them_up() {
    let tmp = common::tempdir().unwrap();
    let weave = moved_in_place(tmp.path());
    let moved = format!(
        "its branch moved without its files from {}, where they stand, to {}, 2 ahead",
        &weave.stood[..12],
        &weave.moved_to[..12]
    );
    rwv(&weave.root).arg("doctor").assert().stdout(
        predicate::str::contains(format!(
            "[warning: record-drift/safe-to-fix] core: {SERVER}: {moved}: recorded state stale"
        ))
        .and(predicate::str::contains(format!(
            "[warning: working-tree-drift/safe-to-fix] core: {SERVER}: {moved}: working tree \
                 stale"
        )))
        .and(predicate::str::contains("live-recorded").not()),
    );
    rwv(&weave.root)
        .args(["doctor", "--fix"])
        .assert()
        .stdout(predicate::str::contains(format!(
            "refreshed drift: its branch moved from {} to {} without its files",
            &weave.stood[..12],
            &weave.moved_to[..12]
        )));
    caught_up(&weave);
}

fn drift_moved(root: &Path) -> Vec<(String, serde_json::Value)> {
    let out = rwv(root).args(["doctor", "--json"]).output().unwrap();
    let document: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    document["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| {
            let kind = v["kind"].as_str()?;
            matches!(kind, "record-drift" | "working-tree-drift")
                .then(|| (kind.to_owned(), v["moved"].clone()))
        })
        .collect()
}

#[test]
fn doctor_json_carries_where_the_files_stand_and_how_far_the_branch_moved() {
    let tmp = common::tempdir().unwrap();
    let weave = moved_in_place(tmp.path());
    let moved = serde_json::json!({
        "from": weave.stood,
        "to": weave.moved_to,
        "ahead": 2,
    });
    assert_eq!(
        drift_moved(&weave.root),
        [
            ("record-drift".to_owned(), moved.clone()),
            ("working-tree-drift".to_owned(), moved),
        ]
    );

    rwv(&weave.root)
        .args(["doctor", "--fix"])
        .assert()
        .stdout(predicate::str::contains("refreshed drift"));
    caught_up(&weave);
    std::fs::write(weave.server.join("a.txt"), "edited\n").unwrap();
    common::git_in(&weave.server, &["add", "a.txt"]);
    let unmoved = drift_moved(&weave.root);
    assert!(!unmoved.is_empty(), "the staged edit is reported");
    assert!(
        unmoved.iter().all(|(_, moved)| moved.is_null()),
        "{unmoved:?}"
    );
}

#[test]
fn status_names_a_branch_moved_without_its_files_and_brings_none_along() {
    let tmp = common::tempdir().unwrap();
    let weave = moved_in_place(tmp.path());
    let stood = || {
        let index = std::fs::read(weave.server.join(".git/index")).unwrap();
        let log = std::fs::read(weave.server.join(".git/logs/HEAD")).unwrap();
        let file = std::fs::read_to_string(weave.server.join("a.txt")).unwrap();
        (index, log, file, weave.server.join("b.txt").exists())
    };
    let before = stood();
    let out = rwv(&weave.root).arg("status").assert().success();
    let said = common::cli::describe(out.get_output());
    for named in ["drift left in place", "a.txt", "b.txt", "rwv doctor --fix"] {
        assert!(said.contains(named), "{named}: {said}");
    }
    assert!(!said.contains("marked for commit"), "{said}");
    assert!(stood() == before, "{said}");
}

#[test]
fn lock_pins_the_tip_it_caught_the_files_up_to() {
    let tmp = common::tempdir().unwrap();
    let weave = moved_in_place(tmp.path());
    rwv(&weave.root)
        .args(["lock", "--commit"])
        .assert()
        .success();
    caught_up(&weave);
    assert!(
        std::fs::read_to_string(weave.project.join("rwv.lock"))
            .unwrap()
            .contains(&weave.moved_to),
        "the lock pins the branch's tip"
    );
}
