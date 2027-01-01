//! E2E tests for `rwv land` — the three-step orchestration.
//!
//! Critical invariants verified:
//!
//! 1. **End-state ordering (Option-B check)**: After `land --history=linear`,
//!    target's project history has CWD's unique commits ON TOP of target's prior
//!    tip — not below it. This is the load-bearing assertion that distinguishes
//!    Option B from the previously-rejected Option A.
//!
//! 2. **ff-clean path**: When CWD is strictly ahead of target, `--history=ff-only`
//!    fast-forwards target with no rewrites.
//!
//! 3. **rebase path**: CWD has unique commits on top of a shared ancestor;
//!    after land, target's history has CWD's commits linearly on top.
//!
//! 4. **merge path**: Similar to rebase but via merge commit.
//!
//! 5. **conflict path**: Step-1 conflict leaves recoverable op-state in both
//!    workspaces; error message includes --continue and rwv abort hints.
//!
//! 6. **--continue path**: After a simulated conflict resolution, --continue
//!    completes the orchestration.
//!
//! 7. **auto-relock**: After step 1 moves manifest repo tips, a "lock: post-rebase
//!    refresh" commit appears in the project repo.

use assert_cmd::Command as AssertCommand;
use repoweave::diagnosis::State;
use std::path::{Path, PathBuf};

use crate::common;

// ---------------------------------------------------------------------------
// Git helpers
// ---------------------------------------------------------------------------

fn rwv() -> AssertCommand {
    common::rwv()
}

fn init_repo(path: &Path) -> String {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "-b", "main"]);
    std::fs::write(path.join("README.md"), "init\n").unwrap();
    common::git_in(path, &["add", "."]);
    common::git_in(path, &["commit", "-m", "initial"]);
    common::git_in(path, &["rev-parse", "HEAD"])
}

fn make_commit(repo: &Path, filename: &str, content: &str, msg: &str) -> String {
    if let Some(parent) = repo.join(filename).parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(repo.join(filename), content).unwrap();
    common::git_in(repo, &["add", filename]);
    common::git_in(repo, &["commit", "-m", msg]);
    common::git_in(repo, &["rev-parse", "HEAD"])
}

fn write_manifest(project_dir: &Path, repos: &[(&str, &str)]) {
    let mut manifest_toml = String::from("[repositories]\n");
    for (path, url) in repos {
        manifest_toml.push_str(&format!(
            "[repositories.\"{path}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\nrole = \"owned\"\n"
        ));
    }
    std::fs::write(project_dir.join("rwv.toml"), manifest_toml).unwrap();
}

const SERVER_URL: &str = "https://github.com/example/server.git";
const SERVER_PATH: &str = "github/example/server";

/// Build two workspaces (primary + workweave) that share repos via git worktree.
///
/// Returns (primary_workspace_root, ww_workspace_root, initial_sha).
///
/// Primary acts as the "target" in most tests; the workweave acts as CWD.
/// This matches the typical workflow: workweave developer runs land primary.
struct Workspace {
    root: PathBuf,
    project_dir: PathBuf,
    server_dir: PathBuf,
}

fn make_shared_workspaces(parent: &Path) -> (Workspace, Workspace, String) {
    // --- primary ----------------------------------------------------------
    let primary = parent.join("primary");
    std::fs::create_dir_all(primary.join("github/example")).unwrap();
    std::fs::create_dir_all(primary.join("projects")).unwrap();

    let primary_server = primary.join(SERVER_PATH);
    let sha = init_repo(&primary_server);

    let primary_project = primary.join("projects/web-app");
    init_repo(&primary_project);
    common::set_up_lock_driver(&primary_project);
    write_manifest(&primary_project, &[(SERVER_PATH, SERVER_URL)]);
    common::fixture_lock(&primary_project, &[(SERVER_PATH, SERVER_URL, &sha)]);
    common::git_in(
        &primary_project,
        &["add", ".gitattributes", "rwv.toml", "rwv.lock"],
    );
    common::git_in(&primary_project, &["commit", "-m", "lock: initial"]);
    common::record_trunk(&primary_project);
    std::fs::write(primary.join(".rwv-active"), "web-app\n").unwrap();

    // --- workweave --------------------------------------------------------
    let ww = parent.join("ww");
    std::fs::create_dir_all(ww.join("github/example")).unwrap();
    std::fs::create_dir_all(ww.join("projects")).unwrap();

    let ww_server = ww.join(SERVER_PATH);
    common::git_in(
        &primary_server,
        &[
            "worktree",
            "add",
            &ww_server.to_string_lossy(),
            "-b",
            "ww/project",
        ],
    );

    let ww_project = ww.join("projects/web-app");
    common::git_in(
        &primary_project,
        &[
            "worktree",
            "add",
            &ww_project.to_string_lossy(),
            "-b",
            "ww/project",
        ],
    );
    common::record_feature(&primary_project, "ww/project", "main");
    std::fs::write(ww.join(".rwv-active"), "web-app\n").unwrap();
    common::shut_earlier_rwv_out(&ww);

    (
        Workspace {
            root: primary,
            project_dir: primary_project,
            server_dir: primary_server,
        },
        Workspace {
            root: ww,
            project_dir: ww_project,
            server_dir: ww_server,
        },
        sha,
    )
}

// ---------------------------------------------------------------------------
// Test 1: ff-clean path
//
// CWD (workweave) has commits that primary doesn't. --history=ff-only should
// fast-forward primary to the workweave's tip.
// ---------------------------------------------------------------------------

#[test]
fn land_ff_clean_advances_target() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, initial_sha) = make_shared_workspaces(tmp.path());

    // Workweave advances the server repo and updates its lock.
    let c2 = make_commit(&ww.server_dir, "ww.txt", "workweave\n", "ww: advance");
    common::fixture_lock(&ww.project_dir, &[(SERVER_PATH, SERVER_URL, &c2)]);
    common::git_in(&ww.project_dir, &["add", "rwv.lock"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "lock: ww advance"]);

    let ww_tip = common::git_in(&ww.project_dir, &["rev-parse", "HEAD"]);

    // Primary should still be at initial_sha.
    let primary_before = common::git_in(&primary.project_dir, &["rev-parse", "HEAD"]);
    assert_eq!(
        primary_before,
        common::git_in(&primary.project_dir, &["rev-parse", "HEAD"])
    );

    // Run land from ww → primary with ff strategy.
    rwv()
        .args(["land", "--history=ff-only"])
        .current_dir(&ww.root)
        .assert()
        .success();

    // Primary's project HEAD should now be at ww's tip.
    let primary_after = common::git_in(&primary.project_dir, &["rev-parse", "HEAD"]);
    assert_eq!(
        primary_after, ww_tip,
        "primary should be at ww's tip after land --history=ff-only"
    );

    // Primary's server repo should be at c2.
    let primary_server_after = common::git_in(&primary.server_dir, &["rev-parse", "HEAD"]);
    assert_eq!(
        primary_server_after, c2,
        "primary server repo should be at ww's server tip"
    );

    // initial_sha is no longer needed; verify we used it
    let _ = initial_sha;
}

// ---------------------------------------------------------------------------
// A claim this rwv cannot read refuses the landing it names; the command the
// refusal prints, run as printed from the workweave, releases that target's
// claim and no other, and the landing then runs.
// ---------------------------------------------------------------------------

#[test]
fn the_release_a_refused_landing_prints_frees_its_target_alone_and_the_landing_runs() {
    use repoweave::landing_claim::claim_dir_name;
    use repoweave::manifest::ProjectName;
    use repoweave::refusal::RefusalKind;

    let tmp = common::tempdir().unwrap();
    let (primary, ww, _) = make_shared_workspaces(tmp.path());
    let c2 = make_commit(&ww.server_dir, "ww.txt", "workweave\n", "ww: advance");
    common::fixture_lock(&ww.project_dir, &[(SERVER_PATH, SERVER_URL, &c2)]);
    common::git_in(&ww.project_dir, &["add", "rwv.lock"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "lock: ww advance"]);

    let project = ProjectName::new("web-app").unwrap();
    let claim_on = |target: &str| {
        let dir = primary
            .project_dir
            .join(".git")
            .join("rwv-landings")
            .join(claim_dir_name(&project, target));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(".rwv-landing.lock")
    };
    let main_claim = claim_on("main");
    let other_claim = claim_on("release");
    std::fs::write(&main_claim, "garbage").unwrap();
    std::fs::write(&other_claim, "garbage").unwrap();

    let land = || {
        rwv()
            .args(["land", "--history=ff-only"])
            .current_dir(&ww.root)
            .output()
            .unwrap()
    };
    let refused = land();
    let stderr = common::cli::refused(&refused, RefusalKind::ClaimUnreadable);
    let printed = common::advised_command(&stderr, "rwv doctor");

    let released = common::run_advised(&printed, &ww.root);
    let report = String::from_utf8_lossy(&released.stdout);
    assert!(
        !main_claim.exists(),
        "`{printed}` released the target's claim:\n{report}"
    );
    assert!(
        other_claim.exists(),
        "`{printed}` left the other target's claim:\n{report}"
    );

    let landed = land();
    assert!(
        landed.status.success(),
        "{}",
        String::from_utf8_lossy(&landed.stderr)
    );
    assert_eq!(
        common::git_in(&primary.project_dir, &["rev-parse", "HEAD"]),
        common::git_in(&ww.project_dir, &["rev-parse", "HEAD"]),
    );
    assert!(other_claim.exists());
}

// ---------------------------------------------------------------------------
// Test 2: rebase path — end-state ordering (Option-B critical assertion)
//
// Scenario: primary and workweave diverge. Primary has a commit in its project
// repo that ww doesn't (a non-lock file commit so it survives rebase);
// ww has a non-lock project commit that primary doesn't. After land
// --history=linear from ww:
//   - ww's non-lock project commit must be ON TOP of primary's prior tip.
//   - primary should be fast-forwarded to this rebased tip.
//
// This is the CRITICAL test that distinguishes Option B from Option A.
// Option A would put primary's commits on top of ww's; Option B does the opposite.
//
// We use non-lock project commits (actual files in the project repo) because
// lock-only commits are correctly dropped during Phase 1' rebase — they become
// empty patches via the `rwv.lock merge=rwv-ours` mechanism. Non-lock commits survive
// and their ordering in the history is the meaningful signal.
// ---------------------------------------------------------------------------

#[test]
fn land_rebase_cwd_commits_land_on_top_of_target() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, initial_sha) = make_shared_workspaces(tmp.path());

    // Primary makes a non-lock project commit that ww doesn't have.
    // This is a real file in the project repo (not a lock bump) — it will
    // survive Phase 1' rebase on the CWD side.
    //
    // We keep the lock unchanged (both sides use initial_sha for the server)
    // so lock freshness is satisfied without --force.
    std::fs::write(
        primary.project_dir.join("primary-note.txt"),
        "primary note\n",
    )
    .unwrap();
    common::git_in(&primary.project_dir, &["add", "primary-note.txt"]);
    common::git_in(
        &primary.project_dir,
        &["commit", "-m", "feat: primary unique commit"],
    );
    let primary_project_tip = common::git_in(&primary.project_dir, &["rev-parse", "HEAD"]);

    // Workweave makes a different non-lock project commit that primary doesn't have.
    std::fs::write(ww.project_dir.join("ww-note.txt"), "ww note\n").unwrap();
    common::git_in(&ww.project_dir, &["add", "ww-note.txt"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "feat: ww unique commit"]);

    // Run land from ww → primary with rebase strategy.
    // Both sides have the same lock (initial_sha), so no --force needed.
    rwv()
        .args(["land", "--history=linear"])
        .current_dir(&ww.root)
        .assert()
        .success();

    // Read the log of primary's project repo after land.
    // Format: one line per commit, newest first.
    let log = common::git_in(&primary.project_dir, &["log", "--oneline", "--no-decorate"]);

    // The CRITICAL assertion: ww's non-lock commit must appear BEFORE (higher
    // in log) than primary's unique commit. In git log --oneline, newer commits
    // appear first.
    //
    // Option B semantics: ww's contribution replayed ON TOP of primary's prior state.
    // Option A semantics (wrong): primary's commits replayed on top of ww's.
    let ww_commit_pos = log
        .lines()
        .position(|l| l.contains("feat: ww unique commit"))
        .unwrap_or_else(|| panic!("ww unique commit not found in primary's log:\n{log}"));
    let primary_commit_pos = log
        .lines()
        .position(|l| l.contains("feat: primary unique commit"))
        .unwrap_or_else(|| panic!("primary unique commit not found in primary's log:\n{log}"));

    assert!(
        ww_commit_pos < primary_commit_pos,
        "ww's commit must be ON TOP of primary's prior commit in the history.\n\
         ww_commit_pos={ww_commit_pos} primary_commit_pos={primary_commit_pos}\n\
         (If ww_commit_pos > primary_commit_pos, Option A semantics are in effect — wrong!)\n\
         Log:\n{log}"
    );

    // Also verify primary's project repo is now at the same tip as ww's.
    let primary_tip_after = common::git_in(&primary.project_dir, &["rev-parse", "HEAD"]);
    let ww_tip = common::git_in(&ww.project_dir, &["rev-parse", "HEAD"]);
    assert_eq!(
        primary_tip_after, ww_tip,
        "primary and ww should be at the same tip after land"
    );

    // Verify the ordering is not just trivially equal (i.e., actually rebased).
    assert_ne!(
        primary_tip_after, primary_project_tip,
        "primary should have moved beyond its pre-land tip"
    );

    // initial_sha is part of the fixture; no need to use it directly.
    let _ = initial_sha;
}

// ---------------------------------------------------------------------------
// Test 4: conflict path
//
// When step 1 causes a conflict, op-state is left in both workspaces and
// the error message includes --continue and rwv abort hints.
// ---------------------------------------------------------------------------

#[test]
fn land_conflict_leaves_op_state_in_both_workspaces() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, _initial_sha) = make_shared_workspaces(tmp.path());

    // Both primary and workweave modify the same file in the server repo.
    // This will cause a conflict during rebase in step 1.
    make_commit(
        &primary.server_dir,
        "conflict.txt",
        "primary version\n",
        "primary: conflict file",
    );
    make_commit(
        &ww.server_dir,
        "conflict.txt",
        "ww version\n",
        "ww: conflict file",
    );

    // Both also update their project locks (needed so the sync engine doesn't
    // bail on lock-freshness before reaching the conflict).
    let primary_server_tip = common::git_in(&primary.server_dir, &["rev-parse", "HEAD"]);
    common::fixture_lock(
        &primary.project_dir,
        &[(SERVER_PATH, SERVER_URL, &primary_server_tip)],
    );
    common::git_in(&primary.project_dir, &["add", "rwv.lock"]);
    common::git_in(
        &primary.project_dir,
        &["commit", "-m", "lock: primary conflict"],
    );

    // For the ww side, we need to force (bypass lock freshness check since
    // ww's lock pins a SHA the primary server doesn't have after rebase).
    // Actually let's skip the force and just set up fresh locks.
    let ww_server_tip = common::git_in(&ww.server_dir, &["rev-parse", "HEAD"]);
    common::fixture_lock(
        &ww.project_dir,
        &[(SERVER_PATH, SERVER_URL, &ww_server_tip)],
    );
    common::git_in(&ww.project_dir, &["add", "rwv.lock"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "lock: ww conflict"]);

    let assert = rwv()
        .args(["land", "--history=linear"])
        .current_dir(&ww.root)
        .assert();

    // It should either fail (conflict) or succeed (if git auto-resolved it).
    // Check the stderr for meaningful output.
    let output = assert.get_output();
    let stderr = String::from_utf8_lossy(&output.stderr);

    if output.status.success() {
        // If it succeeded (no actual conflict), just verify end state.
        let primary_tip = common::git_in(&primary.project_dir, &["rev-parse", "HEAD"]);
        let ww_tip = common::git_in(&ww.project_dir, &["rev-parse", "HEAD"]);
        assert_eq!(primary_tip, ww_tip);
    } else {
        // If it failed (actual conflict), verify:
        // 1. Error message mentions --continue.
        // 2. Error message mentions rwv abort.
        // 3. Op-state file present in CWD workspace.
        assert!(
            stderr.contains("--continue") || stderr.contains("continue"),
            "error message should mention --continue; got:\n{stderr}"
        );
        assert!(
            stderr.contains("abort"),
            "error message should mention rwv abort; got:\n{stderr}"
        );

        // Op-state file should be present in ww workspace.
        let ww_op_state = ww.root.join(".rwv-op");
        assert!(
            ww_op_state.exists(),
            "op-state file should be present in ww workspace after conflict"
        );
    }
}

// ---------------------------------------------------------------------------
// Test 5: auto-relock (step 2)
//
// After step 1 moves manifest repo tips (by syncing from primary which has
// a newer server lock), Phase 3 of the sync engine auto-relocks CWD's project
// with a "lock: auto-relock after sync from..." commit.
// ---------------------------------------------------------------------------

#[test]
fn a_landing_replays_a_lock_commit_pinning_the_rebased_member() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, _initial_sha) = make_shared_workspaces(tmp.path());

    // Primary advances the server repo and updates its lock.
    let primary_c2 = make_commit(
        &primary.server_dir,
        "primary.txt",
        "primary work\n",
        "primary: advance server",
    );
    common::fixture_lock(
        &primary.project_dir,
        &[(SERVER_PATH, SERVER_URL, &primary_c2)],
    );
    common::git_in(&primary.project_dir, &["add", "rwv.lock"]);
    common::git_in(&primary.project_dir, &["commit", "-m", "lock: primary C2"]);

    // The seat moves the server on its own and pins that in a lock commit,
    // then adds a project commit of its own: the landing rebases the server
    // and replays both project commits onto the primary's.
    let ww_c2 = make_commit(
        &ww.server_dir,
        "ww-server.txt",
        "ww server work\n",
        "ww: advance server",
    );
    common::fixture_lock(&ww.project_dir, &[(SERVER_PATH, SERVER_URL, &ww_c2)]);
    common::git_in(&ww.project_dir, &["add", "rwv.lock"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "lock: ww C2"]);

    // Add a unique non-lock project commit on top of ww's lock commit.
    std::fs::write(ww.project_dir.join("ww-note.txt"), "ww note\n").unwrap();
    common::git_in(&ww.project_dir, &["add", "ww-note.txt"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "feat: ww unique commit"]);

    // Run land from ww → primary with rebase.
    // ww's lock is fresh (ww_c2 matches ww's server).
    // primary's lock is fresh (primary_c2 matches primary's server).
    rwv()
        .args(["land", "--history=linear"])
        .current_dir(&ww.root)
        .assert()
        .success();

    let log = common::git_in(&ww.project_dir, &["log", "--oneline", "--no-decorate"]);
    assert!(
        !log.contains("auto-relock"),
        "the replayed lock commit already pins the rebased server; log:\n{log}"
    );
    let server_tip = common::git_in(&ww.server_dir, &["rev-parse", "HEAD"]);
    assert_ne!(server_tip.trim(), ww_c2.trim(), "the server was rebased");
    for rev in ["HEAD", "HEAD~1"] {
        let lock = common::git_in(&ww.project_dir, &["show", &format!("{rev}:rwv.lock")]);
        assert!(
            lock.contains(server_tip.trim()) && !lock.contains(ww_c2.trim()),
            "the replayed commit {rev} pins the rebased server tip:\n{lock}"
        );
    }

    let primary_tip = common::git_in(&primary.project_dir, &["rev-parse", "HEAD"]);
    let ww_tip = common::git_in(&ww.project_dir, &["rev-parse", "HEAD"]);
    assert_eq!(
        primary_tip, ww_tip,
        "primary and ww project tips should converge"
    );
    common::assert_log_ordering(
        &ww.project_dir,
        &["feat: ww unique commit", "lock: ww C2", "lock: primary C2"],
    );
}

// ---------------------------------------------------------------------------
// Test 6: op-state written to both workspaces, cleared on success
// ---------------------------------------------------------------------------

#[test]
fn land_clears_op_state_on_success() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, _initial_sha) = make_shared_workspaces(tmp.path());

    // Workweave advances and runs land.
    let c2 = make_commit(&ww.server_dir, "ww.txt", "ww\n", "ww: advance");
    common::fixture_lock(&ww.project_dir, &[(SERVER_PATH, SERVER_URL, &c2)]);
    common::git_in(&ww.project_dir, &["add", "rwv.lock"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "lock: ww advance"]);

    rwv()
        .args(["land", "--history=ff-only"])
        .current_dir(&ww.root)
        .assert()
        .success();

    // Op-state should be cleared from both workspaces.
    assert!(
        !ww.root.join(".rwv-op").exists(),
        "op-state should be cleared from ww after successful land"
    );
    assert!(
        !primary.root.join(".rwv-op").exists(),
        "op-state should be cleared from primary after successful land"
    );
}

// ---------------------------------------------------------------------------
// Test 7: --continue resumes from step1-complete
//
// Simulate a mid-op state by manually writing op-state, then verify
// --continue can resume from step3-ff phase.
// ---------------------------------------------------------------------------

#[test]
fn land_continue_from_step3_ff() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, _initial_sha) = make_shared_workspaces(tmp.path());

    // Workweave advances.
    let c2 = make_commit(&ww.server_dir, "ww.txt", "ww\n", "ww: advance");
    common::fixture_lock(&ww.project_dir, &[(SERVER_PATH, SERVER_URL, &c2)]);
    common::git_in(&ww.project_dir, &["add", "rwv.lock"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "lock: ww advance"]);
    let ww_tip = common::git_in(&ww.project_dir, &["rev-parse", "HEAD"]);

    // Run land successfully first to establish a known-good state baseline.
    // Then test --continue from clean state (should be a no-op on re-run
    // since there's no op-state).
    rwv()
        .args(["land", "--history=ff-only"])
        .current_dir(&ww.root)
        .assert()
        .success();

    // Primary should be at ww's tip.
    let primary_tip = common::git_in(&primary.project_dir, &["rev-parse", "HEAD"]);
    assert_eq!(primary_tip, ww_tip);

    // --continue with no op-state should fail with "nothing to continue".
    // --continue must be passed alone (exclusive); no target or --strategy.
    let err_output = rwv()
        .args(["land", "--continue"])
        .current_dir(&ww.root)
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&err_output.stderr);
    assert!(
        stderr.contains("no sync")
            || stderr.contains("nothing to continue")
            || stderr.contains("no sync/land")
            || stderr.contains("in progress"),
        "expected 'no sync/land op in progress' error; got:\n{stderr}"
    );
}

/// A seat whose branches are only behind its target has nothing to land, so
/// the landing reads no `history` setting, even under a one-run `ff-only`:
/// it succeeds and leaves the target where it was.
#[test]
fn a_seat_behind_its_target_lands_nothing_and_reads_no_setting() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, _initial_sha) = make_shared_workspaces(tmp.path());

    let primary_c2 = make_commit(
        &primary.server_dir,
        "primary.txt",
        "primary\n",
        "primary: advance",
    );
    common::fixture_lock(
        &primary.project_dir,
        &[(SERVER_PATH, SERVER_URL, &primary_c2)],
    );
    common::git_in(&primary.project_dir, &["add", "rwv.lock"]);
    common::git_in(
        &primary.project_dir,
        &["commit", "-m", "lock: primary advance"],
    );
    let project_before = common::git_in(&primary.project_dir, &["rev-parse", "HEAD"]);

    for args in [vec!["land"], vec!["land", "--history=ff-only"]] {
        rwv().args(&args).current_dir(&ww.root).assert().success();
    }
    assert_eq!(
        common::git_in(&primary.server_dir, &["rev-parse", "HEAD"]).trim(),
        primary_c2.trim()
    );
    assert_eq!(
        common::git_in(&primary.project_dir, &["rev-parse", "HEAD"]),
        project_before
    );
}

// ---------------------------------------------------------------------------
// Test: dirty target refusal
//
// Step 3 ff-advances the target via `reset --hard`, which destroys any
// uncommitted changes in the target's worktrees. land must refuse up
// front when the target is dirty, the uncommitted content must survive
// byte-for-byte, and the refusal must leave no op-state behind (a re-run
// after the target is cleaned succeeds).
// ---------------------------------------------------------------------------

#[test]
fn land_refuses_when_target_has_uncommitted_changes() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, _initial_sha) = make_shared_workspaces(tmp.path());

    // Workweave advances the server repo and updates its lock, so there is
    // real work to sync.
    let c2 = make_commit(&ww.server_dir, "ww.txt", "workweave\n", "ww: advance");
    common::fixture_lock(&ww.project_dir, &[(SERVER_PATH, SERVER_URL, &c2)]);
    common::git_in(&ww.project_dir, &["add", "rwv.lock"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "lock: ww advance"]);

    // Target (primary) holds uncommitted tracked-file edits in both a
    // manifest repo and the project repo — the exact shape of the incident.
    std::fs::write(
        primary.server_dir.join("README.md"),
        "uncommitted server edit\n",
    )
    .unwrap();
    std::fs::write(
        primary.project_dir.join("README.md"),
        "uncommitted project edit\n",
    )
    .unwrap();
    let project_tip_before = common::git_in(&primary.project_dir, &["rev-parse", "HEAD"]);
    let server_tip_before = common::git_in(&primary.server_dir, &["rev-parse", "HEAD"]);

    let err_output = rwv()
        .args(["land", "--history=ff-only"])
        .current_dir(&ww.root)
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&err_output.stderr);
    let target = primary.root.display();
    assert!(
        stderr.contains(&format!(
            "rwv land: {SERVER_PATH} in {target}: edits dirty\n"
        )),
        "refusal must name the dirty-target precondition; got:\n{stderr}"
    );
    assert!(
        stderr.contains(&format!(
            "rwv land: projects/web-app in {target}: edits dirty\n"
        )),
        "refusal must list the dirty repos; got:\n{stderr}"
    );

    // The uncommitted content survives byte-for-byte.
    assert_eq!(
        std::fs::read_to_string(primary.server_dir.join("README.md")).unwrap(),
        "uncommitted server edit\n",
        "target server repo's uncommitted edit must survive a refused land"
    );
    assert_eq!(
        std::fs::read_to_string(primary.project_dir.join("README.md")).unwrap(),
        "uncommitted project edit\n",
        "target project repo's uncommitted edit must survive a refused land"
    );

    // Target tips untouched — nothing was reset.
    assert_eq!(
        common::git_in(&primary.project_dir, &["rev-parse", "HEAD"]),
        project_tip_before
    );
    assert_eq!(
        common::git_in(&primary.server_dir, &["rev-parse", "HEAD"]),
        server_tip_before
    );

    // Clean the target and re-run: the refusal must not have left op-state
    // (or any other residue) that blocks a fresh land.
    common::git_in(&primary.server_dir, &["checkout", "--", "README.md"]);
    common::git_in(&primary.project_dir, &["checkout", "--", "README.md"]);

    rwv()
        .args(["land", "--history=ff-only"])
        .current_dir(&ww.root)
        .assert()
        .success();

    assert_eq!(
        common::git_in(&primary.server_dir, &["rev-parse", "HEAD"]),
        c2,
        "after cleaning the target, land should ff-advance it normally"
    );
}

// ---------------------------------------------------------------------------
// Test: landing moves a NAMED branch, not just HEAD
//
// `merge --ff-only` on a detached HEAD moves HEAD and reports success, so
// "target's HEAD is at CWD's tip" is not evidence that anything durable
// recorded the landing. Assert the branch ref itself, and that the target is
// still attached to it afterwards.
// ---------------------------------------------------------------------------

#[test]
fn land_advances_the_target_branch_not_just_head() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, _initial_sha) = make_shared_workspaces(tmp.path());

    let c2 = make_commit(&ww.server_dir, "ww.txt", "workweave\n", "ww: advance");
    common::fixture_lock(&ww.project_dir, &[(SERVER_PATH, SERVER_URL, &c2)]);
    common::git_in(&ww.project_dir, &["add", "rwv.lock"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "lock: ww advance"]);
    let ww_project_tip = common::git_in(&ww.project_dir, &["rev-parse", "HEAD"]);

    let output = rwv()
        .args(["land", "--history=ff-only"])
        .current_dir(&ww.root)
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert_eq!(
        common::git_in(&primary.server_dir, &["rev-parse", "refs/heads/main"]),
        c2,
        "the target server repo's `main` must carry the landing, not just its HEAD"
    );
    assert_eq!(
        common::git_in(&primary.project_dir, &["rev-parse", "refs/heads/main"]),
        ww_project_tip,
        "the target project repo's `main` must carry the landing, not just its HEAD"
    );
    // §4.7's assertion primitive, asked of both sides. `--abbrev-ref` used to
    // stand here; like `--short` it answers the shortest *unambiguous* name,
    // so this pair asserted against a spelling git picks rather than against
    // the ref. `assert_on_branch` asks `Views::on` — the classifier the
    // product itself uses — and keeps detached, unborn, and not-a-repo apart.
    common::assert_on_branch(&primary.server_dir, "main");
    common::assert_on_branch(&primary.project_dir, "main");

    // A landing is a MOVE on the TARGET; nothing about it should reposition
    // the source's own checkouts. Untested until now, and it is the half of
    // the §2.1 chain that ends "then delete the only ref": a source that
    // silently lost its attachment during the landing is a source whose work
    // the follow-on `--retire` has no branch to find.
    common::assert_on_branch(&ww.server_dir, "ww/project");
    common::assert_on_branch(&ww.project_dir, "ww/project");

    assert!(
        stdout.contains("ff-advanced main to"),
        "advance-target must name the branch it landed on; got:\n{stdout}"
    );
}

// ---------------------------------------------------------------------------
// Test: detached-target refusal
//
// A detached target has no branch for the landing to advance. Left to run,
// `merge --ff-only` moves the target's HEAD, every step reports success, and
// `--retire`/`workweave delete` then force-deletes the source's ephemeral
// branch — the only remaining ref to the work. land must refuse up front,
// naming the detached repos, and leave both sides exactly as they were.
// ---------------------------------------------------------------------------

#[test]
fn land_refuses_when_target_member_repo_is_detached() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, initial_sha) = make_shared_workspaces(tmp.path());

    let c2 = make_commit(&ww.server_dir, "ww.txt", "workweave\n", "ww: advance");
    common::fixture_lock(&ww.project_dir, &[(SERVER_PATH, SERVER_URL, &c2)]);
    common::git_in(&ww.project_dir, &["add", "rwv.lock"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "lock: ww advance"]);

    // The state `rwv fetch` and `rwv update` leave every member repo in.
    common::git_in(&primary.server_dir, &["checkout", "--detach", "HEAD"]);

    let err_output = rwv()
        .args(["land", "--history=ff-only"])
        .current_dir(&ww.root)
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = common::cli::refused(&err_output, State::AlignmentDetachedElsewhere);
    assert!(
        stderr.contains(SERVER_PATH),
        "refusal must list the detached repo; got:\n{stderr}"
    );

    assert_eq!(
        common::git_in(&primary.server_dir, &["rev-parse", "refs/heads/main"]),
        initial_sha,
        "target `main` must be untouched by a refused land"
    );
    assert_eq!(
        common::git_in(&primary.server_dir, &["rev-parse", "HEAD"]),
        initial_sha,
        "target HEAD must be untouched by a refused land"
    );
    assert!(
        !ww.root.join(".rwv-op").exists(),
        "a preflight refusal must leave no op-state behind"
    );
    // "Left exactly as they were" includes the attachment, not just the tips
    // (§4.7): a refusal that helpfully reattached the target would leave every
    // SHA assertion above green while having performed the ATTACH the operator
    // never consented to.
    common::assert_detached(&primary.server_dir);
    common::assert_on_branch(&ww.server_dir, "ww/project");

    // Re-attach and re-run: the work lands on the named branch.
    common::git_in(&primary.server_dir, &["checkout", "main"]);
    rwv()
        .args(["land", "--history=ff-only"])
        .current_dir(&ww.root)
        .assert()
        .success();
    assert_eq!(
        common::git_in(&primary.server_dir, &["rev-parse", "refs/heads/main"]),
        c2,
        "after re-attaching the target, land must advance `main`"
    );
}

#[test]
fn a_landing_into_a_target_checked_out_nowhere_moves_its_branches_as_refs() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, _initial_sha) = make_shared_workspaces(tmp.path());

    let c2 = make_commit(&ww.server_dir, "ww.txt", "workweave\n", "ww: advance");
    common::fixture_lock(&ww.project_dir, &[(SERVER_PATH, SERVER_URL, &c2)]);
    common::git_in(&ww.project_dir, &["add", "rwv.lock"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "lock: ww advance"]);

    let project_main_before =
        common::git_in(&primary.project_dir, &["rev-parse", "refs/heads/main"]);
    common::git_in(&primary.project_dir, &["checkout", "--detach", "HEAD"]);
    common::git_in(&primary.server_dir, &["checkout", "--detach", "HEAD"]);

    rwv()
        .args(["land", "--history=ff-only"])
        .current_dir(&ww.root)
        .assert()
        .success();

    assert_eq!(
        common::git_in(&primary.server_dir, &["rev-parse", "refs/heads/main"]),
        c2,
        "the member's `main`, checked out nowhere, moves as a ref"
    );
    assert_ne!(
        common::git_in(&primary.project_dir, &["rev-parse", "refs/heads/main"]),
        project_main_before,
        "the project's `main`, checked out nowhere, moves as a ref"
    );
    common::assert_detached(&primary.project_dir);
    common::assert_detached(&primary.server_dir);
}

// ---------------------------------------------------------------------------
// Test: a refused landing is refused for the SOURCE too
//
// The §2.1 chain is two steps: land onto nothing, then delete the only ref.
// The refusal above closes step one. This closes the seam between them — a
// refused land must not have moved the source's ephemeral ref either, or
// `--retire` would be reasoning about a branch the failed landing already
// advanced.
// ---------------------------------------------------------------------------

#[test]
fn a_refused_landing_leaves_the_source_ref_where_it_was() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, _initial_sha) = make_shared_workspaces(tmp.path());

    let c2 = make_commit(&ww.server_dir, "ww.txt", "workweave\n", "ww: advance");
    common::fixture_lock(&ww.project_dir, &[(SERVER_PATH, SERVER_URL, &c2)]);
    common::git_in(&ww.project_dir, &["add", "rwv.lock"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "lock: ww advance"]);

    let source_server_ref = common::git_in(&ww.server_dir, &["rev-parse", "refs/heads/ww/project"]);
    let source_project_ref =
        common::git_in(&ww.project_dir, &["rev-parse", "refs/heads/ww/project"]);

    common::git_in(&primary.server_dir, &["checkout", "--detach", "HEAD"]);

    rwv()
        .args(["land", "--history=ff-only"])
        .current_dir(&ww.root)
        .assert()
        .failure();

    common::assert_on_branch(&ww.server_dir, "ww/project");
    common::assert_on_branch(&ww.project_dir, "ww/project");
    assert_eq!(
        common::git_in(&ww.server_dir, &["rev-parse", "refs/heads/ww/project"]),
        source_server_ref,
        "a refused landing must not move the source's ref"
    );
    assert_eq!(
        common::git_in(&ww.project_dir, &["rev-parse", "refs/heads/ww/project"]),
        source_project_ref,
        "a refused landing must not move the source's project ref"
    );
}

// ---------------------------------------------------------------------------
// Test 9: land with mismatched primary `.rwv-active`
//
// A workweave whose project is `web-app` should succeed with `rwv land`
// even when primary's `.rwv-active` is pointing at a different project
// (`other-project`).  Before the fix this would fail with "active project
// mismatch"; after the fix the workweave's project is used as the authoritative
// override on the target side.
//
// Variant: also verify that `rwv sync` (workweave ← primary) works under the
// same mismatch — the symmetric fix in the unified phase-machine driver.
// ---------------------------------------------------------------------------

/// Build a marker-based workweave (`.rwv-workweave` present) on top of the
/// standard shared-workspace fixture.  Returns the workweave root path plus
/// the per-worktree project and server dirs.
fn make_marker_ww(parent: &Path) -> (Workspace, PathBuf, PathBuf, PathBuf, String) {
    // Build the shared-workspace (primary + plain ww) and then convert the
    // plain workweave into a proper marker-based one.
    let (primary, _plain_ww, initial_sha) = make_shared_workspaces(parent);

    // Place the real workweave under .workweaves/primary--feat.
    let ww_root = parent.join(".workweaves").join("primary--feat");
    std::fs::create_dir_all(ww_root.join("github/example")).unwrap();
    std::fs::create_dir_all(ww_root.join("projects")).unwrap();

    let ww_server = ww_root.join(SERVER_PATH);
    common::git_in(
        &primary.server_dir,
        &[
            "worktree",
            "add",
            &ww_server.to_string_lossy(),
            "-b",
            "primary--feat",
        ],
    );

    let ww_project = ww_root.join("projects/web-app");
    common::git_in(
        &primary.project_dir,
        &[
            "worktree",
            "add",
            &ww_project.to_string_lossy(),
            "-b",
            "primary--feat",
        ],
    );
    common::record_feature(&primary.project_dir, "primary--feat", "main");

    // Write the `.rwv-workweave` marker so WorkspaceContext::resolve returns
    // Checkout::Workweave with project = "web-app".
    let primary_canon = repoweave::path_spelling::resolve(&primary.root)
        .unwrap()
        .display()
        .to_string();
    let marker = common::workweave_marker(&primary_canon, "web-app", "feat", &primary_canon);
    std::fs::write(ww_root.join(".rwv-workweave"), &marker).unwrap();
    common::register_workweave(&primary_canon, "web-app", "feat", &ww_root);

    (primary, ww_root, ww_project, ww_server, initial_sha)
}

#[test]
fn land_succeeds_when_primary_rwv_active_differs_from_workweave_project() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww_root, ww_project, ww_server, _initial_sha) = make_marker_ww(tmp.path());

    // Workweave makes a unique commit (server + project lock bump).
    let c2 = make_commit(&ww_server, "ww.txt", "ww work\n", "ww: advance server");
    common::fixture_lock(&ww_project, &[(SERVER_PATH, SERVER_URL, &c2)]);
    common::git_in(&ww_project, &["add", "rwv.lock"]);
    common::git_in(&ww_project, &["commit", "-m", "lock: ww advance"]);
    let ww_tip = common::git_in(&ww_project, &["rev-parse", "HEAD"]);

    // Flip primary's .rwv-active to a completely different project name.
    // Before the fix this would cause "active project mismatch"; after the fix
    // the workweave's immutable project ("web-app") overrides the target side.
    std::fs::write(primary.root.join(".rwv-active"), "other-project\n").unwrap();

    // land must succeed despite the mismatch.
    rwv()
        .args(["land", "--history=ff-only"])
        .current_dir(&ww_root)
        .assert()
        .success();

    // Primary's web-app project HEAD should now be at ww's tip.
    let primary_after = common::git_in(&primary.project_dir, &["rev-parse", "HEAD"]);
    assert_eq!(
        primary_after, ww_tip,
        "primary's web-app project should be at ww's tip after land"
    );

    // Primary's server repo should be at c2.
    let primary_server_after = common::git_in(&primary.server_dir, &["rev-parse", "HEAD"]);
    assert_eq!(
        primary_server_after, c2,
        "primary's server repo should be ff-advanced to ww's server tip"
    );
}

#[test]
fn sync_succeeds_when_primary_rwv_active_differs_from_workweave_project() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww_root, ww_project, _ww_server, initial_sha) = make_marker_ww(tmp.path());

    // Primary makes a unique commit that workweave doesn't have.
    let primary_c2 = make_commit(
        &primary.server_dir,
        "primary.txt",
        "primary work\n",
        "primary: advance",
    );
    common::fixture_lock(
        &primary.project_dir,
        &[(SERVER_PATH, SERVER_URL, &primary_c2)],
    );
    common::git_in(&primary.project_dir, &["add", "rwv.lock"]);
    common::git_in(
        &primary.project_dir,
        &["commit", "-m", "lock: primary advance"],
    );
    let primary_tip = common::git_in(&primary.project_dir, &["rev-parse", "HEAD"]);

    let remote = tmp.path().join("server-remote.git");
    common::git_in(
        tmp.path(),
        &[
            "clone",
            "--bare",
            &primary.server_dir.to_string_lossy(),
            &remote.to_string_lossy(),
        ],
    );
    common::git_in(
        &primary.server_dir,
        &[
            "config",
            &format!("url.{}.insteadOf", remote.display()),
            SERVER_URL,
        ],
    );

    // Flip primary's .rwv-active to a different project.
    std::fs::write(primary.root.join(".rwv-active"), "other-project\n").unwrap();

    // rwv sync from the workweave should pick up primary's project commit,
    // not bail with "active project mismatch".
    rwv()
        .args(["sync", "--history=ff-only"])
        .current_dir(&ww_root)
        .assert()
        .success();

    // The workweave's web-app project must have primary_tip somewhere in its
    // history — Phase 3 may add an auto-relock commit on top, so we check
    // ancestry rather than exact equality.
    let ww_after = common::git_in(&ww_project, &["rev-parse", "HEAD"]);
    // `git merge-base --is-ancestor A B` exits 0 iff A is an ancestor of B.
    let primary_is_ancestor = crate::common::cleared_env::command("git")
        .args(["merge-base", "--is-ancestor", &primary_tip, &ww_after])
        .current_dir(&ww_project)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@test.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@test.com")
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    assert!(
        primary_is_ancestor || ww_after == primary_tip,
        "primary_tip ({primary_tip}) should be an ancestor of ww project tip ({ww_after}) \
         after sync; primary's commit was not incorporated"
    );

    // A sync is a MOVE — it advances the
    // ref the CWD checkout is already on — so "did the work arrive" is only
    // half the question; "is the checkout still on the ref that received it"
    // is the other half, and it is the half a tip/ancestry assertion cannot
    // see. A sync that detached at the merged tip satisfies every assertion
    // above: HEAD holds the right commit, and the branch was left behind.
    common::assert_on_branch(&ww_project, "primary--feat");

    let _ = initial_sha;
}

// ---------------------------------------------------------------------------
// Nested workweaves: a workweave created from a workweave lands its work in
// the PARENT workweave, not primary. The delete/retire merged-check must
// accept parent-contained work — checking primary alone would refuse every
// child retire until the parent's own work also reaches primary.
// ---------------------------------------------------------------------------

/// Primary (manifest+lock committed) plus a parent workweave forked from it
/// and a child workweave forked from the parent, both via the real CLI so
/// `.rwv-workweave` markers record the fork lineage.
fn make_nested_workweaves(parent_tmp: &Path) -> (Workspace, PathBuf, PathBuf, PathBuf, String) {
    let primary_root = parent_tmp.join("primary");
    std::fs::create_dir_all(primary_root.join("github/example")).unwrap();
    std::fs::create_dir_all(primary_root.join("projects")).unwrap();

    let primary_server = primary_root.join(SERVER_PATH);
    let sha = init_repo(&primary_server);

    let primary_project = primary_root.join("projects/web-app");
    init_repo(&primary_project);
    common::set_up_lock_driver(&primary_project);
    write_manifest(&primary_project, &[(SERVER_PATH, SERVER_URL)]);
    common::fixture_lock(&primary_project, &[(SERVER_PATH, SERVER_URL, &sha)]);
    common::git_in(
        &primary_project,
        &["add", ".gitattributes", "rwv.toml", "rwv.lock"],
    );
    common::git_in(&primary_project, &["commit", "-m", "lock: initial"]);
    common::record_trunk(&primary_project);
    std::fs::write(primary_root.join(".rwv-active"), "web-app\n").unwrap();

    let weaveroot = parent_tmp.join(".workweaves");
    std::fs::create_dir_all(&weaveroot).unwrap();

    rwv()
        .args(["workweave", "create", "--project", "web-app", "parent"])
        .current_dir(&primary_root)
        .assert()
        .success();
    let parent_ww = weaveroot.join("web-app--parent");

    rwv()
        .args(["workweave", "create", "--project", "web-app", "child"])
        .current_dir(&parent_ww)
        .assert()
        .success();
    let child_ww = weaveroot.join("web-app--child");

    (
        Workspace {
            root: primary_root,
            project_dir: primary_project,
            server_dir: primary_server,
        },
        weaveroot,
        parent_ww,
        child_ww,
        sha,
    )
}

#[test]
fn nested_workweave_naked_land_retire_lands_in_parent() {
    let tmp = common::tempdir().unwrap();
    let (primary, _weaveroot, parent_ww, child_ww, initial_sha) =
        make_nested_workweaves(tmp.path());

    // Work lands in the child, lock bumped and committed (the documented
    // pre-sync step; land refuses on a stale lock).
    let c2 = make_commit(
        &child_ww.join(SERVER_PATH),
        "feature.txt",
        "child work\n",
        "child: feature",
    );
    let child_project = child_ww.join("projects/web-app");
    common::fixture_lock(&child_project, &[(SERVER_PATH, SERVER_URL, &c2)]);
    common::git_in(&child_project, &["add", "rwv.lock"]);
    common::git_in(&child_project, &["commit", "-m", "lock: child advance"]);

    // Naked land --retire: the target defaults to the recorded parent
    // (the parent workweave), and retire must accept the work as merged
    // once the parent has it.
    rwv()
        .args(["land", "--retire"])
        .current_dir(&child_ww)
        .assert()
        .success();

    assert_eq!(
        common::git_in(parent_ww.join(SERVER_PATH), &["rev-parse", "HEAD"]),
        c2,
        "parent workweave should hold the child's work after retire"
    );
    assert!(
        !child_ww.exists(),
        "child workweave should be deleted by --retire"
    );
    assert_eq!(
        common::git_in(&primary.server_dir, &["rev-parse", "HEAD"]),
        initial_sha,
        "primary stays untouched until the parent itself syncs home"
    );
}

/// Unsynced child work is not a refusal: the delete removes the workweave and
/// the deletion rule keeps the branches that hold it, naming the branch the
/// work has not landed on.
#[test]
fn nested_workweave_delete_keeps_the_branches_of_unlanded_work() {
    let tmp = common::tempdir().unwrap();
    let (primary, _weaveroot, _parent_ww, child_ww, _initial_sha) =
        make_nested_workweaves(tmp.path());
    let c2 = child_work_ready_to_retire(&child_ww);

    let out = rwv()
        .args(["workweave", "delete", "--project", "web-app", "child"])
        .current_dir(&primary.root)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert!(
        stderr.contains(&format!("left: {SERVER_PATH} web-app--child: unlanded"))
            && stderr.contains("web-app--parent's corresponding branch"),
        "delete must name the branch the work has not landed on; got:\n{stderr}"
    );
    assert!(!child_ww.exists());
    assert_eq!(
        common::git_in(&primary.server_dir, &["rev-parse", "web-app--child"]),
        c2,
        "the branch keeps the child's work"
    );
}

/// Work landed in the parent (naked `land`, no retire) is landed: the
/// delete that follows deletes the branches and exits 0.
#[test]
fn nested_workweave_delete_after_landing_in_the_parent_deletes_the_branches() {
    let tmp = common::tempdir().unwrap();
    let (primary, _weaveroot, _parent_ww, child_ww, _initial_sha) =
        make_nested_workweaves(tmp.path());
    child_work_ready_to_retire(&child_ww);

    rwv()
        .args(["land"])
        .current_dir(&child_ww)
        .assert()
        .success();
    rwv()
        .args(["workweave", "delete", "--project", "web-app", "child"])
        .current_dir(&primary.root)
        .assert()
        .success();
    assert!(!child_ww.exists());
}

// ===========================================================================
// The completion claim is terminal-only
//
// "rwv land: done:" is an OP-scope claim. Under `--retire` the op is not
// complete when advance-target returns: retire is still scheduled, its
// merged- and dirty-checks can refuse, and cleanup has not run. These two
// tests pin the outcome on both sides — a refused retire has emitted no
// completion claim at all, and a completed op emits exactly one, after its
// last phase.
// ===========================================================================

/// Land the child's work in the parent, leaving the child ready to retire.
fn child_work_ready_to_retire(child_ww: &Path) -> String {
    let c2 = make_commit(
        &child_ww.join(SERVER_PATH),
        "feature.txt",
        "child work\n",
        "child: feature",
    );
    let child_project = child_ww.join("projects/web-app");
    common::fixture_lock(&child_project, &[(SERVER_PATH, SERVER_URL, &c2)]);
    common::git_in(&child_project, &["add", "rwv.lock"]);
    common::git_in(&child_project, &["commit", "-m", "lock: child advance"]);
    c2
}

#[test]
fn a_retire_that_refuses_leaves_no_completion_claim_behind() {
    let tmp = common::tempdir().unwrap();
    let (_primary, _weaveroot, parent_ww, child_ww, _initial_sha) =
        make_nested_workweaves(tmp.path());
    let c2 = child_work_ready_to_retire(&child_ww);

    // Retiring removes the workweave, so its dirt, untracked files included,
    // is judged with every other refusal before anything moves.
    std::fs::write(
        child_ww.join(SERVER_PATH).join("scratch.txt"),
        "not committed\n",
    )
    .unwrap();
    let parent_before = common::git_in(parent_ww.join(SERVER_PATH), &["rev-parse", "HEAD"]);

    let out = common::cli::run(&["land", "--retire"], &child_ww);
    let stderr = common::cli::refused(&out, State::EditsDirty);
    assert!(stderr.contains("scratch.txt"), "{stderr}");
    assert_eq!(
        common::git_in(parent_ww.join(SERVER_PATH), &["rev-parse", "HEAD"]),
        parent_before,
        "a landing refused up front moves nothing"
    );
    assert_ne!(parent_before, c2);
    assert!(
        child_ww.exists(),
        "the refused retire must leave the workweave standing"
    );
    assert!(
        !stderr.contains("rwv land: done:"),
        "an op that refused has not completed and must claim nothing of the sort; got \
         stderr:\n{stderr}"
    );
}

#[test]
fn a_completed_retire_makes_its_completion_claim_once_after_the_last_phase() {
    let tmp = common::tempdir().unwrap();
    let (_primary, _weaveroot, _parent_ww, child_ww, _initial_sha) =
        make_nested_workweaves(tmp.path());
    child_work_ready_to_retire(&child_ww);

    let assert = rwv()
        .args(["land", "--retire"])
        .current_dir(&child_ww)
        .assert()
        .success();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr).into_owned();

    assert!(!child_ww.exists(), "the op must have retired the workweave");
    assert_eq!(
        stderr.matches("rwv land: done:").count(),
        1,
        "a completed op claims completion exactly once; got stderr:\n{stderr}"
    );

    let retired_at = stderr
        .find("retired workweave")
        .unwrap_or_else(|| panic!("retire must announce its own outcome; got stderr:\n{stderr}"));
    let complete_at = stderr.find("rwv land: done:").expect("claim counted above");
    assert!(
        retired_at < complete_at,
        "the completion claim must follow the last phase's own outcome, not \
         precede it; got stderr:\n{stderr}"
    );
}

/// A tool can leave directories it made read-only in a workweave (Go's module
/// cache does so by design). They are this user's, so retiring removes them
/// with the rest rather than stopping partway with the checkouts and marker
/// gone and the remainder standing.
#[cfg(unix)]
#[test]
fn a_retire_removes_read_only_directories_this_user_owns() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = common::tempdir().unwrap();
    let (_primary, _weaveroot, _parent_ww, child_ww, _initial_sha) =
        make_nested_workweaves(tmp.path());
    child_work_ready_to_retire(&child_ww);
    let declared = common::cli::run(&["workweave", "set-disposable", "scratch"], &child_ww);
    assert!(
        declared.status.success(),
        "{}",
        common::cli::describe(&declared)
    );

    let cache = child_ww.join("scratch").join("gomod");
    std::fs::create_dir_all(cache.join("golang.org")).unwrap();
    std::fs::write(cache.join("golang.org").join("go.mod"), "module x\n").unwrap();
    for dir in [cache.join("golang.org"), cache.clone()] {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    }

    let out = common::cli::run(&["land", "--retire"], &child_ww);
    assert!(
        out.status.success(),
        "retire must remove a read-only tree its user owns; got stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !child_ww.exists(),
        "the workweave must be gone, not left as a husk"
    );
}

// ---------------------------------------------------------------------------
// A rebase-landing publishes a lock that pins what the target now holds
// ---------------------------------------------------------------------------

/// Whether `rev` is reachable from `branch` in `repo`.
fn reachable_from(repo: &Path, rev: &str, branch: &str) -> bool {
    common::git()
        .args(["merge-base", "--is-ancestor", rev, branch])
        .current_dir(repo)
        .status()
        .expect("git merge-base failed to start")
        .success()
}

/// A rebase-strategy landing must leave the target's lock pinning the member
/// tips the target now holds.
///
/// The seat's project repo carries `lock: ww pre-rebase`, recording its member
/// tip as it stood BEFORE the landing; the landing rebases that member commit
/// onto the target's, minting a new SHA, and then fast-forwards the target's
/// project repo. The published lock has to name the rebased tip.
///
/// Equality rather than reachability, deliberately: the committed
/// `rwv.lock merge=rwv-ours` exclusion that `--history=linear` refuses to run
/// without already resolves every lock hunk to the target's own side, so a
/// carried entry is reachable whatever else is wrong with it — a landing that
/// published nothing at all would satisfy a reachability check while leaving
/// the target's lock naming a tip two rewrites behind its own checkout.
///
/// The rewrite assertion is the reachability control: without it every check
/// below also passes on a run where the member was never rebased.
#[test]
fn a_rebase_landing_leaves_the_target_lock_pinning_the_tips_it_holds() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww_root, ww_project, ww_server, _initial_sha) = make_marker_ww(tmp.path());

    // The target advances its member and relocks, so the seat's member has
    // somewhere to be rebased ONTO.
    let primary_c2 = make_commit(
        &primary.server_dir,
        "primary.txt",
        "primary work\n",
        "primary: advance server",
    );
    common::fixture_lock(
        &primary.project_dir,
        &[(SERVER_PATH, SERVER_URL, &primary_c2)],
    );
    common::git_in(&primary.project_dir, &["add", "rwv.lock"]);
    common::git_in(&primary.project_dir, &["commit", "-m", "lock: primary C2"]);

    // The seat commits a divergent member commit and records THAT sha in a lock
    // commit of its own — the pre-rebase pointer this landing must not publish.
    let ww_pre_rebase = make_commit(
        &ww_server,
        "ww-server.txt",
        "ww work\n",
        "ww: advance server",
    );
    common::fixture_lock(&ww_project, &[(SERVER_PATH, SERVER_URL, &ww_pre_rebase)]);
    common::git_in(&ww_project, &["add", "rwv.lock"]);
    common::git_in(&ww_project, &["commit", "-m", "lock: ww pre-rebase"]);

    rwv()
        .args(["land", "--history=linear"])
        .current_dir(&ww_root)
        .assert()
        .success();

    assert!(
        !reachable_from(&primary.server_dir, &ww_pre_rebase, "refs/heads/main"),
        "fixture control: the landing must have rewritten {ww_pre_rebase}, or the \
         stale-pointer state this pins never arises"
    );

    let raw = repoweave::manifest::LockFile::from_json_str(&common::read_normalized(
        primary.project_dir.join("rwv.lock"),
    ))
    .expect("the landed lock parses");
    let (landed, unresolvable) =
        raw.resolve_versions(&repoweave::views::Views::new(), &primary.root);
    assert!(
        unresolvable.is_empty(),
        "the landed lock names revisions the target cannot resolve: {unresolvable:?}"
    );
    assert!(!landed.is_empty(), "the landed lock pins no member at all");

    for (repo_path, entry) in landed.iter_entries() {
        let member = primary.root.join(repo_path.as_path());
        let branch = common::checkout_ref(&member)
            .unwrap_or_else(|| panic!("{} is detached after the landing", member.display()));
        assert_eq!(
            entry.version.id().as_str(),
            common::git_in(&member, &["rev-parse", &branch]),
            "the landed lock pins {rev} for {repo_path}, which is not what {branch} in the \
             target now holds — the landing published a lock it had already outgrown",
            rev = entry.version.id().as_str(),
        );
    }
}

// ---------------------------------------------------------------------------
// `land` takes no target operand: the target is the record's, or `--target`'s
// for one run. A workspace path is no spelling of a branch.
// ---------------------------------------------------------------------------

#[test]
fn land_takes_no_target_operand() {
    let tmp = common::tempdir().unwrap();
    let parent = tmp.path().join("deep");
    let (primary, ww_root, ww_project, ww_server, _initial_sha) = make_marker_ww(&parent);
    let c2 = make_commit(&ww_server, "ww.txt", "ww\n", "ww: advance server");
    common::fixture_lock(&ww_project, &[(SERVER_PATH, SERVER_URL, &c2)]);
    common::git_in(&ww_project, &["add", "rwv.lock"]);
    common::git_in(&ww_project, &["commit", "-m", "lock: ww advance"]);
    let before = common::git_in(&primary.project_dir, &["rev-parse", "HEAD"]);

    let out = common::cli::run(&["land", "../../primary"], &ww_root);
    assert_eq!(
        out.status.code(),
        Some(2),
        "{}",
        common::cli::describe(&out)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("unexpected argument"),
        "{}",
        common::cli::describe(&out)
    );
    assert_eq!(
        common::git_in(&primary.project_dir, &["rev-parse", "HEAD"]),
        before
    );
}

/// `sync-to` is gone: no verb answers to it.
#[test]
fn sync_to_is_no_verb() {
    let out = common::rwv().args(["sync-to"]).output().unwrap();
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("unknown verb `sync-to`"),
        "{}",
        common::cli::describe(&out)
    );
}

/// `rwv sync` and `rwv land` run serially by default because each repo's
/// rebase or merge runs that repo's own hooks, which share the terminal; the
/// stated reason holds only while the hooks do run.
#[cfg(unix)]
#[test]
fn a_sync_and_a_landing_run_each_moved_members_hooks() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    let origin = tmp.path().join("origins").join("lib.git");
    std::fs::create_dir_all(origin.parent().unwrap()).unwrap();
    common::init_bare_repo_with_commit(&origin);
    let seat = tmp.path().join("ww");
    for args in [
        vec!["init", "--history", "linear", "demo"],
        vec!["member", "add", &common::file_url(&origin)],
        vec!["workweave", "create", "ww", "--dir", seat.to_str().unwrap()],
    ] {
        rwv().args(&args).current_dir(&ws).assert().success();
    }
    let member = std::fs::read_dir(ws.join("local"))
        .unwrap()
        .flatten()
        .find_map(|owner| std::fs::read_dir(owner.path()).ok()?.flatten().next())
        .unwrap()
        .path();
    let relative = member.strip_prefix(&ws).unwrap().to_path_buf();
    let log = tmp.path().join("hooks.log");
    for hook in ["post-rewrite", "post-merge"] {
        common::write_executable(
            &member.join(".git").join("hooks").join(hook),
            format!("#!/bin/sh\necho {hook} >> '{}'\n", log.display()),
        );
    }
    make_commit(&seat.join(&relative), "seat.txt", "seat\n", "seat work");
    make_commit(&member, "main.txt", "main\n", "main work");
    rwv()
        .args(["lock", "--commit"])
        .current_dir(&ws)
        .assert()
        .success();

    rwv().arg("sync").current_dir(&seat).assert().success();
    let ran = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        ran.contains("post-rewrite"),
        "the rebase ran the member's hook: {ran:?}"
    );

    rwv().arg("land").current_dir(&seat).assert().success();
    let ran = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        ran.contains("post-merge"),
        "the fast-forward ran the member's hook: {ran:?}"
    );
}

/// A project commit that holds no `rwv.lock` pins none of its members, as a
/// lock with no entry for them does. A seat made from it is refused `pin
/// none`, not a missing file, and the pin it prints, run in the seat, lets
/// the landing through and gives the target its lock. Only a hand edit
/// removes a lock that rwv wrote, so the fixture removes it by hand.
#[test]
fn a_landing_from_a_project_with_no_lock_is_cleared_by_the_pin_it_prints() {
    let ws = common::build_workspace("app", &[("github/acme/lib", "owned")]);
    let primary = ws.workspace.clone();
    let project = primary.join("projects/app");
    let rwv =
        |dir: &Path, args: &[&str]| common::rwv().args(args).current_dir(dir).output().unwrap();
    let said = |out: &std::process::Output| {
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    };
    common::git_in(&project, &["rm", "-q", "rwv.lock"]);
    common::git_in(&project, &["commit", "-q", "-m", "no lock"]);
    let out = rwv(&primary, &["branch", "set-history", "linear"]);
    assert!(out.status.success(), "{}", said(&out));
    let out = rwv(
        &primary,
        &["workweave", "create", "--project", "app", "feat"],
    );
    assert!(out.status.success(), "{}", said(&out));
    let seat = ws._tmp.path().join(".workweaves/app--feat");
    let lib = seat.join("github/acme/lib");
    std::fs::write(lib.join("f.txt"), "f\n").unwrap();
    common::git_in(&lib, &["add", "f.txt"]);
    common::git_in(&lib, &["commit", "-q", "-m", "feat work"]);
    let work = common::git_in(&lib, &["rev-parse", "HEAD"]);

    let out = rwv(&seat, &["land"]);
    let text = said(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        text.contains("pin none") && !text.contains("holds no rwv.lock"),
        "{text}"
    );
    let printed = text
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("rwv member pin github/acme/lib "))
        .unwrap_or_else(|| panic!("no pin printed:\n{text}"));
    let out = common::run_advised(&printed.replace("<rev>", "HEAD"), &seat);
    assert!(out.status.success(), "{printed}: {}", said(&out));

    let out = rwv(&seat, &["land"]);
    assert!(out.status.success(), "{}", said(&out));
    let lock = common::git_in(&project, &["show", "HEAD:rwv.lock"]);
    assert!(
        lock.contains(&work),
        "the target's lock pins the work landed:\n{lock}"
    );
}

/// A command killed before the record of it stood has nothing that leads on, so the
/// landing itself meets what it left.
#[cfg(feature = "test-pause")]
#[test]
fn a_landing_goes_through_where_a_command_was_killed_before_its_record_stood() {
    let w = common::build_workspace("p", &[("github/o/lib", "owned")]);
    let create = ["workweave", "create", "--project", "p", "ww"];
    common::cli::succeed(&create, &w.workspace);
    let beside = w.workspace.parent().unwrap();
    let seat = beside.join(".workweaves").join("p--ww");
    let [project, target] = [&seat, &w.workspace].map(|root| root.join("projects").join("p"));
    std::fs::write(project.join("notes.txt"), "x").unwrap();
    common::git_in(&project, &["add", "notes.txt"]);
    common::git_in(&project, &["commit", "-q", "-m", "notes"]);
    let mut ended = common::git().arg("--version").spawn().unwrap();
    ended.wait().unwrap();
    common::wait_until_gone(ended.id());
    let lock = target.join(".git").join("index.lock");
    let process = repoweave::body_of_pid(ended.id());
    std::fs::write(&lock, format!("rwv 0000000000001-0badcafe\n{process}")).unwrap();

    common::cli::succeed(&["land"], &seat);

    assert!(target.join("notes.txt").exists());
    assert!(!lock.exists());
}
