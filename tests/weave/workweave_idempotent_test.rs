//! Idempotency regression test for `rwv workweave create <name>`.
//!
//! Gas City's pool-worker resume contract (`gc runtime request-restart`)
//! relies on re-invoking `rwv workweave` leaving non-git state in the
//! workweave untouched. If a future refactor makes workweave creation
//! destructive on the second call, `.runtime/`, `.claude/`, and similar
//! non-git scratch state get wiped — silently breaking session resume.
//!
//! This test locks the contract: create a workweave, drop sentinel files
//! into it (mimicking agent runtime state), re-invoke `rwv workweave ...
//! create ...`, and assert that the workweave directory, the sentinel
//! files, the `.rwv-workweave` marker, and the per-repo worktree branches
//! are all preserved.

use assert_cmd::Command;
use predicates::prelude::*;
use std::path::{Path, PathBuf};

use crate::common;
use repoweave::diagnosis::State;
use repoweave::refusal::RefusalKind;

fn rwv() -> Command {
    common::rwv()
}

fn init_repo_with_commit(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "--initial-branch=main"]);
    common::git_in(path, &["config", "user.email", "test@test.com"]);
    common::git_in(path, &["config", "user.name", "Test"]);
    std::fs::write(path.join("README"), "init").unwrap();
    common::git_in(path, &["add", "."]);
    common::git_in(path, &["commit", "-m", "initial"]);
}

fn make_workspace(tmp: &Path, project: &str) -> std::path::PathBuf {
    let ws = tmp.join("ws");
    let repo_path = ws.join("github/org/repo");
    init_repo_with_commit(&repo_path);

    let project_dir = ws.join("projects").join(project);
    std::fs::create_dir_all(&project_dir).unwrap();

    let manifest = format!(
        r#"history = "linear"
[repositories."github/org/repo"]
type = "git"
url = "file://{repo}"
branch = "main"
role = "owned"
"#,
        repo = common::url_path(&repo_path)
    );
    std::fs::write(project_dir.join("rwv.toml"), manifest).unwrap();
    common::make_project_repo(&project_dir);

    ws
}

/// The ref this checkout is on. Panics when HEAD is detached — every caller
/// here is asserting an attachment, so a detach is a failure, not a value.
///
/// Delegates to the shared §4.7 primitive (`Views::on`) rather
/// than `git symbolic-ref --short HEAD`; see `tests/common/mod.rs`.
fn current_branch(dir: &Path) -> String {
    common::checkout_ref(dir).unwrap_or_else(|| {
        panic!(
            "{} should be on a branch but HEAD is detached",
            dir.display()
        )
    })
}

/// Re-invoking `rwv workweave PROJECT create NAME` on an already-created
/// workweave must not destroy non-git state inside the workweave.
///
/// Rationale: Gas City's `gc runtime request-restart` flow re-creates the
/// session inside the same workweave path. The pool-worker contract
/// assumes non-git files written by agents (sentinel state under
/// `.runtime/`, agent scratch under `.claude/`) survive a re-invocation
/// of the same `rwv workweave ... create ...` command.
#[test]
fn workweave_recreate_preserves_non_git_state() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");

    let weaveroot = tmp.path().join(".workweaves");
    std::fs::create_dir_all(&weaveroot).unwrap();

    // ---- First invocation: create the workweave fresh. ----
    rwv()
        .args(["workweave", "create", "--project", "web-app", "resume"])
        .current_dir(&ws)
        .assert()
        .success();

    let ww_dir = weaveroot.join("web-app--resume");
    assert!(ww_dir.exists(), "workweave should exist after first create");

    // ---- Drop non-git state into the workweave. ----
    //
    // Mirrors what Gas City pool-workers actually write: a sentinel under
    // .runtime/ and an agent-scratch file under .claude/.
    let runtime_dir = ww_dir.join(".runtime");
    std::fs::create_dir_all(&runtime_dir).unwrap();
    let sentinel_path = runtime_dir.join("sentinel.txt");
    let sentinel_content = "pool-worker session state\n";
    std::fs::write(&sentinel_path, sentinel_content).unwrap();

    let claude_dir = ww_dir.join(".claude");
    std::fs::create_dir_all(&claude_dir).unwrap();
    let claude_state_path = claude_dir.join("agent-scratch.txt");
    let claude_state_content = "claude agent ephemeral state\n";
    std::fs::write(&claude_state_path, claude_state_content).unwrap();

    // Snapshot the marker and the repo's worktree branch so we can
    // assert they are unchanged after re-invocation.
    let marker_path = ww_dir.join(".rwv-workweave");
    assert!(
        marker_path.exists(),
        ".rwv-workweave should exist after create"
    );
    let marker_before = std::fs::read_to_string(&marker_path).unwrap();

    let weave_repo = ww_dir.join("github/org/repo");
    let branch_before = current_branch(&weave_repo);
    assert_eq!(
        branch_before, "web-app--resume",
        "worktree should be on flat ephemeral branch web-app--resume before re-invocation"
    );

    // ---- Second invocation: re-create the same workweave. ----
    //
    // The assertion is that this succeeds AND leaves non-git state
    // intact. If this fails, it confirms the original premise: rwv
    // workweave create is not idempotent on re-invocation and needs a
    // fix to support the pool-worker resume contract.
    rwv()
        .args(["workweave", "create", "--project", "web-app", "resume"])
        .current_dir(&ws)
        .assert()
        .success();

    // ---- Assert: workweave directory still at the same path. ----
    assert!(
        ww_dir.exists(),
        "workweave directory should still exist after re-invocation at {}",
        ww_dir.display()
    );

    // ---- Assert: sentinel files survived unchanged. ----
    assert!(
        sentinel_path.exists(),
        ".runtime/sentinel.txt should survive re-invocation"
    );
    let sentinel_after = std::fs::read_to_string(&sentinel_path).unwrap();
    assert_eq!(
        sentinel_after, sentinel_content,
        ".runtime/sentinel.txt content should be unchanged after re-invocation"
    );

    assert!(
        claude_state_path.exists(),
        ".claude/agent-scratch.txt should survive re-invocation"
    );
    let claude_state_after = std::fs::read_to_string(&claude_state_path).unwrap();
    assert_eq!(
        claude_state_after, claude_state_content,
        ".claude/agent-scratch.txt content should be unchanged after re-invocation"
    );

    // ---- Assert: marker still points at the same primary + project. ----
    //
    // We compare the content directly: the marker is derived from the
    // workspace root and project name, both of which are unchanged, so
    // a byte-identical result is the strongest assertion we can make.
    assert!(
        marker_path.exists(),
        ".rwv-workweave marker should still exist"
    );
    let marker_after = std::fs::read_to_string(&marker_path).unwrap();
    assert_eq!(
        marker_after, marker_before,
        ".rwv-workweave marker should be unchanged after re-invocation"
    );

    // ---- Assert: worktree still on the same ephemeral branch. ----
    assert!(
        weave_repo.exists(),
        "per-repo worktree should still exist after re-invocation"
    );
    let branch_after = current_branch(&weave_repo);
    assert_eq!(
        branch_after, branch_before,
        "worktree ephemeral branch should be unchanged after re-invocation"
    );
}

/// Re-invoking `rwv workweave PROJECT create NAME` on a workweave that has
/// uncommitted changes must refuse as `name` taken, preserving the user's work;
/// one that only holds commits on its branch is clean and is returned.
///
/// This protects against silent loss when a user has done work inside a
/// workweave and then accidentally (or a tool) re-issues the create
/// command — a failed idempotency check here would clobber that work.
#[test]
fn workweave_recreate_refuses_on_local_modifications() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    let weaveroot = tmp.path().join(".workweaves");
    std::fs::create_dir_all(&weaveroot).unwrap();

    // ---- Case A: uncommitted changes in the worktree. ----
    rwv()
        .args(["workweave", "create", "--project", "web-app", "dirty"])
        .current_dir(&ws)
        .assert()
        .success();

    let ww_dir = weaveroot.join("web-app--dirty");
    let weave_repo = ww_dir.join("github/org/repo");
    let head_before_dirty = head_sha(&weave_repo);

    // Introduce an uncommitted change (new file).
    std::fs::write(weave_repo.join("scratch.txt"), "untracked edit\n").unwrap();

    rwv()
        .args(["workweave", "create", "--project", "web-app", "dirty"])
        .current_dir(&ws)
        .assert()
        .failure()
        .stderr(predicate::str::contains("name taken"))
        .stderr(predicate::str::contains("uncommitted changes"))
        .stderr(predicate::str::contains("use another name"))
        .stderr(predicate::str::contains("rwv workweave delete").not());

    // Dirty file must still be there.
    assert!(
        weave_repo.join("scratch.txt").exists(),
        "scratch.txt should survive a refused re-invocation"
    );
    assert_eq!(
        head_sha(&weave_repo),
        head_before_dirty,
        "worktree HEAD should be unchanged after refused re-invocation"
    );

    // ---- Case B: a new commit on the ephemeral branch. ----
    rwv()
        .args(["workweave", "create", "--project", "web-app", "advanced"])
        .current_dir(&ws)
        .assert()
        .success();

    let ww2_dir = weaveroot.join("web-app--advanced");
    let weave2_repo = ww2_dir.join("github/org/repo");

    std::fs::write(weave2_repo.join("new-file.txt"), "content\n").unwrap();
    common::git_in(&weave2_repo, &["add", "."]);
    common::git_in(&weave2_repo, &["commit", "-m", "work in progress"]);
    let advanced_head = head_sha(&weave2_repo);

    rwv()
        .args(["workweave", "create", "--project", "web-app", "advanced"])
        .current_dir(&ws)
        .assert()
        .success()
        .stderr(predicate::str::contains("returned as it is"));

    assert_eq!(
        head_sha(&weave2_repo),
        advanced_head,
        "ephemeral-branch commit should survive a re-invocation"
    );
    assert!(
        weave2_repo.join("new-file.txt").exists(),
        "committed file should still be on disk"
    );
}

/// Workweaves with the same name across different projects coexist under
/// the `<project>--<name>` directory convention. The old layout used
/// `<primary>--<name>`, which made this scenario a collision; under the new
/// convention it's a simple peer-creation.
#[test]
fn workweave_same_name_different_projects_coexist() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "project-a");
    // Add a second project manifest pointing at the same repo.
    let project_b_dir = ws.join("projects/project-b");
    std::fs::create_dir_all(&project_b_dir).unwrap();
    let repo_path = ws.join("github/org/repo");
    let manifest_b = format!(
        r#"history = "linear"
[repositories."github/org/repo"]
type = "git"
url = "file://{repo}"
branch = "main"
role = "owned"
"#,
        repo = common::url_path(&repo_path)
    );
    std::fs::write(project_b_dir.join("rwv.toml"), manifest_b).unwrap();
    common::make_project_repo(&project_b_dir);

    let weaveroot = tmp.path().join(".workweaves");
    std::fs::create_dir_all(&weaveroot).unwrap();

    // Create workweave "shared" for project-a.
    rwv()
        .args(["workweave", "create", "--project", "project-a", "shared"])
        .current_dir(&ws)
        .assert()
        .success();

    let ww_a = weaveroot.join("project-a--shared");
    assert!(ww_a.exists());
    let marker_a_before = std::fs::read_to_string(ww_a.join(".rwv-workweave")).unwrap();

    // Create the same-named workweave for project-b — must succeed in its
    // own directory, leaving project-a's untouched.
    rwv()
        .args(["workweave", "create", "--project", "project-b", "shared"])
        .current_dir(&ws)
        .assert()
        .success();

    let ww_b = weaveroot.join("project-b--shared");
    assert!(ww_b.exists(), "project-b's workweave should exist");

    // Project-a's marker is unchanged: peer coexistence, no overwrite.
    let marker_a_after = std::fs::read_to_string(ww_a.join(".rwv-workweave")).unwrap();
    assert_eq!(
        marker_a_after, marker_a_before,
        ".rwv-workweave marker for project-a should be untouched"
    );
}

fn head_sha(dir: &Path) -> String {
    let output = common::git()
        .args(["rev-parse", "HEAD"])
        .current_dir(dir)
        .output()
        .expect("git rev-parse should run");
    assert!(
        output.status.success(),
        "git rev-parse HEAD in {} failed: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("sha should be valid UTF-8")
        .trim()
        .to_string()
}

/// A directory holding no `.rwv-workweave` marker is no workweave rwv can
/// address, so a create at its name refuses `target-dir-occupied` and changes
/// nothing; the create under another name, which the refusal names, succeeds.
#[test]
fn workweave_recreate_refuses_when_marker_missing() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    let weaveroot = tmp.path().join(".workweaves");
    std::fs::create_dir_all(&weaveroot).unwrap();

    rwv()
        .args(["workweave", "create", "--project", "web-app", "reset"])
        .current_dir(&ws)
        .assert()
        .success();

    let ww_dir = weaveroot.join("web-app--reset");
    let weave_repo = ww_dir.join("github/org/repo");
    std::fs::remove_file(ww_dir.join(".rwv-workweave")).unwrap();
    std::fs::write(weave_repo.join("scratch.txt"), "local work\n").unwrap();

    let out = rwv()
        .args(["workweave", "create", "--project", "web-app", "reset"])
        .current_dir(&ws)
        .output()
        .unwrap();
    let stderr = common::cli::refused(&out, RefusalKind::TargetDirOccupied);
    assert!(stderr.contains("no .rwv-workweave marker"), "{stderr}");
    assert!(stderr.contains("under another name"), "{stderr}");
    assert_eq!(
        std::fs::read_to_string(weave_repo.join("scratch.txt")).unwrap(),
        "local work\n"
    );
    assert!(!ww_dir.join(".rwv-workweave").exists());

    rwv()
        .args(["workweave", "create", "--project", "web-app", "reset-2"])
        .current_dir(&ws)
        .assert()
        .success();
    assert!(weaveroot.join("web-app--reset-2/.rwv-workweave").is_file());
}

/// A `--dir` naming a directory or a file that is no workweave refuses
/// `target-dir-occupied`, and the exit it prints, another `--dir`, creates the
/// workweave. Another name would land on the same occupant, so it is not
/// offered.
#[test]
fn an_occupied_dir_refuses_target_dir_occupied_and_another_dir_creates_it() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    let occupied_dir = tmp.path().join("occupied");
    std::fs::create_dir_all(&occupied_dir).unwrap();
    std::fs::write(occupied_dir.join("f"), "x\n").unwrap();
    let occupied_file = tmp.path().join("occupied-file");
    std::fs::write(&occupied_file, "x\n").unwrap();

    for occupant in [&occupied_dir, &occupied_file] {
        let out = rwv()
            .args([
                "workweave",
                "create",
                "--project",
                "web-app",
                "two",
                "--dir",
            ])
            .arg(occupant)
            .current_dir(&ws)
            .output()
            .unwrap();
        let stderr = common::cli::refused(&out, RefusalKind::TargetDirOccupied);
        assert!(
            stderr.contains("under another directory with `--dir`"),
            "{stderr}"
        );
        assert!(!stderr.contains("another name"), "{stderr}");
    }
    assert_eq!(
        std::fs::read_to_string(occupied_dir.join("f")).unwrap(),
        "x\n"
    );

    let elsewhere = tmp.path().join("elsewhere");
    rwv()
        .args([
            "workweave",
            "create",
            "--project",
            "web-app",
            "two",
            "--dir",
        ])
        .arg(&elsewhere)
        .current_dir(&ws)
        .assert()
        .success();
    assert!(elsewhere.join(".rwv-workweave").is_file());
    assert!(elsewhere.join("github/org/repo/README").is_file());
}

/// A `--dir` naming another workweave's directory refuses `name taken`
/// offering another directory, never another name, which would land on the
/// same directory; the printed choice, run, creates the workweave.
#[test]
fn a_dir_holding_another_workweave_offers_another_dir() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    let held = tmp.path().join("held");
    rwv()
        .args([
            "workweave",
            "create",
            "--project",
            "web-app",
            "one",
            "--dir",
        ])
        .arg(&held)
        .current_dir(&ws)
        .assert()
        .success();

    let out = rwv()
        .args([
            "workweave",
            "create",
            "--project",
            "web-app",
            "two",
            "--dir",
        ])
        .arg(&held)
        .current_dir(&ws)
        .output()
        .unwrap();
    let stderr = common::cli::refused(&out, State::NameTaken);
    assert!(
        stderr.contains("name another directory with `--dir`"),
        "{stderr}"
    );
    assert!(!stderr.contains("use another name"), "{stderr}");

    let elsewhere = tmp.path().join("elsewhere");
    rwv()
        .args([
            "workweave",
            "create",
            "--project",
            "web-app",
            "two",
            "--dir",
        ])
        .arg(&elsewhere)
        .current_dir(&ws)
        .assert()
        .success();
    assert!(elsewhere.join(".rwv-workweave").is_file());
}

/// After the workweave directory is removed (e.g. `rm -rf`) but the
/// `.git/worktrees/<name>` registration survives in the canonical repo,
/// `rwv workweave PROJECT create NAME` must succeed without requiring a
/// manual `git worktree prune`.
///
/// Repro for the "missing but already registered worktree" failure:
///   fatal: '<path>' is a missing but already registered worktree;
///          use 'add -f' to override, or 'prune'/'remove' to clear
///
/// Safety assertion: a *live* peer workweave's worktree registration must
/// not be touched by this create.
#[test]
fn workweave_create_succeeds_after_rm_rf_leaves_stale_git_registration() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    let weaveroot = tmp.path().join(".workweaves");
    std::fs::create_dir_all(&weaveroot).unwrap();

    // ---- Create the target workweave and a peer (live) workweave. ----
    rwv()
        .args(["workweave", "create", "--project", "web-app", "target"])
        .current_dir(&ws)
        .assert()
        .success();

    rwv()
        .args(["workweave", "create", "--project", "web-app", "live-peer"])
        .current_dir(&ws)
        .assert()
        .success();

    let target_ww_dir = weaveroot.join("web-app--target");
    let peer_ww_dir = weaveroot.join("web-app--live-peer");
    assert!(target_ww_dir.exists(), "target workweave should exist");
    assert!(peer_ww_dir.exists(), "peer workweave should exist");

    // Confirm the stale registration we're about to simulate is currently
    // present (i.e., git knows about this worktree).
    let repo_abs = ws.join("github/org/repo");
    let worktree_listing_before = common::git()
        .args(["worktree", "list", "--porcelain"])
        .current_dir(&repo_abs)
        .output()
        .expect("git worktree list should work");
    let listing_before = String::from_utf8_lossy(&worktree_listing_before.stdout);
    assert!(
        listing_before.contains("web-app--target"),
        "target worktree should appear in git worktree list before rm -rf; got:\n{listing_before}"
    );
    assert!(
        listing_before.contains("web-app--live-peer"),
        "peer worktree should appear in git worktree list before rm -rf; got:\n{listing_before}"
    );

    // Record the peer worktree's HEAD so we can assert it is unchanged later.
    let peer_repo = peer_ww_dir.join("github/org/repo");
    let peer_branch_before = current_branch(&peer_repo);
    let peer_head_before = head_sha(&peer_repo);

    // ---- Simulate the failure scenario: remove the workweave directory but
    //      leave the .git/worktrees/<name> registration intact. ----
    std::fs::remove_dir_all(&target_ww_dir).expect("rm -rf of target workweave dir should succeed");
    assert!(
        !target_ww_dir.exists(),
        "target workweave dir should be gone after rm -rf"
    );

    // Confirm the stale registration is still present (git has NOT pruned it
    // automatically — this is the broken state we need to self-heal).
    let worktree_listing_stale = common::git()
        .args(["worktree", "list", "--porcelain"])
        .current_dir(&repo_abs)
        .output()
        .expect("git worktree list should work");
    let listing_stale = String::from_utf8_lossy(&worktree_listing_stale.stdout);
    assert!(
        listing_stale.contains("web-app--target"),
        "stale registration should still be present after rm -rf (no auto-prune); got:\n{listing_stale}"
    );

    // ---- Re-create: must succeed WITHOUT any manual git worktree prune. ----
    rwv()
        .args([
            "workweave",
            "create",
            "--project",
            "web-app",
            "target",
            "--new-branch",
            "target-again",
        ])
        .current_dir(&ws)
        .assert()
        .success();

    assert!(
        target_ww_dir.exists(),
        "target workweave directory should exist after re-create"
    );
    assert!(
        target_ww_dir.join("github/org/repo").exists(),
        "worktree repo should exist inside re-created workweave"
    );
    assert!(
        target_ww_dir.join(".rwv-workweave").exists(),
        ".rwv-workweave marker should be present after re-create"
    );

    // ---- Safety: peer workweave's registration and files are untouched. ----
    assert!(
        peer_ww_dir.exists(),
        "live peer workweave directory should still exist"
    );
    assert!(
        peer_repo.exists(),
        "peer worktree repo should still exist on disk"
    );
    assert_eq!(
        current_branch(&peer_repo),
        peer_branch_before,
        "peer worktree should still be on the same ephemeral branch"
    );
    assert_eq!(
        head_sha(&peer_repo),
        peer_head_before,
        "peer worktree HEAD should be unchanged"
    );

    // The peer registration should still appear in git worktree list.
    let worktree_listing_after = common::git()
        .args(["worktree", "list", "--porcelain"])
        .current_dir(&repo_abs)
        .output()
        .expect("git worktree list should work");
    let listing_after = String::from_utf8_lossy(&worktree_listing_after.stdout);
    assert!(
        listing_after.contains("web-app--live-peer"),
        "live peer registration must remain in git worktree list; got:\n{listing_after}"
    );
}

/// A branch whose commits have not landed is not a refusal: the workweave goes,
/// the deletion rule keeps the branch with its commits and says so with status
/// 3, and `branch delete --discard-unlanded` is the consent that backs it up and
/// deletes it.
/// A workweave whose directory was removed by hand still holds its branch:
/// opening that branch in a new workweave refuses, naming the state and the
/// verb that frees it, and after the printed verb a create succeeds.
#[test]
fn opening_the_branch_of_a_removed_workweave_refuses_and_its_printed_delete_clears_it() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    rwv()
        .args(["workweave", "create", "--project", "web-app", "gone"])
        .current_dir(&ws)
        .assert()
        .success();
    std::fs::remove_dir_all(tmp.path().join(".workweaves/web-app--gone")).unwrap();

    let out = rwv()
        .args([
            "workweave",
            "create",
            "--project",
            "web-app",
            "again",
            "--branch",
            "web-app--gone",
        ])
        .current_dir(&ws)
        .output()
        .unwrap();
    let stderr = common::cli::refused(&out, State::CheckoutInAnotherWorkspace);
    assert!(
        stderr.contains("rwv workweave delete gone --project web-app"),
        "{stderr}"
    );
    assert!(!stderr.contains("fatal:"), "{stderr}");

    rwv()
        .args(["workweave", "delete", "gone", "--project", "web-app"])
        .current_dir(&ws)
        .assert()
        .success();
    rwv()
        .args(["workweave", "create", "--project", "web-app", "again"])
        .current_dir(&ws)
        .assert()
        .success();
}

#[test]
fn workweave_delete_keeps_a_branch_whose_commits_have_not_landed() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    let weaveroot = tmp.path().join(".workweaves");
    std::fs::create_dir_all(&weaveroot).unwrap();

    rwv()
        .args(["workweave", "create", "--project", "web-app", "committed"])
        .current_dir(&ws)
        .assert()
        .success();

    let ww_dir = weaveroot.join("web-app--committed");
    let weave_repo = ww_dir.join("github/org/repo");

    std::fs::write(weave_repo.join("feature.txt"), "committed work\n").unwrap();
    common::git_in(&weave_repo, &["add", "feature.txt"]);
    common::git_in(&weave_repo, &["commit", "-m", "ww: feature"]);
    let feature_sha = head_sha(&weave_repo);

    let out = rwv()
        .args([
            "workweave",
            "delete",
            "--project",
            "web-app",
            "committed",
            "--discard-uncommitted",
        ])
        .current_dir(&ws)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert!(!ww_dir.exists(), "the workweave is removed");
    assert!(
        stderr.contains("left: github/org/repo web-app--committed: unlanded"),
        "the survivor is named with its reason; got:\n{stderr}"
    );
    let primary_repo = ws.join("github/org/repo");
    assert_eq!(
        common::git_in(&primary_repo, &["rev-parse", "web-app--committed"]),
        feature_sha,
        "the branch still holds the commits"
    );

    rwv()
        .args([
            "branch",
            "delete",
            "web-app--committed",
            "--project",
            "web-app",
            "--discard-unlanded",
        ])
        .current_dir(&ws)
        .assert()
        .success();
    assert!(
        common::git_in(&primary_repo, &["branch", "--list", "web-app--committed"]).is_empty(),
        "--discard-unlanded deletes the branch"
    );
}

/// Replaces the workweave's checkout of the member with a full clone holding
/// one commit no remote has; returns the member's path in the workweave, the
/// weave's own clone of it, and the commit.
fn strand_the_member(ws: &Path, ww_dir: &Path) -> (PathBuf, PathBuf, String) {
    let member = ww_dir.join("github/org/repo");
    let canonical = ws.join("github/org/repo");
    common::git_in(
        &canonical,
        &["worktree", "remove", "--force", member.to_str().unwrap()],
    );
    common::git_in(
        ww_dir.join("github/org").as_path(),
        &[
            "clone",
            "--branch",
            "web-app--solo",
            canonical.to_str().unwrap(),
            "repo",
        ],
    );
    common::git_in(&member, &["config", "user.email", "test@test.com"]);
    common::git_in(&member, &["config", "user.name", "Test"]);
    std::fs::write(member.join("only-here.txt"), "x\n").unwrap();
    common::git_in(&member, &["add", "."]);
    common::git_in(&member, &["commit", "-m", "only here"]);
    let only_here = head_sha(&member);
    (member, canonical, only_here)
}

/// A repo the manifest does not name, at member depth in the workweave, with
/// one commit no remote has.
fn strand_a_repo_no_manifest_names(ww_dir: &Path) -> PathBuf {
    let extra = ww_dir.join("github/org/extra");
    std::fs::create_dir_all(&extra).unwrap();
    common::git_in(&extra, &["init", "-b", "main"]);
    common::git_in(&extra, &["config", "user.email", "test@test.com"]);
    common::git_in(&extra, &["config", "user.name", "Test"]);
    std::fs::write(extra.join("only-here.txt"), "x\n").unwrap();
    common::git_in(&extra, &["add", "."]);
    common::git_in(&extra, &["commit", "-m", "only here"]);
    extra
}

/// Every `git` and `rwv` line a refusal prints, as it prints it.
fn printed_lines(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("git ") || line.starts_with("rwv "))
        .filter(|line| !line.starts_with("rwv explain"))
        .collect()
}

/// Runs each line verbatim through a shell in `dir`, as an operator pastes it.
fn run_each_line_verbatim(lines: &[&str], dir: &Path) {
    for line in lines {
        let mut command = crate::common::cleared_env::command("sh");
        command.args(["-c", line]).current_dir(dir);
        for var in common::GIT_ENV_VARS {
            command.env_remove(var);
        }
        command
            .envs(common::git_config_env(&[]))
            .env("PATH", common::path_finding_this_rwv());
        let ran = command.output().unwrap();
        assert!(
            ran.status.success(),
            "{line}: {}{}",
            String::from_utf8_lossy(&ran.stdout),
            String::from_utf8_lossy(&ran.stderr)
        );
    }
}

/// A workweave member that is a full clone holding commits no remote has
/// stops a delete; the repair the refusal names, run as printed, makes the
/// member a checkout of the primary's clone, keeping the commits, and once the
/// clone it moved aside is removed the delete runs.
#[test]
fn a_delete_stopped_by_a_standalone_clone_runs_after_the_repair_it_names() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    rwv()
        .args(["workweave", "create", "--project", "web-app", "solo"])
        .current_dir(&ws)
        .assert()
        .success();
    let ww_dir = tmp.path().join(".workweaves/web-app--solo");
    let (member, canonical, only_here) = strand_the_member(&ws, &ww_dir);

    let out = rwv()
        .args(["workweave", "delete", "solo", "--project", "web-app"])
        .current_dir(&ws)
        .output()
        .unwrap();
    let stderr = common::cli::refused(&out, RefusalKind::StandaloneInWorkweave);
    let printed = printed_lines(&stderr);
    assert_eq!(printed.len(), 2, "{stderr}");
    run_each_line_verbatim(&printed, &ws);
    assert!(stderr.contains("remove the clone it names"), "{stderr}");
    std::fs::remove_dir_all(member.with_file_name(".repo.rwv-replaced")).unwrap();
    assert_eq!(
        common::git_in(&canonical, &["rev-parse", "web-app--solo"]),
        only_here
    );

    let out = rwv()
        .args([
            "workweave",
            "delete",
            "solo",
            "--project",
            "web-app",
            "--discard-uncommitted",
        ])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!ww_dir.exists());
    assert_eq!(
        common::git_in(&canonical, &["rev-parse", "web-app--solo"]),
        only_here,
        "the unlanded branch keeps the commits"
    );
}

/// A repo the manifest does not name has no clone in the weave to bring its
/// commits into, so the refusal prints no line that does, no printed path
/// carries the display label, and the exit it names, moving the repo out,
/// lets the delete run.
#[test]
fn a_standalone_repo_no_manifest_names_is_offered_only_the_exits_that_exist() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    rwv()
        .args(["workweave", "create", "--project", "web-app", "solo"])
        .current_dir(&ws)
        .assert()
        .success();
    let ww_dir = tmp.path().join(".workweaves/web-app--solo");
    let extra = strand_a_repo_no_manifest_names(&ww_dir);

    let out = rwv()
        .args(["workweave", "delete", "solo", "--project", "web-app"])
        .current_dir(&ws)
        .output()
        .unwrap();
    let stderr = common::cli::refused(&out, RefusalKind::StandaloneInWorkweave);
    assert!(
        stderr.contains("github/org/extra (not a manifest member): main (1 commit(s))"),
        "{stderr}"
    );
    assert_eq!(printed_lines(&stderr), Vec::<&str>::new(), "{stderr}");
    assert!(
        stderr.contains("Move it out of the workweave, or remove it"),
        "{stderr}"
    );

    std::fs::rename(&extra, tmp.path().join("moved-out")).unwrap();
    let out = rwv()
        .args([
            "workweave",
            "delete",
            "solo",
            "--project",
            "web-app",
            "--discard-uncommitted",
            "--discard-unlanded",
        ])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!ww_dir.exists());
}

/// With a member and a repo the manifest does not name both stranded, every
/// printed line runs as printed and none of them is for the unnamed repo.
#[test]
fn a_standalone_member_beside_an_unnamed_repo_prints_lines_that_run_as_printed() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    rwv()
        .args(["workweave", "create", "--project", "web-app", "solo"])
        .current_dir(&ws)
        .assert()
        .success();
    let ww_dir = tmp.path().join(".workweaves/web-app--solo");
    let (_member, canonical, only_here) = strand_the_member(&ws, &ww_dir);
    let extra = strand_a_repo_no_manifest_names(&ww_dir);

    let out = rwv()
        .args(["workweave", "delete", "solo", "--project", "web-app"])
        .current_dir(&ws)
        .output()
        .unwrap();
    let stderr = common::cli::refused(&out, RefusalKind::StandaloneInWorkweave);
    let printed = printed_lines(&stderr);
    assert_eq!(printed.len(), 2, "{stderr}");
    assert!(
        printed
            .iter()
            .all(|line| !line.contains("not a manifest member")
                && !line.contains(extra.to_str().unwrap())),
        "{stderr}"
    );
    run_each_line_verbatim(&printed, &ws);
    assert_eq!(
        common::git_in(&canonical, &["rev-parse", "web-app--solo"]),
        only_here
    );
}

/// A member holding a branch below the name a workweave's branch takes,
/// `<project>--<workweave>/<segment>`, refuses the create as `unmigrated`
/// below the floor, names the release to step through and the line to run
/// there, and leaves no workweave behind.
#[test]
fn a_branch_in_the_pre_flat_shape_refuses_a_create_with_its_route() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    common::git_in(ws.join("github/org/repo"), &["branch", "web-app--old/x"]);

    let out = rwv()
        .args(["workweave", "create", "--project", "web-app", "old"])
        .current_dir(&ws)
        .output()
        .unwrap();
    let stderr = common::cli::refused(&out, RefusalKind::Unmigrated);
    assert!(stderr.contains("unmigrated below-floor"), "{stderr}");
    assert!(stderr.contains("`<project>--<name>/<segment>`"), "{stderr}");
    assert!(stderr.contains("install rwv 0.25.0"), "{stderr}");
    assert!(stderr.contains("rwv doctor --fix --all"), "{stderr}");
    assert!(
        stderr.contains("(branch `web-app--old/x` of project `web-app`)"),
        "{stderr}"
    );
    assert!(!stderr.contains('{'), "{stderr}");
    assert!(!tmp.path().join(".workweaves/web-app--old").exists());
}

/// A branch the operator made in that shape, renamed out of the way, lets the
/// create it refused run.
#[test]
fn a_hand_made_branch_in_the_pre_flat_shape_renamed_away_lets_the_create_run() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    let member = ws.join("github/org/repo");
    common::git_in(&member, &["branch", "web-app--old/x"]);
    let out = rwv()
        .args(["workweave", "create", "--project", "web-app", "old"])
        .current_dir(&ws)
        .output()
        .unwrap();
    common::cli::refused(&out, RefusalKind::Unmigrated);

    common::git_in(&member, &["branch", "-m", "web-app--old/x", "mine-x"]);
    let out = rwv()
        .args(["workweave", "create", "--project", "web-app", "old"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(tmp.path().join(".workweaves/web-app--old").exists());
    assert_eq!(
        common::git_in(&member, &["rev-parse", "mine-x"]),
        common::git_in(&member, &["rev-parse", "HEAD"]),
        "the renamed branch is the operator's, kept as it was"
    );
}

/// `rwv update` in a workweave, placing a member the workweave lacks on the
/// workweave's branch, refuses the same way when that member holds a branch
/// in the pre-flat shape.
#[test]
fn a_branch_in_the_pre_flat_shape_refuses_an_update_placing_a_member() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    rwv()
        .args(["workweave", "create", "--project", "web-app", "w"])
        .current_dir(&ws)
        .assert()
        .success();
    let ww_dir = tmp.path().join(".workweaves/web-app--w");
    let lib = ws.join("github/org/lib");
    init_repo_with_commit(&lib);
    common::git_in(&lib, &["branch", "web-app--w/x"]);
    let seat_project = ww_dir.join("projects/web-app");
    let manifest = seat_project.join("rwv.toml");
    let mut text = std::fs::read_to_string(&manifest).unwrap();
    text.push_str(&format!(
        "\n[repositories.\"github/org/lib\"]\ntype = \"git\"\nurl = \"file://{}\"\nbranch = \"main\"\nrole = \"owned\"\n",
        common::url_path(&lib)
    ));
    std::fs::write(&manifest, text).unwrap();
    common::git_in(&seat_project, &["add", "rwv.toml"]);
    common::git_in(
        &seat_project,
        &[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=T",
            "commit",
            "-m",
            "add lib",
        ],
    );

    let pin = rwv()
        .args(["member", "pin", "github/org/lib", "main", "--commit"])
        .current_dir(&ww_dir)
        .output()
        .unwrap();
    assert!(
        pin.status.success(),
        "{}",
        String::from_utf8_lossy(&pin.stderr)
    );

    let out = rwv()
        .args(["update"])
        .current_dir(&ww_dir)
        .output()
        .unwrap();
    let stderr = common::cli::refused(&out, RefusalKind::Unmigrated);
    assert!(stderr.contains("unmigrated below-floor"), "{stderr}");
}
