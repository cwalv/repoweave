//! Claim anchor for the first-pin rule of `rwv member add --adopt`, stated in
//! `docs/how-to/add-a-repo.md` and `docs/reference/cli.md`: a clone on its
//! declared branch is pinned at its HEAD even when that commit is unpublished,
//! and only a detached HEAD that no branch reaches is added without a pin.

use std::path::{Path, PathBuf};

use crate::common;

fn rwv() -> assert_cmd::Command {
    common::rwv()
}

fn head(dir: &Path) -> String {
    common::git_in(dir, &["rev-parse", "HEAD"])
        .trim()
        .to_string()
}

fn adopt_fixture(parent: &Path) -> (PathBuf, PathBuf) {
    let ws = parent.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    rwv()
        .args(["init", "proj", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    let seed = parent.join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    common::git_in(&seed, &["init", "--initial-branch=main"]);
    common::git_in(&seed, &["config", "user.email", "test@test.com"]);
    common::git_in(&seed, &["config", "user.name", "Test"]);
    std::fs::write(seed.join("README"), "init\n").unwrap();
    common::git_in(&seed, &["add", "README"]);
    common::git_in(&seed, &["commit", "-m", "initial"]);
    let bare = parent.join("client.git");
    common::git_in(
        parent,
        &[
            "clone",
            "--bare",
            seed.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );
    let client = ws.join("github/acme/client");
    std::fs::create_dir_all(client.parent().unwrap()).unwrap();
    common::git_in(
        parent,
        &["clone", &common::file_url(&bare), client.to_str().unwrap()],
    );
    common::git_in(&client, &["config", "user.email", "test@test.com"]);
    common::git_in(&client, &["config", "user.name", "Test"]);
    (ws, client)
}

fn commit_in(client: &Path, name: &str) {
    std::fs::write(client.join(name), name).unwrap();
    common::git_in(client, &["add", name]);
    common::git_in(client, &["commit", "-m", name]);
}

fn lock_text(ws: &Path) -> String {
    std::fs::read_to_string(ws.join("projects/proj/rwv.lock")).unwrap_or_default()
}

#[test]
fn adopt_pins_an_unpublished_commit_on_the_declared_branch() {
    let tmp = common::tempdir().unwrap();
    let (ws, client) = adopt_fixture(tmp.path());
    commit_in(&client, "only-here");
    let sha = head(&client);

    rwv()
        .args(["member", "add", "--adopt", "github/acme/client"])
        .current_dir(&ws)
        .assert()
        .success();

    assert!(lock_text(&ws).contains(&sha), "{}", lock_text(&ws));
}

#[test]
fn adopt_of_a_detached_head_no_branch_reaches_adds_no_pin() {
    let tmp = common::tempdir().unwrap();
    let (ws, client) = adopt_fixture(tmp.path());
    common::git_in(&client, &["checkout", "--detach"]);
    commit_in(&client, "stray");
    let sha = head(&client);

    rwv()
        .args(["member", "add", "--adopt", "github/acme/client"])
        .current_dir(&ws)
        .assert()
        .success();

    assert!(!lock_text(&ws).contains(&sha), "{}", lock_text(&ws));
}
