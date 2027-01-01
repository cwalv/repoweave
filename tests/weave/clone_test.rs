//! E2E tests for `rwv clone`.
//!
//! Each test drives the shipped binary against local bare repositories reached
//! by `file://` URLs.

use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::Value;
use std::path::{Path, PathBuf};
#[cfg(feature = "test-pause")]
use std::process::Stdio;

#[cfg(feature = "test-pause")]
use super::brought_clone_test::is_unnamed_where_a_clone_still_goes;
#[cfg(unix)]
use super::member_add_test::stands_in_for;
use crate::common;
use crate::common::cli;

fn rwv() -> Command {
    common::rwv()
}

fn init_bare_repo(path: &Path) {
    common::git_in(
        path.parent().expect("a bare repo path needs a parent"),
        &[
            "init",
            "--bare",
            "--initial-branch=main",
            &path.to_string_lossy(),
        ],
    );
}

/// A bare remote at `<tmp>/<name>.git` whose `main` holds one commit, and its URL.
fn member_remote(tmp: &Path, name: &str) -> (PathBuf, String) {
    let bare = tmp.join(format!("{name}.git"));
    common::init_bare_repo_with_commit(&bare);
    let url = common::file_url(&bare);
    (bare, url)
}

/// Push one more commit onto `branch` of `bare`, creating the branch from
/// `main` when it does not exist, and return the new tip.
fn push_commit(bare: &Path, branch: &str) -> String {
    let scratch = common::tempdir().expect("tempdir for the pushing clone");
    let work = scratch.path().join("work");
    common::git_in(
        scratch.path(),
        &["clone", &bare.to_string_lossy(), &work.to_string_lossy()],
    );
    common::git_in(&work, &["checkout", "-B", branch]);
    std::fs::write(work.join(format!("{branch}.txt")), branch).unwrap();
    common::git_in(&work, &["add", "."]);
    common::git_in(&work, &["commit", "-m", "advance"]);
    common::git_in(&work, &["push", "origin", branch]);
    common::git_in(&work, &["rev-parse", "HEAD"])
}

/// A commit on top of `branch` of `bare` that no remote holds: the scratch
/// clone that made it is gone when this returns.
fn unpublished_commit(bare: &Path, branch: &str) -> String {
    let scratch = common::tempdir().expect("tempdir for the unpublished commit");
    let work = scratch.path().join("work");
    common::git_in(
        scratch.path(),
        &[
            "clone",
            "--branch",
            branch,
            &bare.to_string_lossy(),
            &work.to_string_lossy(),
        ],
    );
    std::fs::write(work.join("unpublished.txt"), "unpublished").unwrap();
    common::git_in(&work, &["add", "."]);
    common::git_in(&work, &["commit", "-m", "unpublished"]);
    common::git_in(&work, &["rev-parse", "HEAD"])
}

struct Member<'a> {
    path: &'a str,
    url: &'a str,
    branch: &'a str,
    role: &'a str,
}

impl<'a> Member<'a> {
    fn owned(path: &'a str, url: &'a str) -> Self {
        Self {
            path,
            url,
            branch: "main",
            role: "owned",
        }
    }

    fn role(self, role: &'a str) -> Self {
        Self { role, ..self }
    }

    fn on(self, branch: &'a str) -> Self {
        Self { branch, ..self }
    }
}

/// What `rwv.lock` the published project carries.
enum Lock<'a> {
    Absent,
    /// Every member pinned at the tip its remote's `main` has when the project
    /// is published.
    AtRemoteTips,
    /// Exactly these `(path, url, version)` entries.
    Pins(&'a [(&'a str, &'a str, &'a str)]),
}

struct Source {
    bare: PathBuf,
    url: String,
}

/// A bare project repository at `<tmp>/<name>.git` whose only commit holds
/// `rwv.toml` for `members` and the `lock` it is given.
fn publish_project(tmp: &Path, name: &str, members: &[Member<'_>], lock: Lock<'_>) -> Source {
    let bare = tmp.join(format!("{name}.git"));
    init_bare_repo(&bare);
    let work = tmp.join(format!("{name}-work"));
    common::git_in(
        tmp,
        &["clone", &bare.to_string_lossy(), &work.to_string_lossy()],
    );

    let mut manifest = String::from("[repositories]\n");
    for m in members {
        manifest.push_str(&format!(
            "[repositories.\"{}\"]\ntype = \"git\"\nurl = \"{}\"\nbranch = \"{}\"\nrole = \"{}\"\n",
            m.path, m.url, m.branch, m.role
        ));
    }
    std::fs::write(work.join("rwv.toml"), manifest).unwrap();
    match lock {
        Lock::Absent => {}
        Lock::AtRemoteTips => {
            let remotes: Vec<(&str, &str)> = members.iter().map(|m| (m.path, m.url)).collect();
            common::fixture_lock_at_remote_tips(&work, &remotes);
        }
        Lock::Pins(pins) => common::fixture_lock(&work, pins),
    }
    common::git_in(&work, &["add", "."]);
    common::git_in(&work, &["commit", "-m", "project"]);
    common::git_in(&work, &["push", "origin", "main"]);

    let url = common::file_url(&bare);
    Source { bare, url }
}

fn empty_workspace(tmp: &Path, name: &str) -> PathBuf {
    let workspace = tmp.join(name);
    std::fs::create_dir_all(&workspace).unwrap();
    workspace
}

fn rev(repo: &Path) -> String {
    common::git_in(repo, &["rev-parse", "HEAD"])
}

/// The `rwv.lock` committed on `main` of the project remote `bare`, line
/// endings normalized.
fn committed_lock(bare: &Path) -> String {
    let out = common::git()
        .args(["show", "main:rwv.lock"])
        .current_dir(bare)
        .output()
        .expect("git show runs");
    assert!(out.status.success(), "the project remote carries no lock");
    String::from_utf8(out.stdout)
        .expect("a lock is UTF-8")
        .replace("\r\n", "\n")
}

fn tip(bare: &Path, branch: &str) -> String {
    common::git_in(bare, &["rev-parse", &format!("refs/heads/{branch}")])
}

fn clone_output(source: &str, workspace: &Path, extra: &[&str]) -> std::process::Output {
    rwv()
        .args(["clone", source])
        .args(extra)
        .current_dir(workspace)
        .output()
        .expect("rwv clone runs")
}

fn stdout_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn envelope(out: &std::process::Output) -> Value {
    let stdout = stdout_of(out);
    serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout is not one JSON document ({e}):\n{stdout}"))
}

/// The `(path, axis, state)` of each member `left` lists, in order.
fn left_of(envelope: &Value) -> Vec<(String, String, String)> {
    envelope["left"]
        .as_array()
        .unwrap_or_else(|| panic!("`left` must be an array:\n{envelope}"))
        .iter()
        .map(|judged| {
            let field = |key: &str| judged[key].as_str().unwrap_or_default().to_owned();
            (field("path"), field("axis"), field("state"))
        })
        .collect()
}

fn lists_pin(stdout: &str, path: &str, state: &str) -> bool {
    stdout
        .lines()
        .any(|line| line == format!("rwv clone: {path}: pin {state}"))
}

fn routes_to_pin_page(stdout: &str) -> bool {
    stdout.lines().any(|line| line == "rwv explain pin")
}

// ============================================================================
// Basic CLI plumbing
// ============================================================================

#[test]
fn clone_without_a_source_is_a_usage_error() {
    let tmp = common::tempdir().unwrap();
    rwv()
        .arg("clone")
        .current_dir(tmp.path())
        .assert()
        .code(2)
        .stderr(predicate::str::contains("<SOURCE>"));
}

#[test]
fn clone_refuses_a_plain_path_source_and_names_the_file_url_spelling() {
    for source in ["some-source", "not-a-valid-source-at-all"] {
        let tmp = common::tempdir().unwrap();
        let out = clone_output(source, tmp.path(), &[]);
        let stderr = stderr_of(&out);
        assert_eq!(out.status.code(), Some(1), "{source}: {stderr}");
        assert!(
            stderr.contains(&format!(
                "'{source}' is neither a URL nor a registry shorthand"
            )) && stderr.contains("rwv clone file://<absolute path>")
                && stderr.contains("rwv explain unresolvable-repo-source"),
            "{source}: the refusal names the source, the URL spelling and its page:\n{stderr}"
        );
        assert!(
            std::fs::read_dir(tmp.path()).unwrap().next().is_none(),
            "{source}: a refused source creates nothing"
        );
    }
}

#[test]
fn clone_of_a_remote_that_does_not_exist_fails_naming_the_source() {
    let tmp = common::tempdir().unwrap();
    let out = clone_output("file:///nonexistent/path/to/repo.git", tmp.path(), &[]);
    let stderr = stderr_of(&out);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("failed to clone project source 'file:///nonexistent/path/to/repo.git'"),
        "the failure names the source:\n{stderr}"
    );
    assert!(
        !tmp.path().join("projects/repo").exists(),
        "a failed clone leaves no project directory"
    );
}

// ============================================================================
// A project source with a complete lock: clone the project and every member
// ============================================================================

#[test]
fn clone_clones_the_project_and_its_members() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    let (_, server_url) = member_remote(tmp.path(), "bare_server");
    let (_, client_url) = member_remote(tmp.path(), "bare_client");
    let source = publish_project(
        tmp.path(),
        "project",
        &[
            Member::owned("local/org/server", &server_url),
            Member::owned("local/org/client", &client_url),
        ],
        Lock::AtRemoteTips,
    );

    rwv()
        .args(["clone", &source.url])
        .current_dir(&workspace)
        .assert()
        .success();

    assert!(
        workspace.join("local/org/server").exists(),
        "server repo should be cloned"
    );
    assert!(
        workspace.join("local/org/client").exists(),
        "client repo should be cloned"
    );
}

#[test]
fn clone_creates_project_dir_with_manifest() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    let source = publish_project(tmp.path(), "remote", &[], Lock::AtRemoteTips);

    rwv()
        .args(["clone", &source.url])
        .current_dir(&workspace)
        .assert()
        .success();

    assert!(
        workspace.join("projects/remote/rwv.toml").is_file(),
        "the project directory is named for the source and holds rwv.toml"
    );
}

#[test]
fn clone_places_members_at_canonical_paths() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    let (_, dep_url) = member_remote(tmp.path(), "dep");
    let source = publish_project(
        tmp.path(),
        "project",
        &[Member::owned("local/team/dep", &dep_url)],
        Lock::AtRemoteTips,
    );

    rwv()
        .args(["clone", &source.url])
        .current_dir(&workspace)
        .assert()
        .success();

    let repo_dir = workspace.join("local/team/dep");
    assert!(
        repo_dir.join(".git").exists() || repo_dir.join("HEAD").exists(),
        "canonical path local/team/dep should contain a git repository"
    );
}

#[test]
fn clone_over_an_existing_project_refuses_as_already_existing() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    let (_, dep_url) = member_remote(tmp.path(), "dep");
    let source = publish_project(
        tmp.path(),
        "project",
        &[Member::owned("local/team/dep", &dep_url)],
        Lock::AtRemoteTips,
    );

    rwv()
        .args(["clone", &source.url])
        .current_dir(&workspace)
        .assert()
        .success();

    let out = clone_output(&source.url, &workspace, &[]);
    let combined = format!("{}{}", stdout_of(&out), stderr_of(&out));
    assert!(
        !out.status.success(),
        "a second clone of the same source should fail, got: {combined}"
    );
    assert!(
        combined.contains("already exists"),
        "a second clone should report 'already exists', got: {combined}"
    );
}

#[test]
fn clone_second_invocation_refuses_and_keeps_the_project_active() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    let (_, dep_url) = member_remote(tmp.path(), "dep");
    let source = publish_project(
        tmp.path(),
        "project",
        &[Member::owned("local/team/dep", &dep_url)],
        Lock::AtRemoteTips,
    );

    rwv()
        .args(["clone", &source.url])
        .current_dir(&workspace)
        .assert()
        .success();
    assert!(
        workspace.join(".rwv-active").exists(),
        "project should be activated after the first clone"
    );

    let out = clone_output(&source.url, &workspace, &[]);
    let combined = format!("{}{}", stdout_of(&out), stderr_of(&out));
    assert!(
        !out.status.success() && combined.contains("already exists"),
        "the second clone collides on the project directory, got: {combined}"
    );
    assert!(
        workspace.join(".rwv-active").exists(),
        "project should remain activated after the refused second clone"
    );
}

// ============================================================================
// Activation of the project the clone created
// ============================================================================

#[test]
fn clone_activates_the_project_when_none_is_active() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    let (_, dep_url) = member_remote(tmp.path(), "dep");
    let source = publish_project(
        tmp.path(),
        "project",
        &[Member::owned("local/team/dep", &dep_url)],
        Lock::AtRemoteTips,
    );

    rwv()
        .args(["clone", &source.url])
        .current_dir(&workspace)
        .assert()
        .success();

    assert!(workspace.join(common::SHUT_OUT).is_file());
    let active = std::fs::read_to_string(workspace.join(".rwv-active"))
        .expect("the clone should write .rwv-active");
    assert_eq!(active.trim(), "project");
}

/// A workspace directory and a source with one member, for a clone run with
/// `--allow-non-empty-dir` over a pointer the test plants first.
fn setup_bootstrap_source(tmp: &Path) -> (PathBuf, String) {
    let workspace = empty_workspace(tmp, "ws");
    let (_, dep_url) = member_remote(tmp, "dep");
    let source = publish_project(
        tmp,
        "project",
        &[Member::owned("local/team/dep", &dep_url)],
        Lock::AtRemoteTips,
    );
    (workspace, source.url)
}

#[test]
fn clone_refuses_over_a_pointer_that_holds_no_project_name() {
    for content in ["", "  \n  \n", "-not-a-valid-name\n"] {
        let tmp = common::tempdir().unwrap();
        let (workspace, source) = setup_bootstrap_source(tmp.path());
        std::fs::write(workspace.join(".rwv-active"), content).unwrap();

        let out = clone_output(&source, &workspace, &["--allow-non-empty-dir"]);
        let stderr = stderr_of(&out);
        assert!(!out.status.success(), "{content:?}: {stderr}");
        assert!(
            stderr.contains("unreadable-active-project") && stderr.contains("rwv doctor --fix"),
            "{content:?}: {stderr}"
        );
        assert!(
            !workspace.join("projects").exists(),
            "{content:?}: the refusal comes before the project is cloned, and leaves no \
             projects/ behind"
        );
        assert_eq!(
            std::fs::read_to_string(workspace.join(".rwv-active")).unwrap(),
            content,
            "the pointer is left for the operator to repair"
        );
    }
}

#[test]
fn clone_skips_auto_activate_over_a_valid_active_pointer() {
    let tmp = common::tempdir().unwrap();
    let (workspace, source) = setup_bootstrap_source(tmp.path());
    let other = workspace.join("projects").join("other-project");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("rwv.toml"), "[repositories]\n").unwrap();
    std::fs::write(workspace.join(".rwv-active"), "other-project\n").unwrap();

    rwv()
        .args(["clone", &source, "--allow-non-empty-dir"])
        .current_dir(&workspace)
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "rwv clone: skipping auto-activate (project 'other-project' already active)",
        ));

    let active_content = std::fs::read_to_string(workspace.join(".rwv-active")).unwrap();
    assert_eq!(active_content.trim(), "other-project");
}

// ============================================================================
// The lock decides where each member is placed
// ============================================================================

#[test]
fn clone_places_a_member_at_its_lock_pin_not_the_branch_tip() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    let (dep_bare, dep_url) = member_remote(tmp.path(), "dep");
    let source = publish_project(
        tmp.path(),
        "project",
        &[Member::owned("local/team/dep", &dep_url)],
        Lock::AtRemoteTips,
    );
    let pinned = tip(&dep_bare, "main");
    let ahead = push_commit(&dep_bare, "main");
    assert_ne!(pinned, ahead, "fixture: the branch tip is past the pin");
    let lock_before = committed_lock(&source.bare);

    rwv()
        .args(["clone", &source.url])
        .current_dir(&workspace)
        .assert()
        .success();

    let dep_dir = workspace.join("local/team/dep");
    assert_eq!(
        rev(&dep_dir),
        pinned,
        "the member is placed at the revision rwv.lock pins"
    );
    assert_eq!(
        common::read_normalized(workspace.join("projects/project/rwv.lock")),
        lock_before,
        "a lock that covers every member is left as it was cloned"
    );
}

#[test]
fn clone_with_a_complete_lock_exits_zero_and_leaves_no_member() {
    let tmp = common::tempdir().unwrap();
    let (alpha_bare, alpha_url) = member_remote(tmp.path(), "alpha");
    let (_, beta_url) = member_remote(tmp.path(), "beta");
    let source = publish_project(
        tmp.path(),
        "project",
        &[
            Member::owned("local/team/alpha", &alpha_url),
            Member::owned("local/team/beta", &beta_url),
        ],
        Lock::AtRemoteTips,
    );
    let alpha_pin = tip(&alpha_bare, "main");
    push_commit(&alpha_bare, "main");

    let text_workspace = empty_workspace(tmp.path(), "ws-text");
    let out = clone_output(&source.url, &text_workspace, &[]);
    let stdout = stdout_of(&out);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{}", stderr_of(&out));
    assert!(
        !stdout.contains("pin none")
            && !stdout.contains("pin unreachable")
            && !routes_to_pin_page(&stdout),
        "a complete lock lists nothing:\n{stdout}"
    );

    let json_workspace = empty_workspace(tmp.path(), "ws-json");
    let out = clone_output(&source.url, &json_workspace, &["--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr_of(&out));
    let envelope = envelope(&out);
    assert_eq!(envelope["left"], serde_json::json!([]), "{envelope}");
    assert_eq!(
        envelope["outcomes"].as_array().map(Vec::len),
        Some(2),
        "{envelope}"
    );
    assert_eq!(
        rev(&json_workspace.join("local/team/alpha")),
        alpha_pin,
        "a member whose pin is behind its branch tip still counts as placed"
    );
}

// ============================================================================
// A member the lock cannot place: the clone completes, lists it, exits 3
// ============================================================================

#[test]
fn clone_lists_a_member_the_lock_lacks_and_one_pinned_where_no_remote_has_it() {
    let tmp = common::tempdir().unwrap();
    let (lacking_bare, lacking_url) = member_remote(tmp.path(), "lacking");
    let (unpublished_bare, unpublished_url) = member_remote(tmp.path(), "unpublished");
    let (placed_bare, placed_url) = member_remote(tmp.path(), "placed");
    let lacking_tip = push_commit(&lacking_bare, "main");
    let unpublished_main_tip = tip(&unpublished_bare, "main");
    let unpublished_tip = push_commit(&unpublished_bare, "release");
    assert_ne!(
        unpublished_main_tip, unpublished_tip,
        "fixture: the declared branch is not the remote's default"
    );
    let unpublished_pin = unpublished_commit(&unpublished_bare, "release");
    let placed_pin = tip(&placed_bare, "main");
    push_commit(&placed_bare, "main");
    let source = publish_project(
        tmp.path(),
        "project",
        &[
            Member::owned("local/team/lacking", &lacking_url),
            Member::owned("local/team/unpublished", &unpublished_url).on("release"),
            Member::owned("local/team/placed", &placed_url),
        ],
        Lock::Pins(&[
            ("local/team/unpublished", &unpublished_url, &unpublished_pin),
            ("local/team/placed", &placed_url, &placed_pin),
        ]),
    );
    let committed_lock = committed_lock(&source.bare);

    let text_workspace = empty_workspace(tmp.path(), "ws-text");
    let out = clone_output(&source.url, &text_workspace, &[]);
    let stdout = stdout_of(&out);
    assert_eq!(out.status.code(), Some(3), "{stdout}\n{}", stderr_of(&out));
    assert!(
        lists_pin(&stdout, "local/team/lacking", "none"),
        "the member the lock lacks is listed `pin none`:\n{stdout}"
    );
    assert!(
        lists_pin(&stdout, "local/team/unpublished", "unreachable"),
        "the member pinned at a commit no remote has is listed `pin unreachable`:\n{stdout}"
    );
    assert!(
        routes_to_pin_page(&stdout),
        "the listing ends on the route line `rwv explain pin`:\n{stdout}"
    );
    assert!(
        !stdout.contains("local/team/placed: pin"),
        "a member at its pin is not listed:\n{stdout}"
    );

    let lacking_dir = text_workspace.join("local/team/lacking");
    common::assert_on_branch(&lacking_dir, "main");
    assert_eq!(
        rev(&lacking_dir),
        lacking_tip,
        "the member the lock lacks sits at the remote tip of its declared branch"
    );
    let unpublished_dir = text_workspace.join("local/team/unpublished");
    common::assert_on_branch(&unpublished_dir, "release");
    assert_eq!(
        rev(&unpublished_dir),
        unpublished_tip,
        "the member pinned at an absent commit sits at the remote tip of its declared branch"
    );
    assert_eq!(
        rev(&text_workspace.join("local/team/placed")),
        placed_pin,
        "the member the lock places sits at its pin"
    );
    assert_eq!(
        common::read_normalized(text_workspace.join("projects/project/rwv.lock")),
        committed_lock,
        "the clone writes nothing into rwv.lock"
    );

    let json_workspace = empty_workspace(tmp.path(), "ws-json");
    let out = clone_output(&source.url, &json_workspace, &["--json"]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr_of(&out));
    let envelope = envelope(&out);
    assert_eq!(
        left_of(&envelope),
        [
            ("local/team/lacking", "pin", "none"),
            ("local/team/unpublished", "pin", "unreachable"),
        ]
        .map(|(path, axis, state)| (path.to_owned(), axis.to_owned(), state.to_owned())),
        "{envelope}"
    );
    assert_eq!(
        envelope["outcomes"].as_array().map(Vec::len),
        Some(3),
        "the clone completed every member: {envelope}"
    );
}

#[test]
fn clone_of_a_project_with_no_lock_lists_every_member_and_writes_none() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    let (alpha_bare, alpha_url) = member_remote(tmp.path(), "alpha");
    let (beta_bare, beta_url) = member_remote(tmp.path(), "beta");
    let source = publish_project(
        tmp.path(),
        "project",
        &[
            Member::owned("local/team/alpha", &alpha_url),
            Member::owned("local/team/beta", &beta_url),
        ],
        Lock::Absent,
    );

    let out = clone_output(&source.url, &workspace, &[]);
    let stdout = stdout_of(&out);
    assert_eq!(out.status.code(), Some(3), "{stdout}\n{}", stderr_of(&out));
    for path in ["local/team/alpha", "local/team/beta"] {
        assert!(
            lists_pin(&stdout, path, "none"),
            "{path} is listed `pin none`:\n{stdout}"
        );
    }
    assert!(
        !stdout.contains("pin unreachable") && routes_to_pin_page(&stdout),
        "an absent lock pins nothing, so nothing is unreachable:\n{stdout}"
    );
    assert!(
        !workspace.join("projects/project/rwv.lock").exists(),
        "the clone does not write the lock it found missing"
    );
    for (path, bare) in [
        ("local/team/alpha", &alpha_bare),
        ("local/team/beta", &beta_bare),
    ] {
        let dir = workspace.join(path);
        common::assert_on_branch(&dir, "main");
        assert_eq!(
            rev(&dir),
            tip(bare, "main"),
            "{path} sits at the branch tip"
        );
    }
}

#[test]
fn clone_places_a_member_on_its_declared_branch_when_the_lock_lacks_it() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    let (release_bare, release_url) = member_remote(tmp.path(), "release");
    let (other_bare, other_url) = member_remote(tmp.path(), "other");
    let main_tip = tip(&release_bare, "main");
    let release_tip = push_commit(&release_bare, "release");
    assert_ne!(main_tip, release_tip, "fixture: the branches differ");
    let source = publish_project(
        tmp.path(),
        "project",
        &[
            Member::owned("local/team/release", &release_url).on("release"),
            Member::owned("local/team/other", &other_url),
        ],
        Lock::Pins(&[("local/team/other", &other_url, &tip(&other_bare, "main"))]),
    );

    let out = clone_output(&source.url, &workspace, &[]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "{}\n{}",
        stdout_of(&out),
        stderr_of(&out)
    );

    let dir = workspace.join("local/team/release");
    common::assert_on_branch(&dir, "release");
    assert_eq!(
        rev(&dir),
        release_tip,
        "the member is born at the remote tip of its declared branch, not the remote's default"
    );
}

#[test]
fn clone_by_role_does_not_list_a_reference_member_the_lock_lacks() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    let source = reference_member_the_lock_lacks(tmp.path());

    let out = clone_output(&source, &workspace, &["--role", "owned"]);
    let stdout = stdout_of(&out);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{}", stderr_of(&out));
    assert!(
        !stdout.contains("pin none"),
        "a member the clone skipped is not listed:\n{stdout}"
    );
    assert!(workspace.join("local/team/primary").exists());
    assert!(
        !workspace.join("local/team/reference").exists(),
        "the reference member is skipped"
    );
}

#[test]
fn clone_lists_a_reference_member_the_lock_lacks() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    let source = reference_member_the_lock_lacks(tmp.path());

    let out = clone_output(&source, &workspace, &[]);
    let stdout = stdout_of(&out);
    assert_eq!(out.status.code(), Some(3), "{stdout}\n{}", stderr_of(&out));
    assert!(
        lists_pin(&stdout, "local/team/reference", "none"),
        "{stdout}"
    );
    assert!(
        !stdout.contains("local/team/primary: pin"),
        "the pinned member is not listed:\n{stdout}"
    );
    assert!(workspace.join("local/team/reference").exists());
}

/// A source with an owned member the lock pins and a reference member it does
/// not; returns its URL.
fn reference_member_the_lock_lacks(tmp: &Path) -> String {
    let (primary_bare, primary_url) = member_remote(tmp, "primary");
    let (_, reference_url) = member_remote(tmp, "reference");
    publish_project(
        tmp,
        "project",
        &[
            Member::owned("local/team/primary", &primary_url),
            Member::owned("local/team/reference", &reference_url).role("reference"),
        ],
        Lock::Pins(&[(
            "local/team/primary",
            &primary_url,
            &tip(&primary_bare, "main"),
        )]),
    )
    .url
}

// ============================================================================
// --role and --repo
// ============================================================================

#[test]
fn clone_by_role_leaves_out_the_members_no_selector_names_and_update_clones_them() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    let (_, primary_url) = member_remote(tmp.path(), "primary");
    let (_, reference_url) = member_remote(tmp.path(), "reference");
    let source = publish_project(
        tmp.path(),
        "project",
        &[
            Member::owned("local/team/primary", &primary_url),
            Member::owned("local/team/reference", &reference_url).role("reference"),
        ],
        Lock::AtRemoteTips,
    );

    rwv()
        .args(["clone", &source.url, "--role", "owned"])
        .current_dir(&workspace)
        .assert()
        .success();

    assert!(
        workspace.join("local/team/primary").exists(),
        "primary repo should be cloned"
    );
    assert!(
        !workspace.join("local/team/reference").exists(),
        "the reference member is not one --role owned names"
    );

    rwv()
        .args(["update"])
        .current_dir(&workspace)
        .assert()
        .success();
    assert!(
        workspace.join("local/team/reference").exists(),
        "nothing records the selection, so update clones the member it left out"
    );
}

#[test]
fn clone_refuses_a_selector_naming_no_member_and_leaves_nothing_on_disk() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    let (_, primary_url) = member_remote(tmp.path(), "primary");
    let source = publish_project(
        tmp.path(),
        "project",
        &[Member::owned("local/team/primary", &primary_url)],
        Lock::AtRemoteTips,
    );

    for selector in [["--repo", "local/team/nothing-here"], ["--role", "fork"]] {
        let out = rwv()
            .args(["clone", &source.url])
            .args(selector)
            .current_dir(&workspace)
            .output()
            .unwrap();

        let stderr = common::cli::refused(
            &out,
            repoweave::refusal::RefusalKind::SelectorMatchedNothing,
        );
        assert!(stderr.contains(&selector.join(" ")), "{stderr}");
        assert_eq!(
            std::fs::read_dir(&workspace).unwrap().count(),
            0,
            "a clone refused before any member leaves nothing"
        );
    }
}

// ============================================================================
// Arguments that belong to other verbs
// ============================================================================

#[test]
fn clone_refuses_the_arguments_that_belong_to_other_verbs() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    let (_, dep_url) = member_remote(tmp.path(), "dep");
    let source = publish_project(
        tmp.path(),
        "project",
        &[Member::owned("local/team/dep", &dep_url)],
        Lock::AtRemoteTips,
    );

    let refused: [&[&str]; 3] = [&["--frozen"], &["--dirty"], &["--project", "x"]];
    for args in refused {
        let flag = args[0];
        let out = clone_output(&source.url, &workspace, args);
        let stderr = stderr_of(&out);
        assert_eq!(out.status.code(), Some(2), "{flag}: {stderr}");
        assert!(
            stderr.contains(&format!("unexpected argument '{flag}' found")),
            "{flag}: {stderr}"
        );
    }
    assert!(
        !workspace.join("projects").exists(),
        "a refused invocation clones nothing"
    );

    rwv()
        .args(["clone", &source.url])
        .current_dir(&workspace)
        .assert()
        .success();
}

// ============================================================================
// The source's name must be a project name
// ============================================================================

/// A source whose repository name is not a legal project name is refused
/// before anything is cloned: `projects/<name>` would be a project no later
/// verb could name.
#[test]
fn clone_refuses_a_source_named_like_no_project_before_cloning() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    let (_, url) = member_remote(tmp.path(), "bad--name");

    let out = clone_output(&url, &workspace, &[]);
    let stderr = stderr_of(&out);
    assert!(
        !out.status.success()
            && stderr.contains("'bad--name' is not a valid project name")
            && stderr.contains("rwv explain unrenderable-name"),
        "the derived name is refused with its token:\n{stderr}"
    );
    assert!(
        !workspace.join("projects").join("bad--name").exists(),
        "nothing is cloned for a name that is refused"
    );
}

/// A clone into a weave with no project yet, whose `.rwv-active` names no
/// project, refuses before it writes anything, and names only the repair
/// that exists there: with no project to select, `rwv activate` cannot be it.
/// Following that repair, the clone runs.
#[test]
fn clone_over_an_unreadable_pointer_with_no_project_names_only_the_repair_that_exists() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    std::fs::create_dir(workspace.join("projects")).unwrap();
    std::fs::write(workspace.join(".rwv-active"), "two words\n").unwrap();
    let source = publish_project(tmp.path(), "proj", &[], Lock::Absent);

    let out = clone_output(&source.url, &workspace, &[]);
    let stderr = stderr_of(&out);
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("rwv doctor --fix"), "{stderr}");
    assert!(
        !stderr.contains("rwv activate"),
        "no project exists to activate: {stderr}"
    );
    assert!(
        !workspace.join("projects").join("proj").exists(),
        "a refused clone leaves nothing behind"
    );

    rwv()
        .args(["doctor", "--fix"])
        .current_dir(&workspace)
        .assert()
        .success();
    rwv()
        .args(["clone", &source.url])
        .current_dir(&workspace)
        .assert()
        .success();
}

/// A pointer naming a project that is not in the weave presents nothing, so a
/// clone activates the project it brings rather than calling the missing one
/// active.
#[test]
fn clone_over_a_pointer_to_a_missing_project_activates_the_clone() {
    let tmp = common::tempdir().unwrap();
    let workspace = empty_workspace(tmp.path(), "ws");
    std::fs::create_dir(workspace.join("projects")).unwrap();
    std::fs::write(workspace.join(".rwv-active"), "gone\n").unwrap();
    let source = publish_project(tmp.path(), "proj", &[], Lock::Absent);

    let out = clone_output(&source.url, &workspace, &[]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    assert!(
        !stdout_of(&out).contains("already active"),
        "{}",
        stdout_of(&out)
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join(".rwv-active"))
            .unwrap()
            .trim(),
        "proj"
    );
}

/// The line `rwv update` prints for the pin it cannot find, split into the words to run.
fn printed_pin_repair(text: &str) -> Vec<String> {
    let start = text
        .find("`rwv member pin ")
        .unwrap_or_else(|| panic!("the output has no `rwv member pin` line:\n{text}"));
    text[start + 1..]
        .split_once('`')
        .unwrap()
        .0
        .split_whitespace()
        .skip(1)
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_pin_the_remote_no_longer_holds_is_repaired_by_the_member_pin_update_prints() {
    let tmp = common::tempdir().unwrap();
    let (bare, url) = member_remote(tmp.path(), "lib");
    push_commit(&bare, "main");
    let gone = unpublished_commit(&bare, "main");
    let source = publish_project(
        tmp.path(),
        "project",
        &[Member::owned("local/team/lib", &url)],
        Lock::Pins(&[("local/team/lib", &url, &gone)]),
    );
    let ws = empty_workspace(tmp.path(), "ws");
    clone_output(&source.url, &ws, &[]);
    common::cli::run(&["doctor", "--fix"], &ws);
    common::cli::succeed(&["workweave", "create", "feat"], &ws);
    let seat = tmp.path().join(".workweaves/project--feat");

    let left = common::cli::run(&["update"], &seat);
    let said = common::cli::describe(&left);
    assert_eq!(left.status.code(), Some(3), "{said}");
    assert!(said.contains("rwv explain pin"), "{said}");
    assert!(said.contains(&gone), "{said}");

    common::cli::succeed(&["fetch", "--repo", "local/team/lib"], &seat);
    let still = common::cli::run(&["update"], &seat);
    assert_eq!(
        still.status.code(),
        Some(3),
        "fetching again does not find a pin the remote lost:\n{}",
        common::cli::describe(&still)
    );

    let words = printed_pin_repair(&said);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    common::cli::succeed(&words, &seat);
    let repaired = common::cli::run(&["update"], &seat);
    assert!(
        repaired.status.success(),
        "{}",
        common::cli::describe(&repaired)
    );
    let doctor = common::cli::describe(&common::cli::run(&["doctor"], &seat));
    assert!(!doctor.contains("pin/unreachable"), "{doctor}");
}

// ============================================================================
// A member that can't be cloned
// ============================================================================

/// The arguments of each line that the run gives as a way on.
fn ways_on(stderr: &str) -> Vec<Vec<String>> {
    let lines = stderr
        .lines()
        .filter_map(|line| line.strip_prefix("    rwv "));
    let words = |line: &str| line.split(' ').map(str::to_owned).collect();
    lines.map(words).collect()
}

fn run_line(line: &[String], dir: &Path) {
    let args: Vec<&str> = line.iter().map(String::as_str).collect();
    cli::succeed(&args, dir);
}

const THERE: &str = "local/team/there";
const AWAY: &str = "local/team/away";

/// A project whose member `AWAY` nobody gives until its repository is moved back,
/// which is the second path, from the third.
fn project_with_a_member_away(tmp: &Path) -> (Source, PathBuf, PathBuf) {
    let (_, there) = member_remote(tmp, "there");
    let (bare, away) = member_remote(tmp, "away");
    let members = [Member::owned(THERE, &there), Member::owned(AWAY, &away)];
    let source = publish_project(tmp, "project", &members, Lock::AtRemoteTips);
    let moved = tmp.join("moved.git");
    std::fs::rename(&bare, &moved).unwrap();
    (source, bare, moved)
}

#[test]
fn a_member_that_nobody_gives_is_named_and_the_rest_stands_and_each_way_on_works() {
    let tmp = common::tempdir().unwrap();
    let (source, bare, moved) = project_with_a_member_away(tmp.path());
    let [text, json] = ["text", "json"].map(|name| empty_workspace(tmp.path(), name));

    let out = clone_output(&source.url, &text, &[]);

    let stderr = stderr_of(&out);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    let failed = format!("rwv clone: error: {AWAY}: failed to materialize ");
    assert!(stderr.contains(&failed), "{stderr}");
    assert!(stderr.contains("1 of 2 repo(s) not cloned"), "{stderr}");
    let ways = ways_on(&stderr);
    let expected = [
        &["update", "--project", "project"][..],
        &["activate", "project"],
    ];
    assert_eq!(ways, expected, "{stderr}");
    assert!(text.join(THERE).join("README").is_file() && !text.join(AWAY).exists());
    assert!(text.join("projects/project/rwv.toml").is_file());
    assert!(!text.join(".rwv-active").exists());

    let out = clone_output(&source.url, &json, &["--json"]);

    assert_eq!(out.status.code(), Some(3), "{}", stderr_of(&out));
    let envelope = envelope(&out);
    let outcomes = envelope["outcomes"].as_array().unwrap();
    let outcomes: Vec<_> = outcomes
        .iter()
        .map(|it| (&it["path"], &it["status"]))
        .collect();
    let failed_and_ok = [(AWAY, "failed"), (THERE, "ok")].map(|(p, s)| (p.into(), s.into()));
    let failed_and_ok: [(Value, Value); 2] = failed_and_ok;
    assert_eq!(outcomes, failed_and_ok.each_ref().map(|(p, s)| (p, s)));
    assert_eq!(left_of(&envelope), [], "{envelope}");
    assert_eq!(ways_on(&stderr_of(&out)), ways);

    run_line(&ways[1], &json);
    let active = std::fs::read_to_string(json.join(".rwv-active")).unwrap();
    assert_eq!(active.trim(), "project");
    std::fs::rename(&moved, &bare).unwrap();
    run_line(&ways[0], &text);
    assert_eq!(rev(&text.join(AWAY)), tip(&bare, "main"));
}

#[test]
fn the_way_on_names_the_folder_and_the_members_that_were_typed() {
    let tmp = common::tempdir().unwrap();
    let (source, ..) = project_with_a_member_away(tmp.path());

    let out = clone_output(&source.url, tmp.path(), &["fresh", "--repo", AWAY]);

    let stderr = stderr_of(&out);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    let fresh = tmp.path().join("fresh");
    assert!(!fresh.join(THERE).exists());
    let brings = &ways_on(&stderr)[0];
    assert_eq!(brings[0], "-C", "{stderr}");
    assert!(brings[1].ends_with("fresh"), "{stderr}");
    assert_eq!(
        brings[2..],
        ["update", "--project", "project", "--repo", AWAY]
    );
}

// ============================================================================
// A clone that is cut short, and what runs while it comes
// ============================================================================

/// Killed as the second member comes, the project and the first are whole, the
/// second isn't there, and the line that the refusal prints brings it.
#[cfg(unix)]
#[test]
fn a_clone_killed_between_two_members_leaves_what_had_come() {
    let tmp = common::tempdir().unwrap();
    let ws = empty_workspace(tmp.path(), "ws");
    let (first_bare, first) = member_remote(tmp.path(), "first");
    let (second_bare, second) = member_remote(tmp.path(), "second");
    let members = [
        Member::owned("local/team/first", &first),
        Member::owned("local/team/second", &second),
    ];
    let source = publish_project(tmp.path(), "project", &members, Lock::AtRemoteTips);
    let path = stands_in_for(
        &tmp.path().join("bin"),
        "git",
        "case \" $* \" in *\" clone \"*second.git*)\n  for at; do :; done\n  \
         mkdir -p \"$at/.git\"\n  kill -9 $PPID\n  exit 1;;\nesac",
    );

    let out = common::rwv_std()
        .args(["clone", &source.url, "-j", "1"])
        .current_dir(&ws)
        .env("PATH", path)
        .output()
        .unwrap();

    assert_eq!(out.status.code(), None, "{}", cli::describe(&out));
    let places = ["projects/project", "local/team/first", "local/team/second"];
    let [project, first, second] = places.map(|place| ws.join(place));
    for (repo, bare) in [(&project, &source.bare), (&first, &first_bare)] {
        assert_eq!(rev(repo), tip(bare, "main"));
        assert_eq!(common::git_in(repo, &["status", "--porcelain"]), "");
    }
    assert!(!second.exists());
    let again = clone_output(&source.url, &ws, &[]);
    let again = cli::refused(&again, repoweave::refusal::RefusalKind::ProjectDirOccupied);
    let active = ws.join(".rwv-active");
    assert!(!active.exists());
    run_line(&cli::printed_rwv_command(&again, "update", &[]), &ws);
    assert_eq!(rev(&second), tip(&second_bare, "main"));
    let active = std::fs::read_to_string(active).unwrap();
    assert_eq!(active.trim(), "project");
}

/// Killed before each thing that puts a member in its place, the member is whole or
/// not there once the next command has run, and that brings what isn't.
#[cfg(feature = "test-pause")]
#[test]
fn a_clone_killed_as_it_puts_a_member_in_its_place_leaves_it_whole_or_not_there() {
    let tmp = common::tempdir().unwrap();
    let (bare, url) = member_remote(tmp.path(), "lib");
    let members = [Member::owned("local/team/lib", &url)];
    let source = publish_project(tmp.path(), "project", &members, Lock::AtRemoteTips);
    let killed_before = |nth: usize| {
        let ws = empty_workspace(tmp.path(), &format!("ws-{nth}"));
        let mut cmd = common::rwv_std();
        cmd.args(["clone", &source.url]).current_dir(&ws);
        let (point, pause) = (format!("member-effect-{nth}"), format!("pause-{nth}"));
        let held = common::pause::Paused::spawn(cmd, &point, &tmp.path().join(pause)).ok()?;
        held.kill();
        let lib = ws.join("local/team/lib");
        let stood = lib.exists();
        assert!(!stood || lib.join("README").is_file(), "{nth}");
        assert!(ws.join("projects/project/rwv.toml").is_file(), "{nth}");

        let was_unnamed = is_unnamed_where_a_clone_still_goes(&ws, || {
            cli::succeed(&["update", "--project", "project"], &ws);
        });

        assert_eq!(rev(&lib), tip(&bare, "main"), "{nth}");
        assert_eq!(common::git_in(&lib, &["status", "--porcelain"]), "");
        Some((stood, was_unnamed))
    };
    let (stood, unnamed): (Vec<_>, Vec<_>) = (1..).map_while(killed_before).unzip();
    assert!(stood.contains(&false) && stood.contains(&true), "{stood:?}");
    assert!(unnamed.contains(&true), "{unnamed:?}");
}

/// Killed before each thing that puts the project in its place, in a folder that was
/// empty, the same line makes the weave, or the next command has the project whole.
#[cfg(feature = "test-pause")]
#[test]
fn a_clone_killed_as_it_puts_the_project_in_its_place_leaves_it_whole_or_not_there() {
    let tmp = common::tempdir().unwrap();
    let (bare, url) = member_remote(tmp.path(), "lib");
    let members = [Member::owned("local/team/lib", &url)];
    let source = publish_project(tmp.path(), "project", &members, Lock::AtRemoteTips);
    let was_there_then = |nth: usize| {
        let ws = empty_workspace(tmp.path(), &format!("ws-{nth}"));
        let mut cmd = common::rwv_std();
        cmd.args(["clone", &source.url]).current_dir(&ws);
        let (point, pause) = (format!("project-effect-{nth}"), format!("pause-{nth}"));
        let held = common::pause::Paused::spawn(cmd, &point, &tmp.path().join(pause)).ok()?;
        held.kill();
        let project = ws.join("projects/project");
        assert!(!project.exists() || project.join("rwv.toml").is_file());

        let again = clone_output(&source.url, &ws, &[]);

        let was_there = !again.status.success();
        if was_there {
            let kind = repoweave::refusal::RefusalKind::ProjectDirOccupied;
            let again = cli::refused(&again, kind);
            run_line(&cli::printed_rwv_command(&again, "update", &[]), &ws);
        }
        for (repo, bare) in [
            (&project, &source.bare),
            (&ws.join("local/team/lib"), &bare),
        ] {
            assert_eq!(rev(repo), tip(bare, "main"), "{nth}");
            assert_eq!(common::git_in(repo, &["status", "--porcelain"]), "");
        }
        Some(was_there)
    };
    let was_there: Vec<bool> = (1..).map_while(was_there_then).collect();
    let both = was_there.contains(&false) && was_there.contains(&true);
    assert!(both, "{was_there:?}");
}

/// A clone that begins while another is at any step of putting a member in its place
/// goes through, and so does that one.
#[cfg(feature = "test-pause")]
#[test]
fn two_projects_cloned_into_one_weave_at_once_both_come_whole() {
    let tmp = common::tempdir().unwrap();
    let published = ["one", "two"].map(|name| {
        let (bare, url) = member_remote(tmp.path(), &format!("lib-{name}"));
        let member = format!("local/team/lib-{name}");
        let members = [Member::owned(&member, &url)];
        let source = publish_project(tmp.path(), name, &members, Lock::AtRemoteTips);
        let places = [format!("projects/{name}"), member];
        (source.url, places.into_iter().zip([source.bare, bare]))
    });
    let [(one, _), (two, _)] = &published;
    let both_held_at = |nth: usize| {
        let ws = empty_workspace(tmp.path(), &format!("ws-{nth}"));
        let mut cmd = common::rwv_std();
        cmd.args(["clone", one]).current_dir(&ws);
        let (point, pause) = (format!("member-effect-{nth}"), format!("pause-{nth}"));
        let held = common::pause::Paused::spawn(cmd, &point, &tmp.path().join(pause)).ok()?;

        let mut beside = common::rwv_std();
        beside.args(["clone", two]).current_dir(&ws);
        beside.stdout(Stdio::piped()).stderr(Stdio::piped());
        let beside = beside.spawn().unwrap();
        let held = held.release();
        let beside = beside.wait_with_output().unwrap();

        for out in [&beside, &held] {
            assert!(out.status.success(), "{nth}: {}", cli::describe(out));
        }
        for (place, bare) in published.iter().flat_map(|(_, places)| places.clone()) {
            assert_eq!(rev(&ws.join(&place)), tip(&bare, "main"), "{nth}: {place}");
        }
        let active = std::fs::read_to_string(ws.join(".rwv-active")).unwrap();
        assert!(["one", "two"].contains(&active.trim()), "{active}");
        Some(())
    };
    assert!((1..).map_while(both_held_at).count() > 1);
}

/// A file of somebody's where a link of the new project's goes stays, and is named.
#[test]
fn a_clone_and_an_init_that_leave_a_file_in_a_links_place_end_with_3() {
    let tmp = common::tempdir().unwrap();
    let (_, url) = member_remote(tmp.path(), "project");
    let clone = ["clone", &url, "--init-manifest", "--history", "linear"];
    let init = ["init", "project", "--history", "linear"];
    for args in [&clone[..], &init] {
        let ws = empty_workspace(tmp.path(), args[0]);
        std::fs::create_dir(ws.join("projects")).unwrap();
        let mine = ws.join("project.code-workspace");
        std::fs::write(&mine, "mine").unwrap();

        let out = cli::run(args, &ws);

        let said = cli::describe(&out);
        assert_eq!(out.status.code(), Some(3), "{said}");
        assert!(said.contains("project.code-workspace"), "{said}");
        assert_eq!(std::fs::read_to_string(&mine).unwrap(), "mine");
        let active = std::fs::read_to_string(ws.join(".rwv-active")).unwrap();
        assert_eq!(active.trim(), "project");
    }
}

#[test]
fn a_member_that_another_project_has_too_stays_on_its_commit_and_gets_the_role_of_both() {
    let tmp = common::tempdir().unwrap();
    let ws = empty_workspace(tmp.path(), "ws");
    let (bare, url) = member_remote(tmp.path(), "lib");
    let lib = || Member::owned("local/team/lib", &url);
    let old = tip(&bare, "main");
    let reads = [lib().role("reference")];
    let reads = publish_project(tmp.path(), "reads", &reads, Lock::AtRemoteTips);
    let new = push_commit(&bare, "main");
    let edits = publish_project(tmp.path(), "edits", &[lib()], Lock::AtRemoteTips);
    cli::succeed(&["clone", &reads.url], &ws);
    let place = ws.join("local/team/lib");
    let is_read_only = || {
        let file = place.join("README").metadata().unwrap();
        file.permissions().readonly()
    };
    assert!(is_read_only());

    let out = cli::succeed(&["clone", &edits.url], &ws);

    assert_eq!(rev(&place), old, "{new} is what the second project pins");
    assert!(!is_read_only());
    assert!(!stdout_of(&out).contains("cloning local/team/lib"));
}

/// The password in an address, the project's or a member's, is in nothing that is
/// printed and in no entry.
#[test]
fn a_password_in_an_address_that_is_cloned_is_said_nowhere() {
    const SECRET: &str = "made-up-password";
    let tmp = common::tempdir().unwrap();
    let ws = empty_workspace(tmp.path(), "ws");
    let secret = |name: &str| format!("https://me:{SECRET}@git.example.test/acme/{name}.git");
    let (_, there) = member_remote(tmp.path(), "there");
    let (_, away) = member_remote(tmp.path(), "away");
    let urls = [&there, &away].map(|url| secret(url.rsplit(['/', '.']).nth(1).unwrap()));
    let members = [
        Member::owned(THERE, &urls[0]),
        Member::owned(AWAY, &urls[1]),
    ];
    let source = publish_project(tmp.path(), "project", &members, Lock::Absent);
    let url = secret("project");
    let clone = |there: &[(&str, &str)]| {
        let elsewhere: Vec<(String, &str)> = there
            .iter()
            .map(|(to, from)| (format!("url.{to}.insteadOf"), *from))
            .collect();
        let settings = elsewhere.iter().map(|(key, from)| (key.as_str(), *from));
        let settings: Vec<_> = settings
            .chain([("http.proxy", "http://127.0.0.1:9")])
            .collect();
        let out = rwv()
            .args(["clone", &url])
            .current_dir(&ws)
            .envs(common::git_config_env(&settings))
            .output()
            .unwrap();
        let said = cli::describe(&out);
        assert!(!said.contains(SECRET), "{said}");
        assert!(said.contains("git.example.test"), "{said}");
        out.status.code()
    };

    assert_eq!(clone(&[]), Some(1));
    assert_eq!(clone(&[(&source.url, &url), (&there, &urls[0])]), Some(3));

    assert!(ws.join(THERE).exists() && !ws.join(AWAY).exists());
    for repo in ["projects/project", THERE] {
        let kept = common::git_in(ws.join(repo), &["log", "--all", "--format=%B"]);
        assert!(!kept.contains(SECRET), "{repo}: {kept}");
    }
}
