//! Which remotes `rwv push` contacts. A remote is made untouchable by moving
//! its origin offline: a push or a dry-run that contacts it fails.

use crate::common;
use repoweave::diagnosis::State;
use std::path::{Path, PathBuf};

const A: &str = "local/org/a";
const B: &str = "local/org/b";
const DEP: &str = "local/org/dep";

/// A workspace whose project branch and its lock are published.
fn workspace() -> common::PushWorkspace {
    let ws = common::build_workspace("alpha", &[(A, "owned"), (B, "owned"), (DEP, "dependency")]);
    common::rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
    ws
}

fn bare_of<'a>(ws: &'a common::PushWorkspace, member: &str) -> &'a Path {
    &ws.manifest_bares
        .iter()
        .find(|(path, _)| path == member)
        .unwrap()
        .1
}

fn main_of(bare: &Path) -> String {
    common::git_in(bare, &["rev-parse", "main"])
}

fn advance(dir: &Path, file: &str) -> String {
    std::fs::write(dir.join(file), file).unwrap();
    common::git_in(dir, &["add", "."]);
    common::git_in(dir, &["commit", "-qm", file]);
    common::git_in(dir, &["rev-parse", "HEAD"])
}

fn lock_commit(ws: &common::PushWorkspace) {
    common::rwv()
        .args(["lock", "--commit"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
}

/// Take the origin of `member` offline, so that whatever contacts it fails.
fn offline(ws: &common::PushWorkspace, member: &str) {
    common::take_offline(ws.workspace.join(member));
}

/// Another clone of `bare`, with one commit pushed to its `main`.
fn pushed_first(ws: &common::PushWorkspace, bare: &Path, name: &str) -> String {
    let other = ws._tmp.path().join(name);
    common::git_in(
        ws._tmp.path(),
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    common::git_in(&other, &["config", "user.email", "c@c"]);
    common::git_in(&other, &["config", "user.name", "C"]);
    let tip = advance(&other, &format!("{name}.txt"));
    common::git_in(&other, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
    tip
}

fn one_member_to_publish(ws: &common::PushWorkspace) -> String {
    let published = advance(&ws.workspace.join(A), "work.txt");
    lock_commit(ws);
    published
}

#[test]
fn a_push_contacts_only_the_remotes_of_the_repos_it_publishes() {
    let ws = workspace();
    let published = one_member_to_publish(&ws);
    offline(&ws, B);
    offline(&ws, DEP);

    let out = common::rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();

    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(main_of(bare_of(&ws, A)), published);
    assert_eq!(
        main_of(&ws.project_bare),
        common::git_in(
            ws.workspace.join("projects").join(&ws.project_name),
            &["rev-parse", "HEAD"]
        )
    );
}

#[test]
fn a_dry_run_contacts_only_the_remotes_of_the_repos_it_would_publish() {
    let ws = workspace();
    let published = one_member_to_publish(&ws);
    let before = main_of(bare_of(&ws, A));
    offline(&ws, B);
    offline(&ws, DEP);
    let trace = ws.workspace.parent().unwrap().join("trace");
    let member = ws.workspace.join(A);
    common::git_in(&member, &["config", "maintenance.auto", "true"]);

    let out = common::rwv()
        .args(["push", "--dry-run"])
        .current_dir(&ws.workspace)
        .env("GIT_TRACE2_EVENT", &trace)
        .output()
        .unwrap();

    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let ran = std::fs::read_to_string(&trace).unwrap();
    assert!(ran.contains(r#""fetch""#), "{ran}");
    assert!(
        !ran.contains(r#""maintenance""#),
        "git packs refs and objects: {ran}"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(&format!("{A}: would push main")),
        "{stdout}"
    );
    assert!(!stdout.contains(B), "{stdout}");
    assert_ne!(before, published);
    assert_eq!(
        main_of(bare_of(&ws, A)),
        before,
        "a dry-run publishes nothing"
    );
}

#[test]
fn a_push_with_nothing_to_publish_contacts_no_remote() {
    let ws = workspace();
    for (member, _) in &ws.manifest_bares {
        offline(&ws, member);
    }
    offline(&ws, &format!("projects/{}", ws.project_name));

    for args in [&["push"][..], &["push", "--dry-run"][..]] {
        let out = common::rwv()
            .args(args)
            .current_dir(&ws.workspace)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            common::cli::describe(&out)
        );
    }
}

#[test]
fn a_member_another_clone_pushed_to_first_is_refused_not_overwritten() {
    let ws = workspace();
    one_member_to_publish(&ws);
    let theirs = pushed_first(&ws, bare_of(&ws, A), "theirs");
    offline(&ws, B);
    offline(&ws, DEP);

    for args in [&["push"][..], &["push", "--dry-run"][..]] {
        let out = common::rwv()
            .args(args)
            .current_dir(&ws.workspace)
            .output()
            .unwrap();
        let stderr = common::cli::refused(&out, State::PushBranchDiverged);
        assert!(stderr.contains(A), "{args:?}: {stderr}");
        assert_eq!(main_of(bare_of(&ws, A)), theirs, "{args:?}");
    }
}

#[cfg(feature = "test-pause")]
#[test]
fn a_remote_that_moves_after_the_fetch_rejects_the_push_and_keeps_the_other_commit() {
    let ws = workspace();
    one_member_to_publish(&ws);
    let mut push = common::rwv_std();
    push.args(["push"]).current_dir(&ws.workspace);
    let held = common::pause::Paused::spawn(push, "push-members", &ws._tmp.path().join("pause"))
        .expect("the push is held after judging, before the member pushes");
    let theirs = pushed_first(&ws, bare_of(&ws, A), "theirs");
    let out = held.release();

    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(main_of(bare_of(&ws, A)), theirs);
}

#[test]
fn a_pin_the_stale_remote_tracking_branch_does_not_reach_is_judged_after_a_fetch() {
    let ws = workspace();
    let theirs = pushed_first(&ws, bare_of(&ws, DEP), "theirs");
    let dep = ws.workspace.join(DEP);
    common::git_in(
        &dep,
        &["fetch", "-q", &common::file_url(bare_of(&ws, DEP)), "main"],
    );
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let entries: Vec<(String, String, String)> = ws
        .manifest_bares
        .iter()
        .map(|(path, bare)| {
            let pin = if path == DEP {
                theirs.clone()
            } else {
                common::git_in(ws.workspace.join(path), &["rev-parse", "HEAD"])
            };
            (path.clone(), common::file_url(bare), pin)
        })
        .collect();
    let entries: Vec<(&str, &str, &str)> = entries
        .iter()
        .map(|(path, url, pin)| (path.as_str(), url.as_str(), pin.as_str()))
        .collect();
    common::fixture_lock(&project_dir, &entries);
    common::git_in(&project_dir, &["commit", "-qam", "pin the dependency"]);
    offline(&ws, A);
    offline(&ws, B);

    let out = common::rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();

    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(
        main_of(&ws.project_bare),
        common::git_in(&project_dir, &["rev-parse", "HEAD"])
    );
}

/// Another clone of `bare` replaces its `main` with an unrelated commit, so
/// no branch of `bare` holds what `main` held.
fn rewritten_by_another_clone(ws: &common::PushWorkspace, bare: &Path, name: &str) {
    let other = ws._tmp.path().join(name);
    common::git_in(
        ws._tmp.path(),
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    common::git_in(&other, &["config", "user.email", "c@c"]);
    common::git_in(&other, &["config", "user.name", "C"]);
    common::git_in(&other, &["checkout", "-q", "--orphan", "rewritten"]);
    advance(&other, &format!("{name}.txt"));
    common::git_in(&other, &["push", "-q", "origin", "+rewritten:main"]);
}

#[test]
fn a_new_pin_a_stale_remote_tracking_branch_still_reaches_is_judged_after_a_fetch() {
    let ws = workspace();
    let b = ws.workspace.join(B);
    let pinned = advance(&b, "pinned.txt");
    common::git_in(&b, &["push", "-q", "origin", "main"]);
    rewritten_by_another_clone(&ws, bare_of(&ws, B), "rewriter");
    lock_commit(&ws);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let published = main_of(&ws.project_bare);
    assert_ne!(
        published,
        common::git_in(&project_dir, &["rev-parse", "HEAD"])
    );
    offline(&ws, A);
    offline(&ws, DEP);

    for args in [&["push", "--dry-run"][..], &["push"][..]] {
        let out = common::rwv()
            .args(args)
            .current_dir(&ws.workspace)
            .output()
            .unwrap();
        let stderr = common::cli::refused(&out, State::PublishWithheld);
        assert!(stderr.contains(B), "{args:?}: {stderr}");
        assert!(stderr.contains(&pinned[..12]), "{args:?}: {stderr}");
        assert_eq!(main_of(&ws.project_bare), published, "{args:?}");
    }
}

#[test]
fn a_features_first_push_contacts_only_the_members_whose_pin_its_target_lacks() {
    let ws = workspace();
    let made = common::rwv()
        .args(["workweave", "create", "--project", &ws.project_name, "w1"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", common::cli::describe(&made));
    let seat = PathBuf::from(
        String::from_utf8_lossy(&made.stdout)
            .lines()
            .find_map(|line| line.strip_prefix("workweave w1: "))
            .expect("the workweave's path is printed")
            .trim(),
    );
    let published = advance(&seat.join(A), "feature.txt");
    for args in [&["lock", "--commit"][..], &["branch", "rename", "x"]] {
        common::rwv()
            .args(args)
            .current_dir(&seat)
            .assert()
            .success();
    }
    offline(&ws, B);
    offline(&ws, DEP);

    let out = common::rwv()
        .args(["push"])
        .current_dir(&seat)
        .output()
        .unwrap();

    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(
        common::git_in(bare_of(&ws, A), &["rev-parse", "x"]),
        published
    );
}
