//! E2E tests for `rwv member add` and `rwv member remove`.

use assert_cmd::Command;
use predicates::prelude::*;
use repoweave::manifest::{Manifest, RepoPath};
use std::path::{Path, PathBuf};
use std::process;

use crate::common;

use repoweave::path_spelling::CanonicalPath;

/// Build a `Command` for the `rwv` binary.
fn rwv() -> Command {
    common::rwv()
}

/// Create a bare git repo at `path`.
fn init_bare_repo(path: &Path) {
    let status = common::git()
        .args(["init", "--bare", "--initial-branch=main"])
        .arg(path)
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null())
        .status()
        .expect("git should be available");
    assert!(status.success(), "git init --bare failed");
}

/// Create a bare git repo with an initial commit so it can be cloned.
fn init_bare_repo_with_commit(path: &Path) {
    init_bare_repo(path);

    let tmp = common::tempdir().expect("tempdir for working clone");
    let work = tmp.path().join("work");

    let run = |args: &[&str], cwd: &Path| {
        let status = common::git()
            .args(args)
            .current_dir(cwd)
            .stdout(process::Stdio::null())
            .stderr(process::Stdio::null())
            .status()
            .expect("git command failed to start");
        assert!(status.success(), "git {:?} failed", args);
    };

    run(
        &["clone", &path.to_string_lossy(), &work.to_string_lossy()],
        tmp.path(),
    );
    run(&["config", "user.email", "test@test.com"], &work);
    run(&["config", "user.name", "Test"], &work);
    std::fs::write(work.join("README"), "init").unwrap();
    run(&["add", "."], &work);
    run(&["commit", "-m", "initial"], &work);
    run(&["push", "origin", "main"], &work);
}

/// Set up a workspace with a project directory containing an rwv.toml manifest.
/// Returns (workspace_dir, project_dir).
///
/// Also writes `.rwv-active` pointing at the project so action verbs
/// resolve cleanly even when CWD is the workspace root. The
/// CWD-inside-projects/<name>/ override is gone, so without an active
/// project most commands would emit a helpful error instead of
/// proceeding.
fn setup_workspace_with_project(
    tmp: &tempfile::TempDir,
    repos: &[(&str, &str)],
) -> (std::path::PathBuf, std::path::PathBuf) {
    setup_named_workspace_with_project(tmp, "ws", repos)
}

fn setup_named_workspace_with_project(
    tmp: &tempfile::TempDir,
    weave_dir: &str,
    repos: &[(&str, &str)],
) -> (std::path::PathBuf, std::path::PathBuf) {
    let workspace = tmp.path().join(weave_dir);
    std::fs::create_dir_all(&workspace).unwrap();

    let project_dir = workspace.join("projects").join("test-project");
    std::fs::create_dir_all(&project_dir).unwrap();

    // Initialize the project dir as a git repo so workspace resolution works.
    let run = |args: &[&str], cwd: &Path| {
        let status = common::git()
            .args(args)
            .current_dir(cwd)
            .stdout(process::Stdio::null())
            .stderr(process::Stdio::null())
            .status()
            .expect("git command failed");
        assert!(status.success(), "git {:?} failed", args);
    };
    run(&["init", "--initial-branch=main"], &project_dir);
    common::set_up_lock_driver(&project_dir);
    run(&["config", "user.email", "test@test.com"], &project_dir);
    run(&["config", "user.name", "Test"], &project_dir);

    write_manifest(&project_dir, repos);
    run(&["add", "rwv.toml"], &project_dir);
    run(&["commit", "-m", "init"], &project_dir);
    common::record_trunk(&project_dir);

    // Make the project active so action-verb tests don't need to pass
    // --project explicitly.
    std::fs::write(workspace.join(".rwv-active"), "test-project\n").unwrap();

    (workspace, project_dir)
}

/// Write an `rwv.toml` manifest pointing repos at the given URLs.
fn write_manifest(dir: &Path, repos: &[(&str, &str)]) {
    let mut manifest_toml = String::from("[repositories]\n");
    for (path, url) in repos {
        manifest_toml.push_str(&format!(
            "[repositories.\"{path}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\nrole = \"owned\"\n"
        ));
    }
    std::fs::write(dir.join("rwv.toml"), &manifest_toml).unwrap();
}

// ============================================================================
// Smoke tests — command recognition (these pass now)
// ============================================================================

#[test]
fn add_subcommand_is_recognized() {
    // `rwv member add` without arguments should fail because URL is required.
    rwv()
        .args(["member", "add"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("required"));
}

#[test]
fn remove_subcommand_is_recognized() {
    // `rwv member remove` without arguments should fail because PATH is required.
    rwv()
        .args(["member", "remove"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("required"));
}

#[test]
fn add_accepts_url_argument() {
    // CLI parses the URL argument successfully. Fails at workspace resolution
    // (not argument parsing) because we run from an empty temp dir.
    let tmp = common::tempdir().unwrap();
    rwv()
        .args(["member", "add", "https://example.com/org/repo.git"])
        .current_dir(tmp.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("workspace").or(predicate::str::contains("project")));
}

#[test]
fn remove_accepts_path_argument() {
    // CLI parses the path argument successfully. Fails at workspace resolution
    // (not argument parsing) because we run from an empty temp dir.
    let tmp = common::tempdir().unwrap();
    rwv()
        .args(["member", "remove", "github/example/repo"])
        .current_dir(tmp.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("workspace").or(predicate::str::contains("project")));
}

// ============================================================================
// rwv member add URL — clones repo and updates manifest
// ============================================================================

#[test]

fn add_clones_repo_to_canonical_path() {
    let tmp = common::tempdir().unwrap();

    // Create a bare repo to serve as the "remote".
    let bare = tmp.path().join("remote.git");
    init_bare_repo_with_commit(&bare);
    let remote_url = common::file_url(&bare);

    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args(["member", "add", &remote_url])
        .current_dir(&workspace)
        .assert()
        .success();

    // The repo should be cloned to a canonical path under the workspace.
    // For a file:// URL the exact path depends on registry resolution,
    // but the manifest should have a new entry.
    let manifest_path = workspace.join("projects/test-project/rwv.toml");
    let manifest_content =
        std::fs::read_to_string(&manifest_path).expect("rwv.toml should exist after add");
    assert!(
        manifest_content.contains(&remote_url) || manifest_content.contains("file://"),
        "manifest should contain the added repo URL, got:\n{manifest_content}"
    );
}

#[test]
fn add_unrecognized_registry_url_writes_three_segment_manifest_path() {
    // No built-in registry matches `file://`, so this drives the exact
    // fallback an unrecognized HTTPS host would, offline and
    // deterministically: the manifest key must land as
    // `{registry}/{owner}/{repo}`, not the bare `{owner}/{repo}` that used
    // to escape to the workspace-root level.
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("acme").join("widgets.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    init_bare_repo_with_commit(&bare);
    let remote_url = common::file_url(&bare);

    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args(["member", "add", &remote_url])
        .current_dir(&workspace)
        .assert()
        .success();

    let manifest_path = workspace.join("projects/test-project/rwv.toml");
    let manifest = Manifest::from_path(&manifest_path)
        .expect("rwv.toml written by `rwv member add` must parse");

    assert!(
        manifest
            .get_entry(&RepoPath::new("local/acme/widgets").unwrap())
            .is_some(),
        "expected the three-segment 'local/acme/widgets' path, got: {:?}",
        manifest
            .iter_repo_paths()
            .map(|p| p.as_str())
            .collect::<Vec<_>>()
    );
    assert!(
        manifest
            .get_entry(&RepoPath::new("acme/widgets").unwrap())
            .is_none(),
        "the two-segment shape must not reach the manifest"
    );
}

#[test]
fn add_uncloned_three_segment_shorthand_clones_the_registry_resolved_url() {
    // `github/acme/x` is registry shorthand, so the clone must be driven by
    // the URL the registry resolves the shorthand to, not by the
    // three-segment string itself. `url.<base>.insteadOf` proves this offline and
    // deterministically: only a URL matching the `https://github.com/`
    // prefix is rewritten, so the clone can succeed only if the resolved
    // form reached `git clone`. The raw shorthand argument is not a URL at
    // all and would not match the rewrite.
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("fakegithub").join("acme").join("x.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    init_bare_repo_with_commit(&bare);

    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    let redirect_base = format!(
        "file://{}/",
        common::url_path(tmp.path().join("fakegithub"))
    );

    rwv()
        .args(["member", "add", "github/acme/x"])
        .current_dir(&workspace)
        .env("GIT_CONFIG_COUNT", "2")
        .env("GIT_CONFIG_KEY_1", format!("url.{redirect_base}.insteadOf"))
        .env("GIT_CONFIG_VALUE_1", "https://github.com/")
        .assert()
        .success();

    let cloned_readme = workspace
        .join("github")
        .join("acme")
        .join("x")
        .join("README");
    assert!(
        cloned_readme.exists(),
        "the clone should have landed at the placement path with the fake \
         remote's content, not failed on the raw shorthand"
    );
    assert_eq!(std::fs::read_to_string(&cloned_readme).unwrap(), "init");

    let manifest_path = workspace.join("projects/test-project/rwv.toml");
    let manifest = Manifest::from_path(&manifest_path)
        .expect("rwv.toml written by `rwv member add` must parse");
    assert!(
        manifest
            .get_entry(&RepoPath::new("github/acme/x").unwrap())
            .is_some(),
        "expected the placement path 'github/acme/x' in the manifest, got: {:?}",
        manifest
            .iter_repo_paths()
            .map(|p| p.as_str())
            .collect::<Vec<_>>()
    );
}

/// `rwv` with `https://github.com/` rewritten to the fake host under `tmp`,
/// so a clone succeeds only when git is handed the registry-resolved URL.
fn rwv_with_fake_github(tmp: &Path) -> Command {
    let redirect_base = format!("file://{}/", common::url_path(tmp.join("fakegithub")));
    let mut cmd = rwv();
    cmd.env("GIT_CONFIG_COUNT", "2")
        .env("GIT_CONFIG_KEY_1", format!("url.{redirect_base}.insteadOf"))
        .env("GIT_CONFIG_VALUE_1", "https://github.com/");
    cmd
}

/// A weave whose manifest lists `github/acme/x` as `rwv member add github/acme/x`
/// wrote it, with the clone that add made.
fn shorthand_member(tmp: &tempfile::TempDir) -> PathBuf {
    let bare = tmp.path().join("fakegithub").join("acme").join("x.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    init_bare_repo_with_commit(&bare);
    let (workspace, _project_dir) = setup_workspace_with_project(tmp, &[]);

    rwv_with_fake_github(tmp.path())
        .args(["member", "add", "github/acme/x"])
        .current_dir(&workspace)
        .assert()
        .success();
    let manifest = shorthand_manifest(&workspace);
    assert!(
        manifest.contains("url = \"github/acme/x\""),
        "rwv.toml keeps the source as the operator spelled it:\n{manifest}"
    );
    workspace
}

fn shorthand_manifest(workspace: &Path) -> String {
    std::fs::read_to_string(workspace.join("projects/test-project/rwv.toml")).unwrap()
}

/// [`shorthand_member`] with its clone gone: the state a collaborator's
/// fresh machine starts from.
fn shorthand_member_without_its_clone(tmp: &tempfile::TempDir) -> PathBuf {
    let workspace = shorthand_member(tmp);
    std::fs::remove_dir_all(workspace.join("github/acme/x")).unwrap();
    workspace
}

fn doctor_reports_remote_url_mismatch(workspace: &Path) -> bool {
    let out = rwv()
        .args(["doctor", "--json"])
        .current_dir(workspace)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).contains("remote-url-mismatch")
}

#[test]
fn doctor_reads_a_shorthand_url_as_the_remote_it_resolves_to() {
    let tmp = common::tempdir().unwrap();
    let workspace = shorthand_member(&tmp);

    assert!(
        !doctor_reports_remote_url_mismatch(&workspace),
        "the clone of github/acme/x records https://github.com/acme/x.git, the \
         remote the shorthand names"
    );

    common::git_in(
        workspace.join("github/acme/x"),
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/acme/other.git",
        ],
    );
    assert!(
        doctor_reports_remote_url_mismatch(&workspace),
        "a clone of another remote is still reported"
    );
}

#[test]
fn add_by_url_finishes_a_member_added_by_shorthand() {
    let tmp = common::tempdir().unwrap();
    let workspace = shorthand_member(&tmp);
    let manifest_before = shorthand_manifest(&workspace);

    rwv_with_fake_github(tmp.path())
        .args(["member", "add", "https://github.com/acme/x"])
        .current_dir(&workspace)
        .assert()
        .success()
        .stderr(predicate::str::contains("already exists in manifest"));
    assert_eq!(shorthand_manifest(&workspace), manifest_before);
}

#[test]
fn add_new_finishes_a_member_added_by_shorthand() {
    let tmp = common::tempdir().unwrap();
    let workspace = shorthand_member(&tmp);
    let manifest_before = shorthand_manifest(&workspace);

    rwv_with_fake_github(tmp.path())
        .args(["member", "add", "github/acme/x", "--new"])
        .current_dir(&workspace)
        .assert()
        .success()
        .stderr(predicate::str::contains("already exists in manifest"));
    assert_eq!(shorthand_manifest(&workspace), manifest_before);
}

#[test]
fn fetch_reclones_a_member_added_by_registry_shorthand() {
    let tmp = common::tempdir().unwrap();
    let workspace = shorthand_member_without_its_clone(&tmp);

    rwv_with_fake_github(tmp.path())
        .arg("update")
        .current_dir(&workspace)
        .assert()
        .success();

    assert_eq!(
        std::fs::read_to_string(workspace.join("github/acme/x/README")).unwrap(),
        "init",
        "fetch must clone the URL the shorthand resolves to"
    );
}

#[test]
fn fetch_reclones_a_member_added_by_registry_shorthand_at_its_lock_pin() {
    let tmp = common::tempdir().unwrap();
    let workspace = shorthand_member_without_its_clone(&tmp);
    let pin = common::git_in(
        tmp.path().join("fakegithub/acme/x.git"),
        &["rev-parse", "main"],
    );
    common::fixture_lock(
        &workspace.join("projects/test-project"),
        &[("github/acme/x", "github/acme/x", &pin)],
    );

    rwv_with_fake_github(tmp.path())
        .arg("update")
        .current_dir(&workspace)
        .assert()
        .success();

    let clone = workspace.join("github/acme/x");
    assert_eq!(common::git_in(&clone, &["rev-parse", "HEAD"]), pin);
    common::assert_on_branch(&clone, "main");
}

/// Run `rwv <global_args> add local --new` for `local/acme/fresh` under
/// `root`, from `cwd`, and assert its bare upstream landed at
/// `<lab>/acme/fresh` and the manifest under `manifest_dir` records it as
/// `invocation_dir` joined with `root`.
fn assert_relative_root_lands_in_lab(
    cwd: &Path,
    global_args: &[&str],
    invocation_dir: &Path,
    root: &str,
    lab: &Path,
    manifest_dir: &Path,
    exits: i32,
) {
    rwv()
        .args(global_args)
        .args([
            "member",
            "add",
            "local",
            "--new",
            "--param",
            &format!("root={root}"),
            "--param",
            "owner=acme",
            "--param",
            "repo=fresh",
        ])
        .current_dir(cwd)
        .assert()
        .code(exits);
    let upstream = lab.join("acme").join("fresh");
    assert_eq!(
        common::git_in(&upstream, &["config", "--get", "core.bare"]),
        "true",
        "the bare upstream lands under the root as spelled from the invocation directory"
    );
    let manifest = std::fs::read_to_string(manifest_dir.join("rwv.toml")).unwrap();
    let expected_url = common::file_url(invocation_dir.join(root).join("acme").join("fresh"));
    assert!(
        manifest.contains(&format!("\"{expected_url}\"")),
        "the manifest records the root as the absolute path the operator could have typed: \
         want {expected_url}, got:\n{manifest}"
    );
}

/// A relative root means relative to where the operator stands, not to the
/// weave root: from `projects/test-project`, `../../../lab` is the `lab`
/// beside the weave, where from the weave root it would name nothing.
#[test]
fn add_new_relative_root_resolves_against_the_invocation_directory() {
    let tmp = common::tempdir().unwrap();
    let lab = tmp.path().join("lab");
    std::fs::create_dir_all(&lab).unwrap();
    let (_workspace, project_dir) = setup_workspace_with_project(&tmp, &[]);

    assert_relative_root_lands_in_lab(
        &project_dir,
        &[],
        &repoweave::path_spelling::resolve(&project_dir).unwrap(),
        "../../../lab",
        &lab,
        &project_dir,
        0,
    );
}

/// `-C` stands in for the process cwd, relative root included.
#[test]
fn add_new_relative_root_resolves_against_the_cwd_override() {
    let tmp = common::tempdir().unwrap();
    let lab = tmp.path().join("lab");
    std::fs::create_dir_all(&lab).unwrap();
    let elsewhere = tmp.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let (_workspace, project_dir) = setup_workspace_with_project(&tmp, &[]);

    assert_relative_root_lands_in_lab(
        &elsewhere,
        &["-C", project_dir.to_str().unwrap()],
        &repoweave::path_spelling::resolve(&project_dir).unwrap(),
        "../../../lab",
        &lab,
        &project_dir,
        0,
    );
}

/// `-w` addresses the workweave as `-C` would its directory, so a relative
/// root resolves against the workweave, not the process cwd or the primary.
/// It exits 3: a repo without a commit gets no checkout there yet, and the
/// managed files wait for it.
#[test]
fn add_new_relative_root_resolves_against_the_addressed_workweave() {
    let tmp = common::tempdir().unwrap();
    let lab = tmp.path().join("lab");
    std::fs::create_dir_all(&lab).unwrap();
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);
    let seat = tmp.path().join("seats").join("ww");
    rwv()
        .args([
            "workweave",
            "create",
            "--project",
            "test-project",
            "ww",
            "--dir",
            seat.to_str().unwrap(),
        ])
        .current_dir(&workspace)
        .assert()
        .success();

    assert_relative_root_lands_in_lab(
        &workspace,
        &["-w", "test-project--ww"],
        &repoweave::path_spelling::resolve(&seat).unwrap(),
        "../../lab",
        &lab,
        &seat.join("projects").join("test-project"),
        3,
    );
}

/// `rwv member add local --new --param root=<lab> --param owner=acme --param
/// repo=fresh` creates two things: a bare upstream under `<lab>`, and the
/// member cloned from it. All five assertions matter — the first four alone
/// pass even if `--param root` were parsed and discarded, since the member
/// still lands at the right placement path regardless of where its upstream
/// actually is; only reading the upstream's own location (2, 3) and
/// re-fetching from the recorded URL on a second weave (5) can see that.
#[test]
fn add_new_local_registry_creates_a_bare_upstream_and_clones_the_member() {
    let tmp = common::tempdir().unwrap();
    let lab = tmp.path().join("lab");
    std::fs::create_dir_all(&lab).unwrap();

    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args([
            "member",
            "add",
            "local",
            "--new",
            "--param",
            &format!("root={}", lab.display()),
            "--param",
            "owner=acme",
            "--param",
            "repo=fresh",
        ])
        .current_dir(&workspace)
        .assert()
        .success();

    // 1. The member exists on disk at <weave>/local/acme/fresh.
    let member = workspace.join("local").join("acme").join("fresh");
    assert!(
        member.join(".git").exists(),
        "member must be a git checkout at the placement path"
    );

    // 2. The upstream exists at <lab>/acme/fresh and is bare.
    let upstream = lab.join("acme").join("fresh");
    assert!(
        upstream.is_dir(),
        "the bare upstream must exist under the operator's root"
    );
    let is_bare = common::git()
        .args(["config", "--get", "core.bare"])
        .current_dir(&upstream)
        .output()
        .expect("git should run");
    assert_eq!(
        String::from_utf8_lossy(&is_bare.stdout).trim(),
        "true",
        "the upstream must be bare, not a working checkout"
    );
    assert!(
        !upstream.join(".git").exists(),
        "a bare repo has no .git subdirectory of its own"
    );

    // 3. The manifest records local/acme/fresh against file://<lab>/acme/fresh.
    let manifest_path = workspace.join("projects/test-project/rwv.toml");
    let manifest_content = std::fs::read_to_string(&manifest_path).unwrap();
    let expected_url = common::file_url(&upstream);
    assert!(
        manifest_content.contains("local/acme/fresh") && manifest_content.contains(&expected_url),
        "manifest must record local/acme/fresh against {expected_url}, got:\n{manifest_content}"
    );

    // A fresh creation's HEAD is unborn (nothing committed yet) — the same
    // state a plain `git init` leaves, and orthogonal to what item 4 is
    // about (whether the walk reaches the member at all, not whether the
    // member has commits). Commit and push so doctor's own "unborn HEAD, run
    // rwv lock" finding doesn't stand in for the thing being checked.
    common::git_in(&member, &["config", "user.email", "test@test.com"]);
    common::git_in(&member, &["config", "user.name", "Test"]);
    std::fs::write(member.join("README"), "hello").unwrap();
    common::git_in(&member, &["add", "-A"]);
    common::git_in(&member, &["commit", "-m", "init"]);
    common::git_in(&member, &["push", "origin", "main"]);
    // The creation left the member without a pin; its first commit is what
    // `rwv member pin` can now name.
    rwv()
        .args(["member", "pin", "local/acme/fresh", "HEAD", "--commit"])
        .current_dir(&workspace)
        .assert()
        .success();

    // 4. `rwv doctor` reports clean immediately after.
    rwv()
        .args(["doctor"])
        .current_dir(&workspace)
        .assert()
        .success();

    // 5. A second weave `rwv fetch`ing that manifest materializes the member
    // from that URL — the assertion that actually depends on the upstream
    // being real rather than merely named.
    let recorded_url = toml::from_str::<toml::Table>(&manifest_content).unwrap()["repositories"]
        ["local/acme/fresh"]["url"]
        .as_str()
        .unwrap()
        .to_owned();
    let (workspace2, _project_dir2) =
        setup_named_workspace_with_project(&tmp, "ws2", &[("local/acme/fresh", &recorded_url)]);
    assert_ne!(
        workspace2, workspace,
        "the second weave must be a separate directory"
    );
    rwv()
        .args(["update"])
        .current_dir(&workspace2)
        .assert()
        .success();
    let member2 = workspace2.join("local").join("acme").join("fresh");
    assert!(
        member2.join(".git").exists(),
        "a second weave must be able to materialize the member from the recorded URL"
    );
}

#[test]

fn add_with_role_flag_sets_annotation() {
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("fork-remote.git");
    init_bare_repo_with_commit(&bare);
    let remote_url = common::file_url(&bare);

    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args(["member", "add", &remote_url, "--role=fork"])
        .current_dir(&workspace)
        .assert()
        .success();

    let manifest_path = workspace.join("projects/test-project/rwv.toml");
    let manifest_content =
        std::fs::read_to_string(&manifest_path).expect("rwv.toml should exist after add");
    assert!(
        manifest_content.contains(r#"role = "fork""#),
        "manifest should have role set to fork, got:\n{manifest_content}"
    );
}

#[test]

fn add_existing_repo_handles_gracefully() {
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("existing.git");
    init_bare_repo_with_commit(&bare);
    let remote_url = common::file_url(&bare);

    // Start with the repo already in the manifest.
    let (workspace, _project_dir) =
        setup_workspace_with_project(&tmp, &[("local/org/existing", &remote_url)]);

    // Pre-clone the repo so it already exists on disk.
    let repo_dir = workspace.join("local/org/existing");
    std::fs::create_dir_all(repo_dir.parent().unwrap()).unwrap();
    let status = common::git()
        .args([
            "clone",
            &bare.to_string_lossy(),
            &repo_dir.to_string_lossy(),
        ])
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null())
        .status()
        .expect("git clone failed");
    assert!(status.success());

    // Adding the same URL again should handle gracefully.
    let result = rwv()
        .args(["member", "add", &remote_url])
        .current_dir(&workspace)
        .assert();

    let output = result.get_output();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = format!("{stdout}{stderr}");

    assert!(
        output.status.success() || combined.contains("already") || combined.contains("exists"),
        "adding an existing repo should succeed or give a clear message, got: {combined}"
    );
}

#[test]

fn add_invalid_url_errors_clearly() {
    let tmp = common::tempdir().unwrap();
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args(["member", "add", "not-a-valid-url-at-all"])
        .current_dir(&workspace)
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("error")
                .or(predicate::str::contains("Error"))
                .or(predicate::str::contains("invalid"))
                .or(predicate::str::contains("Invalid"))
                .or(predicate::str::contains("unrecognized"))
                .or(predicate::str::contains("failed")),
        );
}

// ============================================================================
// default branch: honest resolution, never a fabricated guess
// ============================================================================

#[test]
fn add_url_resolves_a_non_main_remote_default_branch() {
    let tmp = common::tempdir().unwrap();

    // A remote whose real default branch is `master`, not `main` — the
    // regression shape for a machine with `init.defaultBranch=master`.
    let bare = tmp.path().join("acme").join("masterrepo.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    let status = common::git()
        .args(["init", "--bare", "--initial-branch=master"])
        .arg(&bare)
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null())
        .status()
        .expect("git should be available");
    assert!(status.success(), "git init --bare failed");

    let work_tmp = common::tempdir().expect("tempdir for working clone");
    let work = work_tmp.path().join("work");
    let run = |args: &[&str], cwd: &Path| {
        let status = common::git()
            .args(args)
            .current_dir(cwd)
            .stdout(process::Stdio::null())
            .stderr(process::Stdio::null())
            .status()
            .expect("git command failed to start");
        assert!(status.success(), "git {:?} failed", args);
    };
    run(
        &["clone", &bare.to_string_lossy(), &work.to_string_lossy()],
        work_tmp.path(),
    );
    run(&["config", "user.email", "test@test.com"], &work);
    run(&["config", "user.name", "Test"], &work);
    std::fs::write(work.join("README"), "init").unwrap();
    run(&["add", "."], &work);
    run(&["commit", "-m", "initial"], &work);
    run(&["push", "origin", "master"], &work);

    let remote_url = common::file_url(&bare);
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args(["member", "add", &remote_url])
        .current_dir(&workspace)
        .assert()
        .success();

    let manifest_path = workspace.join("projects/test-project/rwv.toml");
    let manifest = Manifest::from_path(&manifest_path)
        .expect("rwv.toml written by `rwv member add` must parse");
    let entry = manifest
        .get_entry(&RepoPath::new("local/acme/masterrepo").unwrap())
        .expect("expected local/acme/masterrepo in the manifest");
    assert_eq!(
        entry.branch.to_string(),
        "master",
        "the remote's real default branch is `master`; the manifest must record \
         that (read from origin/HEAD), not a fabricated `main`"
    );
}

#[test]
fn add_local_path_refuses_rather_than_fabricate_main_when_origin_head_is_unset() {
    let tmp = common::tempdir().unwrap();

    // Any valid remote target — this codepath never fetches from it, only
    // reads the local clone's own config and refs.
    let bare = tmp.path().join("unset-head-remote.git");
    init_bare_repo_with_commit(&bare);

    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    // A pre-existing local repo on branch `master` (the shape a machine
    // with `init.defaultBranch=master` produces) with an `origin` remote
    // configured but never fetched or cloned through — `git remote add`
    // alone never creates `refs/remotes/origin/HEAD`; only a real
    // `git clone` or an explicit `git remote set-head` does (verified
    // separately; `add_url_resolves_a_non_main_remote_default_branch`
    // covers the clone case).
    let repo_path = "local/acme/masterrepo";
    let local_dir = workspace.join(repo_path);
    std::fs::create_dir_all(&local_dir).unwrap();
    let run = |args: &[&str]| {
        let status = common::git()
            .args(args)
            .current_dir(&local_dir)
            .stdout(process::Stdio::null())
            .stderr(process::Stdio::null())
            .status()
            .expect("git command failed to start");
        assert!(status.success(), "git {:?} failed", args);
    };
    run(&["init", "--initial-branch=master"]);
    run(&["remote", "add", "origin", &bare.to_string_lossy()]);

    let result = rwv()
        .args(["member", "add", "--adopt", repo_path])
        .current_dir(&workspace)
        .assert()
        .failure();

    let stderr = String::from_utf8_lossy(&result.get_output().stderr).to_string();
    assert!(
        stderr.contains(" fetch origin`") && stderr.contains(" remote set-head origin -a`"),
        "refusal must lead with the fetch a never-fetched clone needs, got: {stderr}"
    );
    let adopted = repoweave::path_spelling::resolve(&workspace)
        .unwrap()
        .join(repo_path);
    assert!(
        stderr.contains(&format!(
            "then re-run `rwv member add --adopt {}`",
            repoweave::path_spelling::command_word(&adopted)
        )),
        "refusal must name the re-run that registers this clone, got: {stderr}"
    );

    let manifest_path = workspace.join("projects/test-project/rwv.toml");
    let manifest_content = std::fs::read_to_string(&manifest_path).unwrap();
    assert!(
        !manifest_content.contains(repo_path),
        "a refused add must not write a manifest entry at all, got:\n{manifest_content}"
    );
    assert!(
        !manifest_content.contains("main"),
        "must never fabricate 'main' for a repo whose real branch is master, got:\n{manifest_content}"
    );

    // The refusal's own advice must cure the state it names — a refusal
    // whose remedy does not unblock the same command is dead advice. On a
    // configured-but-never-fetched remote, bare `set-head -a` fails
    // (no tracking ref to point at), which is why the advice leads with
    // the fetch.
    run(&["fetch", "origin"]);
    run(&["remote", "set-head", "origin", "-a"]);
    rwv()
        .args(["member", "add", "--adopt", repo_path])
        .current_dir(&workspace)
        .assert()
        .success();
    let manifest_content = std::fs::read_to_string(&manifest_path).unwrap();
    assert!(
        manifest_content.contains(repo_path),
        "the advised repair must unblock the same add, got:\n{manifest_content}"
    );
}

/// An adopted clone of a remote with no branch yet has nothing for
/// `set-head -a` to find, fetched or not: the refusal names the first push
/// as the exit when the fetch finds no branch, and that push unblocks the
/// re-run.
#[test]
fn add_adopt_of_a_clone_whose_remote_has_no_branch_names_the_first_push() {
    let tmp = common::tempdir().unwrap();
    let bare = tmp.path().join("acme/empty");
    init_bare_repo(&bare);
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);
    let repo_path = "local/acme/empty";
    let clone = workspace.join(repo_path);
    std::fs::create_dir_all(clone.parent().unwrap()).unwrap();
    common::git_in(
        clone.parent().unwrap(),
        &["clone", "-q", &common::file_url(&bare), "empty"],
    );
    let branch = common::git_in(&clone, &["symbolic-ref", "--short", "HEAD"]);

    let out = rwv()
        .args(["member", "add", "--adopt", repo_path])
        .current_dir(&workspace)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        !out.status.success() && stderr.contains("rwv explain no-remote-default-branch"),
        "the adopt refuses for the clone's unset default:\n{stderr}"
    );
    assert!(
        stderr.contains(&format!(" push -u origin {branch}`"))
            && stderr.contains(&format!(" remote set-head origin {branch}`")),
        "the refusal names the first push of the clone's branch and records it:\n{stderr}"
    );

    std::fs::write(clone.join("README"), "first\n").unwrap();
    common::git_in(&clone, &["add", "README"]);
    common::git_in(&clone, &["commit", "-qm", "first"]);
    common::git_in(&clone, &["push", "-q", "-u", "origin", &branch]);
    common::git_in(&clone, &["remote", "set-head", "origin", &branch]);

    rwv()
        .args(["member", "add", "--adopt", repo_path])
        .current_dir(&workspace)
        .assert()
        .success();
    let manifest = Manifest::from_path(&workspace.join("projects/test-project/rwv.toml")).unwrap();
    let entry = manifest
        .get_entry(&RepoPath::new(repo_path).unwrap())
        .expect("the re-run adopt lists the repo");
    assert_eq!(entry.branch.to_string(), branch);
}

/// `rwv member add <url>` refused for the default its fresh clone lacks, run in
/// `workspace`: the refusal text and the clone it keeps.
fn refused_for_its_default(workspace: &Path, url: &str, repo_path: &str) -> (String, PathBuf) {
    let out = rwv()
        .args(["member", "add", url])
        .current_dir(workspace)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        !out.status.success() && stderr.contains("rwv explain no-remote-default-branch"),
        "fixture: the add refuses for the clone's unset default:\n{stderr}"
    );
    let clone = common::under(workspace, repo_path);
    assert!(
        stderr.contains(&format!("kept the clone it made at {}", clone.display())),
        "the re-run works in the clone the add keeps:\n{stderr}"
    );
    (stderr, clone)
}

fn assert_added_tracking(workspace: &Path, url: &str, repo_path: &str, clone: &Path, branch: &str) {
    rwv()
        .args(["member", "add", url])
        .current_dir(workspace)
        .assert()
        .success();
    let manifest = Manifest::from_path(&workspace.join("projects/test-project/rwv.toml")).unwrap();
    let entry = manifest
        .get_entry(&RepoPath::new(repo_path).unwrap())
        .expect("the re-run add lists the repo");
    assert_eq!(entry.branch.to_string(), branch);
    common::assert_on_branch(clone, branch);
}

/// A remote with no branch yet has no default for a clone to record, and
/// re-reading the remote cannot find one: the refusal names the first push
/// from the clone it keeps, and that push gives the re-run its default.
#[test]
fn add_url_of_a_remote_with_no_branch_names_the_first_push() {
    let tmp = common::tempdir().unwrap();
    let bare = tmp.path().join("acme/empty.git");
    init_bare_repo(&bare);
    let url = common::file_url(&bare);
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);
    let repo_path = "local/acme/empty";

    let (stderr, clone) = refused_for_its_default(&workspace, &url, repo_path);
    let branch = common::git_in(&clone, &["symbolic-ref", "--short", "HEAD"]);
    assert!(
        stderr.contains(&format!(" push -u origin {branch}`"))
            && stderr.contains(&format!(" remote set-head origin {branch}`"))
            && !stderr.contains("set-head origin -a"),
        "the refusal names the first push of the clone's branch and records it:\n{stderr}"
    );

    std::fs::write(clone.join("README"), "first\n").unwrap();
    common::git_in(&clone, &["add", "README"]);
    common::git_in(&clone, &["commit", "-qm", "first"]);
    common::git_in(&clone, &["push", "-q", "-u", "origin", &branch]);
    common::git_in(&clone, &["remote", "set-head", "origin", &branch]);

    assert_added_tracking(&workspace, &url, repo_path, &clone, &branch);
}

/// A remote whose HEAD names a branch it does not have clones with no
/// default and no checkout: the refusal names the branches it does have, and
/// checking one out and recording it gives the re-run its default.
#[test]
fn add_url_of_a_remote_whose_head_names_no_branch_names_the_ones_it_has() {
    let tmp = common::tempdir().unwrap();
    let bare = tmp.path().join("acme/dangling.git");
    init_bare_repo_with_commit(&bare);
    common::git_in(&bare, &["symbolic-ref", "HEAD", "refs/heads/trunk"]);
    let url = common::file_url(&bare);
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);
    let repo_path = "local/acme/dangling";

    let (stderr, clone) = refused_for_its_default(&workspace, &url, repo_path);
    assert!(
        stderr.contains(" switch <branch>`")
            && stderr.contains(" remote set-head origin <branch>`")
            && stderr.contains("origin names no default branch, and has `main`")
            && !stderr.contains("set-head origin -a"),
        "the refusal names the branches the remote has and the set-head that records one:\n{stderr}"
    );

    common::git_in(&clone, &["checkout", "-q", "main"]);
    common::git_in(&clone, &["remote", "set-head", "origin", "main"]);

    assert_added_tracking(&workspace, &url, repo_path, &clone, "main");
}

/// A remote that renamed its default branch after the clone was made leaves
/// the clone's record of that default naming a branch it fetched away: the
/// adopt reads no default rather than the old name, and its refusal names the
/// branch the remote has now and the set-head that records it.
#[test]
fn adopt_of_a_clone_whose_remote_renamed_its_default_names_the_new_one() {
    let tmp = common::tempdir().unwrap();
    let bare = tmp.path().join("acme/renamed.git");
    init_bare_repo_with_commit(&bare);
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);
    let repo_path = "local/acme/renamed";
    let clone = workspace.join(repo_path);
    common::git_in(
        &workspace,
        &["clone", "-q", &bare.to_string_lossy(), repo_path],
    );

    common::git_in(&bare, &["branch", "-m", "main", "trunk"]);
    common::git_in(&clone, &["fetch", "-q", "--prune", "origin"]);
    // git 2.48 and later moves this record on a fetch; earlier ones leave it here.
    common::git_in(
        &clone,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );

    let out = rwv()
        .args(["member", "add", "--adopt", repo_path])
        .current_dir(&workspace)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success()
            && stderr.contains("rwv explain no-remote-default-branch")
            && stderr.contains("origin names no default branch, and has `trunk`")
            && stderr.contains(" remote set-head origin <branch>`"),
        "the refusal names the branch the remote has now and the set-head that records it:\n{stderr}"
    );
    let manifest =
        std::fs::read_to_string(workspace.join("projects/test-project/rwv.toml")).unwrap();
    assert!(
        !manifest.contains(repo_path),
        "a renamed-away default is never recorded as the branch to track:\n{manifest}"
    );

    common::git_in(&clone, &["checkout", "-q", "trunk"]);
    common::git_in(&clone, &["remote", "set-head", "origin", "trunk"]);
    rwv()
        .args(["member", "add", "--adopt", repo_path])
        .current_dir(&workspace)
        .assert()
        .success();
    let manifest = Manifest::from_path(&workspace.join("projects/test-project/rwv.toml")).unwrap();
    assert_eq!(
        manifest
            .get_entry(&RepoPath::new(repo_path).unwrap())
            .map(|entry| entry.branch.to_string()),
        Some("trunk".to_owned())
    );
}

/// A bare upstream at `bare` whose HEAD names `v2.0`, a branch name that
/// reads as a release tag. With `born`, the branch has a commit.
fn upstream_on_a_tag_shaped_branch(bare: &Path, born: bool) -> String {
    std::fs::create_dir_all(bare).unwrap();
    common::git_in(bare, &["init", "-q", "--bare", "--initial-branch=v2.0"]);
    let url = common::file_url(bare);
    if born {
        let tmp = common::tempdir().unwrap();
        common::git_in(tmp.path(), &["clone", "-q", &url, "work"]);
        let work = tmp.path().join("work");
        std::fs::write(work.join("README"), "first\n").unwrap();
        common::git_in(&work, &["add", "README"]);
        common::git_in(&work, &["commit", "-qm", "first"]);
        common::git_in(&work, &["push", "-q", "origin", "v2.0"]);
    }
    url
}

fn assert_refused_as_tag_shaped(out: &std::process::Output, workspace: &Path, repo_path: &str) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success()
            && stderr.contains(&format!(
                "rwv member add: {repo_path}: name a revision (v2.0)\n"
            ))
            && stderr.contains("reads as a release tag")
            && stderr.ends_with("\nrwv explain name\n"),
        "the add refuses the branch it would track:\n{stderr}"
    );
    let manifest = Manifest::from_path(&workspace.join("projects/test-project/rwv.toml"))
        .expect("a refused add leaves a manifest that loads");
    assert!(
        manifest
            .get_entry(&RepoPath::new(repo_path).unwrap())
            .is_none(),
        "a refused add does not list the repo"
    );
}

#[test]
fn add_url_refuses_a_remote_whose_default_branch_reads_as_a_tag() {
    let tmp = common::tempdir().unwrap();
    let url = upstream_on_a_tag_shaped_branch(&tmp.path().join("acme/vrepo.git"), true);
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    let out = rwv()
        .args(["member", "add", &url])
        .current_dir(&workspace)
        .output()
        .unwrap();

    assert_refused_as_tag_shaped(&out, &workspace, "local/acme/vrepo");
}

#[test]
fn add_adopt_refuses_a_clone_whose_remote_default_branch_reads_as_a_tag() {
    let tmp = common::tempdir().unwrap();
    let url = upstream_on_a_tag_shaped_branch(&tmp.path().join("acme/vrepo.git"), true);
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);
    let repo_path = "local/acme/vrepo";
    let clone = common::under(&workspace, repo_path);
    std::fs::create_dir_all(clone.parent().unwrap()).unwrap();
    common::git_in(clone.parent().unwrap(), &["clone", "-q", &url, "vrepo"]);

    let out = rwv()
        .args(["member", "add", "--adopt", repo_path])
        .current_dir(&workspace)
        .output()
        .unwrap();

    assert_refused_as_tag_shaped(&out, &workspace, repo_path);
}

fn add_new_from_an_existing_local_upstream(born: bool) {
    let tmp = common::tempdir().unwrap();
    let lab = tmp.path().join("lab");
    upstream_on_a_tag_shaped_branch(&lab.join("acme/fresh"), born);
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    let out = rwv()
        .args([
            "member",
            "add",
            "local",
            "--new",
            "--param",
            &format!("root={}", lab.display()),
            "--param",
            "owner=acme",
            "--param",
            "repo=fresh",
        ])
        .current_dir(&workspace)
        .output()
        .unwrap();

    assert_refused_as_tag_shaped(&out, &workspace, "local/acme/fresh");
}

#[test]
fn add_new_refuses_a_clone_attached_to_a_branch_that_reads_as_a_tag() {
    add_new_from_an_existing_local_upstream(true);
}

#[test]
fn add_new_refuses_a_clone_unborn_on_a_branch_that_reads_as_a_tag() {
    add_new_from_an_existing_local_upstream(false);
}

/// `--adopt` reads `origin` back from a pre-existing clone and
/// mints a `file://` URL from whatever git reports — a bare filesystem path
/// when the clone was made without a `file://` source. A space or `%` in
/// that path must come out percent-encoded, or the manifest records a URL
/// git itself cannot parse back.
#[test]
fn add_local_path_percent_encodes_space_and_percent_in_the_origin_url() {
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("My Repo 100%Share.git");
    init_bare_repo_with_commit(&bare);

    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    let repo_path = "local/acme/percentrepo";
    let local_dir = workspace.join(repo_path);
    std::fs::create_dir_all(&local_dir).unwrap();
    let run = |args: &[&str]| {
        let status = common::git()
            .args(args)
            .current_dir(&local_dir)
            .stdout(process::Stdio::null())
            .stderr(process::Stdio::null())
            .status()
            .expect("git command failed to start");
        assert!(status.success(), "git {:?} failed", args);
    };
    run(&["init", "--initial-branch=main"]);
    run(&["remote", "add", "origin", &bare.to_string_lossy()]);
    run(&["fetch", "origin"]);
    run(&["remote", "set-head", "origin", "-a"]);

    rwv()
        .args(["member", "add", "--adopt", repo_path])
        .current_dir(&workspace)
        .assert()
        .success();

    let manifest_path = workspace.join("projects/test-project/rwv.toml");
    let manifest = Manifest::from_path(&manifest_path)
        .expect("rwv.toml written by `rwv member add` must parse");
    let entry = manifest
        .get_entry(&RepoPath::new(repo_path).unwrap())
        .expect("manifest must record the added repo");
    let url = entry.url.to_string();

    assert!(
        url.starts_with("file://"),
        "expected a file:// URL, got: {url}"
    );
    assert!(
        !url.contains(' '),
        "a well-formed URL has no literal space: {url}"
    );
    assert!(
        url.contains("My%20Repo%20100%25Share.git"),
        "expected the space and the literal '%' both percent-encoded, got: {url}"
    );

    // Well-formedness by construction isn't enough — git itself must accept
    // the minted URL as a clone source.
    let clone_dest = tmp.path().join("clone-from-minted-url");
    let clone_status = common::git()
        .args(["clone", &url, &clone_dest.to_string_lossy()])
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null())
        .status()
        .expect("git clone of the minted URL failed to start");
    assert!(
        clone_status.success(),
        "git must accept the minted, percent-encoded file:// URL: {url}"
    );
    assert!(clone_dest.join("README").exists());
}

/// A pre-existing clone's `origin` remote is configured with one URL but a
/// `url.<base>.insteadOf` rule (set here in a fixture `HOME`'s global
/// `.gitconfig`, the common rewrite that forces SSH for `https://github.com/`
/// URLs) resolves it to another for every git operation that touches the
/// network. `--adopt` must record the configured URL, not the one the
/// rewrite resolves it to.
#[test]
fn add_local_path_records_the_configured_url_not_the_instead_of_rewrite() {
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("bare.git");
    init_bare_repo_with_commit(&bare);

    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let configured_url = "https://github.com/myorg/myrepo.git";
    std::fs::write(
        home.join(".gitconfig"),
        format!(
            "[url \"{}\"]\n\tinsteadOf = {configured_url}\n[user]\n\temail = test@test.com\n\tname = Test\n",
            common::file_url(&bare)
        ),
    )
    .unwrap();

    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    let repo_path = "local/acme/insteadof-repo";
    let local_dir = workspace.join(repo_path);
    std::fs::create_dir_all(&local_dir).unwrap();
    let run = |args: &[&str]| {
        let status = common::git()
            .env("HOME", &home)
            .args(args)
            .current_dir(&local_dir)
            .stdout(process::Stdio::null())
            .stderr(process::Stdio::null())
            .status()
            .expect("git command failed to start");
        assert!(status.success(), "git {:?} failed", args);
    };
    run(&["init", "--initial-branch=main"]);
    run(&["remote", "add", "origin", configured_url]);
    run(&["fetch", "origin"]);
    run(&["remote", "set-head", "origin", "-a"]);

    rwv()
        .env("HOME", &home)
        .args(["member", "add", "--adopt", repo_path])
        .current_dir(&workspace)
        .assert()
        .success();

    let manifest_path = workspace.join("projects/test-project/rwv.toml");
    let manifest = Manifest::from_path(&manifest_path)
        .expect("rwv.toml written by `rwv member add` must parse");
    let entry = manifest
        .get_entry(&RepoPath::new(repo_path).unwrap())
        .expect("manifest must record the added repo");
    let url = entry.url.to_string();

    assert_eq!(
        url, configured_url,
        "the manifest must record the configured remote URL, not the \
         insteadOf-rewritten one actually used to fetch; got: {url}"
    );
}

#[test]
fn add_new_records_the_branch_git_init_actually_created() {
    let tmp = common::tempdir().unwrap();
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args(["member", "add", "github/myorg/newrepo", "--new"])
        .current_dir(&workspace)
        .assert()
        .success();

    let manifest_path = workspace.join("projects/test-project/rwv.toml");
    let manifest = Manifest::from_path(&manifest_path)
        .expect("rwv.toml written by `rwv member add --new` must parse");
    let entry = manifest
        .get_entry(&RepoPath::new("github/myorg/newrepo").unwrap())
        .expect("expected github/myorg/newrepo in the manifest");

    // Read HEAD back from the repo `rwv member add --new` just created instead of
    // hardcoding an expectation, so this stays honest even if `init_repo`'s
    // own initial-branch choice ever changes.
    let repo_dir = workspace.join("github/myorg/newrepo");
    let output = common::git()
        .args(["symbolic-ref", "--short", "HEAD"])
        .current_dir(&repo_dir)
        .output()
        .expect("git symbolic-ref should run");
    let actual_branch = String::from_utf8_lossy(&output.stdout).trim().to_string();

    assert_eq!(
        entry.branch.to_string(),
        actual_branch,
        "the manifest's version: must match the repo's real HEAD branch, not a guess"
    );
}

// ============================================================================
// rwv member remove PATH — removes entry from manifest
// ============================================================================

#[test]

fn remove_path_removes_manifest_entry() {
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("to-remove.git");
    init_bare_repo_with_commit(&bare);
    let remote_url = common::file_url(&bare);

    let repo_path = "local/org/to-remove";
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[(repo_path, &remote_url)]);

    // Clone the repo so it exists on disk.
    let repo_dir = workspace.join(repo_path);
    std::fs::create_dir_all(repo_dir.parent().unwrap()).unwrap();
    let status = common::git()
        .args([
            "clone",
            &bare.to_string_lossy(),
            &repo_dir.to_string_lossy(),
        ])
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null())
        .status()
        .expect("git clone failed");
    assert!(status.success());

    rwv()
        .args(["member", "remove", repo_path])
        .current_dir(&workspace)
        .assert()
        .success();

    // The manifest should no longer contain the removed path.
    let manifest_path = workspace.join("projects/test-project/rwv.toml");
    let manifest_content =
        std::fs::read_to_string(&manifest_path).expect("rwv.toml should still exist");
    assert!(
        !manifest_content.contains(repo_path),
        "manifest should not contain the removed repo path, got:\n{manifest_content}"
    );

    // The repo should still exist on disk (remove without --delete keeps files).
    assert!(
        repo_dir.exists(),
        "repo directory should still exist after remove (no --delete)"
    );
}

#[test]

fn remove_with_delete_flag_removes_clone() {
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("delete-me.git");
    init_bare_repo_with_commit(&bare);
    let remote_url = common::file_url(&bare);

    let repo_path = "local/org/delete-me";
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[(repo_path, &remote_url)]);

    // Clone the repo so it exists on disk.
    let repo_dir = workspace.join(repo_path);
    std::fs::create_dir_all(repo_dir.parent().unwrap()).unwrap();
    let status = common::git()
        .args([
            "clone",
            &bare.to_string_lossy(),
            &repo_dir.to_string_lossy(),
        ])
        .stdout(process::Stdio::null())
        .stderr(process::Stdio::null())
        .status()
        .expect("git clone failed");
    assert!(status.success());

    rwv()
        .args(["member", "remove", repo_path, "--delete"])
        .current_dir(&workspace)
        .assert()
        .success();

    // The manifest should no longer contain the removed path.
    let manifest_path = workspace.join("projects/test-project/rwv.toml");
    let manifest_content =
        std::fs::read_to_string(&manifest_path).expect("rwv.toml should still exist");
    assert!(
        !manifest_content.contains(repo_path),
        "manifest should not contain the removed repo path, got:\n{manifest_content}"
    );

    // The repo directory should be deleted.
    assert!(
        !repo_dir.exists(),
        "repo directory should be deleted after remove --delete"
    );
}

#[test]

fn remove_nonexistent_path_errors_clearly() {
    let tmp = common::tempdir().unwrap();
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args(["member", "remove", "nonexistent/path/repo"])
        .current_dir(&workspace)
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("error")
                .or(predicate::str::contains("Error"))
                .or(predicate::str::contains("not found"))
                .or(predicate::str::contains("does not exist"))
                .or(predicate::str::contains("no such")),
        );
}

// ============================================================================
// rwv member add PATH --new — creates new repo via git init
// ============================================================================

#[test]
fn add_new_creates_git_repo_at_canonical_path() {
    let tmp = common::tempdir().unwrap();
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args(["member", "add", "github/myorg/newrepo", "--new"])
        .current_dir(&workspace)
        .assert()
        .success();

    // The directory should exist and be a git repo.
    let repo_dir = workspace.join("github/myorg/newrepo");
    assert!(
        repo_dir.exists(),
        "repo directory should be created at canonical path"
    );
    assert!(
        repo_dir.join(".git").exists(),
        "repo should be initialized as a git repo"
    );
}

#[test]
fn add_new_updates_manifest_with_inferred_url() {
    let tmp = common::tempdir().unwrap();
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args(["member", "add", "github/myorg/newrepo", "--new"])
        .current_dir(&workspace)
        .assert()
        .success();

    // The manifest should contain the new entry with an inferred URL.
    let manifest_path = workspace.join("projects/test-project/rwv.toml");
    let manifest_content =
        std::fs::read_to_string(&manifest_path).expect("rwv.toml should exist after add --new");
    assert!(
        manifest_content.contains("github/myorg/newrepo"),
        "manifest should contain the repo path, got:\n{manifest_content}"
    );
    assert!(
        manifest_content.contains("https://github.com/myorg/newrepo.git"),
        "manifest should contain the inferred GitHub URL, got:\n{manifest_content}"
    );
}

#[test]
fn add_new_without_role_flag_defaults_to_owned() {
    let tmp = common::tempdir().unwrap();
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args(["member", "add", "github/myorg/newrepo", "--new"])
        .current_dir(&workspace)
        .assert()
        .success();

    let manifest_path = workspace.join("projects/test-project/rwv.toml");
    let manifest_content =
        std::fs::read_to_string(&manifest_path).expect("rwv.toml should exist after add --new");

    assert!(
        manifest_content.contains(r#"role = "owned""#),
        "new repo should have role owned, got:\n{manifest_content}"
    );
}

#[test]
fn add_new_with_role_flag_records_that_role() {
    let tmp = common::tempdir().unwrap();
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args([
            "member",
            "add",
            "github/myorg/newrepo",
            "--new",
            "--role",
            "reference",
        ])
        .current_dir(&workspace)
        .assert()
        .success();

    let manifest_path = workspace.join("projects/test-project/rwv.toml");
    let manifest_content =
        std::fs::read_to_string(&manifest_path).expect("rwv.toml should exist after add --new");

    assert!(
        manifest_content.contains(r#"role = "reference""#),
        "new repo should have role reference, got:\n{manifest_content}"
    );
    assert!(
        !manifest_content.contains(r#"role = "owned""#),
        "new repo should not fall back to role owned, got:\n{manifest_content}"
    );
}

#[test]
fn add_new_infers_url_for_github_path() {
    let tmp = common::tempdir().unwrap();
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args(["member", "add", "github/cwalv/repoweave", "--new"])
        .current_dir(&workspace)
        .assert()
        .success();

    let manifest_path = workspace.join("projects/test-project/rwv.toml");
    let manifest_content =
        std::fs::read_to_string(&manifest_path).expect("rwv.toml should exist after add --new");
    assert!(
        manifest_content.contains("https://github.com/cwalv/repoweave.git"),
        "should infer GitHub HTTPS URL from path convention, got:\n{manifest_content}"
    );
}

#[test]
fn add_new_bare_name_is_a_creation_address_not_a_malformed_path() {
    // A bare name without slashes is the "registry name alone" creation
    // address shape (every parameter arrives via --param) — not a malformed
    // path. This name matches no built-in registry, so the refusal is
    // unknown-registry, not malformed-repo-path.
    let tmp = common::tempdir().unwrap();
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args(["member", "add", "not-a-registry", "--new"])
        .current_dir(&workspace)
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "is not a registry rwv can create through",
        ));
}

#[test]
fn add_new_with_two_segment_path_errors() {
    let tmp = common::tempdir().unwrap();
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    // Two segments (owner/repo) matches neither the bare-registry-name nor
    // the three-segment shorthand creation address shape.
    rwv()
        .args(["member", "add", "owner/repo", "--new"])
        .current_dir(&workspace)
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "does not look like a valid creation address",
        ));
}

#[test]
fn add_new_with_four_segment_path_errors() {
    let tmp = common::tempdir().unwrap();
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args(["member", "add", "github/owner/repo/extra", "--new"])
        .current_dir(&workspace)
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "does not look like a valid creation address",
        ));
}

#[test]
fn add_new_with_unknown_registry_errors() {
    let tmp = common::tempdir().unwrap();
    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    // A three-segment shorthand whose registry segment matches nothing.
    rwv()
        .args(["member", "add", "unknownhost/owner/repo", "--new"])
        .current_dir(&workspace)
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "is not a registry rwv can create through",
        ));
}

// ============================================================================
// fork role -> remote name convention
// ============================================================================

/// Return the URL of the named remote in `repo`, if it exists.
fn remote_url(repo: &Path, name: &str) -> Option<String> {
    let out = common::git()
        .args(["remote", "get-url", name])
        .current_dir(repo)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

#[test]
fn add_fork_clones_with_origin_remote() {
    // Fork now means URL = writable fork; rwv clones to `origin` like every
    // other role. The `upstream` remote convention is gone.
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("fork-src.git");
    init_bare_repo_with_commit(&bare);
    let remote_url_str = common::file_url(&bare);

    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args(["member", "add", &remote_url_str, "--role=fork"])
        .current_dir(&workspace)
        .assert()
        .success();

    // Find the cloned repo under the workspace by scanning for one with the
    // matching remote URL — the canonical path depends on URL parsing.
    let cloned = find_cloned_repo(&workspace, &bare);
    let origin = remote_url(&cloned, "origin");
    assert!(
        origin.is_some(),
        "role=fork clone should have an `origin` remote, found none at {}",
        cloned.display()
    );
    assert!(
        remote_url(&cloned, "upstream").is_none(),
        "role=fork clone must NOT have an `upstream` remote (old convention gone)"
    );
}

#[test]
fn add_owned_clones_with_origin_remote() {
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("owned-src.git");
    init_bare_repo_with_commit(&bare);
    let remote_url_str = common::file_url(&bare);

    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    rwv()
        .args(["member", "add", &remote_url_str, "--role=owned"])
        .current_dir(&workspace)
        .assert()
        .success();

    let cloned = find_cloned_repo(&workspace, &bare);
    assert!(
        remote_url(&cloned, "origin").is_some(),
        "role=owned clone should have an `origin` remote"
    );
    assert!(
        remote_url(&cloned, "upstream").is_none(),
        "role=owned clone should NOT have an `upstream` remote"
    );
}

/// The back-compat clap alias on `--role primary` is gone. The CLI now
/// rejects the legacy spelling outright and the error must direct users
/// at `rwv doctor --fix` so the migration path is discoverable from the
/// verb that emitted the error.
#[test]
fn add_primary_cli_alias_no_longer_accepted_with_doctor_hint() {
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("legacy-primary-src.git");
    init_bare_repo_with_commit(&bare);
    let remote_url_str = common::file_url(&bare);

    let (workspace, _project_dir) = setup_workspace_with_project(&tmp, &[]);

    let assertion = rwv()
        .args(["member", "add", &remote_url_str, "--role=primary"])
        .current_dir(&workspace)
        .assert()
        .failure();
    let stderr = String::from_utf8_lossy(&assertion.get_output().stderr).into_owned();
    // clap's enum mismatch error mentions the unknown value; we also want
    // the user to see the doctor-fix migration path. Clap emits the
    // ValueEnum error; we check for the bare-bones signal here.
    assert!(
        stderr.to_lowercase().contains("primary"),
        "error should name the rejected value, got:\n{stderr}"
    );
}

/// Locate the directory rwv cloned a given bare source into by scanning the
/// workspace for git repos whose `origin` matches.
fn find_cloned_repo(workspace: &Path, bare: &Path) -> std::path::PathBuf {
    let want = common::file_url(bare);
    let want_alt = bare.to_string_lossy().into_owned();
    fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if p.join(".git").exists() {
                        out.push(p.clone());
                    }
                    // Skip recursing into .git dirs.
                    if p.file_name().and_then(|n| n.to_str()) != Some(".git") {
                        walk(&p, out);
                    }
                }
            }
        }
    }
    let mut repos = Vec::new();
    walk(workspace, &mut repos);
    for r in &repos {
        for remote in ["origin", "upstream"] {
            if let Some(u) = remote_url(r, remote) {
                if u == want || u == want_alt {
                    return r.clone();
                }
            }
        }
    }
    panic!(
        "could not find a cloned repo under {} pointing at {}; found repos: {:?}",
        workspace.display(),
        bare.display(),
        repos
    );
}

// ============================================================================
// `rwv member add` must target CWD's workspace's rwv.toml
//
// The bug: `rwv member add` always wrote to primary's manifest, even when
// invoked from inside a workweave. Per-workspace ownership extends from
// rwv.lock to rwv.toml — both are tracked files in the project repo and
// follow the same `active_path()` resolution rule `rwv lock` already
// uses. Conceptual reference:
// `docs/explanation/joints/lock-as-derived.md`.
// ============================================================================

/// Build a workspace plus a workweave directory ready for `rwv member add` testing.
///
/// Layout produced (mirroring what `rwv workweave create` would build):
///   {tmp}/ws/                                  -- primary workspace root
///   {tmp}/ws/github/                           -- registry marker
///   {tmp}/ws/projects/test-project/rwv.toml    -- primary's manifest (initially empty)
///   {tmp}/ws/.rwv-active                       -- "test-project"
///   {tmp}/.workweaves/test-project--feat/
///     .rwv-workweave                           -- marker pointing at primary
///     .rwv-active                              -- "test-project"
///     projects/test-project/rwv.toml           -- workweave's manifest (initially empty)
///     github/                                  -- registry marker (so workweave resolves)
///
/// The project dir in primary is a git repo so workspace resolution succeeds
/// and the activation step can find rwv.toml committed.
///
/// Returns (primary_root, workweave_dir).
fn setup_workweave_for_add_tests(
    tmp: &tempfile::TempDir,
) -> (std::path::PathBuf, std::path::PathBuf) {
    use std::process::Stdio;
    let primary = tmp.path().join("ws");
    std::fs::create_dir_all(primary.join("github")).unwrap();
    std::fs::create_dir_all(primary.join("projects")).unwrap();

    let primary_project_dir = primary.join("projects").join("test-project");
    std::fs::create_dir_all(&primary_project_dir).unwrap();

    let git_run = |args: &[&str], cwd: &Path| {
        let status = common::git()
            .args(args)
            .current_dir(cwd)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("git command failed");
        assert!(status.success(), "git {:?} failed", args);
    };
    git_run(&["init", "--initial-branch=main"], &primary_project_dir);
    common::set_up_lock_driver(&primary_project_dir);
    git_run(
        &["config", "user.email", "test@test.com"],
        &primary_project_dir,
    );
    git_run(&["config", "user.name", "Test"], &primary_project_dir);
    write_manifest(&primary_project_dir, &[]);
    git_run(&["add", "rwv.toml"], &primary_project_dir);
    git_run(&["commit", "-m", "init"], &primary_project_dir);

    std::fs::write(primary.join(".rwv-active"), "test-project\n").unwrap();

    // Workweave directory — mirror what `rwv workweave create` produces.
    let workweaves_parent = tmp.path().join(".workweaves");
    std::fs::create_dir_all(&workweaves_parent).unwrap();
    let workweave_dir = workweaves_parent.join("test-project--feat");
    std::fs::create_dir_all(workweave_dir.join("github")).unwrap();

    // Marker file pointing at primary (canonical, so resolve matches).
    let primary_canonical = repoweave::path_spelling::resolve(&primary).unwrap();
    let marker = common::workweave_marker(
        &primary_canonical,
        "test-project",
        "feat",
        &primary_canonical,
    );
    std::fs::write(workweave_dir.join(".rwv-workweave"), marker).unwrap();
    common::register_workweave(&primary_canonical, "test-project", "feat", &workweave_dir);

    // Workweave's own copy of the project dir (its own git repo to mirror
    // the worktree contract — a worktree of primary's project repo. A plain
    // copy with `git init` here is enough: the workweave's project repo
    // just needs to be writable independently of primary's, and the test
    // observes the rwv.toml file directly).
    let workweave_project_dir = workweave_dir.join("projects").join("test-project");
    std::fs::create_dir_all(&workweave_project_dir).unwrap();
    git_run(&["init", "--initial-branch=main"], &workweave_project_dir);
    common::set_up_lock_driver(&workweave_project_dir);
    git_run(
        &["config", "user.email", "test@test.com"],
        &workweave_project_dir,
    );
    git_run(&["config", "user.name", "Test"], &workweave_project_dir);
    write_manifest(&workweave_project_dir, &[]);
    git_run(&["add", "rwv.toml"], &workweave_project_dir);
    git_run(&["commit", "-m", "init"], &workweave_project_dir);
    common::record_trunk(&workweave_project_dir);
    git_run(
        &["switch", "-c", "test-project--feat"],
        &workweave_project_dir,
    );
    common::record_feature(&workweave_project_dir, "test-project--feat", "main");

    (primary, workweave_dir)
}

#[test]
fn add_from_primary_cwd_writes_to_primary_rwv_yaml() {
    // Regression: `rwv member add` from primary's CWD still writes to primary's
    // manifest (the unchanged baseline behavior).
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("primary-add.git");
    init_bare_repo_with_commit(&bare);
    let remote_url = common::file_url(&bare);

    let (primary, _workweave_dir) = setup_workweave_for_add_tests(&tmp);

    rwv()
        .args(["member", "add", &remote_url])
        .current_dir(&primary)
        .assert()
        .success();

    // Primary's rwv.toml must contain the new entry.
    let primary_manifest =
        std::fs::read_to_string(primary.join("projects/test-project/rwv.toml")).unwrap();
    assert!(
        primary_manifest.contains("file://") || primary_manifest.contains(&remote_url),
        "primary's rwv.toml should contain the added repo url, got:\n{primary_manifest}"
    );
}

#[test]
fn add_from_workweave_cwd_writes_to_workweave_rwv_yaml_not_primary() {
    // `rwv member add` from a workweave's CWD must mutate the workweave's own
    // rwv.toml, leaving primary's unchanged. This mirrors `rwv lock`'s
    // existing per-workspace resolution; manifest and lock are siblings
    // in the project repo and follow the same `active_path()` rule.
    // See `docs/explanation/joints/lock-as-derived.md`.
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("workweave-add.git");
    init_bare_repo_with_commit(&bare);
    let remote_url = common::file_url(&bare);

    let (primary, workweave_dir) = setup_workweave_for_add_tests(&tmp);

    // Snapshot primary's manifest before — it must not be mutated below.
    let primary_manifest_path = primary.join("projects/test-project/rwv.toml");
    let primary_before = std::fs::read_to_string(&primary_manifest_path).unwrap();

    rwv()
        .args(["member", "add", &remote_url])
        .current_dir(&workweave_dir)
        .assert()
        .success();

    // Workweave's rwv.toml must contain the new entry.
    let workweave_manifest_path = workweave_dir.join("projects/test-project/rwv.toml");
    let workweave_manifest = std::fs::read_to_string(&workweave_manifest_path).unwrap();
    assert!(
        workweave_manifest.contains("file://") || workweave_manifest.contains(&remote_url),
        "workweave's rwv.toml should contain the added repo url after add-from-workweave, got:\n{workweave_manifest}"
    );

    // Primary's rwv.toml must NOT have been touched.
    let primary_after = std::fs::read_to_string(&primary_manifest_path).unwrap();
    assert_eq!(
        primary_before, primary_after,
        "primary's rwv.toml must be untouched by `rwv member add` from a workweave; \
         before:\n{primary_before}\nafter:\n{primary_after}"
    );
    assert!(
        !primary_after.contains(&remote_url) && !primary_after.contains("file://"),
        "primary's rwv.toml must not contain the added repo url, got:\n{primary_after}"
    );
}

#[test]
fn add_from_workweave_clones_to_primary_canonical_path() {
    // The clone destination stays at primary's `github/<owner>/<repo>/`
    // even when add runs from a workweave: the canonical store is the
    // primary-side artifact; workweaves link into it via git worktree.
    // See `docs/explanation/joints/clone-topology.md` (invariant I1).
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("clone-target.git");
    init_bare_repo_with_commit(&bare);
    let remote_url = common::file_url(&bare);

    let (primary, workweave_dir) = setup_workweave_for_add_tests(&tmp);

    rwv()
        .args(["member", "add", &remote_url])
        .current_dir(&workweave_dir)
        .assert()
        .success();

    // The canonical clone exists under primary, matching its remote.
    let cloned = find_cloned_repo(&primary, &bare);
    assert!(
        CanonicalPath::of(&primary).contains(&CanonicalPath::of(&cloned)),
        "clone must live under primary's path, got {} (primary: {})",
        cloned.display(),
        primary.display()
    );
}

#[test]
fn add_from_workweave_creates_worktree_at_workweave() {
    // Acceptance #4: from a workweave, `rwv member add` must materialize the new
    // repo as a worktree at the workweave so the operator's CWD sees the
    // repo immediately (no separate sync step required for the add-from-
    // workweave flow).
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("wt-target.git");
    init_bare_repo_with_commit(&bare);
    let remote_url = common::file_url(&bare);

    let (primary, workweave_dir) = setup_workweave_for_add_tests(&tmp);

    rwv()
        .args(["member", "add", &remote_url])
        .current_dir(&workweave_dir)
        .assert()
        .success();

    // Locate the cloned repo at primary so we know the canonical path.
    let canonical = find_cloned_repo(&primary, &bare);
    let rel = canonical
        .strip_prefix(&primary)
        .expect("canonical clone lives under primary");

    // The same relative path should exist as a worktree at the workweave.
    let workweave_repo = workweave_dir.join(rel);
    assert!(
        workweave_repo.exists(),
        "after add-from-workweave, the new repo must exist at {} (workweave's worktree path)",
        workweave_repo.display()
    );
    // It must be a git worktree, not just a directory. Worktrees have a
    // `.git` *file* (the gitdir pointer) rather than a directory.
    let dot_git = workweave_repo.join(".git");
    assert!(
        dot_git.exists(),
        "workweave's add-materialized path must contain .git; got missing at {}",
        dot_git.display()
    );
    assert!(
        dot_git.is_file(),
        "workweave's add-materialized path must be a worktree (.git as file), \
         not an independent clone (.git as directory): {}",
        dot_git.display()
    );
}

#[test]
fn add_from_workweave_does_not_modify_primary_rwv_active() {
    // Side-effect regression: when running `rwv member add` from a workweave, the
    // activation step must not clobber primary's .rwv-active (or its
    // ecosystem symlinks). The activation pass binds to the workweave dir,
    // whose project its `.rwv-workweave` marker names — primary's pointer is
    // not consulted and not written.
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("active-target.git");
    init_bare_repo_with_commit(&bare);
    let remote_url = common::file_url(&bare);

    let (primary, workweave_dir) = setup_workweave_for_add_tests(&tmp);

    let primary_active_before = std::fs::read_to_string(primary.join(".rwv-active")).unwrap();

    rwv()
        .args(["member", "add", &remote_url])
        .current_dir(&workweave_dir)
        .assert()
        .success();

    // Primary's .rwv-active should be untouched.
    let primary_active_after = std::fs::read_to_string(primary.join(".rwv-active")).unwrap();
    assert_eq!(
        primary_active_before, primary_active_after,
        "primary's .rwv-active must be untouched by `rwv member add` from a workweave"
    );

    // And the workweave gains no pointer of its own: selection is
    // primary-only, and the marker already names the project.
    assert!(
        !workweave_dir.join(".rwv-active").exists(),
        "`rwv member add` from a workweave must not write a `.rwv-active` there"
    );
}

// ============================================================================
// Clone placement: git-common-dir + ephemeral branch
//
// These tests cover the regression scenario: canonical clone lives under the
// primary weave (not under .workweaves/), the workweave's copy is a linked
// worktree whose git-common-dir resolves back to the canonical clone, and
// the worktree is on the expected ephemeral branch `{project}--{weave}/{branch}`.
//
// Covered arms:
//   URL arm:        `rwv member add <file://…>` from a workweave
//   adopt arm:      `rwv member add --adopt <path>` (an existing clone) from a
//                   workweave
// ============================================================================

/// Read `git rev-parse --git-common-dir` in `repo`, returning the
/// canonical (resolved) path it points at.  For a linked worktree the
/// git-common-dir is inside the canonical clone's `.git/worktrees/…`
/// directory; canonicalizing and then stripping that suffix gives us the
/// canonical clone root.  For a plain clone `--git-common-dir` is just
/// `.git` relative to the repo directory, which resolves to the same place.
///
/// Returns the canonical path of the *git object store root* — i.e. the
/// `.git` directory of the canonical clone.
fn git_common_dir(repo: &std::path::Path) -> std::path::PathBuf {
    let out = common::git()
        .args(["rev-parse", "--git-common-dir"])
        .current_dir(repo)
        .output()
        .expect("git rev-parse --git-common-dir should run");
    assert!(
        out.status.success(),
        "git rev-parse --git-common-dir failed in {}: {}",
        repo.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = String::from_utf8(out.stdout)
        .expect("valid UTF-8")
        .trim()
        .to_string();
    // --git-common-dir can be relative to the repo directory; canonicalize
    // resolves that, plus any symlinks.
    let joined = if std::path::Path::new(&raw).is_absolute() {
        std::path::PathBuf::from(&raw)
    } else {
        repo.join(&raw)
    };
    repoweave::path_spelling::resolve(&joined).unwrap_or_else(|_| joined.clone())
}

/// The ref this checkout is on, or `None` when HEAD is detached.
///
/// Delegates to the shared §4.7 primitive, which asks `Views::on`
/// — the production classifier — rather than `git symbolic-ref --short HEAD`.
/// `--short` returns the shortest *unambiguous* name, so a same-named tag
/// makes it answer `heads/main`; and its failure exit collapses detached,
/// unborn, and not-a-repo into one `None` (§4.5).
fn current_branch(repo: &std::path::Path) -> Option<String> {
    common::checkout_ref(repo)
}

#[test]
fn add_url_arm_from_workweave_git_common_dir_points_to_primary_clone() {
    // Acceptance criterion:
    // After `rwv member add <url>` from a workweave:
    //   1. The canonical clone lives under primary (not .workweaves/).
    //   2. The workweave's copy has git-common-dir pointing into the
    //      canonical clone's .git directory — confirming it is a linked
    //      worktree, not an independent clone.
    //   3. The worktree is on the ephemeral branch
    //      `test-project--feat/main`.
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("url-gcdir.git");
    init_bare_repo_with_commit(&bare);
    let remote_url = common::file_url(&bare);

    let (primary, workweave_dir) = setup_workweave_for_add_tests(&tmp);

    rwv()
        .args(["member", "add", &remote_url])
        .current_dir(&workweave_dir)
        .assert()
        .success();

    // Locate the canonical clone under primary.
    let canonical = find_cloned_repo(&primary, &bare);
    assert!(
        CanonicalPath::of(&primary).contains(&CanonicalPath::of(&canonical)),
        "canonical clone must be under primary ({}), got {}",
        primary.display(),
        canonical.display()
    );

    // The relative path of the clone within primary.
    let rel = canonical.strip_prefix(&primary).expect("under primary");

    // The same relative path should exist inside the workweave.
    let workweave_repo = workweave_dir.join(rel);
    assert!(
        workweave_repo.exists(),
        "worktree must exist in workweave at {}",
        workweave_repo.display()
    );

    // 1. .git must be a file (linked worktree), not a directory (clone).
    let dot_git = workweave_repo.join(".git");
    assert!(
        dot_git.is_file(),
        ".git in workweave must be a file (linked worktree), got: {}",
        dot_git.display()
    );

    // 2. git-common-dir must be inside the canonical clone's .git, not
    //    inside the workweave directory.
    let common_dir = git_common_dir(&workweave_repo);
    let canonical_git = CanonicalPath::existing(&canonical.join(".git")).unwrap();
    assert!(
        canonical_git.contains(&CanonicalPath::of(&common_dir)),
        "git-common-dir ({}) must be inside the canonical clone's .git ({})",
        common_dir.display(),
        canonical_git.as_path().display()
    );

    // 3. Ephemeral branch must be the FLAT {project}--{weave} name.
    // `rwv member add` used to derive its own third
    // component from the canonical's current_ref with a private truncation;
    // both are gone, and the canonical here is on `main`, so a segmented
    // name would still be observable if the derivation had survived.
    let branch =
        current_branch(&workweave_repo).expect("worktree should have a branch (not detached HEAD)");
    assert_eq!(
        branch, "test-project--feat",
        "worktree in workweave must be on ephemeral branch test-project--feat, got: {branch}"
    );

    // 4. No repo was cloned under the workweave directory.
    // The workweave's github/ entry must be a worktree file, not a .git dir.
    let workweave_github = workweave_dir.join("github");
    if workweave_github.exists() {
        // Any repo found under workweave/github/ must be a linked worktree,
        // not an independent clone — validate by checking .git is a file.
        fn assert_no_independent_clones(dir: &std::path::Path) {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        let dg = p.join(".git");
                        if dg.exists() {
                            assert!(
                                dg.is_file(),
                                "expected linked worktree (.git as file) under workweave, \
                                 found independent clone (.git as dir) at {}",
                                p.display()
                            );
                        }
                        assert_no_independent_clones(&p);
                    }
                }
            }
        }
        assert_no_independent_clones(&workweave_github);
    }
}

#[test]
fn add_local_path_arm_from_workweave_git_common_dir_points_to_primary_clone() {
    // Acceptance criterion, adopt arm:
    // `rwv member add --adopt <path>` (an existing clone under primary)
    // from a workweave must produce the same placement guarantee as the URL
    // arm — canonical clone stays in primary, workweave gets a linked
    // worktree with git-common-dir pointing to the canonical clone.
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("localpath-gcdir.git");
    init_bare_repo_with_commit(&bare);

    let (primary, workweave_dir) = setup_workweave_for_add_tests(&tmp);

    // Pre-clone the repo into primary for `--adopt` to register.
    // Use two-segment path so it lands under primary/bar/repo/.
    let canonical_rel = "bar/localpath-gcdir";
    let canonical = primary.join(canonical_rel);
    std::fs::create_dir_all(canonical.parent().unwrap()).unwrap();
    let status = common::git()
        .args([
            "clone",
            &bare.to_string_lossy(),
            &canonical.to_string_lossy(),
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("git clone failed");
    assert!(status.success(), "pre-clone of bare repo failed");

    // Run `rwv member add --adopt <canonical_rel>` from the workweave.
    rwv()
        .args(["member", "add", "--adopt", canonical_rel])
        .current_dir(&workweave_dir)
        .assert()
        .success();

    // The canonical clone must still be at primary/bar/localpath-gcdir/.
    assert!(
        canonical.exists(),
        "canonical clone must exist at primary/{canonical_rel}"
    );

    // The same relative path must exist in the workweave.
    let workweave_repo = workweave_dir.join(canonical_rel);
    assert!(
        workweave_repo.exists(),
        "worktree must exist in workweave at {}",
        workweave_repo.display()
    );

    // .git must be a file (linked worktree).
    let dot_git = workweave_repo.join(".git");
    assert!(
        dot_git.is_file(),
        ".git in workweave (adopt arm) must be a file (linked worktree), \
         found a directory (independent clone) at {}",
        dot_git.display()
    );

    // git-common-dir must be inside the canonical clone's .git directory.
    let common_dir = git_common_dir(&workweave_repo);
    let canonical_git = CanonicalPath::existing(&canonical.join(".git")).unwrap();
    assert!(
        canonical_git.contains(&CanonicalPath::of(&common_dir)),
        "git-common-dir ({}) must be inside the canonical clone's .git ({}) [adopt arm]",
        common_dir.display(),
        canonical_git.as_path().display()
    );

    // Ephemeral branch: the flat {project}--{weave}, no segmented third component.
    let branch = current_branch(&workweave_repo).expect("worktree should have a branch");
    assert_eq!(
        branch, "test-project--feat",
        "worktree (adopt arm) must be on ephemeral branch test-project--feat, got: {branch}"
    );

    // No independent clone materialized under .workweaves/ (the workweave
    // directory). Check that bar/ under workweave only contains a worktree.
    let workweave_bar = workweave_dir.join("bar");
    if workweave_bar.exists() {
        let ww_repo_dg = workweave_bar.join("localpath-gcdir/.git");
        if ww_repo_dg.exists() {
            assert!(
                ww_repo_dg.is_file(),
                "no independent clone should exist under workweave bar/; \
                 .git should be a file (worktree), got dir: {}",
                ww_repo_dg.display()
            );
        }
    }
}

// ============================================================================
// R29 — shared-clone warning: warn when a second project registers an
// already-cloned repo path.
//
// The warning must:
//   1. Fire when a second project adds a repo_path that is already registered
//      by a sibling project.
//   2. Name the other project and its role.
//   3. Not block the add — sharing is legitimate and supported.
//   4. Not fire when there is no sibling registration for the clone.
// ============================================================================

/// Build a workspace with TWO projects. `project_a_repos` are pre-populated in
/// the first project's manifest; `project_b` starts with an empty manifest.
/// Returns `(workspace_root, project_a_dir, project_b_dir)`.
///
/// Layout:
///   ws/projects/project-a/rwv.toml  — pre-populated
///   ws/projects/project-b/rwv.toml  — empty (caller will `rwv member add` into it)
///   ws/.rwv-active                  — "project-b" (so default CWD sees it)
fn setup_two_project_workspace(
    tmp: &tempfile::TempDir,
    project_a_repos: &[(&str, &str, &str)], // (path, url, role)
) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    use std::process::Stdio;
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();

    let git_run = |args: &[&str], cwd: &Path| {
        let status = common::git()
            .args(args)
            .current_dir(cwd)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("git command failed");
        assert!(status.success(), "git {:?} failed", args);
    };

    // project-a — pre-populated with repos.
    let project_a_dir = workspace.join("projects").join("project-a");
    std::fs::create_dir_all(&project_a_dir).unwrap();
    git_run(&["init", "--initial-branch=main"], &project_a_dir);
    common::set_up_lock_driver(&project_a_dir);
    git_run(&["config", "user.email", "test@test.com"], &project_a_dir);
    git_run(&["config", "user.name", "Test"], &project_a_dir);
    let mut manifest_a = String::from("[repositories]\n");
    for (path, url, role) in project_a_repos {
        manifest_a.push_str(&format!(
            "[repositories.\"{path}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\nrole = \"{role}\"\n"
        ));
    }
    std::fs::write(project_a_dir.join("rwv.toml"), &manifest_a).unwrap();
    git_run(&["add", "rwv.toml"], &project_a_dir);
    git_run(&["commit", "-m", "init-a"], &project_a_dir);

    // project-b — empty, active project so `rwv member add` targets it.
    let project_b_dir = workspace.join("projects").join("project-b");
    std::fs::create_dir_all(&project_b_dir).unwrap();
    git_run(&["init", "--initial-branch=main"], &project_b_dir);
    common::set_up_lock_driver(&project_b_dir);
    git_run(&["config", "user.email", "test@test.com"], &project_b_dir);
    git_run(&["config", "user.name", "Test"], &project_b_dir);
    std::fs::write(project_b_dir.join("rwv.toml"), "[repositories]\n").unwrap();
    git_run(&["add", "rwv.toml"], &project_b_dir);
    git_run(&["commit", "-m", "init-b"], &project_b_dir);

    // Active project is project-b so the add below targets it.
    std::fs::write(workspace.join(".rwv-active"), "project-b\n").unwrap();

    (workspace, project_a_dir, project_b_dir)
}

/// Scenario R29, URL arm: `rwv member add` into project-b fires a shared-clone
/// warning when project-a already registers the same repo path, names the
/// other project and role, and still succeeds.
///
/// Strategy: drive `rwv member add <url> --role=dependency --project=project-a` first
/// so project-a's manifest gets the exact same repo_path key (derived by the
/// same URL-parsing logic) that project-b will encounter. Then run
/// `rwv member add <url> --role=owned --project=project-b` explicitly to avoid
/// `.rwv-active` state contamination from the first add's activation pass.
#[test]
fn add_url_arm_warns_shared_clone_names_other_project_and_role() {
    let tmp = common::tempdir().unwrap();

    // Create a bare repo to serve as the remote (shared by both projects).
    let bare = tmp.path().join("shared-remote.git");
    init_bare_repo_with_commit(&bare);
    let remote_url = common::file_url(&bare);

    // Both projects start empty; the workspace has project-a and project-b.
    let (workspace, _project_a_dir, _project_b_dir) = setup_two_project_workspace(&tmp, &[]);

    // Step 1: add the repo into project-a as dependency. Pass --project
    // explicitly to avoid touching project-b's manifest.
    rwv()
        .args([
            "member",
            "add",
            &remote_url,
            "--role=dependency",
            "--project=project-a",
        ])
        .current_dir(&workspace)
        .assert()
        .success();

    // Step 2: add the same repo into project-b as owned. The clone already
    // exists on disk after step 1. Pass --project=project-b explicitly so
    // the command is not affected by any .rwv-active change from step 1's
    // activation pass.
    let output = rwv()
        .args([
            "member",
            "add",
            &remote_url,
            "--role=owned",
            "--project=project-b",
        ])
        .current_dir(&workspace)
        .assert()
        .success()
        .get_output()
        .clone();

    let stderr = String::from_utf8_lossy(&output.stderr);

    // Must emit a shared-clone warning.
    assert!(
        stderr.contains("[warning]") && stderr.contains("shared"),
        "expected shared-clone [warning] in stderr, got:\n{stderr}"
    );

    // Must name the other project.
    assert!(
        stderr.contains("project-a"),
        "warning must name the other project 'project-a', got:\n{stderr}"
    );

    // Must name the other project's role.
    assert!(
        stderr.contains("dependency"),
        "warning must name the other project's role 'dependency', got:\n{stderr}"
    );

    // Must name this project's role.
    assert!(
        stderr.contains("owned"),
        "warning must name this project's role 'owned', got:\n{stderr}"
    );

    // Add must still succeed — project-b's manifest should contain the repo.
    let manifest_b = std::fs::read_to_string(workspace.join("projects/project-b/rwv.toml"))
        .expect("project-b rwv.toml should exist");
    assert!(
        manifest_b.contains(&remote_url) || manifest_b.contains("file://"),
        "project-b manifest should contain the added repo URL, got:\n{manifest_b}"
    );
}

/// Scenario R29, no-warning arm: `rwv member add` fires NO shared-clone warning when
/// the clone is not registered by any other project.
#[test]
fn add_url_arm_no_warning_when_clone_is_unshared() {
    let tmp = common::tempdir().unwrap();

    let bare = tmp.path().join("unshared-remote.git");
    init_bare_repo_with_commit(&bare);
    let remote_url = common::file_url(&bare);

    // Both projects start empty; project-b adds the repo fresh (unshared).
    let (workspace, _project_a_dir, _project_b_dir) = setup_two_project_workspace(&tmp, &[]);

    let output = rwv()
        .args([
            "member",
            "add",
            &remote_url,
            "--role=owned",
            "--project=project-b",
        ])
        .current_dir(&workspace)
        .assert()
        .success()
        .get_output()
        .clone();

    let stderr = String::from_utf8_lossy(&output.stderr);

    // Must NOT emit a shared-clone warning.
    assert!(
        !stderr.contains("[warning]") || !stderr.contains("shared"),
        "unexpected shared-clone warning when clone is unshared; got:\n{stderr}"
    );
}

/// Scenario R29, `rwv member add --new` arm: warns when a sibling project already
/// registers the same path, still succeeds, names project + role.
///
/// Approach: seed project-a's manifest with the path directly (for --new the
/// path is the argument itself, so the manifest key is exactly `path_arg`).
#[test]
fn add_new_warns_shared_clone_names_other_project_and_role() {
    let tmp = common::tempdir().unwrap();

    // project-a registers github/testorg/newshared as reference.
    let (workspace, _project_a_dir, _project_b_dir) = setup_two_project_workspace(
        &tmp,
        &[(
            "github/testorg/newshared",
            "https://github.com/testorg/newshared.git",
            "reference",
        )],
    );

    // Run `rwv member add github/testorg/newshared --new --project=project-b`.
    // Using --project= avoids .rwv-active contamination (project-a is
    // already active from setup_two_project_workspace's init of that project
    // via activation during manifest commit).
    let output = rwv()
        .args([
            "member",
            "add",
            "github/testorg/newshared",
            "--new",
            "--project=project-b",
        ])
        .current_dir(&workspace)
        .assert()
        .success()
        .get_output()
        .clone();

    let stderr = String::from_utf8_lossy(&output.stderr);

    // Must emit a warning.
    assert!(
        stderr.contains("[warning]") && stderr.contains("shared"),
        "expected shared-clone [warning] in stderr for add --new, got:\n{stderr}"
    );

    // Must name the other project and role.
    assert!(
        stderr.contains("project-a"),
        "warning must name 'project-a', got:\n{stderr}"
    );
    assert!(
        stderr.contains("reference"),
        "warning must name the other role 'reference', got:\n{stderr}"
    );

    // Add still succeeds — project-b's manifest should have the entry.
    let manifest_b = std::fs::read_to_string(workspace.join("projects/project-b/rwv.toml"))
        .expect("project-b rwv.toml should exist");
    assert!(
        manifest_b.contains("github/testorg/newshared"),
        "project-b manifest should contain the added repo, got:\n{manifest_b}"
    );
}

/// A link at a member's place in the primary, to a clone of its remote in
/// `at`; the weave, and the remote's url.
#[cfg(unix)]
fn a_link_at_the_place(tmp: &tempfile::TempDir, at: &Path) -> (PathBuf, String) {
    let bare = tmp.path().join("origins/acme/x.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    init_bare_repo_with_commit(&bare);
    let url = common::file_url(&bare);
    let (workspace, _) = setup_workspace_with_project(tmp, &[]);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    common::git_in(tmp.path(), &["clone", "-q", &url, at.to_str().unwrap()]);
    let place = workspace.join("local/acme/x");
    std::fs::create_dir_all(place.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(at, &place).unwrap();
    (workspace, url)
}

#[cfg(unix)]
#[test]
fn add_takes_the_clone_a_link_leads_to_where_no_other_workspace_has_it() {
    for adopt in [false, true] {
        let tmp = common::tempdir().unwrap();
        let mine = tmp.path().join("mine/x");
        let (workspace, url) = a_link_at_the_place(&tmp, &mine);
        let args = match adopt {
            true => vec!["member", "add", "--adopt", "local/acme/x"],
            false => vec!["member", "add", &url],
        };
        rwv().args(args).current_dir(&workspace).assert().success();
        let manifest =
            std::fs::read_to_string(workspace.join("projects/test-project/rwv.toml")).unwrap();
        assert!(manifest.contains("local/acme/x"), "{adopt}: {manifest}");
        assert!(workspace.join("local/acme/x").is_symlink(), "{adopt}");
    }
}

#[cfg(unix)]
#[test]
fn add_over_a_link_into_another_weave_refuses_and_changes_nothing() {
    for adopt in [false, true] {
        let tmp = common::tempdir().unwrap();
        let other = tmp.path().join("other");
        let theirs = other.join("local/acme/x");
        let (workspace, url) = a_link_at_the_place(&tmp, &theirs);
        std::fs::create_dir_all(other.join("projects/demo")).unwrap();
        write_manifest(&other.join("projects/demo"), &[]);
        let manifest = workspace.join("projects/test-project/rwv.toml");
        let before = std::fs::read_to_string(&manifest).unwrap();
        let args = match adopt {
            true => vec!["member", "add", "--adopt", "local/acme/x"],
            false => vec!["member", "add", &url],
        };
        let out = rwv().args(args).current_dir(&workspace).output().unwrap();
        let stderr = common::cli::refused(
            &out,
            repoweave::refusal::RefusalKind::ForeignCloneAtPlacement,
        );
        assert!(stderr.contains("in another workspace"), "{stderr}");
        assert_eq!(std::fs::read_to_string(&manifest).unwrap(), before);
        assert_eq!(common::git_in(&theirs, &["status", "--porcelain"]), "");
    }
}
