//! E2E tests for `rwv lock` and `rwv lock-all` commands.
//!
//! These tests exercise the CLI binary via `assert_cmd`.

use assert_cmd::Command;
use predicates::prelude::*;
use std::path::{Path, PathBuf};

use crate::common;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Create a minimal workspace directory structure with a `github/` registry dir
/// and a `projects/` dir. Returns the workspace root path.
fn make_workspace(parent: &Path, name: &str) -> PathBuf {
    let root = parent.join(name);
    std::fs::create_dir_all(root.join("github")).unwrap();
    std::fs::create_dir_all(root.join("projects")).unwrap();
    root
}

/// Initialize a git repo at `path` with a single commit so HEAD exists.
/// Returns the SHA of that commit.
fn init_git_repo(path: &Path) -> String {
    std::fs::create_dir_all(path).unwrap();

    let run = |args: &[&str], dir: &Path| {
        let out = common::git()
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .expect("git command failed to start");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };

    run(&["init", "-b", "main"], path);
    std::fs::write(path.join("README.md"), "init\n").unwrap();
    run(&["add", "."], path);
    run(&["commit", "-m", "initial"], path);

    // Return HEAD SHA
    run(&["rev-parse", "HEAD"], path)
}

/// Write an `rwv.toml` manifest into a **primary** root's project directory.
///
/// Also writes `.rwv-active` at that root pointing at the project, so
/// lock-test scenarios that run `rwv lock` (an action verb) resolve the
/// project correctly. A workweave root takes `write_workweave_manifest`
/// instead: its marker already names the project, and a pointer beside the
/// marker is the state resolution refuses.
fn write_manifest(project_dir: &Path, repos: &[(&str, &str)]) {
    write_workweave_manifest(project_dir, repos);

    // Derive (workspace_root, project_name) and set .rwv-active. The
    // project_dir is `<root>/projects/<name>/`, so the root is two
    // ancestors up.
    if let (Some(name), Some(root)) = (
        project_dir.file_name().and_then(|n| n.to_str()),
        project_dir.parent().and_then(|p| p.parent()),
    ) {
        let _ = std::fs::write(root.join(".rwv-active"), format!("{name}\n"));
    }
}

/// [`write_manifest`] without the pointer, for a project directory inside a
/// workweave root.
fn write_workweave_manifest(project_dir: &Path, repos: &[(&str, &str)]) {
    std::fs::create_dir_all(project_dir).unwrap();
    let mut manifest_toml = String::from("[repositories]\n");
    for (repo_path, url) in repos {
        manifest_toml.push_str(&format!(
            "[repositories.\"{repo_path}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\nrole = \"owned\"\n"
        ));
    }
    std::fs::write(project_dir.join("rwv.toml"), &manifest_toml).unwrap();
}

/// Build a `Command` for the `rwv` binary.
///
/// Sets `current_dir` to an empty temp dir so tests never accidentally pick up
/// the real workspace. Tests that need a specific workspace override with their
/// own `.current_dir()` call.
fn rwv_cmd() -> Command {
    let mut cmd = common::rwv();
    cmd.current_dir(std::env::temp_dir());
    cmd
}

/// Give every member of the project active at `root` its first pin at the
/// commit its clone is at: `rwv lock` records pins forward and gives none.
fn first_pins(root: &Path) {
    common::pin_every_member(root);
}

/// A further commit in the clone at `repo_dir`, returning its id.
fn advance(repo_dir: &Path, file: &str) -> String {
    std::fs::write(repo_dir.join(file), "advance\n").unwrap();
    common::git_in(repo_dir, &["add", file]);
    common::git_in(repo_dir, &["commit", "-q", "-m", file]);
    common::git_in(repo_dir, &["rev-parse", "HEAD"])
}

// ---------------------------------------------------------------------------
// 1. `rwv lock` in a primary directory with a project
// ---------------------------------------------------------------------------

#[test]
fn lock_in_primary_records_each_members_head_over_its_pin() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    // Create two repos under the workspace
    let repo_a_path = "github/acme/server";
    let repo_b_path = "github/acme/client";
    init_git_repo(&root.join(repo_a_path));
    init_git_repo(&root.join(repo_b_path));

    // Create a project that references both repos
    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[
            (repo_a_path, "https://github.com/acme/server.git"),
            (repo_b_path, "https://github.com/acme/client.git"),
        ],
    );
    first_pins(&root);
    let sha_a = advance(&root.join(repo_a_path), "a.txt");
    let sha_b = advance(&root.join(repo_b_path), "b.txt");

    rwv_cmd()
        .arg("lock")
        .current_dir(&project_dir)
        .assert()
        .success();

    let lock_path = project_dir.join("rwv.lock");
    let lock_content = std::fs::read_to_string(&lock_path).unwrap();

    // Verify SHAs appear in lock file
    assert!(
        lock_content.contains(&sha_a),
        "lock should contain repo A SHA {sha_a}, got:\n{lock_content}"
    );
    assert!(
        lock_content.contains(&sha_b),
        "lock should contain repo B SHA {sha_b}, got:\n{lock_content}"
    );

    // Parse as LockFile to verify structure
    let lock = repoweave::manifest::LockFile::from_path(&lock_path).unwrap();
    assert_eq!(lock.len(), 2);

    let entry_a = lock
        .get_entry(&repoweave::manifest::RepoPath::new(repo_a_path).expect("known-safe literal"))
        .expect("lock should contain repo A");
    assert_eq!(entry_a.version.as_str(), &sha_a);
    assert_eq!(entry_a.vcs_type, repoweave::manifest::VcsType::Git);

    let entry_b = lock
        .get_entry(&repoweave::manifest::RepoPath::new(repo_b_path).expect("known-safe literal"))
        .expect("lock should contain repo B");
    assert_eq!(entry_b.version.as_str(), &sha_b);
}

/// `rwv lock` records what is there and nothing of when or in what order it
/// ran: a second run with nothing changed in between leaves `rwv.lock`
/// byte-identical, with its members in the order the first wrote them.
#[test]
fn lock_run_twice_leaves_the_lock_byte_identical() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    let paths = [
        "github/acme/server",
        "github/acme/client",
        "github/acme/docs",
    ];
    for path in paths {
        init_git_repo(&root.join(path));
    }
    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[
            (paths[0], "https://github.com/acme/server.git"),
            (paths[1], "https://github.com/acme/client.git"),
            (paths[2], "https://github.com/acme/docs.git"),
        ],
    );
    first_pins(&root);
    for (path, file) in paths.iter().zip(["a.txt", "b.txt", "c.txt"]) {
        advance(&root.join(path), file);
    }

    let lock_path = project_dir.join("rwv.lock");
    let mut written = Vec::new();
    for _ in 0..2 {
        rwv_cmd()
            .arg("lock")
            .current_dir(&project_dir)
            .assert()
            .success();
        written.push(std::fs::read(&lock_path).unwrap());
    }
    assert_eq!(
        String::from_utf8_lossy(&written[0]),
        String::from_utf8_lossy(&written[1]),
        "the second `rwv lock` changed rwv.lock"
    );
}

/// A member the lock does not pin keeps none: only a verb that names a commit
/// (`member add`, `member pin`, `update --remote`) gives a first pin.
#[test]
fn lock_gives_a_member_with_no_pin_none_and_says_so() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));
    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );

    rwv_cmd()
        .arg("lock")
        .current_dir(&project_dir)
        .assert()
        .success()
        .stderr(predicate::str::contains(format!("{repo_path}: pin none")))
        .stderr(predicate::str::contains(format!(
            "rwv member pin {repo_path} <rev> --commit"
        )));

    let lock = repoweave::manifest::LockFile::from_path(&project_dir.join("rwv.lock")).unwrap();
    assert!(lock.is_empty(), "no pin was given: {lock:?}");
}

// ---------------------------------------------------------------------------
// 2. `rwv lock` in a workweave — writes to the workweave's own project dir
// ---------------------------------------------------------------------------

#[test]
fn lock_in_workweave_writes_to_workweave_project_dir_not_primary() {
    // Regression: `rwv lock` from a workweave must write to the workweave's
    // own project worktree, not primary's. Each worktree has its own working
    // -tree copy of `rwv.lock` on a separate branch; writing to primary from
    // a workweave clobbers primary's committed lock state with workweave-tip
    // values.
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    let primary_sha = init_git_repo(&root.join(repo_path));

    // Primary's project dir with rwv.toml.
    let primary_project_dir = root.join("projects").join("ws");
    write_manifest(
        &primary_project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );

    // Workweave dir using the `{project}--{name}` naming convention with a marker.
    // Mirror the layout produced by `rwv workweave create`: the workweave has
    // its own project dir with the same manifest committed.
    let workweave_dir = tmp.path().join("ws--hotfix");
    std::fs::create_dir_all(workweave_dir.join("github")).unwrap();
    let workweave_project_dir = workweave_dir.join("projects").join("ws");
    write_workweave_manifest(
        &workweave_project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );

    // Write the .rwv-workweave marker so resolve() recognizes this as a
    // workweave. The marker alone does it, and is the workweave root's only
    // identity file — a `.rwv-active` beside it is the state doctor reports
    // as `weave-root-identity-conflict`.
    let primary_canon = repoweave::path_spelling::resolve(&root).unwrap();
    let marker = common::workweave_marker(&primary_canon, "ws", "hotfix", &primary_canon);
    std::fs::write(workweave_dir.join(".rwv-workweave"), marker).unwrap();

    // Repo also exists in the workweave on a different commit so we can
    // observe whose tip ends up in which lock.
    let workweave_repo = workweave_dir.join(repo_path);
    init_git_repo(&workweave_repo);
    rwv_cmd()
        .args(["member", "pin", repo_path, "HEAD"])
        .current_dir(&workweave_dir)
        .assert()
        .success();
    let workweave_sha = advance(&workweave_repo, "ww.txt");

    rwv_cmd()
        .arg("lock")
        .current_dir(&workweave_dir)
        .assert()
        .success();

    // The workweave's own lock must be created, pinned to the workweave's tip.
    let workweave_lock_path = workweave_project_dir.join("rwv.lock");
    assert!(
        workweave_lock_path.exists(),
        "workweave's rwv.lock should be created"
    );
    let workweave_lock = repoweave::manifest::LockFile::from_path(&workweave_lock_path).unwrap();
    let entry = workweave_lock
        .get_entry(&repoweave::manifest::RepoPath::new(repo_path).expect("known-safe literal"))
        .expect("workweave lock should contain repo");
    assert_eq!(
        entry.version.as_str(),
        &workweave_sha,
        "workweave lock SHA must come from the workweave's repo, not primary's"
    );

    // Primary's lock must NOT have been touched by the workweave's `rwv lock`.
    let primary_lock_path = primary_project_dir.join("rwv.lock");
    assert!(
        !primary_lock_path.exists(),
        "primary's rwv.lock must not be created by `rwv lock` running in a workweave"
    );
    let _ = primary_sha;
}

// ---------------------------------------------------------------------------
// 4. Lock file format validation
// ---------------------------------------------------------------------------

#[test]
fn lock_file_format_has_correct_fields() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    first_pins(&root);
    let sha = advance(&root.join(repo_path), "next.txt");

    rwv_cmd()
        .arg("lock")
        .current_dir(&project_dir)
        .assert()
        .success();

    let lock_path = project_dir.join("rwv.lock");
    let lock_content = std::fs::read_to_string(&lock_path).unwrap();

    // Verify raw JSON contains expected keys
    assert!(
        lock_content.contains("\"repositories\""),
        "lock file should have repositories key"
    );
    assert!(
        lock_content.contains("\"type\": \"git\""),
        "lock entries should have VcsType"
    );
    assert!(
        lock_content.contains(&format!("\"version\": \"{sha}\"")),
        "lock entries should have pinned SHA as version"
    );
    assert!(
        lock_content.contains("\"url\": \"https://github.com/acme/server.git\""),
        "lock entries should have repo url"
    );
    assert!(
        lock_content.contains("github/acme/server"),
        "lock entries should have repo path as key"
    );

    // Parse and validate types
    let lock = repoweave::manifest::LockFile::from_path(&lock_path).unwrap();
    let entry = &lock.repo_map()
        [&repoweave::manifest::RepoPath::new(repo_path).expect("known-safe literal")];
    assert_eq!(entry.vcs_type, repoweave::manifest::VcsType::Git);
    assert_eq!(entry.version.as_str(), &sha);
    assert_eq!(entry.url.to_string(), "https://github.com/acme/server.git");

    // SHA should look like a full git SHA (40 hex chars)
    assert_eq!(
        entry.version.as_str().len(),
        40,
        "ResolvedRevisionId should be a full 40-char SHA"
    );
    assert!(
        entry
            .version
            .as_str()
            .chars()
            .all(|c| c.is_ascii_hexdigit()),
        "ResolvedRevisionId should be hex"
    );
}

// ---------------------------------------------------------------------------
// 5. `rwv lock` with no active project — should error
// ---------------------------------------------------------------------------

#[test]
fn lock_with_no_project_errors() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    // Run `rwv lock` from workspace root with no project context
    rwv_cmd()
        .arg("lock")
        .current_dir(&root)
        .assert()
        .failure()
        .stderr(predicate::str::contains("project").or(predicate::str::contains("Project")));
}

// ---------------------------------------------------------------------------
// 6. Stale lock detection — lock doesn't match current HEADs
// ---------------------------------------------------------------------------

#[test]
fn stale_lock_detected_after_new_commit() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    let sha_old = init_git_repo(&root.join(repo_path));

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );

    // Create initial lock
    first_pins(&root);

    let lock_path = project_dir.join("rwv.lock");
    let lock_before = repoweave::manifest::LockFile::from_path(&lock_path).unwrap();
    let pinned_sha = lock_before.repo_map()
        [&repoweave::manifest::RepoPath::new(repo_path).expect("known-safe literal")]
        .version
        .as_str()
        .to_string();
    assert_eq!(pinned_sha, sha_old);

    // Make a new commit in the repo so HEAD advances
    let repo_dir = root.join(repo_path);
    std::fs::write(repo_dir.join("new_file.txt"), "change\n").unwrap();
    let run_git = |args: &[&str], dir: &Path| -> String {
        let out = common::git()
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    run_git(&["add", "."], &repo_dir);
    run_git(&["commit", "-m", "second"], &repo_dir);
    let sha_new = run_git(&["rev-parse", "HEAD"], &repo_dir);
    assert_ne!(sha_old, sha_new, "new commit should have different SHA");

    // The existing lock file still has the old SHA — it's stale
    let stale_lock = repoweave::manifest::LockFile::from_path(&lock_path).unwrap();
    let stale_sha = stale_lock.repo_map()
        [&repoweave::manifest::RepoPath::new(repo_path).expect("known-safe literal")]
        .version
        .as_str()
        .to_string();
    assert_eq!(
        stale_sha, sha_old,
        "lock should still have old SHA before re-lock"
    );
    assert_ne!(
        stale_sha, sha_new,
        "lock SHA should differ from current HEAD"
    );

    // Re-lock to update
    rwv_cmd()
        .arg("lock")
        .current_dir(&project_dir)
        .assert()
        .success();

    let updated_lock = repoweave::manifest::LockFile::from_path(&lock_path).unwrap();
    let updated_sha = updated_lock.repo_map()
        [&repoweave::manifest::RepoPath::new(repo_path).expect("known-safe literal")]
        .version
        .as_str()
        .to_string();
    assert_eq!(
        updated_sha, sha_new,
        "re-lock should update to current HEAD SHA"
    );
}

// ---------------------------------------------------------------------------
// Smoke test: `rwv lock` CLI parses without error
// ---------------------------------------------------------------------------

#[test]
fn lock_command_is_recognized() {
    // The command should parse successfully (not fail with "unrecognized subcommand").
    // It will fail because there's no workspace, but the error should NOT be about
    // an unrecognized subcommand.
    rwv_cmd()
        .arg("lock")
        .assert()
        .failure()
        .stderr(predicate::str::contains("unrecognized").not());
}

// ---------------------------------------------------------------------------
// 7. Dirty check: lock errors on uncommitted changes
// ---------------------------------------------------------------------------

#[test]
fn lock_errors_on_uncommitted_changes() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );

    // Create an uncommitted change in the repo
    let repo_dir = root.join(repo_path);
    std::fs::write(repo_dir.join("README.md"), "uncommitted\n").unwrap();

    // `rwv lock` should fail because the repo has uncommitted changes
    rwv_cmd()
        .arg("lock")
        .current_dir(&project_dir)
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("uncommitted")
                .or(predicate::str::contains("dirty"))
                .or(predicate::str::contains("changes")),
        );

    // Lock file should NOT have been written
    assert!(
        !project_dir.join("rwv.lock").exists(),
        "rwv.lock should not be created when repos have uncommitted changes"
    );
}

#[test]
fn lock_errors_on_staged_uncommitted_changes() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );

    // Stage a change but don't commit it
    let repo_dir = root.join(repo_path);
    std::fs::write(repo_dir.join("staged.txt"), "staged\n").unwrap();
    let _ = common::git()
        .args(["add", "staged.txt"])
        .current_dir(&repo_dir)
        .output()
        .unwrap();

    rwv_cmd()
        .arg("lock")
        .current_dir(&project_dir)
        .assert()
        .failure();
}

// ---------------------------------------------------------------------------
// 8. --dirty flag bypasses uncommitted-changes check
// ---------------------------------------------------------------------------

#[test]
fn lock_dirty_flag_bypasses_uncommitted_check() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    first_pins(&root);
    let sha = advance(&root.join(repo_path), "next.txt");

    // Create an uncommitted change
    let repo_dir = root.join(repo_path);
    std::fs::write(repo_dir.join("README.md"), "uncommitted\n").unwrap();

    // `rwv lock --dirty` should succeed despite uncommitted changes
    rwv_cmd()
        .args(["lock", "--dirty"])
        .current_dir(&project_dir)
        .assert()
        .success();

    // Lock file should exist and contain the HEAD SHA
    let lock_path = project_dir.join("rwv.lock");
    assert!(
        lock_path.exists(),
        "rwv.lock should be created with --dirty"
    );

    let lock = repoweave::manifest::LockFile::from_path(&lock_path).unwrap();
    let entry = lock
        .get_entry(&repoweave::manifest::RepoPath::new(repo_path).expect("known-safe literal"))
        .expect("lock should contain repo");
    assert_eq!(entry.version.as_str(), &sha);
}

#[test]
fn lock_ignores_untracked_files_and_records_head() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    first_pins(&root);
    let sha = advance(&root.join(repo_path), "next.txt");

    std::fs::write(root.join(repo_path).join("scratch.txt"), "untracked\n").unwrap();

    rwv_cmd()
        .arg("lock")
        .current_dir(&project_dir)
        .assert()
        .success();

    let lock = repoweave::manifest::LockFile::from_path(&project_dir.join("rwv.lock")).unwrap();
    let entry = lock
        .get_entry(&repoweave::manifest::RepoPath::new(repo_path).expect("known-safe literal"))
        .expect("lock should contain repo");
    assert_eq!(entry.version.as_str(), &sha);
}

#[test]
fn lock_refuses_a_tracked_change_as_edits_dirty() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );

    std::fs::write(root.join(repo_path).join("README.md"), "edited\n").unwrap();

    rwv_cmd()
        .arg("lock")
        .current_dir(&project_dir)
        .assert()
        .failure()
        .stderr(predicate::str::contains(format!(
            "rwv lock: {repo_path}: edits dirty\n    README.md\n"
        )))
        .stderr(predicate::str::ends_with("\nrwv explain edits\n"));
}

/// Every dirty member is judged before the first refusal, so one run names
/// them all.
#[test]
fn lock_judges_every_dirty_member_in_one_refusal() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    let repos = ["github/acme/server", "github/acme/web"];
    for repo in repos {
        init_git_repo(&root.join(repo));
        std::fs::write(root.join(repo).join("README.md"), "edited\n").unwrap();
    }
    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[
            (repos[0], "https://github.com/acme/server.git"),
            (repos[1], "https://github.com/acme/web.git"),
        ],
    );

    let out = rwv_cmd()
        .arg("lock")
        .current_dir(&project_dir)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    for repo in repos {
        assert!(
            stderr.contains(&format!("rwv lock: {repo}: edits dirty\n")),
            "{stderr}"
        );
    }
    assert_eq!(stderr.matches("rwv explain ").count(), 1, "{stderr}");
    assert!(
        !project_dir.join("rwv.lock").exists(),
        "a refused lock writes nothing"
    );
}

// ---------------------------------------------------------------------------
// 9. A tag at HEAD changes nothing about what the lock records
// ---------------------------------------------------------------------------

/// The incident shape: an annotated tag on HEAD, a relock, then the tag
/// deleted. The entry must be the commit id (not the tag name, and not the
/// annotated tag object's own id), and the lock must still resolve once the
/// tag is gone.
#[test]
fn lock_records_the_commit_id_when_head_is_tagged() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));
    let repo_dir = root.join(repo_path);

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    first_pins(&root);
    let sha = advance(&repo_dir, "release.txt");
    common::git_in(&repo_dir, &["tag", "-a", "v1.0.0", "-m", "release"]);

    rwv_cmd()
        .arg("lock")
        .current_dir(&project_dir)
        .assert()
        .success();

    let lock_path = project_dir.join("rwv.lock");
    let lock = repoweave::manifest::LockFile::from_path(&lock_path).unwrap();
    let repo = repoweave::manifest::RepoPath::new(repo_path).expect("known-safe literal");
    let version = lock
        .get_entry(&repo)
        .expect("lock should contain repo")
        .version
        .as_str()
        .to_owned();
    assert_eq!(
        version, sha,
        "the lock must record the commit HEAD is on, not the tag naming it"
    );
    assert!(
        version.len() == 40 && version.bytes().all(|b| b.is_ascii_hexdigit()),
        "the entry must be a full commit id, got {version}"
    );

    common::git_in(&repo_dir, &["tag", "-d", "v1.0.0"]);
    let (resolved, failures) = repoweave::manifest::LockFile::from_path(&lock_path)
        .unwrap()
        .resolve_versions(&repoweave::views::Views::new(), &root);
    assert!(
        failures.is_empty(),
        "the lock must still resolve once the tag is gone: {failures:?}"
    );
    assert_eq!(
        resolved.get_entry(&repo).unwrap().version.id().as_str(),
        sha.as_str()
    );
}

#[test]
fn lock_records_the_head_sha_of_a_single_member() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    first_pins(&root);
    let sha = advance(&root.join(repo_path), "next.txt");

    rwv_cmd()
        .arg("lock")
        .current_dir(&project_dir)
        .assert()
        .success();

    let lock_path = project_dir.join("rwv.lock");
    let lock = repoweave::manifest::LockFile::from_path(&lock_path).unwrap();
    let entry = lock
        .get_entry(&repoweave::manifest::RepoPath::new(repo_path).expect("known-safe literal"))
        .expect("lock should contain repo");

    // Version should be the raw SHA when no tag points at HEAD
    assert_eq!(
        entry.version.as_str(),
        &sha,
        "lock should record raw SHA when HEAD is not tagged"
    );
}

// ---------------------------------------------------------------------------
// 10. `rwv lock` does NOT run integration hooks
// ---------------------------------------------------------------------------

#[test]
fn lock_does_not_run_integration_hooks() {
    // `rwv lock` is a pure git SHA snapshot. The cargo integration's
    // hook (which would run `cargo generate-lockfile` and fail with no
    // workspace-root Cargo.toml) fires on `rwv activate`, not on
    // `rwv lock`. So `rwv lock` should succeed cleanly without touching
    // ecosystem state.
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));

    let repo_dir = root.join(repo_path);
    std::fs::write(
        repo_dir.join("Cargo.toml"),
        "[package]\nname = \"server\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    let _ = common::git()
        .args(["add", "."])
        .current_dir(&repo_dir)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@test.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@test.com")
        .output()
        .unwrap();
    let _ = common::git()
        .args(["commit", "-m", "add cargo.toml"])
        .current_dir(&repo_dir)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@test.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@test.com")
        .output()
        .unwrap();

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );

    rwv_cmd()
        .arg("lock")
        .current_dir(&project_dir)
        .assert()
        .success();

    let lock_path = project_dir.join("rwv.lock");
    assert!(
        lock_path.exists(),
        "rwv.lock should be written by `rwv lock`"
    );

    // The workspace-root Cargo.toml would only be created by activation
    // (run_activations). Since we never activated, it should be absent.
    // This is a sanity check that `rwv lock` is not running activations
    // as a side effect either.
    assert!(
        !root.join("Cargo.toml").exists(),
        "rwv lock must not generate the workspace-root Cargo.toml"
    );
}

// ---------------------------------------------------------------------------
// 11. `lock-all` removed — CLI error
// ---------------------------------------------------------------------------

#[test]
fn lock_all_is_removed_cli_error() {
    // `rwv lock-all` should be rejected: `unknown verb` (external-subcommand
    // dispatch, when no `rwv-lock-all` binary is on PATH) or
    // one of the historical clap wordings. The PATH is pinned to an empty
    // dir so a stray plugin installed on the test host cannot hide the
    // regression.
    let plugin_dir = common::tempdir().expect("tempdir");
    rwv_cmd()
        .arg("lock-all")
        .env("PATH", plugin_dir.path().to_string_lossy().to_string())
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("unknown verb")
                .or(predicate::str::contains("unrecognized"))
                .or(predicate::str::contains("removed"))
                .or(predicate::str::contains("no longer"))
                .or(predicate::str::contains("not a valid")),
        );
}

// ---------------------------------------------------------------------------
// 12. ResolvedRevisionId round-trip via lock load + resolve
// ---------------------------------------------------------------------------

#[test]
fn lock_resolve_versions_makes_tag_form_equal_head() {
    // After loading a lock with `version: v1.0.0` and calling
    // `resolve_versions(workspace_dir)`, the entry's ResolvedRevisionId compares equal
    // to the head's ResolvedRevisionId — equality goes through canonical SHAs.
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));
    let _ = common::git()
        .args(["tag", "v1.0.0"])
        .current_dir(root.join(repo_path))
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@test.com")
        .output()
        .unwrap();

    // Hand-write a lock pinning the tag-form; resolution must populate
    // canonical from rev-parse for the comparison to succeed.
    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    let lock_path = project_dir.join("rwv.lock");
    common::fixture_lock(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git", "v1.0.0")],
    );

    let lock = repoweave::manifest::LockFile::from_path(&lock_path).unwrap();
    let (resolved_lock, failures) = lock.resolve_versions(&repoweave::views::Views::new(), &root);
    assert!(
        failures.is_empty(),
        "resolution should succeed: {failures:?}"
    );

    let head = repoweave::views::Views::new()
        .head(&*repoweave::git::git_vcs(), &root.join(repo_path))
        .unwrap();
    let entry = &resolved_lock.repo_map()
        [&repoweave::manifest::RepoPath::new(repo_path).expect("known-safe literal")];
    assert_eq!(
        entry.version, head,
        "tag-form lock entry should be == HEAD after resolve_versions"
    );
}

#[test]
fn lock_resolve_versions_unknown_revision_returns_failure() {
    // A lock pinning a nonexistent revision is reported in the failures list
    // and the entry is left as-is so callers can craft a meaningful error.
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    let lock_path = project_dir.join("rwv.lock");
    common::fixture_lock(
        &project_dir,
        &[(
            repo_path,
            "https://github.com/acme/server.git",
            "v9.9.9-nonexistent",
        )],
    );

    let lock = repoweave::manifest::LockFile::from_path(&lock_path).unwrap();
    let (resolved_lock, failures) = lock.resolve_versions(&repoweave::views::Views::new(), &root);
    let repo = repoweave::manifest::RepoPath::new(repo_path).expect("known-safe literal");
    assert_eq!(failures.len(), 1, "exactly one failure expected");
    assert_eq!(
        failures[0].0, repo,
        "unknown revision should appear in failures"
    );
    assert_eq!(
        failures[0].1.as_str(),
        "v9.9.9-nonexistent",
        "raw version preserved in failure tuple"
    );
    assert!(
        !resolved_lock.contains_repo(&repo),
        "unresolvable entry must not appear in ResolvedLockFile"
    );
}

// ---------------------------------------------------------------------------
// 14. --commit flag: commits rwv.lock after writing
// ---------------------------------------------------------------------------

#[test]
fn lock_commit_flag_commits_lock_file() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    let project_dir = root.join("projects").join("my-app");

    let run_git = |args: &[&str]| {
        let out = common::git()
            .args(args)
            .current_dir(&project_dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .expect("git command failed to start");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));

    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    common::make_project_repo(&project_dir);
    first_pins(&root);
    advance(&root.join(repo_path), "next.txt");

    // Commit the initial workspace state so HEAD exists, the lock left
    // untracked: the project repo names the lock by its
    // path below the project directory.
    run_git(&["add", "."]);
    run_git(&["reset", "-q", "--", "rwv.lock"]);
    run_git(&["commit", "--allow-empty", "-m", "initial"]);

    rwv_cmd()
        .args(["lock", "--commit"])
        .current_dir(&project_dir)
        .assert()
        .success()
        .stderr(predicate::str::contains("Committed rwv.lock"));

    // Lock file must exist.
    assert!(project_dir.join("rwv.lock").exists());

    // A commit with the multi-repo summary message must appear in the log.
    let log = run_git(&["log", "--oneline"]);
    assert!(
        log.contains("lock: refresh"),
        "expected lock summary message in log: {log}"
    );
}

#[test]
fn lock_commit_flag_skips_when_lock_unchanged() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    let project_dir = root.join("projects").join("my-app");

    let run_git = |args: &[&str]| {
        let out = common::git()
            .args(args)
            .current_dir(&project_dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .expect("git command failed to start");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));

    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    common::make_project_repo(&project_dir);
    first_pins(&root);
    advance(&root.join(repo_path), "next.txt");

    run_git(&["add", "."]);
    run_git(&["reset", "-q", "--", "rwv.lock"]);
    run_git(&["commit", "--allow-empty", "-m", "initial"]);

    // First lock --commit creates the commit.
    rwv_cmd()
        .args(["lock", "--commit"])
        .current_dir(&project_dir)
        .assert()
        .success();

    let log_after_first = run_git(&["log", "--oneline"]);

    // Second lock --commit: lock unchanged — must skip the commit.
    rwv_cmd()
        .args(["lock", "--commit"])
        .current_dir(&project_dir)
        .assert()
        .success()
        .stderr(predicate::str::contains("nothing to commit"));

    let log_after_second = run_git(&["log", "--oneline"]);
    assert_eq!(
        log_after_first, log_after_second,
        "second --commit must not create a new commit when lock is unchanged"
    );
}

// ---------------------------------------------------------------------------
// 13. SME reproducer: tag-form lock + HEAD at tag commit reports `ok`
// ---------------------------------------------------------------------------

#[test]
fn status_ok_when_lock_pins_tag_at_current_head() {
    // From SME's gc-wisp-mdcj: a workspace where rwv.lock has
    // `"version": "v0.3.3"` for repoweave and HEAD is at the v0.3.3 commit
    // should report `ok` (not `ahead`).
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));
    let _ = common::git()
        .args(["tag", "v0.3.3"])
        .current_dir(root.join(repo_path))
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@test.com")
        .output()
        .unwrap();

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    // The reproducer pinned a tag rather than a SHA.
    common::fixture_lock(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git", "v0.3.3")],
    );

    rwv_cmd()
        .arg("status")
        .current_dir(&root)
        .assert()
        .success()
        .stdout(predicate::str::contains("[ok]"))
        .stdout(predicate::str::contains("[ahead]").not());
}

#[test]
fn check_locked_ok_when_lock_pins_tag_at_current_head() {
    // Same scenario as the status test, but exercising `rwv doctor --locked`.
    // Should exit 0 (no drift) and not flag the entry as `tip ≠ lock`.
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));
    let _ = common::git()
        .args(["tag", "v0.3.3"])
        .current_dir(root.join(repo_path))
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@test.com")
        .output()
        .unwrap();

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    common::fixture_lock(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git", "v0.3.3")],
    );

    rwv_cmd()
        .args(["doctor", "--locked"])
        .current_dir(&project_dir)
        .assert()
        .success()
        .stdout(predicate::str::contains(": ok"));
}

// ---------------------------------------------------------------------------
// 15. --commit flag: multi-repo summary message
// ---------------------------------------------------------------------------

#[test]
fn lock_commit_message_summarizes_repos() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    let project_dir = root.join("projects").join("my-app");

    let run_git = |args: &[&str]| {
        let out = common::git()
            .args(args)
            .current_dir(&project_dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .expect("git command failed");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };

    let repo_a = "github/acme/server";
    let repo_b = "github/acme/client";
    init_git_repo(&root.join(repo_a));
    init_git_repo(&root.join(repo_b));

    write_manifest(
        &project_dir,
        &[
            (repo_a, "https://github.com/acme/server.git"),
            (repo_b, "https://github.com/acme/client.git"),
        ],
    );
    common::make_project_repo(&project_dir);
    first_pins(&root);
    advance(&root.join(repo_a), "next.txt");
    advance(&root.join(repo_b), "next.txt");

    run_git(&["add", "."]);
    run_git(&["reset", "-q", "--", "rwv.lock"]);
    run_git(&["commit", "--allow-empty", "-m", "initial"]);

    rwv_cmd()
        .args(["lock", "--commit"])
        .current_dir(&project_dir)
        .assert()
        .success()
        .stderr(predicate::str::contains("Committed rwv.lock"));

    // Commit subject must name both repos.
    let log = run_git(&["log", "--format=%B", "-1"]);
    assert!(
        log.contains("lock: refresh 2 repos"),
        "expected '2 repos' in message: {log}"
    );
    assert!(log.contains(repo_a), "message should list repo A: {log}");
    assert!(log.contains(repo_b), "message should list repo B: {log}");
    let head_a = common::git_in(root.join(repo_a), &["rev-parse", "HEAD"]);
    let listed = format!("  - {repo_a}: {}", &head_a[..12]);
    assert!(
        log.lines().any(|l| l == listed),
        "a pinned repo is listed by its 12-character id: {log}"
    );
}

// ---------------------------------------------------------------------------
// 16. --commit flag: non-lock uncommitted changes stay out of the commit
// ---------------------------------------------------------------------------

#[test]
fn lock_commit_leaves_non_lock_changes_out_of_its_commit() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    let project_dir = root.join("projects").join("my-app");

    let run_git = |args: &[&str]| {
        let out = common::git()
            .args(args)
            .current_dir(&project_dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .expect("git command failed");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));

    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    common::make_project_repo(&project_dir);

    // Commit initial state, then create a tracked file and modify it.
    run_git(&["add", "."]);
    run_git(&["commit", "--allow-empty", "-m", "initial"]);
    std::fs::write(project_dir.join("work.txt"), "committed\n").unwrap();
    run_git(&["add", "work.txt"]);
    run_git(&["commit", "-m", "add work file"]);
    std::fs::write(project_dir.join("work.txt"), "uncommitted change\n").unwrap();

    rwv_cmd()
        .args(["lock", "--commit"])
        .current_dir(&project_dir)
        .assert()
        .success()
        .stderr(predicate::str::contains("work.txt (edited)"));
    let committed = run_git(&["show", "--name-only", "--format=", "HEAD"]);
    assert!(!committed.contains("work.txt"), "{committed}");
    assert!(run_git(&["diff", "--name-only"]).contains("work.txt"));
}

#[test]
fn lock_commit_leaves_staged_non_lock_changes_staged() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    let project_dir = root.join("projects").join("my-app");

    let run_git = |args: &[&str]| {
        let out = common::git()
            .args(args)
            .current_dir(&project_dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .expect("git command failed");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));

    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    common::make_project_repo(&project_dir);

    run_git(&["add", "."]);
    run_git(&["commit", "--allow-empty", "-m", "initial"]);

    std::fs::write(project_dir.join("staged.txt"), "staged\n").unwrap();
    run_git(&["add", "staged.txt"]);

    rwv_cmd()
        .args(["lock", "--commit"])
        .current_dir(&project_dir)
        .assert()
        .success();
    let committed = run_git(&["show", "--name-only", "--format=", "HEAD"]);
    assert!(!committed.contains("staged.txt"), "{committed}");
    assert_eq!(run_git(&["diff", "--cached", "--name-only"]), "staged.txt");
}

// ============================================================================
// Stage D: LockFile<->ResolvedLockFile boundary invariants
// ============================================================================

#[test]
fn lock_file_from_path_yields_raw_entries() {
    // LockFile::from_path is the parse boundary: it produces a LockFile
    // whose entries' versions are RawRevisionId — no canonical-SHA
    // resolution has happened yet.
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    let repo_path = "github/acme/server";
    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    let lock_path = project_dir.join("rwv.lock");
    common::fixture_lock(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git", "v1.0.0")],
    );

    let lock = repoweave::manifest::LockFile::from_path(&lock_path).unwrap();
    let entry = &lock.repo_map()
        [&repoweave::manifest::RepoPath::new(repo_path).expect("known-safe literal")];
    // The static type of `entry.version` is `RawRevisionId`. We can only
    // ask for its string identity — there is no `display_str()` or
    // canonical-SHA accessor (those live on ResolvedRevisionId).
    assert_eq!(entry.version, repoweave::vcs::RawRevisionId::new("v1.0.0"));
}

#[test]
fn resolve_versions_surfaces_unknown_ref_in_failures() {
    // resolve_versions returns ResolvedLockFile + failure list. An unknown
    // ref does not appear in the resolved view and surfaces in failures
    // with its raw string intact, so callers can craft a precise
    // diagnostic ("lock pins unknown revision X").
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    let lock_path = project_dir.join("rwv.lock");
    common::fixture_lock(
        &project_dir,
        &[(
            repo_path,
            "https://github.com/acme/server.git",
            "deadbeef-not-a-real-ref",
        )],
    );

    let lock = repoweave::manifest::LockFile::from_path(&lock_path).unwrap();
    let (resolved, failures) = lock.resolve_versions(&repoweave::views::Views::new(), &root);
    let repo = repoweave::manifest::RepoPath::new(repo_path).expect("known-safe literal");
    assert!(
        !resolved.contains_repo(&repo),
        "unresolved entry must not appear in ResolvedLockFile"
    );
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].0, repo);
    assert_eq!(failures[0].1.as_str(), "deadbeef-not-a-real-ref");
}

/// A lock read back with a tag-form entry and written again records the
/// commit the tag resolved to. Every writer holds resolved values, so this is
/// the one place a name could survive a write.
#[test]
fn a_resolved_tag_form_entry_is_written_back_as_its_commit_id() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    let repo_path = "github/acme/server";
    let sha = init_git_repo(&root.join(repo_path));
    common::git_in(root.join(repo_path), &["tag", "v1.0.0"]);

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    let lock_path = project_dir.join("rwv.lock");
    common::fixture_lock(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git", "v1.0.0")],
    );

    let lock = repoweave::manifest::LockFile::from_path(&lock_path).unwrap();
    let (resolved, _failures) = lock.resolve_versions(&repoweave::views::Views::new(), &root);
    // A scratch directory rather than a scratch file name: what is under test
    // is the serialized round-trip, and `write_lock` publishes a lock file
    // rather than arbitrary bytes at an arbitrary path.
    let out_dir = project_dir.join("roundtrip");
    std::fs::create_dir_all(&out_dir).unwrap();
    let out_path = out_dir.join("rwv.lock");
    repoweave::lock::write_lock_in(&repoweave::views::Views::new(), &resolved, &out_dir).unwrap();
    let reparsed = repoweave::manifest::LockFile::from_path(&out_path).unwrap();
    let entry = &reparsed.repo_map()
        [&repoweave::manifest::RepoPath::new(repo_path).expect("known-safe literal")];
    assert_eq!(
        entry.version,
        repoweave::vcs::RawRevisionId::new(sha.as_str()),
        "a resolved entry must be written as its commit id, got: {}",
        std::fs::read_to_string(&out_path).unwrap()
    );
}

// ---------------------------------------------------------------------------
// Regression: `rwv lock` succeeds over a conflict-markered rwv.lock
// ---------------------------------------------------------------------------
//
// Before the fix, `rwv lock` loaded the project via `Project::from_dir`,
// which hard-parses `rwv.lock` and errors on git conflict markers
// (`<<<<<<<`, `=======`, `>>>>>>>`). That turned the naive recovery
// sequence for a lock-only rebase conflict — `rwv lock; git add
// rwv.lock; git rebase --continue` — into a footgun: `rwv lock` failed,
// the operator kept the markered file, `git add + git rebase --continue`
// then silently committed the markers into the lock.
//
// Fix: `rwv lock` uses `Project::from_dir_skip_lock`, the parse-free
// loader — `rwv.lock` is derived state and must be regenerable OVER an
// arbitrarily corrupt existing file.
#[test]
fn lock_succeeds_over_conflict_markered_rwv_lock() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    let sha = init_git_repo(&root.join(repo_path));

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );

    // raw lock bytes: a conflict-markered rwv.lock — the state a `git rebase`
    // that stopped on it leaves behind. Strict JSON parsing dies on the marker
    // lines and `Project::from_dir_skip_lock` bypasses that, so no writer that
    // parses before it writes can produce this file.
    let markered = format!(
        "{{\n  \"repositories\": {{\n\
         <<<<<<< HEAD\n\
             \"{path}\": {{ \"type\": \"git\", \"url\": \"https://github.com/acme/server.git\", \
         \"version\": \"cafefacecafefacecafefacecafefacecafeface\" }}\n\
         =======\n\
             \"{path}\": {{ \"type\": \"git\", \"url\": \"https://github.com/acme/server.git\", \
         \"version\": \"deadbeefdeadbeefdeadbeefdeadbeefdeadbeef\" }}\n\
         >>>>>>> upstream\n  }}\n}}\n",
        path = repo_path,
    );
    let lock_path = project_dir.join("rwv.lock");
    std::fs::write(&lock_path, &markered).unwrap();

    // Sanity: the current file really is unparseable via the strict loader.
    // (If this ever starts to succeed the regression is meaningless.)
    assert!(
        repoweave::manifest::LockFile::from_path(&lock_path).is_err(),
        "test precondition: markered rwv.lock must fail strict parse"
    );

    // The actual regression: `rwv lock` must succeed and rewrite the file. A
    // lock that does not parse pins nothing, so the member has no pin to move.
    rwv_cmd()
        .arg("lock")
        .current_dir(&project_dir)
        .assert()
        .success()
        .stderr(predicate::str::contains("does not parse"))
        .stderr(predicate::str::contains(format!("{repo_path}: pin none")));

    // Post-condition: no conflict markers remain, and the strict loader now
    // parses the file.
    let regen = std::fs::read_to_string(&lock_path).unwrap();
    assert!(
        !regen.contains("<<<<<<<") && !regen.contains(">>>>>>>") && !regen.contains("======="),
        "regenerated rwv.lock must not contain conflict markers, got:\n{regen}"
    );
    let reparsed = repoweave::manifest::LockFile::from_path(&lock_path)
        .expect("strict parse must succeed post-regeneration");
    assert!(
        reparsed.is_empty(),
        "neither side's pin survives a file that pinned nothing: {reparsed:?}"
    );

    // Giving the member a pin by name is what makes the lock pin it again.
    rwv_cmd()
        .args(["member", "pin", repo_path, "HEAD"])
        .current_dir(&project_dir)
        .assert()
        .success();
    let repinned = repoweave::manifest::LockFile::from_path(&lock_path).unwrap();
    let entry = &repinned.repo_map()
        [&repoweave::manifest::RepoPath::new(repo_path).expect("known-safe literal")];
    assert_eq!(entry.version.as_str(), &sha);
}

// ---------------------------------------------------------------------------
// 17. Detached HEAD member: lock refuses it as not aligned
// ---------------------------------------------------------------------------

/// Pin the member at its tip, then detach its HEAD there.
fn detach_pinned_member(root: &Path, repo_path: &str) -> String {
    let sha = common::git_in(root.join(repo_path), &["rev-parse", "HEAD"]);
    first_pins(root);
    common::git_in(
        root.join(repo_path),
        &["checkout", "-q", "--detach", "HEAD"],
    );
    sha
}

#[test]
fn lock_refuses_a_member_detached_where_its_branch_is_expected() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );
    detach_pinned_member(&root, repo_path);
    let before = std::fs::read_to_string(project_dir.join("rwv.lock")).unwrap();

    rwv_cmd()
        .arg("lock")
        .current_dir(&project_dir)
        .assert()
        .failure()
        .stderr(predicate::str::contains(format!(
            "{repo_path}: alignment detached"
        )))
        .stderr(predicate::str::contains("rwv update"));

    assert_eq!(
        std::fs::read_to_string(project_dir.join("rwv.lock")).unwrap(),
        before,
        "a refusal writes nothing"
    );
}

#[test]
fn lock_normal_head_no_detached_warning() {
    // A repo on a named branch must NOT produce a detached-HEAD warning.
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo(&root.join(repo_path));

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );

    rwv_cmd()
        .arg("lock")
        .current_dir(&project_dir)
        .assert()
        .success()
        .stderr(predicate::str::contains("detached").not());
}

// ---------------------------------------------------------------------------
// 18. Unborn HEAD member: lock refuses with a clear message
// ---------------------------------------------------------------------------

/// Helper: create an empty git repo with no commits (unborn HEAD).
fn init_git_repo_unborn(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    let out = common::git()
        .args(["init", "-b", "main"])
        .current_dir(path)
        .output()
        .expect("git init failed to start");
    assert!(
        out.status.success(),
        "git init failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Deliberately do NOT make any commit — leaves HEAD unborn.
}

#[test]
fn lock_over_an_unborn_member_has_no_commit_to_record_and_says_so() {
    // A repo member that has no commits yet (unborn HEAD) has nothing a pin
    // could name: `rwv lock` keeps it without one and says `pin none`, and the
    // members it can record are recorded.
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_path = "github/acme/server";
    init_git_repo_unborn(&root.join(repo_path));

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_path, "https://github.com/acme/server.git")],
    );

    rwv_cmd()
        .arg("lock")
        .current_dir(&project_dir)
        .assert()
        .success()
        .stderr(predicate::str::contains(format!("{repo_path}: pin none")))
        // Raw git error must NOT leak.
        .stderr(predicate::str::contains("ambiguous argument").not());

    let lock = repoweave::manifest::LockFile::from_path(&project_dir.join("rwv.lock")).unwrap();
    assert!(lock.is_empty(), "an unborn member has no commit to pin");
}

// ============================================================================
// --commit carries the manifest; -m names the commit
// ============================================================================

/// Paths touched by the tip commit of the repo at `dir`.
fn files_in_head_commit(dir: &Path) -> Vec<String> {
    common::git_in(
        dir,
        &["diff-tree", "--no-commit-id", "--name-only", "-r", "HEAD"],
    )
    .lines()
    .map(str::to_string)
    .collect()
}

/// A new project's manifest has never been committed and it has no lock yet.
/// The lock pins the repos the manifest lists, so the two land together
/// rather than publishing a lock no committed manifest accounts for.
#[test]
fn lock_commit_carries_an_untracked_manifest() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    common::git_in(&project_dir, &["rm", "--cached", "--quiet", "rwv.toml"]);
    common::git_in(&project_dir, &["rm", "--quiet", "rwv.lock"]);
    common::git_in(&project_dir, &["commit", "-m", "back to a new project"]);

    rwv_cmd()
        .args(["lock", "--commit"])
        .current_dir(&ws.workspace)
        .assert()
        .success()
        .stderr(predicate::str::contains("Committed rwv.lock, rwv.toml"));

    assert_eq!(
        files_in_head_commit(&project_dir),
        vec!["rwv.lock".to_string(), "rwv.toml".to_string()]
    );
    assert_eq!(common::git_in(&project_dir, &["status", "--porcelain"]), "");
    assert_eq!(
        common::git_in(&project_dir, &["log", "-1", "--format=%s"]),
        "lock: record rwv.toml"
    );
}

/// A manifest edit that moves no pin still changes what the commit holds,
/// so the generated message names it rather than reporting no changes.
#[test]
fn lock_commit_message_names_a_manifest_only_change() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let manifest_path = project_dir.join("rwv.toml");
    let manifest = std::fs::read_to_string(&manifest_path).unwrap();
    std::fs::write(
        &manifest_path,
        manifest.replace("role = \"owned\"", "role = \"fork\""),
    )
    .unwrap();

    rwv_cmd()
        .args(["lock", "--commit"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    assert_eq!(
        files_in_head_commit(&project_dir),
        vec!["alpha.code-workspace".to_string(), "rwv.toml".to_string()]
    );
    assert_eq!(
        common::git_in(&project_dir, &["log", "-1", "--format=%B"]),
        "lock: record rwv.toml"
    );
}

fn remove_from_manifest(project_dir: &std::path::Path, repos: &[&str]) {
    let manifest_path = project_dir.join("rwv.toml");
    let manifest = std::fs::read_to_string(&manifest_path).unwrap();
    let mut kept = Vec::new();
    let mut skipping = false;
    for line in manifest.lines() {
        if line.starts_with('[') {
            skipping = repos.iter().any(|repo| line.contains(repo));
        }
        if !skipping {
            kept.push(line);
        }
    }
    std::fs::write(&manifest_path, kept.join("\n") + "\n").unwrap();
}

/// Several repos removed from the manifest and dropped from the lock in one
/// commit are counted in the subject and each listed in the body.
#[test]
fn lock_commit_message_counts_and_lists_several_dropped_repos() {
    let ws = common::build_workspace(
        "alpha",
        &[
            ("local/org/a", "owned"),
            ("local/org/b", "owned"),
            ("local/org/c", "owned"),
        ],
    );
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    remove_from_manifest(&project_dir, &["local/org/b", "local/org/c"]);

    rwv_cmd()
        .args(["lock", "--commit"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    assert_eq!(
        common::git_in(&project_dir, &["log", "-1", "--format=%B"]),
        "lock: drop 2 repos, record rwv.toml\n\n  - local/org/b: dropped\n  - local/org/c: dropped"
    );
}

/// A repo removed from the manifest and dropped from the lock in one commit
/// is named in the subject and listed in the body.
#[test]
fn lock_commit_message_names_a_dropped_repo() {
    let ws = common::build_workspace(
        "alpha",
        &[("local/org/a", "owned"), ("local/org/b", "owned")],
    );
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    remove_from_manifest(&project_dir, &["local/org/b"]);

    rwv_cmd()
        .args(["lock", "--commit"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    assert_eq!(
        common::git_in(&project_dir, &["log", "-1", "--format=%B"]),
        "lock: drop local/org/b, record rwv.toml\n\n  - local/org/b: dropped"
    );
}

/// A membership edit to a committed manifest and the relock it calls for are
/// one change.
#[test]
fn lock_commit_carries_a_modified_manifest() {
    let ws = common::build_workspace(
        "alpha",
        &[("local/org/a", "owned"), ("local/org/b", "owned")],
    );
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let manifest_path = project_dir.join("rwv.toml");
    let manifest = std::fs::read_to_string(&manifest_path).unwrap();
    let dropped_b = manifest
        .split("[repositories.\"local/org/b\"]")
        .next()
        .unwrap()
        .to_string();
    std::fs::write(&manifest_path, dropped_b).unwrap();

    rwv_cmd()
        .args(["lock", "--commit"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    assert_eq!(
        files_in_head_commit(&project_dir),
        vec![
            "alpha.code-workspace".to_string(),
            "rwv.lock".to_string(),
            "rwv.toml".to_string()
        ]
    );
    assert!(
        !common::git_in(&project_dir, &["show", "HEAD:rwv.lock"]).contains("local/org/b"),
        "the committed lock must follow the committed manifest"
    );
}

#[test]
fn lock_commit_message_flag_replaces_the_generated_summary() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let local = ws.workspace.join("local/org/a");
    std::fs::write(local.join("advance.txt"), "advance").unwrap();
    common::git_in(&local, &["add", "."]);
    common::git_in(&local, &["commit", "-m", "advance"]);

    rwv_cmd()
        .args(["lock", "--commit", "-m", "pin alpha for the demo"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    assert_eq!(
        common::git_in(&project_dir, &["log", "-1", "--format=%B"]),
        "pin alpha for the demo"
    );
    assert_eq!(
        files_in_head_commit(&project_dir),
        vec!["rwv.lock".to_string()]
    );
}

#[test]
fn lock_message_without_commit_is_a_usage_error() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let lock_before = std::fs::read_to_string(project_dir.join("rwv.lock")).unwrap();
    let local = ws.workspace.join("local/org/a");
    std::fs::write(local.join("advance.txt"), "advance").unwrap();
    common::git_in(&local, &["add", "."]);
    common::git_in(&local, &["commit", "-m", "advance"]);

    for message_flag in ["-m", "--message"] {
        rwv_cmd()
            .args(["lock", message_flag, "orphaned message"])
            .current_dir(&ws.workspace)
            .assert()
            .code(2)
            .stderr(predicate::str::contains("--commit"));
    }
    assert_eq!(
        std::fs::read_to_string(project_dir.join("rwv.lock")).unwrap(),
        lock_before,
        "a rejected invocation writes nothing"
    );
}

/// A whole-file lock commit names every refusal before it stops on a member
/// whose directory is absent.
#[test]
fn a_lock_commit_lists_its_refusals_before_an_absent_member_directory() {
    let ws = common::build_workspace(
        "alpha",
        &[("local/org/a", "owned"), ("local/org/b", "owned")],
    );
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    std::fs::write(ws.workspace.join("local/org/b/README"), "dirty").unwrap();
    let manifest = std::fs::read_to_string(project_dir.join("rwv.toml")).unwrap();
    let (_, b_bare) = ws
        .manifest_bares
        .iter()
        .find(|(p, _)| p == "local/org/b")
        .unwrap();
    let b_url = common::file_url(b_bare);
    let mut edited = manifest.replace(
        &format!("url = \"{b_url}\"\nbranch = \"main\"\nrole = \"owned\""),
        &format!("url = \"{b_url}\"\nbranch = \"main\"\nrole = \"reference\""),
    );
    assert_ne!(edited, manifest);
    edited.push_str(&format!(
        "[repositories.\"local/org/new\"]\ntype = \"git\"\nurl = \"{b_url}\"\nbranch = \"main\"\nrole = \"owned\"\n"
    ));
    std::fs::write(project_dir.join("rwv.toml"), edited).unwrap();

    let out = common::rwv()
        .args(["lock", "--commit"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    let stderr = common::cli::refused(&out, repoweave::diagnosis::State::EditsDirty);
    assert!(stderr.contains("local/org/b: edits dirty"), "{stderr}");
}

/// A second `lock --commit` over an unchanged lock prints the line and makes no
/// commit.
///
/// Making the unchanged case commit anyway (or print another line) reddens it.
#[test]
fn a_second_lock_commit_says_the_lock_is_unchanged_and_commits_nothing() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let commits = || common::git_in(&project_dir, &["rev-list", "--count", "HEAD"]);

    let first = rwv_cmd()
        .args(["lock", "--commit"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    assert!(first.status.success());
    let after_first = commits();

    let second = rwv_cmd()
        .args(["lock", "--commit"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();

    assert!(second.status.success());
    assert!(
        String::from_utf8_lossy(&second.stderr)
            .lines()
            .any(|l| l == "Lock unchanged, nothing to commit."),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(commits(), after_first);
}

/// A lock whose bytes differ from the committed one with no pin moved, none
/// dropped and `rwv.toml` unchanged is committed under `lock: no changes`.
#[test]
fn a_lock_commit_that_moves_no_pin_is_summarized_as_no_changes() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let lock_path = project_dir.join("rwv.lock");
    let lock = std::fs::read_to_string(&lock_path).unwrap();
    // raw lock bytes: the builder's own lock with one url altered, bytes it would not write.
    std::fs::write(&lock_path, lock.replace("\"url\": \"", "\"url\": \"x-")).unwrap();
    common::git_in(&project_dir, &["commit", "-qam", "stale url"]);

    let out = rwv_cmd()
        .args(["lock", "--commit"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        common::git_in(&project_dir, &["log", "-1", "--format=%B"]),
        "lock: no changes"
    );
}
