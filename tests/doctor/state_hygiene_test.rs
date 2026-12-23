//! Tests for `rwv doctor`'s state-hygiene checks.
//!
//! Exercises the three check kinds:
//!
//!   1. `stale-checkout-registration` — registered worktree whose path is
//!      gone. `--fix` drops the registration (information-preserving:
//!      the only state dropped is a pointer to an already-missing dir).
//!   2. `op-stopped` — a `.rwv-op` file is present at a workspace
//!      root. **Report-only forever** — never auto-fixed.
//!   3. `orphaned-starting-state` — a `refs/rwv/pre-op/<op-id>` ref whose
//!      op-id is not present in any live `.rwv-op` file. Classified
//!      into:
//!        - `redundant` (starting state tip reachable from current HEAD) →
//!          `--fix` may drop.
//!        - `live` (starting state tip not reachable) → `--fix` keeps the
//!          commits as a restore point, then drops the starting state; the ref is the
//!          last anchor for unreachable commits, and a tombstone an
//!          earlier release left is one.
//!
//! Each kind has a fixture test asserting the report shape, and the
//! `--fix` behavior (where applicable) is exercised plus its
//! idempotence checked.

use assert_cmd::Command;
use std::path::{Path, PathBuf};

use crate::common;
use crate::common::ENGINE;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Create a minimal workspace directory with `github/` and `projects/`.
/// Returns the workspace root path.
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
    run(&["rev-parse", "HEAD"], path)
}

/// Add an empty commit and return its SHA.
fn add_empty_commit(path: &Path, msg: &str) -> String {
    let out = common::git()
        .args(["commit", "--allow-empty", "-m", msg])
        .current_dir(path)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@test.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@test.com")
        .output()
        .expect("git commit failed to start");
    assert!(
        out.status.success(),
        "git commit --allow-empty failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = common::git()
        .args(["rev-parse", "HEAD"])
        .current_dir(path)
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// Write a minimal `rwv.toml` listing a single repo.
fn write_manifest(project_dir: &Path, repos: &[(&str, &str)]) {
    std::fs::create_dir_all(project_dir).unwrap();
    let mut manifest_toml = String::from("history = \"linear\"\n[repositories]\n");
    for (repo_path, url) in repos {
        manifest_toml.push_str(&format!(
            "[repositories.\"{repo_path}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\nrole = \"owned\"\n"
        ));
    }
    std::fs::write(project_dir.join("rwv.toml"), &manifest_toml).unwrap();
}

/// File a checkout starting state under `op_id` pointing at the given SHA.
fn add_savepoint(repo: &Path, op_id: &str, sha: &str) {
    common::savepoint::plant_at(repo, op_id, sha);
}

/// Read whether a starting state under `op_id` is filed.
fn savepoint_exists(repo: &Path, op_id: &str) -> bool {
    !common::savepoint::under(repo, op_id).is_empty()
}

/// Register a worktree at `wt_path` and immediately delete its on-disk
/// directory so the registration is `prunable` per
/// `git worktree list --porcelain`.
fn make_stale_worktree(repo: &Path, wt_path: &Path) {
    let wt_str = wt_path.to_str().unwrap();
    let out = common::git()
        .args(["worktree", "add", "-q", wt_str, "-b", "stale-wt-branch"])
        .current_dir(repo)
        .output()
        .expect("git worktree add failed to start");
    assert!(
        out.status.success(),
        "git worktree add failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Hand-delete the directory so the registration is left behind.
    std::fs::remove_dir_all(wt_path).unwrap();
}

/// Build an `rwv` `Command` whose `current_dir` is set so tests never
/// accidentally pick up the real workspace.
fn rwv_cmd() -> Command {
    let mut cmd = common::rwv();
    cmd.current_dir(std::env::temp_dir());
    cmd
}

/// Write a `.rwv-op` v2 owner record by hand (the sync machine writes the same shape,
/// but we don't want to drive a real sync to produce one).
fn write_op_state(workspace_dir: &Path, op_id: &str) {
    write_op_state_for_verb(workspace_dir, op_id, "sync");
}

/// As [`write_op_state`], for an op started by `verb`.
fn write_op_state_for_verb(workspace_dir: &Path, op_id: &str, verb: &str) {
    let json = format!(
        "{{\"id\": \"{op_id}\", \"verb\": \"{verb}\", \"history\": null, \"project\": \"web-app\", \
         \"source\": \"/tmp/src\", \"target\": \"/tmp/tgt\", \"retire\": false, \
         \"phase\": \"replay\", \
         \"backends\": {{\"(project)\": \"git\"}}, \"engine\": \"{ENGINE}\", \"started_at\": \"2026-01-01T00:00:00Z\", \"schema\": 11, \"release\": \"0.0.0\", \"take_in\": null}}",
    );
    std::fs::write(workspace_dir.join(".rwv-op"), json).unwrap();
}

// ===========================================================================
// 1. stale-checkout-registration
// ===========================================================================

/// Scenario: a manifest repo has a worktree registration whose on-disk
/// directory has been hand-deleted. `rwv doctor` must report
/// stale-checkout-registration; `--fix` must drop the registration
/// and a re-run must be clean (idempotent).
#[test]
fn stale_checkout_registration_reported_and_fixable() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    init_git_repo(&repo_abs);

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_rel, "https://github.com/acme/server.git")],
    );

    // Register a worktree, then delete its directory so the registration
    // is `prunable` per `git worktree list --porcelain`.
    let stale_wt = tmp.path().join("stale-wt");
    make_stale_worktree(&repo_abs, &stale_wt);

    // Without --fix: doctor reports the stale registration.
    let out = rwv_cmd().arg("doctor").current_dir(&root).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("stale-checkout-registration"),
        "doctor should report stale-checkout-registration; got:\n{stdout}"
    );

    // With --fix: doctor prunes the registration.
    let out = rwv_cmd()
        .args(["doctor", "--fix"])
        .current_dir(&root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("[fixed]") && stdout.contains("stale-checkout-registration"),
        "doctor --fix should announce the prune; got:\n{stdout}"
    );

    // Re-run: clean (idempotent).
    let out = rwv_cmd().arg("doctor").current_dir(&root).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("stale-checkout-registration"),
        "after --fix, doctor should not re-report; got:\n{stdout}"
    );
}

/// A registration whose directory stands without its `.git` file is one git
/// calls prunable, but the directory's files may be the operator's: `--fix`
/// keeps the registration and says so. Following the advice — move the
/// directory away, run `--fix` — clears the finding and keeps the files.
#[test]
fn a_registration_whose_directory_stands_is_kept_until_the_directory_moves() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    init_git_repo(&repo_abs);
    write_manifest(
        &root.join("projects").join("my-app"),
        &[(repo_rel, "https://github.com/acme/server.git")],
    );
    let worktree = tmp.path().join("unlinked-wt");
    common::git_in(
        &repo_abs,
        &[
            "worktree",
            "add",
            "-q",
            worktree.to_str().unwrap(),
            "-b",
            "unlinked",
        ],
    );
    std::fs::remove_file(worktree.join(".git")).unwrap();
    std::fs::write(worktree.join("work.txt"), "keep\n").unwrap();
    let registered = || {
        common::git_in(&repo_abs, &["worktree", "list", "--porcelain"])
            .lines()
            .filter_map(|line| line.strip_prefix("worktree "))
            .any(|path| Path::new(path) == worktree)
    };

    let out = rwv_cmd()
        .args(["doctor", "--fix"])
        .current_dir(&root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("[warning: stale-checkout-registration/directory-stands]")
            && stdout.contains("so `rwv doctor --fix` keeps its registration")
            && !stdout.contains("[fixed] core: stale-checkout-registration"),
        "{stdout}"
    );
    assert!(registered(), "{stdout}");
    assert!(worktree.join("work.txt").exists());

    let moved = tmp.path().join("moved-aside");
    std::fs::rename(&worktree, &moved).unwrap();
    let out = rwv_cmd()
        .args(["doctor", "--fix"])
        .current_dir(&root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("[fixed] core: stale-checkout-registration for"),
        "{stdout}"
    );
    assert!(!registered(), "{stdout}");
    assert!(moved.join("work.txt").exists());

    let out = rwv_cmd().arg("doctor").current_dir(&root).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("stale-checkout-registration"), "{stdout}");
}

// ===========================================================================
// 2. op-stopped (report-only forever)
// ===========================================================================

/// A `.rwv-op` file at the workspace root is reported. `--fix` does NOT
/// remove it — the file may belong to a sync in flight in another
/// terminal that needs to roll back.
#[test]
fn op_stopped_reported_untouched_by_fix() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_rel = "github/acme/server";
    init_git_repo(&root.join(repo_rel));
    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_rel, "https://github.com/acme/server.git")],
    );

    // Hand-write a `.rwv-op` file with a synthetic op_id.
    write_op_state(&root, "9999999999999999999");

    // Without --fix: doctor reports op-stopped.
    let out = rwv_cmd().arg("doctor").current_dir(&root).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(": op-stopped — an rwv ") && stdout.contains(" is stopped here since "),
        "doctor should report op-stopped, naming the stop; got:\n{stdout}"
    );
    assert!(!stdout.contains("stale-op-state"), "{stdout}");
    assert!(
        stdout.contains("rwv abort") || stdout.contains("--continue"),
        "report should mention the resolution path; got:\n{stdout}"
    );

    // With --fix: the file is left in place and the report still fires.
    let out = rwv_cmd()
        .args(["doctor", "--fix"])
        .current_dir(&root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("op-stopped"),
        "doctor --fix must still report op-stopped (never auto-fixed); got:\n{stdout}"
    );
    assert!(
        root.join(".rwv-op").exists(),
        "doctor --fix must not delete the .rwv-op file"
    );
}

/// Every verb the published doctor schema admits on a op-stopped
/// finding, read out of the generated artifact rather than restated here.
fn published_op_verbs() -> Vec<String> {
    let schema_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/reference/schemas/doctor.json");
    let schema: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&schema_path).expect("read doctor schema"))
            .expect("parse doctor schema");
    schema["definitions"]["OpVerb"]["oneOf"]
        .as_array()
        .expect("doctor schema must define OpVerb as a oneOf")
        .iter()
        .map(|variant| {
            variant["enum"][0]
                .as_str()
                .expect("each OpVerb variant is a single-token string enum")
                .to_owned()
        })
        .collect()
}

fn resume_words(verb: &str) -> String {
    match verb {
        "update-remote" => "update --remote".to_owned(),
        "member-move" => "member move".to_owned(),
        other => other.to_owned(),
    }
}

/// An op is only resumable under the verb that started it — running
/// `rwv sync --continue` against a stalled `land` earns the verb-mismatch
/// refusal. So the finding has to name the record's own verb, and must not
/// name any other.
#[test]
fn op_stopped_hint_names_the_verb_that_started_the_op() {
    let verbs = published_op_verbs();
    assert!(
        verbs.len() >= 2,
        "read {} verbs out of the doctor schema — with fewer than two the \
         cross-verb assertion below is vacuous; got {verbs:?}",
        verbs.len()
    );

    for verb in &verbs {
        let tmp = common::tempdir().unwrap();
        let root = make_workspace(tmp.path(), "ws");
        let repo_rel = "github/acme/server";
        init_git_repo(&root.join(repo_rel));
        write_manifest(
            &root.join("projects").join("my-app"),
            &[(repo_rel, "https://github.com/acme/server.git")],
        );
        write_op_state_for_verb(&root, "9999999999999999999", verb);

        let out = rwv_cmd().arg("doctor").current_dir(&root).output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);

        assert!(
            stdout.contains(&format!("`rwv {} --continue`", resume_words(verb))),
            "a stalled `{verb}` op must be reported with its own resume \
             command; got:\n{stdout}"
        );
        for other in verbs.iter().filter(|o| *o != verb) {
            assert!(
                !stdout.contains(&format!("`rwv {} --continue`", resume_words(other))),
                "a stalled `{verb}` op must not be reported with `{other}`'s \
                 resume command; got:\n{stdout}"
            );
        }
    }
}

// ===========================================================================
// 3. orphaned-savepoint — Redundant (safe class)
// ===========================================================================

/// A starting state ref pointing at the current HEAD (so the tip is reachable
/// from the current branch — trivially redundant). `--fix` drops the
/// ref; a re-run is clean.
#[test]
fn orphaned_savepoint_redundant_fixable() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    let head_sha = init_git_repo(&repo_abs);

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_rel, "https://github.com/acme/server.git")],
    );

    // Savepoint at the current HEAD → reachable from HEAD → Redundant.
    let op_id = "111111111111111111";
    add_savepoint(&repo_abs, op_id, &head_sha);

    // Without --fix: reported as redundant.
    let out = rwv_cmd().arg("doctor").current_dir(&root).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("orphaned-starting-state"),
        "doctor should report orphaned-starting-state; got:\n{stdout}"
    );
    assert!(
        stdout.contains("redundant") || stdout.contains("safe to --fix"),
        "redundant orphaned-starting-state should be marked safe to --fix; got:\n{stdout}"
    );
    assert!(
        savepoint_exists(&repo_abs, op_id),
        "starting state must still exist before --fix"
    );

    // With --fix: dropped.
    let out = rwv_cmd()
        .args(["doctor", "--fix"])
        .current_dir(&root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("[fixed]") && stdout.contains("orphaned-starting-state"),
        "doctor --fix should drop the redundant starting state; got:\n{stdout}"
    );
    assert!(
        !savepoint_exists(&repo_abs, op_id),
        "starting state must be gone after --fix"
    );

    // Re-run: clean (idempotent).
    let out = rwv_cmd().arg("doctor").current_dir(&root).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("orphaned-starting-state"),
        "after --fix, no orphaned-starting-state should remain; got:\n{stdout}"
    );
}

// ===========================================================================
// 4. orphaned-savepoint — Live (unreachable, converted to a backup)
// ===========================================================================

/// The restore points `rwv restore-point list --json` reports for `repo_rel`, as
/// `(name, tip)`.
fn backups_of(root: &Path, repo_rel: &str) -> Vec<(String, String)> {
    let out = rwv_cmd()
        .args(["restore-point", "list", "--json", "--project", "my-app"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "restore-point list failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    json["repos"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["path"] == repo_rel)
        .flat_map(|r| r["restore_points"].as_array().unwrap().clone())
        .map(|b| {
            (
                b["name"].as_str().unwrap().to_owned(),
                b["tip"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

/// A starting state pointing at a commit no longer reachable from the current
/// branch (the branch was reset back, leaving the starting state as the only
/// pointer to the discarded work) is what a tombstone an earlier release's
/// `--discard-local-commits` left looks like once its op has ended.
/// `--fix` turns it into a restore point: the commits stay reachable, `rwv restore-point`
/// lists and drops it, and until then nothing reads the starting state as one.
#[test]
fn orphaned_savepoint_live_is_converted_to_a_backup_by_fix() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    let first_sha = init_git_repo(&repo_abs);

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_rel, "https://github.com/acme/server.git")],
    );

    let later_sha = add_empty_commit(&repo_abs, "later");
    let op_id = "222222222222222222";
    add_savepoint(&repo_abs, op_id, &later_sha);
    let out = common::git()
        .args(["update-ref", "refs/heads/main", &first_sha])
        .current_dir(&repo_abs)
        .output()
        .unwrap();
    assert!(out.status.success());

    assert!(savepoint_exists(&repo_abs, op_id));
    let is_anc = common::git()
        .args(["merge-base", "--is-ancestor", &later_sha, &first_sha])
        .current_dir(&repo_abs)
        .status()
        .map(|s| s.success())
        .unwrap_or(true);
    assert!(
        !is_anc,
        "test setup invariant: starting state tip must NOT be reachable from HEAD"
    );

    // Without --fix: reported as live, and not read as a backup.
    let out = rwv_cmd().arg("doctor").current_dir(&root).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("orphaned-starting-state"),
        "live orphaned-starting-state should be reported; got:
{stdout}"
    );
    assert!(
        stdout.contains("no live ref anchors") && stdout.contains("keeps them as restore points"),
        "live finding should say that `--fix` keeps the commits as a restore point; got:
{stdout}"
    );
    assert_eq!(
        backups_of(&root, repo_rel),
        vec![],
        "no restore point reads a starting state as one before --fix converts it"
    );

    // With --fix: the savepoint becomes a backup holding the same commit.
    let out = rwv_cmd()
        .args(["doctor", "--fix"])
        .current_dir(&root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("[fixed]") && stdout.contains("kept as a restore point"),
        "doctor --fix should say it kept the starting state as a restore point; got:
{stdout}"
    );
    assert!(
        !savepoint_exists(&repo_abs, op_id),
        "the starting state is dropped once its commits are kept"
    );
    let kept = backups_of(&root, repo_rel);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(
        kept[0].1, later_sha,
        "the restore point holds the starting state's tip"
    );
    assert!(
        kept[0].0.starts_with("HEAD/"),
        "a starting state names no branch, so its restore point is a HEAD's: {kept:?}"
    );

    // Re-run reports clean, and a second --fix changes nothing.
    let out = rwv_cmd().arg("doctor").current_dir(&root).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("orphaned-starting-state"),
        "after --fix, no orphaned-starting-state should remain; got:
{stdout}"
    );
    let _ = rwv_cmd()
        .args(["doctor", "--fix"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert_eq!(backups_of(&root, repo_rel), kept);

    // The backup is `rwv backup`'s: dropped by name.
    let out = rwv_cmd()
        .args([
            "restore-point",
            "drop",
            repo_rel,
            &kept[0].0,
            "--project",
            "my-app",
        ])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "restore-point drop failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(backups_of(&root, repo_rel), vec![]);
}

// ===========================================================================
// 5. Combined --fix idempotence across all three kinds
// ===========================================================================

/// All three check kinds firing at once: a stale worktree registration, a
/// live `.rwv-op` file, a redundant starting state, and a live starting state. A
/// single `--fix` pass must:
///   - Prune the stale worktree.
///   - Drop the redundant starting state.
///   - Keep the live starting state's commits as a restore point, and drop the starting state.
///   - Leave the `.rwv-op` untouched.
///
/// A second `--fix` pass must be a no-op (idempotent).
#[test]
fn fix_is_idempotent_across_all_three_kinds() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    let head_sha = init_git_repo(&repo_abs);

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_rel, "https://github.com/acme/server.git")],
    );

    // (a) Stale worktree registration.
    let stale_wt = tmp.path().join("stale-wt");
    make_stale_worktree(&repo_abs, &stale_wt);

    // (b) Live .rwv-op file.
    write_op_state(&root, "9999999999999999999");

    // (c) Redundant savepoint (tip == HEAD).
    let redundant_op = "111111111111111111";
    add_savepoint(&repo_abs, redundant_op, &head_sha);

    // (d) Live (unreachable-tip) savepoint.
    let later = add_empty_commit(&repo_abs, "later");
    let live_op = "222222222222222222";
    add_savepoint(&repo_abs, live_op, &later);
    // Reset main back to head_sha so `later` is unreachable.
    let out = common::git()
        .args(["update-ref", "refs/heads/main", &head_sha])
        .current_dir(&repo_abs)
        .output()
        .unwrap();
    assert!(out.status.success());

    // First --fix pass.
    let _ = rwv_cmd()
        .args(["doctor", "--fix"])
        .current_dir(&root)
        .output()
        .unwrap();

    // Stale worktree: pruned. The `prunable` line should be gone.
    let out = common::git()
        .args(["worktree", "list", "--porcelain"])
        .current_dir(&repo_abs)
        .output()
        .unwrap();
    let porc = String::from_utf8_lossy(&out.stdout);
    assert!(
        !porc.contains("prunable"),
        "first --fix must prune the stale registration; porcelain:\n{porc}"
    );
    // .rwv-op untouched.
    assert!(
        root.join(".rwv-op").exists(),
        "first --fix must NOT delete .rwv-op"
    );
    // Redundant savepoint gone.
    assert!(
        !savepoint_exists(&repo_abs, redundant_op),
        "first --fix must drop the redundant starting state"
    );
    // Live savepoint converted: its commits are a backup now.
    assert!(
        !savepoint_exists(&repo_abs, live_op),
        "first --fix must convert the live starting state"
    );
    assert_eq!(
        backups_of(&root, repo_rel)
            .into_iter()
            .map(|(_, tip)| tip)
            .collect::<Vec<_>>(),
        vec![later.clone()],
        "first --fix must keep the live starting state's commits as a restore point"
    );

    // Second --fix pass — must be a no-op. The only finding that should
    // surface is the op-stopped report (still present); nothing should
    // change on disk.
    let out = rwv_cmd()
        .args(["doctor", "--fix"])
        .current_dir(&root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("stale-checkout-registration"),
        "stale-checkout-registration should be gone after first --fix; got:\n{stdout}"
    );
    // Live op-state must still surface; the converted savepoint must not.
    assert!(
        stdout.contains("op-stopped"),
        "live op-state must continue to be reported; got:\n{stdout}"
    );
    assert!(
        !stdout.contains("orphaned-starting-state"),
        "a converted starting state is not reported again; got:\n{stdout}"
    );
    // And nothing moved.
    assert!(root.join(".rwv-op").exists());
    assert!(!savepoint_exists(&repo_abs, live_op));
    assert!(!savepoint_exists(&repo_abs, redundant_op));
    assert_eq!(backups_of(&root, repo_rel).len(), 1);
}

// ===========================================================================
// 6. Savepoint whose op_id matches a live .rwv-op is NOT orphaned
// ===========================================================================

/// A starting state whose op_id is present in a live `.rwv-op` belongs to a
/// sync that is in flight or paused; doctor must NOT report it as
/// orphaned regardless of the starting state tip's reachability.
/// An orphaned key is judged by every starting state filed under it, a branch's
/// included: one whose checkout starting state HEAD reaches but whose branch
/// starting state holds a commit no branch reaches, and one holding only a branch
/// starting state, each have that commit kept as a restore point before `--fix` drops
/// the key.
#[test]
fn orphaned_branch_savepoints_are_kept_as_backups_by_fix() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    let first_sha = init_git_repo(&repo_abs);
    write_manifest(
        &root.join("projects").join("my-app"),
        &[(repo_rel, "https://github.com/acme/server.git")],
    );
    let side_sha = add_empty_commit(&repo_abs, "side");
    let other_sha = add_empty_commit(&repo_abs, "other");
    let git_ok = |args: &[&str]| {
        let out = common::git()
            .args(args)
            .current_dir(&repo_abs)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    git_ok(&["update-ref", "refs/heads/main", &first_sha]);
    git_ok(&["reset", "-q", "--hard", &first_sha]);
    let with_checkout = "333333333333333333";
    add_savepoint(&repo_abs, with_checkout, &first_sha);
    git_ok(&[
        "update-ref",
        &format!("refs/rwv/pre-op/{with_checkout}/ref/side"),
        &side_sha,
    ]);
    let branch_only = "444444444444444444";
    git_ok(&[
        "update-ref",
        &format!("refs/rwv/pre-op/{branch_only}/ref/other"),
        &other_sha,
    ]);

    let out = rwv_cmd()
        .args(["doctor", "--fix"])
        .current_dir(&root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("[fixed]"), "{stdout}");
    assert!(!savepoint_exists(&repo_abs, with_checkout), "{stdout}");
    assert!(!savepoint_exists(&repo_abs, branch_only), "{stdout}");
    let kept: Vec<String> = backups_of(&root, repo_rel)
        .into_iter()
        .map(|(_, tip)| tip)
        .collect();
    assert!(kept.contains(&side_sha), "{kept:?}\n{stdout}");
    assert!(kept.contains(&other_sha), "{kept:?}\n{stdout}");
}

#[test]
fn live_op_state_protects_matching_savepoint() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    let head_sha = init_git_repo(&repo_abs);
    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_rel, "https://github.com/acme/server.git")],
    );

    let op_id = "555555555555555555";
    write_op_state(&root, op_id);
    add_savepoint(&repo_abs, op_id, &head_sha);

    let out = rwv_cmd().arg("doctor").current_dir(&root).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);

    // op-stopped is reported (the .rwv-op file is present)…
    assert!(
        stdout.contains("op-stopped"),
        "op-stopped must be reported; got:\n{stdout}"
    );
    // …but the matching savepoint must NOT be tagged as orphaned.
    assert!(
        !stdout.contains("orphaned-starting-state"),
        "starting state whose op_id matches a live .rwv-op must NOT be orphaned; got:\n{stdout}"
    );
}

/// A record whose tip table does not parse is unreadable, and still names
/// its op: the rwv that wrote it aborts from that op's starting states, so `--fix`
/// must keep them.
#[test]
fn a_record_whose_header_parses_keeps_its_savepoints_under_fix() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    let head_sha = init_git_repo(&repo_abs);
    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_rel, "https://github.com/acme/server.git")],
    );

    let op_id = "666666666666666666";
    write_op_state(&root, op_id);
    let record = root.join(".rwv-op");
    let unparseable = std::fs::read_to_string(&record).unwrap().replace(
        "\"take_in\": null",
        "\"take_in\": {\"upstream_tips\": {\"(project)\": \"v1.0\"}}",
    );
    std::fs::write(&record, unparseable).unwrap();
    add_savepoint(&repo_abs, op_id, &head_sha);

    let out = rwv_cmd()
        .args(["doctor", "--fix"])
        .current_dir(&root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("unreadable-op-record"),
        "the record must be reported; got:\n{stdout}"
    );
    assert!(
        savepoint_exists(&repo_abs, op_id),
        "--fix must keep the starting state abort restores from; got:\n{stdout}"
    );
}

/// A record another release wrote, in a schema this one refuses, still owns
/// the starting states that release would abort with: doctor reports the record
/// and `--fix` keeps them.
#[test]
fn a_record_of_another_schema_keeps_its_savepoints_under_fix() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    init_git_repo(&repo_abs);
    let saved = add_empty_commit(&repo_abs, "saved");
    let out = common::git()
        .args(["reset", "-q", "--hard", "HEAD~1"])
        .current_dir(&repo_abs)
        .output()
        .unwrap();
    assert!(out.status.success());
    write_manifest(
        &root.join("projects").join("my-app"),
        &[(repo_rel, "https://github.com/acme/server.git")],
    );
    let op_id = "777777777777777777";
    write_op_state(&root, op_id);
    let record = root.join(".rwv-op");
    let older = std::fs::read_to_string(&record)
        .unwrap()
        .replace("\"schema\": 11", "\"schema\": 3");
    std::fs::write(&record, older).unwrap();
    add_savepoint(&repo_abs, op_id, &saved);

    let out = rwv_cmd()
        .args(["doctor", "--fix"])
        .current_dir(&root)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("unreadable-op-record"), "{stdout}");
    assert!(savepoint_exists(&repo_abs, op_id), "{stdout}");
}

/// A parked `land`: its owner record, and the starting states it filed per repo
/// on both sides (`<op-id>`, and `<op-id>-target` for the target's).
fn parked_land(root: &Path) -> (PathBuf, String, String) {
    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    let head_sha = init_git_repo(&repo_abs);
    write_manifest(
        &root.join("projects").join("my-app"),
        &[(repo_rel, "https://github.com/acme/server.git")],
    );

    let op_id = "555555555555555556".to_owned();
    let target_side = format!("{op_id}-target");
    write_op_state_for_verb(root, &op_id, "land");
    add_savepoint(&repo_abs, &op_id, &head_sha);
    add_savepoint(&repo_abs, &target_side, &head_sha);
    (repo_abs, op_id, target_side)
}

/// The op in flight owns both of its starting states, so neither is an orphan.
#[test]
fn a_parked_land_does_not_have_its_target_side_savepoint_reported_orphaned() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    parked_land(&root);

    let out = rwv_cmd().arg("doctor").current_dir(&root).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("orphaned-starting-state"),
        "a land's target-side starting state belongs to the op in flight; got:\n{stdout}"
    );
}

/// `--fix` must not drop the target side's starting state: it is the only way
/// `rwv abort` can put the target back.
#[test]
fn doctor_fix_keeps_the_target_side_savepoint_of_a_parked_land() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    let (repo_abs, op_id, target_side) = parked_land(&root);

    rwv_cmd()
        .args(["doctor", "--fix"])
        .current_dir(&root)
        .output()
        .unwrap();

    assert!(savepoint_exists(&repo_abs, &op_id));
    assert!(
        savepoint_exists(&repo_abs, &target_side),
        "--fix dropped the target-side starting state of an op in flight"
    );
}

/// The control for the test above: only a `land` files a target side, so
/// the target-side name beside a plain `sync` is no op's starting state.
#[test]
fn a_plain_sync_op_does_not_own_a_target_side_savepoint() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    let head_sha = init_git_repo(&repo_abs);
    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_rel, "https://github.com/acme/server.git")],
    );

    let op_id = "555555555555555557";
    write_op_state_for_verb(&root, op_id, "sync");
    add_savepoint(&repo_abs, op_id, &head_sha);
    add_savepoint(&repo_abs, &format!("{op_id}-target"), &head_sha);

    let out = rwv_cmd()
        .args(["doctor", "--json"])
        .current_dir(&root)
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let orphans: Vec<&str> = json["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["kind"] == "orphaned-starting-state")
        .map(|v| v["op_id"].as_str().unwrap())
        .collect();
    assert_eq!(orphans, vec![format!("{op_id}-target")]);
}

/// A ref under the starting state namespace that no op id names is not a starting state
/// rwv filed: a hand-made ref, a damaged name, or one a different rwv wrote.
/// It is reported, removed by `--fix` (a commit only it reaches is kept as a
/// restore point first), and it is not mistaken for an orphaned starting state.
#[test]
fn a_ref_in_the_savepoint_namespace_that_names_no_op_is_reported_and_fixed_away() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    let head_sha = init_git_repo(&repo_abs);
    write_manifest(
        &root.join("projects").join("my-app"),
        &[(repo_rel, "https://github.com/acme/server.git")],
    );
    for name in [
        "not.a.key",
        "nested/leaf",
        "1700000000000000000/elsewhere/main",
    ] {
        common::git_in(
            &repo_abs,
            &["update-ref", &format!("refs/rwv/pre-op/{name}"), &head_sha],
        );
    }

    let findings = |args: &[&str]| -> Vec<serde_json::Value> {
        let out = rwv_cmd().args(args).current_dir(&root).output().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        json["violations"].as_array().unwrap().clone()
    };

    let violations = findings(&["doctor", "--json"]);
    let mut unrecognized: Vec<&str> = violations
        .iter()
        .filter(|v| v["kind"] == "unrecognized-starting-state-ref")
        .map(|v| v["ref_name"].as_str().unwrap())
        .collect();
    unrecognized.sort_unstable();
    assert_eq!(
        unrecognized,
        vec![
            "refs/rwv/pre-op/1700000000000000000/elsewhere/main",
            "refs/rwv/pre-op/nested/leaf",
            "refs/rwv/pre-op/not.a.key"
        ],
        "every ref no key names is a finding; got: {violations:#?}"
    );
    assert!(
        violations
            .iter()
            .all(|v| v["kind"] != "orphaned-starting-state"),
        "a ref that is no starting state is not an orphaned one; got: {violations:#?}"
    );

    let names = [
        "not.a.key",
        "nested/leaf",
        "1700000000000000000/elsewhere/main",
    ];
    let held = |name: &str| {
        common::git()
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(format!("refs/rwv/pre-op/{name}"))
            .current_dir(&repo_abs)
            .output()
            .unwrap()
            .status
            .success()
    };
    rwv_cmd()
        .args(["doctor", "--fix"])
        .current_dir(&root)
        .output()
        .unwrap();
    for name in names {
        assert!(
            held(name),
            "plain --fix leaves {name}: a newer rwv may have filed it"
        );
    }
    rwv_cmd()
        .args(["doctor", "--fix", "--drop-unrecognized-refs"])
        .current_dir(&root)
        .output()
        .unwrap();
    for name in names {
        assert!(
            !held(name),
            "--fix --drop-unrecognized-refs removes the ref {name}"
        );
    }
}

/// A ref below `refs/rwv/` in a namespace rwv does not write is reported and
/// kept, and the namespaces it does write are not mistaken for it.
#[test]
fn a_ref_below_the_rwv_root_in_no_namespace_is_reported_and_a_backup_is_not() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    let head_sha = init_git_repo(&repo_abs);
    write_manifest(
        &root.join("projects").join("my-app"),
        &[(repo_rel, "https://github.com/acme/server.git")],
    );
    for name in [
        "refs/rwv/superseded/origin/main/abc",
        "refs/rwv/pre-op/stray/not-saved",
        "refs/rwv/backup/main/abandoned-123456789abc",
    ] {
        common::git_in(&repo_abs, &["update-ref", name, &head_sha]);
    }

    let out = rwv_cmd()
        .args(["doctor", "--json"])
        .current_dir(&root)
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut unrecognized: Vec<&str> = json["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["kind"] == "unrecognized-starting-state-ref")
        .map(|v| v["ref_name"].as_str().unwrap())
        .collect();
    unrecognized.sort_unstable();

    assert_eq!(
        unrecognized,
        vec![
            "refs/rwv/pre-op/stray/not-saved",
            "refs/rwv/superseded/origin/main/abc"
        ]
    );
}

/// A clean weave-wide doctor run records nothing at the weave root: no
/// attestation of cleanliness is kept for any release to read.
#[test]
fn a_clean_weave_wide_doctor_run_records_nothing_at_the_weave_root() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");
    let repo_rel = "github/acme/server";
    init_git_repo(&root.join(repo_rel));
    write_manifest(
        &root.join("projects").join("my-app"),
        &[(repo_rel, "https://github.com/acme/server.git")],
    );
    let before: Vec<String> = dotfiles(&root);

    let out = rwv_cmd()
        .args(["doctor", "--all"])
        .current_dir(&root)
        .output()
        .unwrap();

    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(dotfiles(&root), before, "doctor wrote a file at the root");
}

fn dotfiles(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(root)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with('.'))
        .collect();
    names.sort();
    names
}

#[test]
fn doctor_fix_keeps_what_an_unrecognized_ref_alone_reaches_as_a_backup_and_removes_the_ref() {
    let repo_rel = "github/acme/server";
    let pw = common::build_workspace("demo", &[(repo_rel, "owned")]);
    let created = rwv_cmd()
        .args(["workweave", "create", "--project", "demo", "seat"])
        .current_dir(&pw.workspace)
        .output()
        .unwrap();
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let repo_abs = pw.workspace.join(repo_rel);
    let head = common::git_in(&repo_abs, &["rev-parse", "HEAD"]);
    let tree = common::git_in(&repo_abs, &["rev-parse", "HEAD^{tree}"]);
    let stranded = common::git_in(
        &repo_abs,
        &[
            "commit-tree",
            tree.trim(),
            "-p",
            head.trim(),
            "-m",
            "stranded",
        ],
    );
    add_savepoint(&repo_abs, "not.a.key", stranded.trim());
    add_savepoint(&repo_abs, "also.not.a.key", head.trim());

    let doctor = |args: &[&str]| -> String {
        let out = rwv_cmd()
            .args(args)
            .current_dir(&pw.workspace)
            .output()
            .unwrap();
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    };
    let report = doctor(&["doctor"]);
    let found = report
        .lines()
        .filter(|l| l.contains("unrecognized-starting-state-ref"))
        .count();
    assert_eq!(
        found, 2,
        "the primary and the workweave share one ref store:\n{report}"
    );
    assert!(
        report.contains("rwv doctor --fix --drop-unrecognized-refs"),
        "{report}"
    );

    let plain = doctor(&["doctor", "--fix"]);
    assert!(
        !plain.contains("[fixed] core: unrecognized-starting-state-ref"),
        "{plain}"
    );
    assert!(savepoint_exists(&repo_abs, "not.a.key"));
    assert!(savepoint_exists(&repo_abs, "also.not.a.key"));

    let fixed = doctor(&["doctor", "--fix", "--drop-unrecognized-refs"]);
    assert!(
        fixed.contains("[fixed] core: unrecognized-starting-state-ref"),
        "{fixed}"
    );
    assert!(!savepoint_exists(&repo_abs, "not.a.key"));
    assert!(!savepoint_exists(&repo_abs, "also.not.a.key"));
    let after = doctor(&["doctor", "--json"]);
    assert!(
        !after.contains("unrecognized-starting-state-ref"),
        "the finding outlived the fix:\n{after}"
    );
    let backups = doctor(&["restore-point", "list", "--project", "demo"]);
    assert!(
        backups.contains(&stranded.trim()[..12]),
        "the commit only the ref reached must be a restore point:\n{backups}"
    );
    assert!(
        !backups.contains(&head.trim()[..12]),
        "a commit a branch reaches needs no restore point:\n{backups}"
    );
}

// ===========================================================================
// 7. JSON channel surfaces the new variants
// ===========================================================================

#[test]
fn json_output_includes_state_hygiene_kinds() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    let head_sha = init_git_repo(&repo_abs);
    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_rel, "https://github.com/acme/server.git")],
    );

    // Trip all three kinds.
    let stale_wt = tmp.path().join("stale-wt");
    make_stale_worktree(&repo_abs, &stale_wt);
    write_op_state(&root, "9999999999999999999");
    add_savepoint(&repo_abs, "111111111111111111", &head_sha);

    let out = rwv_cmd()
        .args(["doctor", "--json"])
        .current_dir(&root)
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let json: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("doctor --json produced invalid JSON: {e}\noutput: {stdout}"));

    let violations = json["violations"].as_array().expect("violations is array");
    let kinds: Vec<&str> = violations
        .iter()
        .filter_map(|v| v["kind"].as_str())
        .collect();
    assert!(
        kinds.contains(&"stale-checkout-registration"),
        "JSON output must include stale-checkout-registration; kinds: {kinds:?}"
    );
    assert!(
        kinds.contains(&"op-stopped"),
        "JSON output must include op-stopped; kinds: {kinds:?}"
    );
    assert!(
        kinds.contains(&"orphaned-starting-state"),
        "JSON output must include orphaned-starting-state; kinds: {kinds:?}"
    );
}

// ===========================================================================
// 6. The per-class count collapse: reclamation/frozen classes render as one
//    text line each; `--json` keeps the full records; everything else stays
//    itemized.
// ===========================================================================

/// A weave with N reclaimable starting states renders ONE text line carrying the
/// count, while `--json` carries all N records — the wire shape the
/// per-class baseline capture reads (`violations[]` with per-item records)
/// must stay intact.
///
/// **Mutation evidence**: remove `OrphanedStartingStateKind::Redundant` from the
/// collapse set (`CollapsedClass::of` in check.rs) and both halves of the
/// first assertion redden — the count line disappears and three itemized
/// starting state lines reappear.
#[test]
fn reclaimable_savepoints_render_as_one_count_line_with_full_json_records() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    let head_sha = init_git_repo(&repo_abs);

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_rel, "https://github.com/acme/server.git")],
    );

    // Three savepoints at HEAD → all redundant (trivially reachable).
    for op_id in [
        "311111111111111111",
        "322222222222222222",
        "333333333333333333",
    ] {
        add_savepoint(&repo_abs, op_id, &head_sha);
    }

    let out = rwv_cmd().arg("doctor").current_dir(&root).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("3 redundant orphaned-starting-state findings"),
        "three reclaimable starting states must render as one count line; got:\n{stdout}"
    );
    let savepoint_lines = stdout
        .lines()
        .filter(|l| l.contains("orphaned-starting-state"))
        .count();
    assert_eq!(
        savepoint_lines, 1,
        "the class renders as exactly one text line, not per-item; got:\n{stdout}"
    );

    // `--json` still carries every record, with per-item identity.
    let json_out = rwv_cmd()
        .args(["doctor", "--json"])
        .current_dir(&root)
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&json_out.stdout))
        .expect("doctor --json parses");
    let savepoints: Vec<&serde_json::Value> = json["violations"]
        .as_array()
        .expect("violations is an array")
        .iter()
        .filter(|v| v["kind"] == "orphaned-starting-state")
        .collect();
    assert_eq!(
        savepoints.len(),
        3,
        "--json must carry all three records; got: {json}"
    );
    for record in &savepoints {
        assert!(
            record["op_id"].is_string(),
            "each record keeps its per-item identity; got: {record}"
        );
    }
}

/// A genuinely new finding outside the reclamation/frozen classes stays
/// itemized in the text report, beside the collapsed count lines, with no
/// filter needed — collapsing is for backlog the operator has already
/// judged, never for a fact they have not seen.
#[test]
fn a_new_non_reclamation_finding_stays_itemized_beside_the_count_lines() {
    let tmp = common::tempdir().unwrap();
    let root = make_workspace(tmp.path(), "ws");

    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    let head_sha = init_git_repo(&repo_abs);

    let project_dir = root.join("projects").join("my-app");
    write_manifest(
        &project_dir,
        &[(repo_rel, "https://github.com/acme/server.git")],
    );

    // A reclaimable backlog that collapses…
    add_savepoint(&repo_abs, "411111111111111111", &head_sha);

    // …and a misnamed workweave directory — a finding class outside the
    // collapse set. The marker is valid and names this primary; the
    // basename's project half disagrees with it.
    let ww_dir = root
        .parent()
        .expect("workspace root has a parent")
        .join(".workweaves")
        .join("other--feat-x");
    std::fs::create_dir_all(&ww_dir).unwrap();
    let primary = repoweave::path_spelling::resolve(&root).unwrap();
    std::fs::write(
        ww_dir.join(".rwv-workweave"),
        common::workweave_marker(&primary, "my-app", "feat-x", &primary),
    )
    .unwrap();

    let out = rwv_cmd().arg("doctor").current_dir(&root).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("orphaned-starting-state finding"),
        "the reclaimable class collapses to its count line; got:\n{stdout}"
    );
    assert!(
        stdout.contains("disagrees with its records"),
        "the misnamed-dir finding must stay itemized — full message, no \
         filter; got:\n{stdout}"
    );
}

/// A primary with one member, and a workweave `far` created at a directory
/// of its own, with a change marked for its member checkout's next commit,
/// then moved outside every container to `moved`. Returns the primary, the
/// moved directory and the tempdir.
fn a_dir_workweave_moved_away() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    let origin = common::under(tmp.path(), "origins/acme/x.git");
    std::fs::create_dir_all(origin.parent().unwrap()).unwrap();
    common::init_bare_repo_with_commit(&origin);
    for args in [
        vec!["init", "demo", "--history", "linear"],
        vec!["member", "add", &common::file_url(&origin)],
    ] {
        rwv_cmd().args(&args).current_dir(&ws).assert().success();
    }
    let far = tmp.path().join("elsewhere").join("far");
    rwv_cmd()
        .args([
            "workweave",
            "create",
            "far",
            "--dir",
            &far.to_string_lossy(),
        ])
        .current_dir(&ws)
        .assert()
        .success();
    let member = common::under(&far, "local/acme/x");
    std::fs::write(member.join("staged.txt"), "staged\n").unwrap();
    common::git_in(&member, &["add", "staged.txt"]);
    let moved = tmp.path().join("moved").join("far2");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    std::fs::rename(&far, &moved).unwrap();
    (tmp, ws, moved)
}

fn doctor_report(dir: &Path, args: &[&str]) -> (Vec<serde_json::Value>, String) {
    let json = rwv_cmd()
        .args(["doctor", "--all", "--json"])
        .current_dir(dir)
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    let text = rwv_cmd().args(args).current_dir(dir).output().unwrap();
    (
        report["violations"].as_array().cloned().unwrap_or_default(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&text.stdout),
            String::from_utf8_lossy(&text.stderr)
        ),
    )
}

/// The registrations of a workweave moved where no scan looks are kept by
/// the primary's `doctor --fix`, so what they hold of each checkout survives,
/// and `doctor --fix` run inside it, the one command the finding names, then
/// records it where it stands and leaves the primary's `doctor --all` with
/// nothing but the checkout's own staged edit.
#[test]
fn a_workweave_moved_where_no_scan_looks_keeps_its_registrations_until_recorded() {
    let (_tmp, ws, moved) = a_dir_workweave_moved_away();

    let (violations, fixed) = doctor_report(&ws, &["doctor", "--all", "--fix"]);
    assert!(
        violations
            .iter()
            .any(|v| v["kind"] == "stale-checkout-registration"
                && v["sub_kind"] == "workweave-directory-gone"
                && v["recorded_in"] == "demo--far"),
        "{violations:?}"
    );
    assert!(
        fixed.contains("run `rwv doctor --fix` inside it")
            && !fixed.contains("pruned")
            && !fixed.contains("stale-registry-entry"),
        "{fixed}"
    );
    let member = common::under(&moved, "local/acme/x");
    assert_eq!(
        common::git_in(&member, &["status", "--porcelain"]).trim(),
        "A  staged.txt"
    );

    rwv_cmd()
        .args(["doctor", "--fix"])
        .current_dir(&moved)
        .assert()
        .success();
    assert_eq!(
        common::git_in(&member, &["status", "--porcelain"]).trim(),
        "A  staged.txt"
    );
    let (violations, report) = doctor_report(&ws, &["doctor", "--all"]);
    let left: Vec<&serde_json::Value> = violations
        .iter()
        .filter(|v| v["kind"] != "record-drift" && v["kind"] != "working-tree-drift")
        .collect();
    assert!(left.is_empty(), "{report}");
}

/// The same workweave gone for good: the `workweave delete` the finding
/// names, run as printed, drops what is left of it.
#[test]
fn a_workweave_whose_directory_is_gone_is_deleted_as_the_finding_names() {
    let (_tmp, ws, moved) = a_dir_workweave_moved_away();
    std::fs::remove_dir_all(&moved).unwrap();

    let addressed = rwv_cmd()
        .args(["-w", "demo--far", "status"])
        .current_dir(&ws)
        .output()
        .unwrap();
    let refused = common::cli::refused(
        &addressed,
        repoweave::refusal::RefusalKind::StaleRegistryEntry,
    );
    assert!(
        refused.contains("`rwv workweave delete far --project demo`"),
        "a verb addressed at it names the verb that ends it: {refused}"
    );

    let (_, report) = doctor_report(&ws, &["doctor", "--all"]);
    let delete = report
        .split('`')
        .find(|quoted| quoted.starts_with("rwv workweave delete "))
        .unwrap_or_else(|| panic!("the finding names the delete: {report}"));
    let args: Vec<&str> = delete.split_whitespace().skip(1).collect();
    let deleted = rwv_cmd().args(&args).current_dir(&ws).output().unwrap();
    assert!(deleted.status.success());
    let said = String::from_utf8_lossy(&deleted.stdout);
    assert!(
        said.contains("deleted projects/demo demo--far")
            && said.contains("dropped the record of demo--far"),
        "the deletion rule runs as for any delete: {said}"
    );
    for repo in ["projects/demo", "local/acme/x"] {
        assert_eq!(
            common::git_in(common::under(&ws, repo), &["branch", "--list", "demo--far"]),
            "",
            "{repo}"
        );
    }

    let (violations, _) = doctor_report(&ws, &["doctor", "--all"]);
    assert!(
        !violations
            .iter()
            .any(|v| v["kind"] == "stale-checkout-registration"
                || v["kind"] == "workweave-tree-integrity"),
        "{violations:?}"
    );
}

/// Deleting another workweave drops only the registrations inside the
/// directory it removes: those of a workweave moved where no scan looks stay,
/// and what they hold of its checkouts with them.
#[test]
fn deleting_another_workweave_keeps_the_registrations_of_one_moved_away() {
    let (_tmp, ws, moved) = a_dir_workweave_moved_away();
    rwv_cmd()
        .args(["workweave", "create", "near"])
        .current_dir(&ws)
        .assert()
        .success();
    rwv_cmd()
        .args(["workweave", "delete", "near"])
        .current_dir(&ws)
        .assert()
        .success();

    let member = common::under(&moved, "local/acme/x");
    assert_eq!(
        common::git_in(&member, &["status", "--porcelain"]).trim(),
        "A  staged.txt"
    );
}

/// A workweave removed by hand whose member had a submodule: the store its
/// project clone keeps for that submodule beside the checkout's registration
/// holds a branch no remote has, so the delete that drops the registration
/// refuses naming it, and lets it go as printed.
#[test]
fn deleting_a_workweave_removed_by_hand_asks_the_submodule_stores_its_records_keep() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    let origin = common::under(tmp.path(), "origins/acme/x.git");
    let sub = common::under(tmp.path(), "origins/acme/sub.git");
    std::fs::create_dir_all(origin.parent().unwrap()).unwrap();
    common::init_bare_repo_with_commit(&origin);
    common::init_bare_repo_with_commit(&sub);
    let seed = tmp.path().join("seed");
    common::git_in(
        tmp.path(),
        &["clone", "-q", &common::file_url(&origin), "seed"],
    );
    common::git_in_configured(
        &seed,
        &[("protocol.file.allow", "always")],
        &["submodule", "add", "-q", &common::file_url(&sub), "sub"],
    );
    common::git_in(&seed, &["commit", "-qm", "add sub"]);
    common::git_in(&seed, &["push", "-q", "origin", "HEAD:main"]);
    for args in [
        vec!["init", "demo", "--history", "linear"],
        vec!["member", "add", &common::file_url(&origin)],
        vec!["workweave", "create", "far"],
    ] {
        rwv_cmd()
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "protocol.file.allow")
            .env("GIT_CONFIG_VALUE_0", "always")
            .args(&args)
            .current_dir(&ws)
            .assert()
            .success();
    }
    let far = tmp.path().join(".workweaves").join("demo--far");
    let far_sub = common::under(&far, "local/acme/x").join("sub");
    common::git_in(&far_sub, &["commit", "--allow-empty", "-qm", "side-only"]);
    common::git_in(&far_sub, &["branch", "side"]);
    common::git_in(&far_sub, &["reset", "-q", "--hard", "HEAD~1"]);
    let kept = PathBuf::from(common::git_in(
        &far_sub,
        &["rev-parse", "--path-format=absolute", "--git-dir"],
    ));
    std::fs::remove_dir_all(&far).unwrap();

    let out = rwv_cmd()
        .args(["workweave", "delete", "far"])
        .current_dir(&ws)
        .output()
        .unwrap();
    let stderr = common::cli::refused(
        &out,
        repoweave::refusal::RefusalKind::DroppedRepoHasUniqueCommits,
    );
    assert!(stderr.contains("branch side in submodule"), "{stderr}");
    assert!(kept.is_dir());

    let discard = stderr
        .split('`')
        .find(|quoted| quoted.ends_with("--discard-unpublished"))
        .unwrap_or_else(|| panic!("the refusal names the discard: {stderr}"));
    let args: Vec<&str> = discard.split_whitespace().skip(1).collect();
    rwv_cmd().args(&args).current_dir(&ws).assert().success();
    assert!(!kept.exists());
}

/// A `git worktree add` killed between registering a checkout and writing
/// its `commondir` leaves a registration git cannot read, which stops every
/// verb that lists the member's worktrees. The failure names the repair, and
/// following it leaves doctor with nothing to report.
#[test]
fn an_unwritten_registration_names_the_repair_that_clears_it() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    let origin = tmp.path().join("origins").join("lib.git");
    std::fs::create_dir_all(origin.parent().unwrap()).unwrap();
    common::init_bare_repo_with_commit(&origin);
    for args in [
        vec![
            "init".to_owned(),
            "--history".to_owned(),
            "linear".to_owned(),
            "demo".to_owned(),
        ],
        vec![
            "member".to_owned(),
            "add".to_owned(),
            common::file_url(&origin),
        ],
        vec![
            "workweave".to_owned(),
            "create".to_owned(),
            "ww1".to_owned(),
            "--dir".to_owned(),
            tmp.path().join("ww1").to_string_lossy().into_owned(),
        ],
    ] {
        rwv_cmd().args(&args).current_dir(&ws).assert().success();
    }
    let member = std::fs::read_dir(ws.join("local"))
        .unwrap()
        .flatten()
        .find_map(|owner| std::fs::read_dir(owner.path()).ok()?.flatten().next())
        .expect("the member's canonical clone")
        .path();
    let registrations = member.join(".git").join("worktrees");
    let registration = std::fs::read_dir(&registrations)
        .unwrap()
        .flatten()
        .next()
        .expect("the workweave's registration")
        .path();
    std::fs::write(registration.join("commondir"), "").unwrap();

    let out = rwv_cmd()
        .args(["workweave", "create", "ww2", "--dir"])
        .arg(tmp.path().join("ww2"))
        .current_dir(&ws)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains("Remove the registration")
            && stderr.contains("then run `rwv doctor --fix`"),
        "the failure names the repair: {stderr}"
    );

    std::fs::remove_dir_all(&registration).unwrap();
    rwv_cmd()
        .args(["doctor", "--fix"])
        .current_dir(&ws)
        .assert()
        .success();
    let report = rwv_cmd().arg("doctor").current_dir(&ws).output().unwrap();
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stdout)
    );
    rwv_cmd()
        .args(["workweave", "create", "ww2", "--dir"])
        .arg(tmp.path().join("ww2"))
        .current_dir(&ws)
        .assert()
        .success();
}
