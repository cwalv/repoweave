//! E2E tests for `rwv init`.
//!
//! These tests exercise the CLI binary via `assert_cmd`. The `Init` subcommand
//! creates a new project directory with `git init` and an empty `rwv.toml`.
//! Optionally, `--provider github/owner` configures a git remote.

use assert_cmd::Command;
use predicates::prelude::*;
use repoweave::manifest::Manifest;
use std::path::Path;
use std::process;

use crate::common;

/// Build a `Command` for the `rwv` binary.
fn rwv() -> Command {
    common::rwv()
}

/// Create a minimal workspace structure (no projects yet).
///
/// Layout:
///   {tmp}/ws/            -- workspace root
///   {tmp}/ws/github/     -- registry marker
///   {tmp}/ws/projects/   -- projects directory (empty)
///
/// Returns the workspace root path.
fn make_empty_workspace(tmp: &Path) -> std::path::PathBuf {
    let ws = tmp.join("ws");
    std::fs::create_dir_all(ws.join("github")).unwrap();
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    ws
}

// ============================================================================
// Smoke tests -- command recognition
// ============================================================================

#[test]
fn init_subcommand_is_recognized() {
    // `rwv init` should not produce "unrecognized subcommand".
    let assert = rwv().arg("init").assert();
    let output = assert.get_output();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("unrecognized subcommand"),
        "init should be a recognized subcommand, got stderr: {stderr}"
    );
}

#[test]
fn init_requires_project_argument() {
    rwv()
        .arg("init")
        .assert()
        .failure()
        .stderr(predicate::str::contains("required"));
}

// ============================================================================
// Basic init -- `rwv init PROJECT`
// ============================================================================

#[test]
fn init_creates_project_directory() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    rwv()
        .args(["init", "my-app", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    let project_dir = ws.join("projects/my-app");
    assert!(
        project_dir.exists(),
        "projects/my-app/ should exist after init"
    );
}

#[test]
fn init_creates_empty_rwv_yaml() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    rwv()
        .args(["init", "my-app", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    let manifest_path = ws.join("projects/my-app/rwv.toml");
    assert!(manifest_path.exists(), "rwv.toml should exist after init");

    let content = std::fs::read_to_string(&manifest_path).unwrap();
    // The manifest should parse as valid TOML with an empty repositories table.
    let manifest: toml::Table = toml::from_str(&content).unwrap();
    let repos = manifest
        .get("repositories")
        .expect("should have repositories key");
    match repos {
        toml::Value::Table(t) => assert!(t.is_empty(), "repositories should be empty"),
        other => panic!("repositories should be an empty table, got: {:?}", other),
    }
}

/// After `rwv init`, projects/<name>/rwv.toml must exist, be non-empty,
/// and parse cleanly via the manifest loader.
#[test]
fn init_rwv_yaml_parses_via_manifest_loader() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    rwv()
        .args(["init", "fresh-proj", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    let manifest_path = ws.join("projects/fresh-proj/rwv.toml");

    // 1. File exists.
    assert!(
        manifest_path.exists(),
        "projects/fresh-proj/rwv.toml must exist immediately after `rwv init`"
    );

    // 2. File is non-empty.
    let content = std::fs::read_to_string(&manifest_path).unwrap();
    assert!(
        !content.trim().is_empty(),
        "rwv.toml must not be empty after init"
    );

    // 3. Parses cleanly through the manifest loader (not just as generic YAML).
    let manifest = Manifest::from_path(&manifest_path)
        .expect("rwv.toml written by `rwv init` must parse via Manifest::from_path");

    // 4. Empty repositories map — no repos have been added yet.
    assert!(
        manifest.is_empty(),
        "repositories map should be empty in a freshly initialized project"
    );
}

#[test]
fn init_runs_git_init_in_project_dir() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    rwv()
        .args(["init", "my-app", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    let project_dir = ws.join("projects/my-app");
    // Verify it is a git repo by running git rev-parse.
    let toplevel = common::git_in(&project_dir, &["rev-parse", "--git-dir"]);
    assert!(
        toplevel.contains(".git"),
        "project dir should be a git repo, got: {toplevel}"
    );
}

#[test]
fn init_writes_gitattributes_with_the_lock_merge_driver() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    rwv()
        .args(["init", "my-app", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    let attrs = std::fs::read_to_string(ws.join("projects/my-app/.gitattributes"))
        .expect("rwv init should create .gitattributes");
    assert!(
        attrs.contains("rwv.lock merge=rwv-lock"),
        ".gitattributes should contain `rwv.lock merge=rwv-lock`; got: {attrs:?}"
    );
}

// ============================================================================
// Name collision handling
// ============================================================================

#[test]
fn init_rejects_duplicate_project_name() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    // First init should succeed.
    rwv()
        .args(["init", "collision", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    // Second init with same name should fail.
    rwv()
        .args(["init", "collision", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .failure()
        .stderr(predicate::str::contains("already exists").or(predicate::str::contains("exists")));
}

#[test]
fn init_collision_does_not_modify_existing_project() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    // Create the project.
    rwv()
        .args(["init", "keep-safe", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    // Write a custom rwv.toml to verify it isn't overwritten.
    let manifest_path = ws.join("projects/keep-safe/rwv.toml");
    let custom_content = "[repositories]\n# custom marker\n";
    std::fs::write(&manifest_path, custom_content).unwrap();

    // Attempt duplicate init.
    rwv()
        .args(["init", "keep-safe", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .failure();

    // Original content should be preserved.
    let after = std::fs::read_to_string(&manifest_path).unwrap();
    assert!(
        after.contains("# custom marker"),
        "existing rwv.toml should not be modified on collision"
    );
}

// ============================================================================
// Validate the name before minting anything
// ============================================================================
//
// A refused name must not put anything on disk: `ProjectName::new` runs
// before `init` touch the filesystem, not after. These pin that
// ordering directly, rather than through a side effect of it.

#[test]
fn init_with_invalid_name_refuses_before_creating_anything() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    rwv()
        .args(["init", "a+b", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .failure()
        .stderr(predicate::str::contains("not a valid project name"));

    assert!(
        !ws.join("projects/a+b").exists(),
        "a refused name must leave nothing at its target path"
    );
}

/// The debris regression itself: under the pre-fix ordering, the first
/// refused attempt minted `projects/a+b` before failing validation, so a
/// second identical attempt hit the mint's own collision check and reported
/// "already exists" instead of the real "not a valid project name" —
/// masking the actual mistake behind a misleading one. With nothing minted
/// on refusal, a repeated invalid attempt reports the same real reason every
/// time.
#[test]
fn init_repeated_invalid_name_reports_the_same_refusal_not_a_stale_collision() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    for _ in 0..2 {
        rwv()
            .args(["init", "a+b", "--history", "linear"])
            .current_dir(&ws)
            .assert()
            .failure()
            .stderr(
                predicate::str::contains("not a valid project name")
                    .and(predicate::str::contains("cannot clone project").not()),
            );
    }

    assert!(!ws.join("projects/a+b").exists());
}

#[test]
fn init_retry_with_a_corrected_name_succeeds_after_a_refused_attempt() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    rwv()
        .args(["init", "a+b", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .failure();

    rwv()
        .args(["init", "a-corrected-b", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    assert!(ws.join("projects/a-corrected-b/rwv.toml").exists());
}

#[test]
fn clone_project_with_invalid_derived_name_refuses_before_cloning() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    // The repo's own name becomes the derived project name; `a+b` is a
    // repo name git accepts and rwv's project-name policy does not.
    let bare = make_bare_repo(tmp.path(), "a+b");

    rwv()
        .args(["clone", &common::file_url(&bare)])
        .current_dir(&ws)
        .assert()
        .failure()
        .stderr(predicate::str::contains("not a valid project name"));

    assert!(
        !ws.join("projects/a+b").exists(),
        "a refused clone must not leave a partial clone at its target path"
    );
}

/// The clone half of the same debris regression: a clone before validation
/// means a second attempt at the same (still invalid) source reports
/// "already exists" over the leftover clone rather than the real refusal.
#[test]
fn clone_project_repeated_invalid_source_reports_the_same_refusal_not_a_stale_collision() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let bare = make_bare_repo(tmp.path(), "a+b");

    for _ in 0..2 {
        rwv()
            .args(["clone", &common::file_url(&bare)])
            .current_dir(&ws)
            .assert()
            .failure()
            .stderr(
                predicate::str::contains("not a valid project name")
                    .and(predicate::str::contains("cannot clone project").not()),
            );
    }

    assert!(!ws.join("projects/a+b").exists());
}

// ============================================================================
// --provider flag -- `rwv init PROJECT --provider github/owner`
// ============================================================================

#[test]
fn init_with_provider_sets_git_remote() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    rwv()
        .args([
            "init",
            "my-lib",
            "--history",
            "linear",
            "--provider",
            "github/acme",
        ])
        .current_dir(&ws)
        .assert()
        .success();

    let project_dir = ws.join("projects/my-lib");
    assert!(project_dir.exists(), "project dir should be created");

    // Check that a git remote was configured.
    let remotes = common::git_in(&project_dir, &["remote", "-v"]);
    assert!(
        !remotes.is_empty(),
        "git remote should be configured when --provider is given"
    );
    // The remote URL should reference the provider host and owner.
    assert!(
        remotes.contains("github.com") && remotes.contains("acme"),
        "remote should reference the provider, got: {remotes}"
    );
    // And its name is as load-bearing as its URL: every later rwv operation
    // on this repo resolves against the conventional remote, so one created
    // under any other name is one nothing here can push or fetch.
    let name = remotes
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().next())
        .expect("a remote line to read a name from");
    assert_eq!(
        name, "origin",
        "the configured remote should carry the conventional name, got: {remotes}"
    );
}

#[test]
fn init_with_provider_remote_contains_project_name() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    rwv()
        .args([
            "init",
            "cool-tool",
            "--history",
            "linear",
            "--provider",
            "github/myorg",
        ])
        .current_dir(&ws)
        .assert()
        .success();

    let project_dir = ws.join("projects/cool-tool");
    let remotes = common::git_in(&project_dir, &["remote", "-v"]);
    // The remote URL should include the project name as the repo name.
    assert!(
        remotes.contains("cool-tool"),
        "remote URL should include project name as repo name, got: {remotes}"
    );
}

#[test]
fn init_without_provider_has_no_remote() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    rwv()
        .args(["init", "local-only", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    let project_dir = ws.join("projects/local-only");
    let remotes = common::git_in(&project_dir, &["remote"]);
    assert!(
        remotes.is_empty(),
        "no remote should be configured without --provider, got: {remotes}"
    );
}

/// Every path under `root`, relative to it, in a stable order.
fn tree(root: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path.clone());
            }
            found.push(path.strip_prefix(root).unwrap().to_path_buf());
        }
    }
    found.sort();
    found
}

/// A `--provider` init refuses creates nothing, in a weave or in the empty
/// directory init would bootstrap, so the init without the flag that the
/// refusal names as the way on succeeds.
#[test]
fn init_refused_for_its_provider_leaves_nothing_and_the_plain_init_succeeds() {
    for (provider, token) in [
        ("local/acme", "provider-cannot-mint-url"),
        ("nosuch/acme", "unknown-registry"),
        ("noslash", "malformed-provider"),
    ] {
        for weave_exists in [true, false] {
            let tmp = common::tempdir().unwrap();
            let ws = if weave_exists {
                make_empty_workspace(tmp.path())
            } else {
                let ws = tmp.path().join("fresh");
                std::fs::create_dir_all(&ws).unwrap();
                ws
            };
            let before = tree(&ws);

            let out = rwv()
                .args([
                    "init",
                    "newproj",
                    "--history",
                    "linear",
                    "--provider",
                    provider,
                ])
                .current_dir(&ws)
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success() && stderr.contains(&format!("rwv explain {token}")),
                "fixture: `--provider {provider}` refuses with {token}:\n{stderr}"
            );
            assert_eq!(
                tree(&ws),
                before,
                "a refused `--provider {provider}` must leave the directory as it was"
            );

            rwv()
                .args(["init", "newproj", "--history", "linear"])
                .current_dir(&ws)
                .assert()
                .success();
            assert!(ws.join("projects/newproj/rwv.toml").is_file());
        }
    }
}

// ============================================================================
// Init auto-activates the project
// ============================================================================

#[test]
fn init_activates_project() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    rwv()
        .args(["init", "my-proj", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    // .rwv-active should be written with the new project name.
    let active = std::fs::read_to_string(ws.join(".rwv-active")).unwrap();
    assert_eq!(
        active.trim(),
        "my-proj",
        ".rwv-active should contain the newly initialized project name"
    );
}

#[test]
fn init_while_another_project_is_active_skips_activation_as_clone_does() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    rwv()
        .args(["init", "first-proj", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    rwv()
        .args(["init", "second-proj", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "rwv init: skipping auto-activate (project 'first-proj' already active); \
             `rwv activate second-proj` selects it",
        ));

    let active = std::fs::read_to_string(ws.join(".rwv-active")).unwrap();
    assert_eq!(active.trim(), "first-proj");
}

// ============================================================================
// cloning a project
// ============================================================================

/// Create a bare git repo that can serve as a clone source for clone tests.
/// Returns the path to the bare repo.
fn make_bare_repo(parent: &Path, name: &str) -> std::path::PathBuf {
    let bare = parent.join(format!("{}.git", name));
    let status = common::git()
        .args(["init", "--bare", "--initial-branch=main"])
        .arg(&bare)
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null())
        .status()
        .expect("git init --bare should succeed");
    assert!(status.success());
    bare
}

/// Create a non-bare repo with an initial commit and push to a bare remote.
/// This gives us a clone source that has a valid HEAD.
fn make_repo_with_commit(parent: &Path, name: &str) -> std::path::PathBuf {
    let bare = make_bare_repo(parent, name);

    // Clone, commit, push
    let work = parent.join(format!("{}-work", name));
    let status = common::git()
        .args(["clone", bare.to_str().unwrap(), work.to_str().unwrap()])
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null())
        .status()
        .expect("git clone should succeed");
    assert!(status.success());

    // Configure git user for the commit
    let _ = common::git()
        .args(["config", "user.email", "test@test.com"])
        .current_dir(&work)
        .status();
    let _ = common::git()
        .args(["config", "user.name", "Test"])
        .current_dir(&work)
        .status();

    std::fs::write(work.join("README.md"), "# test\n").unwrap();
    std::fs::write(work.join("rwv.toml"), "[repositories]\n").unwrap();
    let _ = common::git().args(["add", "."]).current_dir(&work).status();
    let _ = common::git()
        .args(["commit", "-m", "init"])
        .current_dir(&work)
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null())
        .status();
    let _ = common::git()
        .args(["push", "origin", "main"])
        .current_dir(&work)
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null())
        .status();

    bare
}

#[test]
fn clone_project_clones_repo_into_projects() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let bare = make_repo_with_commit(tmp.path(), "my-app");

    rwv()
        .args(["clone", &common::file_url(&bare)])
        .current_dir(&ws)
        .assert()
        .success();

    let project_dir = ws.join("projects/my-app");
    assert!(
        project_dir.exists(),
        "projects/my-app/ should exist after clone"
    );
    // Should be a git repo (cloned, not git-init'd)
    let toplevel = common::git_in(&project_dir, &["rev-parse", "--git-dir"]);
    assert!(
        toplevel.contains(".git"),
        "cloned project should be a git repo"
    );
}

#[test]
fn clone_project_preserves_existing_rwv_yaml() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    // Create a bare repo that already has an rwv.toml
    let bare = tmp.path().join("has-yaml.git");
    let work = tmp.path().join("has-yaml-work");

    let _ = common::git()
        .args(["init", "--bare", "--initial-branch=main"])
        .arg(&bare)
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null())
        .status();
    let _ = common::git()
        .args(["clone", bare.to_str().unwrap(), work.to_str().unwrap()])
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null())
        .status();
    let _ = common::git()
        .args(["config", "user.email", "test@test.com"])
        .current_dir(&work)
        .status();
    let _ = common::git()
        .args(["config", "user.name", "Test"])
        .current_dir(&work)
        .status();

    // Write a custom rwv.toml
    let custom = "[repositories]\n# custom marker\n";
    std::fs::write(work.join("rwv.toml"), custom).unwrap();
    let _ = common::git().args(["add", "."]).current_dir(&work).status();
    let _ = common::git()
        .args(["commit", "-m", "with rwv.toml"])
        .current_dir(&work)
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null())
        .status();
    let _ = common::git()
        .args(["push", "origin", "main"])
        .current_dir(&work)
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null())
        .status();

    rwv()
        .args(["clone", &common::file_url(&bare)])
        .current_dir(&ws)
        .assert()
        .success();

    let content = std::fs::read_to_string(ws.join("projects/has-yaml/rwv.toml")).unwrap();
    assert!(
        content.contains("# custom marker"),
        "existing rwv.toml should be preserved, got: {content}"
    );
}

#[test]
fn clone_project_activates_project() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let bare = make_repo_with_commit(tmp.path(), "activated");

    rwv()
        .args(["clone", &common::file_url(&bare)])
        .current_dir(&ws)
        .assert()
        .success();

    // Check that .rwv-active was written
    let active = std::fs::read_to_string(ws.join(".rwv-active")).unwrap();
    assert_eq!(
        active.trim(),
        "activated",
        ".rwv-active should contain the cloned project name"
    );
}

#[test]
fn clone_project_rejects_duplicate_project_name() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let bare = make_repo_with_commit(tmp.path(), "dup");

    // First clone succeeds.
    rwv()
        .args(["clone", &common::file_url(&bare)])
        .current_dir(&ws)
        .assert()
        .success();

    // Second clone with same source should fail.
    rwv()
        .args(["clone", &common::file_url(&bare)])
        .current_dir(&ws)
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot clone project"));
}

// ============================================================================
// Empty-directory bootstrap
// ============================================================================

/// `rwv init` in a completely empty directory must succeed and leave a valid
/// workspace skeleton so that the caller can immediately use other rwv verbs.
#[test]
fn init_bootstraps_empty_directory() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("fresh");
    std::fs::create_dir_all(&ws).unwrap();

    // Directory is empty — no projects/, no registry dirs.
    assert!(
        std::fs::read_dir(&ws).unwrap().next().is_none(),
        "precondition: fresh/ must be empty"
    );

    // `rwv init` should bootstrap the workspace and create the project.
    rwv()
        .args(["init", "my-app", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    // projects/ skeleton was created.
    assert!(
        ws.join("projects").is_dir(),
        "projects/ must exist after bootstrap"
    );

    // The project itself was created.
    assert!(
        ws.join("projects/my-app").is_dir(),
        "projects/my-app/ must exist after init in empty dir"
    );

    // The rwv.toml is present and valid.
    let manifest_path = ws.join("projects/my-app/rwv.toml");
    assert!(manifest_path.exists(), "rwv.toml must exist");
    let manifest = repoweave::manifest::Manifest::from_path(&manifest_path)
        .expect("rwv.toml from bootstrapped init must parse cleanly");
    assert!(manifest.is_empty(), "repositories map must be empty");
}

/// After an empty-dir bootstrap, workspace context resolves (i.e. rwv verbs
/// that need a workspace work immediately without any extra steps).
#[test]
fn init_empty_dir_workspace_context_resolves_after() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ctx-fresh");
    std::fs::create_dir_all(&ws).unwrap();

    rwv()
        .args(["init", "proj", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    // Running any workspace-context verb (e.g. bare `rwv` status) must not
    // fail with "no repoweave workspace found". Use `rwv init` with a second
    // project as the proxy: it needs a workspace context and it would fail if
    // the bootstrap left the workspace in an unresolvable state.
    rwv()
        .args(["init", "proj2", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    // Both projects exist.
    assert!(ws.join("projects/proj").is_dir());
    assert!(ws.join("projects/proj2").is_dir());
}

/// `rwv init` in a non-empty, non-workspace directory must refuse with a
/// clear message — naming the state and the next step.
#[test]
fn init_refuses_non_empty_non_workspace_directory() {
    let tmp = common::tempdir().unwrap();
    let noisy = tmp.path().join("noisy");
    std::fs::create_dir_all(&noisy).unwrap();
    // Seed with an unrelated file so it is non-empty.
    std::fs::write(noisy.join("some-file.txt"), "random content").unwrap();

    rwv()
        .args(["init", "proj", "--history", "linear"])
        .current_dir(&noisy)
        .assert()
        .failure()
        .stderr(
            // Must name the state — "not a workspace" and "not empty".
            predicate::str::contains("not a workspace")
                .and(predicate::str::contains("not empty"))
                // Must name the next step — use an empty dir or existing workspace.
                .and(
                    predicate::str::contains("empty directory")
                        .or(predicate::str::contains("existing workspace")),
                ),
        );
}

/// Existing-workspace behavior of `init` must be unchanged after the
/// empty-dir bootstrap path was added.  Running init in an already-valid
/// workspace (one with a registry dir marker) must succeed without touching
/// anything outside the new project.
#[test]
fn init_existing_workspace_unaffected_by_bootstrap_path() {
    let tmp = common::tempdir().unwrap();
    // Use make_empty_workspace which creates github/ + projects/.
    let ws = make_empty_workspace(tmp.path());

    // First project — creates projects/first/.
    rwv()
        .args(["init", "first", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    // Second project — reuses the existing workspace without any re-bootstrap.
    rwv()
        .args(["init", "second", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    assert!(ws.join("projects/first").is_dir());
    assert!(ws.join("projects/second").is_dir());
    let active = std::fs::read_to_string(ws.join(".rwv-active")).unwrap();
    assert_eq!(active.trim(), "first");
}

/// `rwv clone` in an empty directory must also bootstrap the workspace
/// skeleton before cloning.
#[test]
fn clone_project_bootstraps_empty_directory() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("clone-fresh");
    std::fs::create_dir_all(&ws).unwrap();
    let bare = make_repo_with_commit(tmp.path(), "cloned-proj");

    rwv()
        .args(["clone", &common::file_url(&bare)])
        .current_dir(&ws)
        .assert()
        .success();

    // projects/ skeleton was created and the cloned project landed inside it.
    assert!(
        ws.join("projects").is_dir(),
        "projects/ must exist after clone bootstrap"
    );
    assert!(
        ws.join("projects/cloned-proj").is_dir(),
        "projects/cloned-proj/ must exist after clone in empty dir"
    );
    // Must be a real git repo (cloned, not init'd).
    let toplevel = common::git_in(ws.join("projects/cloned-proj"), &["rev-parse", "--git-dir"]);
    assert!(
        toplevel.contains(".git"),
        "cloned project must be a git repo"
    );
}

// ============================================================================
// The project's first commit
// ============================================================================

fn tree_at(repo: &Path, rev: &str) -> Vec<String> {
    common::git_in(repo, &["ls-tree", "-r", "--name-only", rev])
        .lines()
        .map(str::to_owned)
        .collect()
}

fn commit_count(repo: &Path) -> String {
    common::git_in(repo, &["rev-list", "--count", "HEAD"])
        .trim()
        .to_owned()
}

#[test]
fn init_commits_exactly_the_files_it_wrote_and_leaves_the_tree_clean() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    rwv()
        .args(["init", "my-app", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();

    let project = ws.join("projects/my-app");
    assert_eq!(commit_count(&project), "1");
    assert_eq!(
        tree_at(&project, "HEAD"),
        [
            ".gitattributes",
            "my-app.code-workspace",
            "rwv.lock",
            "rwv.toml"
        ]
    );
    let attrs = common::git_in(&project, &["show", "HEAD:.gitattributes"]);
    assert!(attrs.contains("rwv.lock merge=rwv-lock"), "{attrs}");
    assert_eq!(
        common::git_in(
            &project,
            &["status", "--porcelain", "--untracked-files=all"]
        ),
        ""
    );
}

#[test]
fn a_rerun_init_refuses_and_makes_no_second_commit() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    rwv()
        .args(["init", "again", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();
    let project = ws.join("projects/again");
    let before = common::git_in(&project, &["rev-parse", "HEAD"]);

    let out = rwv()
        .args(["init", "again", "--history", "linear"])
        .current_dir(&ws)
        .output()
        .unwrap();

    assert!(!out.status.success());
    assert_eq!(common::git_in(&project, &["rev-parse", "HEAD"]), before);
    assert_eq!(commit_count(&project), "1");
}

/// A `core.hooksPath` whose one hook is `name`, running `script`.
#[cfg(unix)]
fn hooks_with(tmp: &Path, name: &str, script: &str) -> String {
    let hooks = tmp.join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    common::write_executable(&hooks.join(name), format!("#!/bin/sh\n{script}\n"));
    hooks.display().to_string()
}

#[cfg(unix)]
#[test]
fn an_init_whose_commit_a_hook_refuses_leaves_nothing_of_the_project() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let before = tree(&ws);
    let hooks = hooks_with(tmp.path(), "pre-commit", "echo not today >&2; exit 1");

    let out = rwv()
        .args(["init", "refused", "--history", "linear"])
        .current_dir(&ws)
        .envs(common::git_config_env(&[("core.hooksPath", &hooks)]))
        .output()
        .unwrap();

    let stderr = stderr_of(&out);
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("not today"), "{stderr}");
    assert!(stderr.contains("nothing of it is left"), "{stderr}");
    assert_eq!(tree(&ws), before);
    common::cli::succeed(&["init", "refused", "--history", "linear"], &ws);
}

/// The project is made in another folder than the one it stands in then.
#[test]
fn nothing_in_a_new_project_names_the_folder_it_was_made_in() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    common::cli::succeed(&["init", "org/app", "--history", "linear"], &ws);

    let project = ws.join("projects/org/app");
    let all = tree(&ws);
    let aside = |path: &std::path::PathBuf| path.to_string_lossy().contains(".rwv-brought-");
    assert!(!all.iter().any(aside), "{all:?}");
    let files = tree(&project);
    let files = files.iter().map(|path| project.join(path));
    let files: Vec<_> = files.filter(|path| path.is_file()).collect();
    assert!(files.contains(&project.join(".git/config")), "{files:?}");
    for file in files {
        let text = std::fs::read(&file).unwrap();
        let text = String::from_utf8_lossy(&text);
        assert!(!text.contains("rwv-brought"), "{}: {text}", file.display());
    }
}

#[cfg(feature = "test-pause")]
#[test]
fn an_init_killed_before_its_project_is_whole_leaves_no_project_and_the_same_line_makes_it() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let line = ["init", "cut", "--history", "linear"];
    let mut cmd = common::rwv_std();
    cmd.args(line).current_dir(&ws);

    let held = common::pause::Paused::spawn(cmd, "records-write", &tmp.path().join("pause"));
    held.unwrap_or_else(|e| panic!("{e}")).kill();

    assert!(!ws.join("projects/cut").exists());
    common::cli::succeed(&line, &ws);
    assert_eq!(commit_count(&ws.join("projects/cut")), "1");
}

/// Killed before each thing that puts the project in its place, in a folder that was
/// empty, the project is whole or not there once the next command has run.
#[cfg(feature = "test-pause")]
#[test]
fn an_init_killed_as_it_puts_its_project_in_place_leaves_it_whole_or_not_there() {
    let tmp = common::tempdir().unwrap();
    let line = ["init", "cut", "--history", "linear"];
    let was_there_then = |nth: usize| {
        let ws = tmp.path().join(format!("ws-{nth}"));
        std::fs::create_dir(&ws).unwrap();
        let mut cmd = common::rwv_std();
        cmd.args(line).current_dir(&ws);
        let (point, pause) = (format!("project-effect-{nth}"), format!("pause-{nth}"));
        let held = common::pause::Paused::spawn(cmd, &point, &tmp.path().join(pause)).ok()?;
        held.kill();
        let project = ws.join("projects/cut");
        assert!(!project.exists() || project.join("rwv.toml").is_file());

        let again = common::cli::run(&line, &ws);

        let was_there = !again.status.success();
        if was_there {
            let kind = repoweave::refusal::RefusalKind::ProjectDirOccupied;
            common::cli::refused(&again, kind);
        }
        common::cli::succeed(&["activate", "cut"], &ws);
        assert_eq!(commit_count(&project), "1", "{nth}");
        assert_eq!(common::git_in(&project, &["status", "--porcelain"]), "");
        Some(was_there)
    };
    let was_there: Vec<bool> = (1..).map_while(was_there_then).collect();
    let both = was_there.contains(&false) && was_there.contains(&true);
    assert!(both, "{was_there:?}");
}

#[test]
fn init_without_a_commit_identity_refuses_before_writing_anything() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();

    let out = rwv()
        .args(["init", "nobody", "--history", "linear"])
        .current_dir(&ws)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("EMAIL")
        .envs(common::git_config_env(&[("user.useConfigOnly", "true")]))
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no author is configured"), "{stderr}");
    assert!(stderr.contains("user.email"), "{stderr}");
    assert!(!ws.join("projects/nobody").exists());
}

/// `rwv init` run with no author in the global or system config: `HOME` and
/// `XDG_CONFIG_HOME` point at an empty directory, the system config is off, and
/// git does not guess an author from the host.
fn init_with_no_ambient_identity(ws: &Path, home: &Path, args: &[&str]) -> std::process::Output {
    std::fs::create_dir_all(home).unwrap();
    rwv()
        .args(args)
        .current_dir(ws)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("EMAIL")
        .envs(common::git_config_env(&[("user.useConfigOnly", "true")]))
        .output()
        .unwrap()
}

/// A repository under `projects/` holding one commit and no `rwv.toml`.
fn repo_to_adopt(ws: &Path, name: &str) -> std::path::PathBuf {
    let repo = ws.join("projects").join(name);
    std::fs::create_dir_all(&repo).unwrap();
    common::git_in(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "adopted\n").unwrap();
    common::git_in(&repo, &["add", "README.md"]);
    common::git_in(&repo, &["commit", "-q", "-m", "first"]);
    repo
}

/// The author the adoption commits as is read where the commit is made: an
/// identity set only in the adopted repository's own config is enough.
#[test]
fn adopting_a_repo_whose_own_config_names_the_author_commits_as_that_author() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let repo = repo_to_adopt(&ws, "adoptee");
    common::git_in(&repo, &["config", "user.name", "Local Author"]);
    common::git_in(&repo, &["config", "user.email", "local@example.com"]);

    let out = init_with_no_ambient_identity(
        &ws,
        &tmp.path().join("home"),
        &[
            "init",
            "adoptee",
            "--history",
            "linear",
            "--adopt-project-repo",
        ],
    );

    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        common::git_in(&repo, &["log", "-1", "--format=%an <%ae>"]),
        "Local Author <local@example.com>"
    );
    assert!(repo.join("rwv.toml").exists());
}

/// With no author anywhere, adopting refuses before it writes anything.
#[test]
fn adopting_a_repo_with_no_author_anywhere_refuses_before_writing_anything() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let repo = repo_to_adopt(&ws, "adoptee");
    let head = common::git_in(&repo, &["rev-parse", "HEAD"]);

    let out = init_with_no_ambient_identity(
        &ws,
        &tmp.path().join("home"),
        &[
            "init",
            "adoptee",
            "--history",
            "linear",
            "--adopt-project-repo",
        ],
    );

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no author is configured"), "{stderr}");
    assert!(!repo.join("rwv.toml").exists());
    assert_eq!(common::git_in(&repo, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        common::git_in(&repo, &["status", "--porcelain", "--untracked-files=all"]),
        ""
    );
}

const ADOPT: [&str; 5] = [
    "init",
    "adoptee",
    "--history",
    "linear",
    "--adopt-project-repo",
];
const LOCK_LINE: &str = "rwv.lock merge=rwv-lock\n";
const CODE_WORKSPACE: &str = "adoptee.code-workspace";

/// `path` as the commit, the index and the file have it.
fn in_each_place(repo: &Path, path: &str) -> [String; 3] {
    let recorded = |of: &str| common::git_in(repo, &["show", &format!("{of}:{path}")]) + "\n";
    let file = std::fs::read_to_string(repo.join(path)).unwrap();
    [recorded("HEAD"), recorded(""), file]
}

fn code_workspace(settings: &[&str]) -> String {
    let settings: Vec<String> = settings
        .iter()
        .map(|name| format!("    \"mine.{name}\": true"))
        .collect();
    format!(
        "{{\n  \"settings\": {{\n{}\n  }}\n}}\n",
        settings.join(",\n")
    )
}

/// Whether each text has rwv's part, and which of a person's settings.
fn read_code_workspace(text: &str) -> (bool, Vec<String>) {
    let read: serde_json::Value = serde_json::from_str(text).unwrap();
    let settings = read["settings"].as_object().unwrap().keys();
    let mine = settings.filter_map(|key| key.strip_prefix("mine."));
    (
        read.get("rwv.generated").is_some(),
        mine.map(str::to_owned).collect(),
    )
}

/// A person's lines stay in the place where they had them: what they had not
/// committed is in no commit of rwv's, and what they had staged stays staged.
#[test]
fn adopting_commits_rwvs_part_of_a_file_and_none_of_a_persons_uncommitted_lines() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let repo = repo_to_adopt(&ws, "adoptee");
    let has = |attributes: &str, settings: &[&str]| {
        std::fs::write(repo.join(".gitattributes"), attributes).unwrap();
        std::fs::write(repo.join(CODE_WORKSPACE), code_workspace(settings)).unwrap();
    };
    has("*.png binary\n", &["a"]);
    common::git_in(&repo, &["add", "-A"]);
    common::git_in(&repo, &["commit", "-q", "-m", "mine"]);
    has("*.png binary\n*.jpg binary\n", &["a", "b"]);
    common::git_in(&repo, &["add", "-A"]);
    has(
        "*.png binary\n*.jpg binary\n*.gif binary\n",
        &["a", "b", "c"],
    );

    let out = common::cli::succeed(&ADOPT, &ws);

    assert_eq!(
        in_each_place(&repo, ".gitattributes"),
        [
            format!("*.png binary\n{LOCK_LINE}"),
            format!("*.png binary\n*.jpg binary\n{LOCK_LINE}"),
            format!("*.png binary\n*.jpg binary\n*.gif binary\n{LOCK_LINE}"),
        ]
    );
    let settings = in_each_place(&repo, CODE_WORKSPACE).map(|text| read_code_workspace(&text));
    let mine = |names: &[&str]| (true, names.iter().map(|name| (*name).to_owned()).collect());
    assert_eq!(
        settings,
        [mine(&["a"]), mine(&["a", "b"]), mine(&["a", "b", "c"])]
    );
    let stderr = stderr_of(&out);
    assert!(
        stderr.contains("Made the repository at") && stderr.contains("project 'adoptee'"),
        "{stderr}"
    );
}

#[test]
fn adopting_leaves_a_persons_untracked_files_uncommitted_but_for_rwvs_part() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let repo = repo_to_adopt(&ws, "adoptee");
    std::fs::write(repo.join(".gitattributes"), "*.gif binary\n").unwrap();
    std::fs::write(repo.join(CODE_WORKSPACE), code_workspace(&["c"])).unwrap();
    std::fs::write(repo.join("notes.txt"), "mine\n").unwrap();

    common::cli::succeed(&ADOPT, &ws);

    let both = format!("*.gif binary\n{LOCK_LINE}");
    assert_eq!(
        in_each_place(&repo, ".gitattributes"),
        [LOCK_LINE.to_owned(), LOCK_LINE.to_owned(), both]
    );
    let [committed, staged, file] = in_each_place(&repo, CODE_WORKSPACE);
    assert!(!committed.contains("mine.c"), "{committed}");
    assert_eq!(staged, committed);
    assert_eq!(read_code_workspace(&file), (true, vec!["c".to_owned()]));
    assert_eq!(
        common::git_in(&repo, &["status", "--porcelain", "--", "notes.txt"]),
        "?? notes.txt"
    );
    assert_eq!(
        common::git_in(&repo, &["show", "--name-only", "--format=", "HEAD"]),
        format!(".gitattributes\n{CODE_WORKSPACE}\nrwv.lock\nrwv.toml")
    );
}

/// A lock that somebody changed and did not commit makes way for the first one
/// and is kept, and the line that says so brings it back.
#[test]
fn adopting_keeps_a_lock_that_no_commit_has_as_a_restore_point() {
    for is_tracked in [true, false] {
        let tmp = common::tempdir().unwrap();
        let ws = make_empty_workspace(tmp.path());
        let repo = repo_to_adopt(&ws, "adoptee");
        let mine = "mine, and no lock\n";
        if is_tracked {
            // raw lock bytes: what stands there is a person's, and need not read.
            std::fs::write(repo.join("rwv.lock"), "{}\n").unwrap();
            common::git_in(&repo, &["add", "rwv.lock"]);
            common::git_in(&repo, &["commit", "-q", "-m", "a lock"]);
        }
        // raw lock bytes: what stands there is a person's, and need not read.
        std::fs::write(repo.join("rwv.lock"), mine).unwrap();

        let stderr = stderr_of(&common::cli::succeed(&ADOPT, &ws));

        let file = std::fs::read_to_string(repo.join("rwv.lock")).unwrap();
        assert!(!file.contains("mine"), "{file}");
        let kept = common::git_in(
            &repo,
            &["for-each-ref", "--format=%(refname)", "refs/rwv/backup"],
        );
        assert_eq!(kept.lines().count(), 1, "{kept}\n{stderr}");
        assert!(stderr.contains("is kept as restore point"), "{stderr}");
        let kept = common::git_in(&repo, &["show", &format!("{kept}:rwv.lock")]);
        assert_eq!(kept, mine.trim());
    }
}

/// The line that the refusal prints makes the first commit of a repository that
/// has nothing to commit.
#[test]
fn an_empty_repository_is_adopted_after_the_commit_that_the_refusal_prints() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let repo = ws.join("projects/adoptee");
    std::fs::create_dir_all(&repo).unwrap();
    common::git_in(&repo, &["init", "-q", "-b", "main"]);

    let out = common::cli::run(&ADOPT, &ws);
    let stderr = common::cli::refused(&out, repoweave::refusal::RefusalKind::RepoWithoutCommits);
    assert_eq!(
        common::git_in(&repo, &["status", "--porcelain", "--untracked-files=all"]),
        ""
    );

    let advised = common::advised_command(&stderr, "git -C ");
    let made = common::run_advised(&advised, tmp.path());
    assert!(made.status.success(), "{}", common::cli::describe(&made));
    common::cli::succeed(&ADOPT, &ws);
    assert_eq!(commit_count(&repo), "2");
}

#[cfg(unix)]
#[test]
fn a_hook_that_refuses_the_adoption_leaves_the_repository_as_it_was() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let repo = repo_to_adopt(&ws, "adoptee");
    let refs = || common::git_in(&repo, &["for-each-ref"]);
    let config = || std::fs::read_to_string(repo.join(".git/config")).unwrap();
    let before = (refs(), config());
    let hooks = hooks_with(tmp.path(), "pre-commit", "echo not today >&2; exit 1");

    let out = rwv()
        .args(ADOPT)
        .current_dir(&ws)
        .envs(common::git_config_env(&[("core.hooksPath", &hooks)]))
        .output()
        .unwrap();

    let stderr = stderr_of(&out);
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("not today"), "{stderr}");
    assert_eq!((refs(), config()), before);
    assert_eq!(
        common::git_in(&repo, &["status", "--porcelain", "--untracked-files=all"]),
        ""
    );
    common::cli::succeed(&ADOPT, &ws);
}

#[test]
fn init_takes_no_adopt_flag() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());

    rwv()
        .args(["init", "--adopt", "--history", "linear", "foo"])
        .current_dir(&ws)
        .assert()
        .failure()
        .stderr(predicate::str::contains("`rwv clone <source>`"));
    assert!(!ws.join("projects/foo").exists());
}

// ============================================================================
// `rwv clone <source> --init-manifest`: a repository that holds no rwv.toml
// ============================================================================

/// A bare repo holding a README and no `rwv.toml`.
fn plain_repo(parent: &Path, name: &str) -> std::path::PathBuf {
    let bare = make_repo_with_commit(parent, name);
    let work = parent.join(format!("{name}-work"));
    common::git_in(&work, &["rm", "-q", "rwv.toml"]);
    common::git_in(&work, &["commit", "-qm", "drop the manifest"]);
    common::git_in(&work, &["push", "-q", "origin", "main"]);
    bare
}

/// The line the refusal prints between backticks that starts with `rwv clone`.
fn printed_clone_line(stderr: &str) -> Vec<String> {
    let line = stderr
        .split('`')
        .find(|piece| piece.starts_with("rwv clone ") && piece.contains("--init-manifest"))
        .unwrap_or_else(|| panic!("no printed `rwv clone ... --init-manifest` in:\n{stderr}"));
    line.replace("<linear|merge|ff-only>", "linear")
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

fn clone_refused(ws: &Path, source: &str) -> String {
    let out = rwv()
        .args(["clone", source])
        .current_dir(ws)
        .output()
        .unwrap();
    common::cli::refused(&out, repoweave::refusal::RefusalKind::NotAProject)
}

#[test]
fn clone_of_a_repo_with_no_manifest_refuses_leaves_nothing_and_its_printed_line_makes_it_a_project()
{
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let bare = plain_repo(tmp.path(), "plain");
    let source = common::file_url(&bare);

    let first = clone_refused(&ws, &source);
    let again = clone_refused(&ws, &source);

    assert_eq!(first, again, "a retry refuses the same way");
    assert!(
        !ws.join("projects/plain").exists(),
        "nothing was left on disk"
    );
    assert!(!ws.join(".rwv-active").exists());
    let line = printed_clone_line(&first);
    assert_eq!(
        line,
        [
            "rwv",
            "clone",
            source.as_str(),
            "--init-manifest",
            "--history",
            "linear"
        ]
    );

    rwv().args(&line[1..]).current_dir(&ws).assert().success();

    let project = ws.join("projects/plain");
    assert_eq!(commit_count(&project), "3");
    assert_eq!(
        common::git_in(&project, &["diff", "--name-only", "HEAD~1", "HEAD"]),
        ".gitattributes\nplain.code-workspace\nrwv.lock\nrwv.toml"
    );
    assert_eq!(
        common::git_in(&project, &["show", "HEAD:.gitattributes"]),
        "rwv.lock merge=rwv-lock"
    );
    let manifest: toml::Value = common::git_in(&project, &["show", "HEAD:rwv.toml"])
        .parse()
        .unwrap();
    assert_eq!(manifest["history"].as_str(), Some("linear"));
    assert_eq!(
        common::git_in(
            &project,
            &["status", "--porcelain", "--untracked-files=all"]
        ),
        ""
    );
    assert_eq!(
        std::fs::read_to_string(ws.join(".rwv-active"))
            .unwrap()
            .trim(),
        "plain"
    );
    let findings = common::doctor_findings(&ws);
    assert!(
        !findings.iter().any(|f| f.starts_with("managed-file")),
        "the clone ends with no drift: {findings:?}"
    );
}

/// A clone into a directory that is no weave yet, refused for want of a
/// manifest, leaves that directory as it found it, `projects/` included.
#[test]
fn a_refused_clone_into_an_empty_directory_leaves_it_empty() {
    let tmp = common::tempdir().unwrap();
    let without = common::file_url(plain_repo(tmp.path(), "plain"));
    let with = common::file_url(make_repo_with_commit(tmp.path(), "has-manifest"));
    for (dir, args) in [
        ("fresh", vec!["clone", without.as_str()]),
        (
            "fresh-init",
            vec![
                "clone",
                with.as_str(),
                "--init-manifest",
                "--history",
                "linear",
            ],
        ),
    ] {
        let ws = tmp.path().join(dir);
        std::fs::create_dir_all(&ws).unwrap();
        let out = rwv().args(&args).current_dir(&ws).output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("Nothing was left on disk"), "{stderr}");
        assert_eq!(tree(&ws), Vec::<std::path::PathBuf>::new(), "{stderr}");
    }
}

#[cfg(unix)]
#[test]
fn a_clone_whose_first_manifest_a_hook_refuses_leaves_nothing() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("fresh");
    std::fs::create_dir(&ws).unwrap();
    let source = common::file_url(plain_repo(tmp.path(), "plain"));
    let hooks = hooks_with(tmp.path(), "pre-commit", "echo not today >&2; exit 1");
    let line = ["clone", &source, "--init-manifest", "--history", "linear"];

    let out = rwv()
        .args(line)
        .current_dir(&ws)
        .envs(common::git_config_env(&[("core.hooksPath", &hooks)]))
        .output()
        .unwrap();

    let stderr = stderr_of(&out);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("not today"), "{stderr}");
    assert!(stderr.contains("nothing of it is left"), "{stderr}");
    assert_eq!(tree(&ws), Vec::<std::path::PathBuf>::new());
    common::cli::succeed(&line, &ws);
}

#[test]
fn clone_of_an_empty_repo_refuses_and_its_printed_line_makes_the_first_commit() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let bare = make_bare_repo(tmp.path(), "unborn");
    let source = common::file_url(&bare);

    let refused = clone_refused(&ws, &source);

    assert!(!ws.join("projects/unborn").exists());
    let line = printed_clone_line(&refused);
    rwv().args(&line[1..]).current_dir(&ws).assert().success();
    let project = ws.join("projects/unborn");
    assert_eq!(commit_count(&project), "1");
    assert_eq!(
        tree_at(&project, "HEAD"),
        [
            ".gitattributes",
            "rwv.lock",
            "rwv.toml",
            "unborn.code-workspace"
        ]
    );
}

/// A weave whose root sits inside a repository whose own config alone names
/// an author: that repository is not where the new one's commit is made.
fn weave_inside_a_repo_with_its_own_author(tmp: &Path) -> std::path::PathBuf {
    let outer = tmp.join("outer");
    std::fs::create_dir_all(&outer).unwrap();
    common::git_in(&outer, &["init", "-q", "-b", "main"]);
    common::git_in(&outer, &["config", "user.name", "Enclosing Author"]);
    common::git_in(&outer, &["config", "user.email", "enclosing@example.com"]);
    make_empty_workspace(&outer)
}

/// `rwv clone --init-manifest` judges the author as the new clone will
/// resolve it, and refuses before cloning where only an enclosing
/// repository's own config names one.
#[test]
fn init_manifest_refuses_before_cloning_when_only_an_enclosing_repo_names_an_author() {
    let tmp = common::tempdir().unwrap();
    let ws = weave_inside_a_repo_with_its_own_author(tmp.path());
    let bare = plain_repo(tmp.path(), "plain");
    let source = common::file_url(&bare);

    let out = init_with_no_ambient_identity(
        &ws,
        &tmp.path().join("home"),
        &["clone", &source, "--init-manifest", "--history", "linear"],
    );

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no author is configured"), "{stderr}");
    assert!(!ws.join("projects/plain").exists());
}

/// `rwv init` makes a new repository, so the same holds for it.
#[test]
fn init_refuses_before_writing_when_only_an_enclosing_repo_names_an_author() {
    let tmp = common::tempdir().unwrap();
    let ws = weave_inside_a_repo_with_its_own_author(tmp.path());

    let out = init_with_no_ambient_identity(
        &ws,
        &tmp.path().join("home"),
        &["init", "fresh", "--history", "linear"],
    );

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no author is configured"), "{stderr}");
    assert!(!ws.join("projects/fresh").exists());
}

#[test]
fn init_manifest_on_a_repo_that_has_a_manifest_is_inapplicable_and_leaves_nothing() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let bare = make_repo_with_commit(tmp.path(), "proper");
    let source = common::file_url(&bare);

    let out = rwv()
        .args(["clone", &source, "--init-manifest", "--history", "linear"])
        .current_dir(&ws)
        .output()
        .unwrap();

    let stderr = common::cli::refused(&out, repoweave::refusal::RefusalKind::InapplicableFlag);
    assert!(
        stderr.contains(&format!("Run `rwv clone {source}`.")),
        "{stderr}"
    );
    assert!(!ws.join("projects/proper").exists());
}

// ============================================================================
// Where init acts
// ============================================================================

fn stderr_of(out: &process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// `rwv init` from an empty directory under an ancestor that holds `projects/`
/// refuses, writes nothing in the ancestor or the directory, and each spelling
/// the refusal prints does what it says: `rwv init` from an empty directory
/// outside any weave starts a weave there, `rwv -C <ancestor> init` adds the
/// project to the ancestor. Catches init walking up to create in the ancestor,
/// and advice that refuses again.
#[test]
fn init_below_an_ancestor_weave_refuses_and_both_printed_spellings_work() {
    let tmp = common::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join("projects")).unwrap();
    let cwd = home.join("my-workspace");
    std::fs::create_dir_all(&cwd).unwrap();
    let before = tree(&home);

    let out = common::cli::run(&["init", "tooling", "--history", "linear"], &cwd);
    let stderr = common::cli::refused(&out, repoweave::refusal::RefusalKind::InitInsideWeave);
    assert_eq!(tree(&home), before, "the ancestor gained something");
    assert!(!home.join(".rwv-active").exists());

    let fresh = tmp.path().join("fresh");
    std::fs::create_dir_all(&fresh).unwrap();
    let new_weave = common::advised_command(&stderr, "rwv init tooling");
    let out = common::run_advised(&new_weave, &fresh);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(fresh.join("projects/tooling/rwv.toml").is_file());
    assert_eq!(tree(&home), before);

    let existing = common::advised_command(&stderr, "rwv -C");
    assert!(
        existing.contains(&repoweave::path_spelling::command_word(&home)),
        "{existing}"
    );
    let out = common::run_advised(&existing, &cwd);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(home.join("projects/tooling/rwv.toml").is_file());
    assert!(std::fs::read_dir(&cwd).unwrap().next().is_none());
}

/// `rwv init` from a subdirectory of a weave refuses rather than acting on the
/// enclosing root. Catches the walk-up that placed the project in the root.
#[test]
fn init_from_a_subdirectory_of_a_weave_refuses_and_writes_nothing() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let before = tree(&ws);

    let out = common::cli::run(
        &["init", "from-subdir", "--history", "linear"],
        &ws.join("github"),
    );
    common::cli::refused(&out, repoweave::refusal::RefusalKind::InitInsideWeave);
    assert_eq!(tree(&ws), before);
}

/// `rwv init` from an empty directory inside a workweave refuses before
/// writing, names the primary, and the line it prints for the primary adds the
/// project there. Catches a project written into the primary without a refusal.
#[test]
fn init_inside_a_workweave_refuses_and_the_primary_spelling_adds_the_project() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    common::cli::succeed(&["init", "demo", "--history", "linear"], &ws);
    std::fs::create_dir_all(tmp.path().join(".workweaves")).unwrap();
    common::cli::succeed(&["workweave", "create", "--project", "demo", "w"], &ws);
    let ww = tmp.path().join(".workweaves/demo--w");
    let scratch = ww.join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    let primary_before = tree(&ws);
    let workweave_before = tree(&ww);

    for dir in [&scratch, &ww] {
        let out = common::cli::run(&["init", "kitproj", "--history", "linear"], dir);
        let stderr = common::cli::refused(&out, repoweave::refusal::RefusalKind::InitInsideWeave);
        assert_eq!(tree(&ws), primary_before, "the primary gained something");
        assert_eq!(
            tree(&ww),
            workweave_before,
            "the workweave gained something"
        );
        assert!(stderr.contains("workweave"), "{stderr}");
        let advised = common::advised_command(&stderr, "rwv -C");
        assert!(
            advised.contains(&repoweave::path_spelling::command_word(&ws)),
            "{advised}"
        );
    }

    let out = common::cli::run(&["init", "kitproj", "--history", "linear"], &scratch);
    let stderr = stderr_of(&out);
    let advised = common::advised_command(&stderr, "rwv -C");
    let out = common::run_advised(&advised, &scratch);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(ws.join("projects/kitproj/rwv.toml").is_file());
}

/// `rwv init` and `rwv clone` run in the same kind of empty directory put the
/// project at `projects/<name>` under that directory. Catches the two
/// bootstrap verbs disagreeing about where the weave is.
#[test]
fn init_and_clone_agree_on_the_layout_in_an_empty_directory() {
    let tmp = common::tempdir().unwrap();
    let bare = make_repo_with_commit(tmp.path(), "cloned-proj");
    let a = tmp.path().join("a");
    let b = tmp.path().join("b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();

    common::cli::succeed(&["init", "cloned-proj", "--history", "linear"], &a);
    common::cli::succeed(&["clone", &common::file_url(&bare)], &b);

    for root in [&a, &b] {
        assert!(root.join("projects/cloned-proj/rwv.toml").is_file());
        assert!(root.join("projects").is_dir());
    }
}

/// `rwv -C <root> init` at a weave root adds a project, from any cwd. Catches
/// the refusal firing at the root itself.
#[test]
fn init_with_dash_c_at_a_weave_root_adds_a_project() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    let elsewhere = tmp.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();

    common::cli::succeed(
        &[
            "-C",
            ws.to_str().unwrap(),
            "init",
            "added",
            "--history",
            "linear",
        ],
        &elsewhere,
    );
    assert!(ws.join("projects/added/rwv.toml").is_file());
    assert!(std::fs::read_dir(&elsewhere).unwrap().next().is_none());
}

/// Every next step `rwv init` prints, filled in where it takes an operand and
/// run in the new weave, does what it names: the member is added and the
/// workweave created. Catches a printed step that fails as printed, or one
/// that names a verb that does not exist.
#[test]
fn every_next_step_init_prints_runs_and_has_its_effect() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let bare = make_repo_with_commit(tmp.path(), "lib");
    std::fs::create_dir_all(tmp.path().join(".workweaves")).unwrap();

    let out = common::cli::run(&["init", "app", "--history", "linear"], &ws);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let steps = next_steps(&out);
    assert_eq!(
        verbs_of(&steps),
        ["rwv member add", "rwv workweave create"],
        "{}",
        stderr_of(&out)
    );

    for step in &steps {
        let filled = step
            .replace("<url>", &common::file_url(&bare))
            .replace("<name>", "wk");
        let out = common::run_advised(&filled, &ws);
        assert!(
            out.status.success(),
            "{filled}\n{}",
            common::cli::describe(&out)
        );
    }
    let manifest = Manifest::from_path(&ws.join("projects/app/rwv.toml")).unwrap();
    assert!(!manifest.is_empty(), "member add registered nothing");
    assert!(tmp.path().join(".workweaves/app--wk").is_dir());
}

fn next_steps(out: &process::Output) -> Vec<String> {
    stderr_of(out)
        .lines()
        .skip_while(|l| !l.starts_with("Next steps"))
        .skip(1)
        .map(|l| l.trim().to_owned())
        .collect()
}

fn verbs_of(steps: &[String]) -> Vec<String> {
    steps
        .iter()
        .map(|s| s.split_whitespace().take(3).collect::<Vec<_>>().join(" "))
        .collect()
}

/// `--history` is required: left out, the parse fails before anything is
/// written, and the usage line names the three values. Catches an init that
/// creates a project with no `history`, which reaches its first landing that
/// does not fast-forward and stops there.
#[test]
fn init_without_history_is_refused_by_the_parser_naming_the_three_values() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    let out = common::cli::run(&["init", "app"], &ws);

    assert_eq!(
        out.status.code(),
        Some(2),
        "{}",
        common::cli::describe(&out)
    );
    assert!(
        stderr_of(&out).contains("--history <linear|merge|ff-only>"),
        "{}",
        stderr_of(&out)
    );
    assert_eq!(std::fs::read_dir(&ws).unwrap().count(), 0);
}

/// Each `--history` value is the top-level `history` of the first commit's
/// `rwv.toml`. Catches a value parsed and not written, or written and left
/// out of the commit.
#[test]
fn init_records_each_history_value_in_its_first_commit() {
    for value in ["linear", "merge", "ff-only"] {
        let tmp = common::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        common::cli::succeed(&["init", "app", "--history", value], &ws);

        let committed = common::git_in(ws.join("projects/app"), &["show", "HEAD:rwv.toml"]);
        let parsed: toml::Value = committed.parse().unwrap();
        assert_eq!(parsed["history"].as_str(), Some(value), "{committed}");
    }
}

/// Two workweaves land work on one member in turn, so the second landing is
/// not a fast-forward and needs the project's `history`. A project made by
/// `rwv init --history linear` lands it with no `branch set-history` step.
/// Catches an init whose recorded value does not reach the landing, which
/// then refuses `history unset`.
#[test]
fn a_project_init_made_lands_work_that_does_not_fast_forward() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let bare = make_repo_with_commit(tmp.path(), "lib");
    common::cli::succeed(&["init", "app", "--history", "linear"], &ws);
    common::cli::succeed(&["member", "add", &common::file_url(&bare)], &ws);
    let member = Manifest::from_path(&ws.join("projects/app/rwv.toml"))
        .unwrap()
        .iter_repo_paths()
        .next()
        .unwrap()
        .to_string();
    for seat in ["one", "two"] {
        common::cli::succeed(&["workweave", "create", seat], &ws);
    }
    let seat = |name: &str| tmp.path().join(format!(".workweaves/app--{name}"));
    for name in ["one", "two"] {
        let lib = seat(name).join(&member);
        std::fs::write(lib.join(format!("{name}.txt")), name).unwrap();
        common::git_in(&lib, &["add", "."]);
        common::git_in(&lib, &["commit", "-q", "-m", name]);
    }
    common::cli::succeed(&["land"], &seat("one"));

    let out = common::cli::run(&["land"], &seat("two"));

    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let landed = common::git_in(ws.join(&member), &["log", "--format=%s", "-3"]);
    assert!(landed.contains("one") && landed.contains("two"), "{landed}");
}

/// `--no-activate` creates the project and leaves the active one presented:
/// `.rwv-active` and the weave-root link stay with it. The first next step is
/// `rwv activate <name>`, which, run as printed, selects the new project.
/// Catches an init that switches the active project under whatever uses it,
/// and a printed step that does not select the new one.
#[test]
fn init_with_no_activate_leaves_the_active_project_and_prints_how_to_select_it() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    common::cli::succeed(&["init", "one", "--history", "linear"], &ws);
    let link = ws.join("one.code-workspace");
    let linked = std::fs::read_link(&link).unwrap();

    let out = common::cli::run(
        &["init", "two", "--history", "linear", "--no-activate"],
        &ws,
    );

    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(
        std::fs::read_to_string(ws.join(".rwv-active"))
            .unwrap()
            .trim(),
        "one"
    );
    assert_eq!(std::fs::read_link(&link).unwrap(), linked);
    assert!(!ws.join("two.code-workspace").exists());
    assert!(!common::git_in(ws.join("projects/two"), &["rev-parse", "HEAD"]).is_empty());

    let steps = next_steps(&out);
    assert_eq!(steps.first().map(String::as_str), Some("rwv activate two"));
    let ran = common::run_advised(&steps[0], &ws);
    assert!(ran.status.success(), "{}", common::cli::describe(&ran));
    assert_eq!(
        std::fs::read_to_string(ws.join(".rwv-active"))
            .unwrap()
            .trim(),
        "two"
    );
}

/// `rwv clone <source> <dir>` makes the weave in `<dir>`, as `git clone` does,
/// creating it; one holding anything is refused, naming it, and a weave is
/// pointed at `-C`; a clone refused for want of a manifest leaves no `<dir>`.
#[test]
fn clone_into_a_named_directory_makes_the_weave_there() {
    let tmp = common::tempdir().unwrap();
    let parent = tmp.path().join("parent");
    std::fs::create_dir_all(&parent).unwrap();
    let source = common::file_url(make_repo_with_commit(tmp.path(), "proj"));

    rwv()
        .args(["clone", &source, "made"])
        .current_dir(&parent)
        .assert()
        .success();
    assert!(parent.join("made/projects/proj/rwv.toml").is_file());
    assert_eq!(
        std::fs::read_to_string(parent.join("made/.rwv-active"))
            .unwrap()
            .trim(),
        "proj"
    );

    let occupied = parent.join("occupied");
    std::fs::create_dir_all(&occupied).unwrap();
    std::fs::write(occupied.join("f"), "x\n").unwrap();
    let out = rwv()
        .args(["clone", &source, "occupied"])
        .current_dir(&parent)
        .output()
        .unwrap();
    let stderr = common::cli::refused(&out, repoweave::refusal::RefusalKind::OccupiedBootstrapDir);
    assert!(stderr.contains("occupied is not empty"), "{stderr}");
    assert!(!occupied.join("projects").exists());

    let out = rwv()
        .args(["clone", &source, "made"])
        .current_dir(&parent)
        .output()
        .unwrap();
    let stderr = common::cli::refused(&out, repoweave::refusal::RefusalKind::OccupiedBootstrapDir);
    assert!(stderr.contains("rwv -C "), "{stderr}");

    let without = common::file_url(plain_repo(tmp.path(), "plain"));
    let out = rwv()
        .args(["clone", &without, "fresh"])
        .current_dir(&parent)
        .output()
        .unwrap();
    common::cli::refused(&out, repoweave::refusal::RefusalKind::NotAProject);
    assert!(!parent.join("fresh").exists());
}

#[test]
fn an_init_leaves_the_state_of_its_weave_as_made_in_place_and_nothing_reads_it_as_moved() {
    let tmp = common::tempdir().unwrap();
    let ws = make_empty_workspace(tmp.path());
    common::cli::succeed(&["init", "app", "--history", "linear"], &ws);

    let state = std::fs::read_to_string(ws.join("projects/app/.git/rwv-workspace-state")).unwrap();
    let written: serde_json::Value = serde_json::from_str(&state).unwrap();
    let root = repoweave::path_spelling::resolve(&ws).unwrap();
    assert_eq!(
        written["root"],
        serde_json::json!(root),
        "the state names its weave: {state}"
    );

    let app = repoweave::manifest::ProjectName::new("app").unwrap();
    let changed = repoweave::alignment::record(&repoweave::views::Views::new(), &ws, &app).unwrap();
    assert!(
        !changed,
        "a record made in place differs from the one init left"
    );

    for line in [&["status"][..], &["branch", "list"][..]] {
        let out = common::cli::succeed(line, &ws);
        let said = common::cli::describe(&out).to_lowercase();
        for word in ["moved", "drift"] {
            assert!(
                !said.contains(word),
                "`rwv {}` says {word}: {said}",
                line.join(" ")
            );
        }
    }
}
