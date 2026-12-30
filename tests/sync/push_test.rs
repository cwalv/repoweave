//! E2E tests for `rwv push`.
//!
//! Each test sets up a workspace with:
//!   - one or more bare "manifest" remotes
//!   - local manifest-repo clones at canonical paths
//!   - a bare "project" remote with rwv.toml + rwv.lock committed
//!   - a local project-repo clone under `projects/<name>/`
//!   - `.rwv-active` pointing at the project
//!
//! Then exercises `rwv push` via the CLI and asserts the publish-ordering
//! invariant and the precondition refuse-paths from the spec.

use assert_cmd::Command;
use repoweave::diagnosis::State;
use std::path::Path;

use crate::common;

fn rwv() -> Command {
    common::rwv()
}

/// Get the `main` SHA in a bare repo, or `None` if `main` doesn't exist
/// (e.g. nothing was ever pushed).
fn bare_main_sha(bare: &Path) -> Option<String> {
    let output = common::git()
        .args(["rev-parse", "main"])
        .current_dir(bare)
        .output()
        .expect("git should be available");
    if output.status.success() {
        Some(String::from_utf8(output.stdout).unwrap().trim().to_string())
    } else {
        None
    }
}

// ============================================================================
// Happy path
// ============================================================================

/// Happy path: bare `rwv push` pushes Owned + Fork; Dependency repos are
/// skipped (plan-time default). The project repo is pushed last.
#[test]
fn push_happy_path_pushes_manifest_then_project() {
    let ws = common::build_workspace(
        "alpha",
        &[
            ("local/org/a", "owned"),
            ("local/org/b", "fork"),
            ("local/org/c", "dependency"),
        ],
    );

    // Advance each manifest repo with a new commit so there's something to
    // push. Re-write the lock to match the new HEADs of the repos the push
    // acts on; the dependency is advanced too, but its pin stays where it
    // was, a commit its remote holds.
    let repos = [
        ("local/org/a", "owned"),
        ("local/org/b", "fork"),
        ("local/org/c", "dependency"),
    ];
    let mut manifest_yaml = String::from("[repositories]\n");
    let mut lock_entries: Vec<(String, String, String)> = Vec::new();
    let mut expected_shas: Vec<(String, String)> = Vec::new();
    for (rp, role) in &repos {
        let (_, bare) = ws.manifest_bares.iter().find(|(p, _)| p == rp).unwrap();
        let local = ws.workspace.join(rp);
        std::fs::write(local.join("changed.txt"), "new").unwrap();
        common::git_in(&local, &["add", "."]);
        common::git_in(&local, &["commit", "-m", "advance"]);
        let sha = common::git_in(&local, &["rev-parse", "HEAD"]);
        let pinned = if *role == "dependency" {
            common::git_in(&local, &["rev-parse", "HEAD~1"])
        } else {
            sha.clone()
        };
        let bare_url = common::file_url(bare);
        manifest_yaml.push_str(&format!(
            "[repositories.\"{rp}\"]\ntype = \"git\"\nurl = \"{bare_url}\"\nbranch = \"main\"\nrole = \"{role}\"\n"
        ));
        lock_entries.push(((*rp).to_string(), bare_url, pinned));
        expected_shas.push(((*rp).to_string(), sha));
    }
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    std::fs::write(project_dir.join("rwv.toml"), &manifest_yaml).unwrap();
    let entries: Vec<(&str, &str, &str)> = lock_entries
        .iter()
        .map(|(p, u, s)| (p.as_str(), u.as_str(), s.as_str()))
        .collect();
    common::fixture_lock(&project_dir, &entries);
    common::git_in(&project_dir, &["add", "."]);
    common::git_in(&project_dir, &["commit", "-m", "advance lock"]);
    let project_head = common::git_in(&project_dir, &["rev-parse", "HEAD"]);

    // Record the dependency's baseline SHA before push (it must NOT advance).
    let (_, dep_bare) = ws
        .manifest_bares
        .iter()
        .find(|(p, _)| p == "local/org/c")
        .unwrap();
    let dep_baseline = bare_main_sha(dep_bare);

    rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    // Owned + Fork repos must advance; Dependency must NOT (default plan skips it).
    let (_, owned_bare) = ws
        .manifest_bares
        .iter()
        .find(|(p, _)| p == "local/org/a")
        .unwrap();
    let (_, fork_bare) = ws
        .manifest_bares
        .iter()
        .find(|(p, _)| p == "local/org/b")
        .unwrap();
    let (_, owned_sha) = expected_shas
        .iter()
        .find(|(p, _)| p == "local/org/a")
        .unwrap();
    let (_, fork_sha) = expected_shas
        .iter()
        .find(|(p, _)| p == "local/org/b")
        .unwrap();

    assert_eq!(
        bare_main_sha(owned_bare),
        Some(owned_sha.clone()),
        "owned repo should be pushed"
    );
    assert_eq!(
        bare_main_sha(fork_bare),
        Some(fork_sha.clone()),
        "fork repo should be pushed"
    );
    assert_eq!(
        bare_main_sha(dep_bare),
        dep_baseline,
        "dependency bare must NOT advance under bare rwv push (default plan skips non-writable roles)"
    );
    assert_eq!(
        bare_main_sha(&ws.project_bare),
        Some(project_head),
        "project bare should match local project HEAD"
    );
}

#[test]
fn push_dry_run_prints_plan_and_pushes_nothing() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);

    // Capture the baseline manifest-bare SHA before dry-run.
    let (_, manifest_bare) = &ws.manifest_bares[0];
    let baseline_manifest = bare_main_sha(manifest_bare);
    let baseline_project = bare_main_sha(&ws.project_bare);

    // Make a local advance so a real push would change things.
    let local = ws.workspace.join("local/org/a");
    std::fs::write(local.join("x.txt"), "x").unwrap();
    common::git_in(&local, &["add", "."]);
    common::git_in(&local, &["commit", "-m", "advance"]);
    let new_sha = common::git_in(&local, &["rev-parse", "HEAD"]);

    // Rewrite lock to match the new HEAD so the precondition passes.
    let bare_url = common::file_url(manifest_bare);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    common::fixture_lock(&project_dir, &[("local/org/a", &bare_url, &new_sha)]);
    common::git_in(&project_dir, &["add", "."]);
    common::git_in(&project_dir, &["commit", "-m", "relock"]);

    let output = rwv()
        .args(["push", "--dry-run"])
        .current_dir(&ws.workspace)
        .output()
        .expect("rwv push --dry-run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "dry-run should succeed: {stdout}");
    assert!(
        stdout.contains("dry-run"),
        "dry-run output should announce itself; got: {stdout}"
    );
    assert!(
        stdout.contains("local/org/a"),
        "dry-run should list manifest repo; got: {stdout}"
    );
    assert!(
        stdout.contains("projects/alpha"),
        "dry-run should list project repo; got: {stdout}"
    );

    // Nothing should have moved.
    assert_eq!(
        bare_main_sha(manifest_bare),
        baseline_manifest,
        "dry-run must not touch the manifest bare"
    );
    assert_eq!(
        bare_main_sha(&ws.project_bare),
        baseline_project,
        "dry-run must not touch the project bare"
    );
}

// ============================================================================
// Negative: lock-state mismatch — bail before touching the network
// ============================================================================

#[test]
fn push_refuses_when_lock_disagrees_with_local_state() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let (_, manifest_bare) = &ws.manifest_bares[0];
    let baseline_manifest = bare_main_sha(manifest_bare);
    let short_lock = &baseline_manifest
        .clone()
        .expect("bare should have a main ref")[..12];

    // Advance the local repo WITHOUT updating the lock.
    let local = ws.workspace.join("local/org/a");
    std::fs::write(local.join("drift.txt"), "drift").unwrap();
    common::git_in(&local, &["add", "."]);
    common::git_in(&local, &["commit", "-m", "drift past lock"]);
    let drifted_head = common::git_in(&local, &["rev-parse", "HEAD"]);
    let short_head = &drifted_head[..12];

    let output = rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .output()
        .expect("rwv push");
    assert!(
        !output.status.success(),
        "push must refuse when lock and state disagree"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("rwv lock --commit"),
        "error should name `rwv lock --commit`; got: {stderr}"
    );
    // The per-repo line must attach each abbreviated SHA to its own label —
    // swap them and an operator resets the wrong side.
    assert!(
        stderr.contains(&format!(
            "local/org/a: pin unpinned (the checkout's commit {short_head} is 1 commit beyond the pin {short_lock})\n"
        )),
        "expected each label attached to its own 12-character id; got: {stderr}"
    );
    // Network must not have been touched.
    assert_eq!(
        bare_main_sha(manifest_bare),
        baseline_manifest,
        "lock-mismatch refuse must happen before any push"
    );
}

// ============================================================================
// Negative: uncommitted project state — push publishes the last commit, so
// what the precondition reads on disk must be what that commit holds
// ============================================================================

/// Run `rwv push`, require the uncommitted-project-state refusal naming
/// `files`, and require that no remote moved. `dry_run` additionally adds
/// `--dry-run` to the invocation — the precondition must still fire, and
/// unmoved bares are then the only evidence a subprocess test can see that
/// dry-run's own announcement never got the chance to skip it.
fn assert_push_refuses_uncommitted(ws: &common::PushWorkspace, files: &str, dry_run: bool) {
    let manifest_before: Vec<Option<String>> = ws
        .manifest_bares
        .iter()
        .map(|(_, bare)| bare_main_sha(bare))
        .collect();
    let project_before = bare_main_sha(&ws.project_bare);

    let mut args = vec!["push"];
    if dry_run {
        args.push("--dry-run");
    }
    let output = rwv()
        .args(args)
        .current_dir(&ws.workspace)
        .output()
        .expect("rwv push");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(1),
        "push must refuse uncommitted project state; stderr: {stderr}"
    );
    let project = &ws.project_name;
    let project_dir = ws.workspace.join("projects").join(project);
    let lock_files_only = files == "rwv.lock" || files == "rwv.toml";
    let (state, choice) = if lock_files_only {
        (
            "rwv.toml or rwv.lock uncommitted",
            "    rwv lock --commit\n".to_owned(),
        )
    } else {
        (
            "dirty",
            format!(
                "    git -C {} commit --all -m <message>\n",
                repoweave::path_spelling::command_word(&project_dir)
            ),
        )
    };
    for needle in [
        format!("rwv push: projects/{project}: edits {state}\n    {files}\n"),
        choice,
        "\n\nrwv explain edits\n".to_string(),
    ] {
        assert!(
            stderr.contains(&needle),
            "expected {needle:?} in stderr: {stderr}"
        );
    }

    let manifest_after: Vec<Option<String>> = ws
        .manifest_bares
        .iter()
        .map(|(_, bare)| bare_main_sha(bare))
        .collect();
    assert_eq!(
        manifest_after, manifest_before,
        "the refusal must come before any member push"
    );
    assert_eq!(bare_main_sha(&ws.project_bare), project_before);
}

/// `rwv lock` (or `rwv update`) without `--commit`, then `rwv push`: the lock
/// on disk matches every member HEAD, but the commit push would publish
/// still carries the old one.
#[test]
fn push_refuses_an_uncommitted_relock() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let local = ws.workspace.join("local/org/a");
    std::fs::write(local.join("advance.txt"), "advance").unwrap();
    common::git_in(&local, &["add", "."]);
    common::git_in(&local, &["commit", "-m", "advance past lock"]);

    rwv()
        .args(["lock"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    assert_push_refuses_uncommitted(&ws, "rwv.lock", false);
}

/// B1: preconditions run "before any network call, under `--dry-run` too"
/// (cli.md:315, docs/how-to/push-cross-repo-feature.md:11) — the dry-run branch
/// (src/push.rs's `if dry_run` print-the-plan step) sits after every
/// `refuse!`, so passing `--dry-run` must not let this one through.
/// Revert to watch it go red: wrap the `refuse_uncommitted_project_state`
/// call in `run_push` (src/push.rs) in `if !dry_run { ... }`.
#[test]
fn push_refuses_an_uncommitted_relock_under_dry_run() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let local = ws.workspace.join("local/org/a");
    std::fs::write(local.join("advance.txt"), "advance").unwrap();
    common::git_in(&local, &["add", "."]);
    common::git_in(&local, &["commit", "-m", "advance past lock"]);

    rwv()
        .args(["lock"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    assert_push_refuses_uncommitted(&ws, "rwv.lock", true);
}

/// A manifest or lock that was never committed is read by the precondition
/// and never published by the push.
#[test]
fn push_refuses_an_untracked_manifest_or_lock() {
    for file in ["rwv.toml", "rwv.lock"] {
        let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
        let project_dir = ws.workspace.join("projects").join(&ws.project_name);
        common::git_in(&project_dir, &["rm", "--cached", "--quiet", file]);
        common::git_in(&project_dir, &["commit", "-m", &format!("untrack {file}")]);

        assert_push_refuses_uncommitted(&ws, file, false);
    }
}

/// An edit to a tracked project file other than `rwv.toml` and `rwv.lock` is
/// no part of what push publishes: the committed tip goes, and the file is
/// named as left out.
#[test]
fn push_publishes_the_committed_tip_past_an_edited_project_file_and_names_it() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    std::fs::write(project_dir.join("README.md"), "draft\n").unwrap();
    common::git_in(&project_dir, &["add", "README.md"]);
    common::git_in(&project_dir, &["commit", "-m", "readme"]);
    let committed = common::git_in(&project_dir, &["rev-parse", "HEAD"]);
    std::fs::write(project_dir.join("README.md"), "draft, edited\n").unwrap();

    let out = rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert_eq!(bare_main_sha(&ws.project_bare), Some(committed));
    assert!(
        stderr.contains("projects/alpha: uncommitted files left out of the push: README.md"),
        "{stderr}"
    );
}

/// Untracked scratch is not part of anything push reads or publishes.
#[test]
fn push_proceeds_past_untracked_scratch_in_the_project_repo() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    std::fs::write(project_dir.join("scratch.txt"), "scratch\n").unwrap();

    rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
}

// ============================================================================
// Negative: detached HEAD refused
// ============================================================================

#[test]
fn push_refuses_detached_head() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    // Detach HEAD in the manifest repo.
    let local = ws.workspace.join("local/org/a");
    let head_sha = common::git_in(&local, &["rev-parse", "HEAD"]);
    common::git_in(&local, &["checkout", &head_sha]);

    let output = rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .output()
        .expect("rwv push");
    assert!(!output.status.success(), "detached HEAD must refuse");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("detached"),
        "error should mention detached HEAD; got: {stderr}"
    );
}

// ============================================================================
// A recorded feature branch publishes from the primary
// ============================================================================

/// A feature's member branch is published when it holds commits the target's
/// pin lacks, even when some other remote branch already carries them.
#[test]
fn a_feature_member_branch_holding_commits_beyond_the_targets_pin_is_published() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    common::git_in(&project_dir, &["checkout", "-b", "feat/y"]);
    common::record_feature(&project_dir, "feat/y", "main");
    rwv()
        .args(["update"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
    let member = ws.workspace.join("local/org/a");
    std::fs::write(member.join("y.txt"), "y").unwrap();
    common::git_in(&member, &["add", "."]);
    common::git_in(&member, &["commit", "-m", "feature work"]);
    common::git_in(&member, &["push", "origin", "HEAD:refs/heads/elsewhere"]);
    rwv()
        .args(["lock", "--commit"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    assert_eq!(
        common::git_in(&ws.manifest_bares[0].1, &["rev-parse", "refs/heads/feat/y"]),
        common::git_in(&member, &["rev-parse", "HEAD"]),
        "the branch holds commits the target's pin lacks, so it is published"
    );
}

/// A feature's member branch at the target's pin holds nothing the pin lacks
/// and is not published.
#[test]
fn a_feature_member_branch_at_the_targets_pin_is_not_published() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    common::git_in(&project_dir, &["checkout", "-b", "feat/z"]);
    common::record_feature(&project_dir, "feat/z", "main");
    rwv()
        .args(["update"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
    rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
    let none = common::git()
        .args(["rev-parse", "--verify", "--quiet", "refs/heads/feat/z"])
        .current_dir(&ws.manifest_bares[0].1)
        .output()
        .unwrap();
    assert!(
        none.stdout.is_empty(),
        "nothing beyond the target's pin to publish"
    );
}

/// On a declared branch, a branch some commit in the pushed range declared is
/// published with the branch the tip declares.
#[test]
fn a_branch_a_commit_in_the_pushed_range_declared_is_published() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let member = ws.workspace.join("local/org/a");
    common::git_in(&member, &["branch", "side"]);
    let manifest = std::fs::read_to_string(project_dir.join("rwv.toml")).unwrap();
    std::fs::write(
        project_dir.join("rwv.toml"),
        manifest.replace("branch = \"main\"", "branch = \"side\""),
    )
    .unwrap();
    common::git_in(&project_dir, &["commit", "-qam", "declare side"]);
    std::fs::write(project_dir.join("rwv.toml"), &manifest).unwrap();
    common::git_in(&project_dir, &["commit", "-qam", "declare main again"]);

    rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    assert_eq!(
        common::git_in(&ws.manifest_bares[0].1, &["rev-parse", "refs/heads/side"]),
        common::git_in(&member, &["rev-parse", "side"]),
        "the branch the range declared is published"
    );
}

/// A dry run fetches as the real push does, and says it judged what it had
/// just fetched.
#[test]
fn push_dry_run_says_it_judged_refs_as_just_fetched() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let out = rwv()
        .args(["push", "--dry-run"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("judged on refs as just fetched"),
        "{stdout}"
    );
}

/// A publishing push leaves `rwv.lock` as the committed lock holds it: it
/// judges the pins and never writes them.
#[test]
fn push_leaves_the_lock_byte_for_byte_as_committed() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let lock_before = std::fs::read(project_dir.join("rwv.lock")).unwrap();
    let head_before = common::git_in(&project_dir, &["rev-parse", "HEAD"]);

    rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    assert_eq!(
        std::fs::read(project_dir.join("rwv.lock")).unwrap(),
        lock_before
    );
    assert_eq!(
        common::git_in(&project_dir, &["rev-parse", "HEAD"]),
        head_before,
        "and no commit was made"
    );
}

/// `--branch` names a weave branch that exists; a name nothing has refuses
/// before any remote is touched.
#[test]
fn push_branch_refuses_a_name_the_project_repo_lacks() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let output = rwv()
        .args(["push", "--branch", "nosuch"])
        .current_dir(&ws.workspace)
        .output()
        .expect("rwv push");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("projects/alpha: name no-such-branch (nosuch)"),
        "got: {stderr}"
    );
}

/// The project repo need not be on the remote's default branch: a push
/// publishes the recorded branch it is on, and the record before it.
#[test]
fn push_publishes_a_recorded_feature_branch_from_the_primary() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    common::git_in(&project_dir, &["checkout", "-b", "feat/x"]);
    common::record_feature(&project_dir, "feat/x", "main");
    rwv()
        .args(["update"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
    let member = ws.workspace.join("local/org/a");
    std::fs::write(member.join("x.txt"), "x").unwrap();
    common::git_in(&member, &["add", "."]);
    common::git_in(&member, &["commit", "-m", "feature work"]);
    rwv()
        .args(["lock", "--commit"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    let head = common::git_in(&project_dir, &["rev-parse", "HEAD"]);
    let member_head = common::git_in(&member, &["rev-parse", "HEAD"]);
    assert_eq!(
        common::git_in(&ws.manifest_bares[0].1, &["rev-parse", "refs/heads/feat/x"]),
        member_head,
        "the member's branch is published"
    );
    let on_bare = common::git_in(&ws.project_bare, &["rev-parse", "refs/heads/feat/x"]);
    assert_eq!(
        on_bare, head,
        "the recorded branch is on the project remote"
    );
    let record = common::git_in(&ws.project_bare, &["show", "rwv-records:feat%2Fx"]);
    assert!(
        record.contains("feature") && record.contains("main"),
        "the remote holds the branch's record beside it; got: {record}"
    );
}

/// Another machine's entry that reaches this clone's view of the remote while
/// a push is publishing a record, by a fetch run beside it, is still on the
/// remote after the push: the push never drops an entry its own merge of the
/// records did not see.
#[cfg(feature = "test-pause")]
#[test]
fn a_record_another_machine_published_survives_a_fetch_during_the_publish() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    common::git_in(&project_dir, &["checkout", "-b", "feat/x"]);
    common::record_feature(&project_dir, "feat/x", "main");
    rwv()
        .args(["update"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
    let member = ws.workspace.join("local/org/a");
    std::fs::write(member.join("x.txt"), "x").unwrap();
    common::git_in(&member, &["add", "."]);
    common::git_in(&member, &["commit", "-m", "feature work"]);
    rwv()
        .args(["lock", "--commit"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    let on_remote = common::git()
        .args(["rev-parse", "-q", "--verify", "refs/heads/rwv-records"])
        .current_dir(&ws.project_bare)
        .output()
        .unwrap();
    let parent = String::from_utf8(on_remote.stdout)
        .unwrap()
        .trim()
        .to_owned();
    let theirs = common::records::commit(
        &project_dir,
        (!parent.is_empty()).then_some(parent.as_str()),
        &[("colleague", "mode = \"declared\"\n")],
        &[],
        "another machine's record",
    );

    let mut push = common::rwv_std();
    push.args(["push"]).current_dir(&ws.workspace);
    let held = common::pause::Paused::spawn(
        push,
        "records-publish-settled",
        &ws._tmp.path().join("pause"),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    common::git_in(
        &ws.project_bare,
        &["fetch", "-q", &common::file_url(&project_dir), &theirs],
    );
    common::git_in(
        &ws.project_bare,
        &["update-ref", "refs/heads/rwv-records", &theirs],
    );
    common::git_in(&project_dir, &["fetch", "-q", "origin"]);
    let out = held.release();
    assert!(
        out.status.success(),
        "push failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let listing = common::git_in(
        &ws.project_bare,
        &["ls-tree", "-r", "--name-only", "rwv-records"],
    );
    assert!(
        listing.lines().any(|name| name == "colleague"),
        "the other machine's entry was dropped from the remote; it holds:\n{listing}\npush said:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        listing.lines().any(|name| name == "feat%2Fx"),
        "the pushed branch's record is on the remote; it holds:\n{listing}"
    );
}

// ============================================================================
// Negative: project repo detached or unborn — `head-not-on-branch`
// ============================================================================

/// A project repo on a detached HEAD is a detached workspace, which runs no
/// push: it refuses on the `alignment` axis, project detached — distinct from
/// `push_refuses_detached_head` above, which detaches a *member* repo.
#[test]
fn push_refuses_project_repo_detached_head_by_route_token() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let head_sha = common::git_in(&project_dir, &["rev-parse", "HEAD"]);
    common::git_in(&project_dir, &["checkout", &head_sha]);

    let output = rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .output()
        .expect("rwv push");
    assert!(
        !output.status.success(),
        "a detached project repo must refuse"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("alignment project detached")
            && stderr.contains("\nrwv explain alignment\n"),
        "expected the `alignment` project detached refusal; got: {stderr}"
    );
}

/// B2's other case: an unborn project repo (HEAD symbolic, no commits yet)
/// also refuses with `head-not-on-branch`. Revert to watch it go red: in
/// `run_push` (src/push.rs), change the project-repo
/// unborn-branch arm's `RefusalKind::HeadNotOnBranch` to
/// `RefusalKind::ProjectRepoOffCanonicalBranch`.
#[test]
fn push_refuses_project_repo_unborn_head_by_route_token() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    // `checkout --orphan` leaves HEAD symbolic but pointing at a branch with
    // no commits — `rwv.toml`/`rwv.lock` stay on disk (still tracked from
    // the prior HEAD), but nothing is committed on the new branch yet.
    common::git_in(&project_dir, &["checkout", "--orphan", "newborn"]);
    common::record_feature(&project_dir, "newborn", "main");

    let output = rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .output()
        .expect("rwv push");
    assert!(
        !output.status.success(),
        "an unborn project repo must refuse"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("\nrwv explain head-not-on-branch\n"),
        "expected the `head-not-on-branch` route token; got: {stderr}"
    );
}

// ============================================================================
// The remote's default branch is not read to gate a push
// ============================================================================

/// No gate reads the remote's default branch, so a project repo whose
/// `origin/HEAD` is unset publishes.
#[test]
fn push_does_not_read_the_remotes_default_branch_to_gate() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    common::git_in(
        &project_dir,
        &["symbolic-ref", "--delete", "refs/remotes/origin/HEAD"],
    );

    rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
}

// ============================================================================
// Negative: project repo directory is not a VCS repo at all
// ============================================================================

/// A non-repo `projects/<name>/` must surface as `NotARepo`, not be
/// misreported as a detached HEAD (the shipped bug `current_ref`'s
/// `Ok(None)` collapse produced).
#[test]
fn push_refuses_when_project_repo_is_not_a_repo() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    std::fs::remove_dir_all(project_dir.join(".git")).unwrap();

    let output = rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .output()
        .expect("rwv push");
    assert!(
        !output.status.success(),
        "a project dir with no .git must refuse"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("not a vcs repository") || stderr.contains("not a repo"),
        "error should name the not-a-repo condition; got: {stderr}"
    );
    assert!(
        !stderr.contains("detached"),
        "a non-repo directory must not be misreported as a detached HEAD; got: {stderr}"
    );
}

// ============================================================================
// A member off the branch the checked-out branch's record expects refuses
// ============================================================================

#[test]
fn push_refuses_a_member_on_another_branch_than_the_record_expects() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);

    let local = ws.workspace.join("local/org/a");
    common::git_in(&local, &["checkout", "-b", "feat-x"]);
    std::fs::write(local.join("f.txt"), "f").unwrap();
    common::git_in(&local, &["add", "."]);
    common::git_in(&local, &["commit", "-m", "feat advance"]);
    let feat_sha = common::git_in(&local, &["rev-parse", "HEAD"]);

    let (_, bare) = &ws.manifest_bares[0];
    let bare_url = common::file_url(bare);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    common::fixture_lock(&project_dir, &[("local/org/a", &bare_url, &feat_sha)]);
    common::git_in(&project_dir, &["add", "."]);
    common::git_in(&project_dir, &["commit", "-m", "relock"]);

    let output = rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .output()
        .expect("rwv push");
    assert!(!output.status.success(), "an unaligned member refuses");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("local/org/a: alignment on branch (feat-x)")
            && stderr.contains("rwv update"),
        "expected the alignment refusal naming `rwv update`; got: {stderr}"
    );
    assert!(
        common::git()
            .args(["rev-parse", "--verify", "--quiet", "feat-x"])
            .current_dir(bare)
            .output()
            .unwrap()
            .stdout
            .is_empty(),
        "nothing was published before the refusal"
    );
}

// ============================================================================
// Negative: manifest-repo push failure — project repo NOT pushed
// ============================================================================

#[test]
fn push_aborts_before_project_when_manifest_push_fails() {
    // Build a workspace; then break a manifest bare so its push fails. The
    // project bare must remain untouched.
    let ws = common::build_workspace(
        "alpha",
        &[("local/org/a", "owned"), ("local/org/b", "owned")],
    );

    let baseline_project = bare_main_sha(&ws.project_bare);

    // Advance both local repos.
    let mut lock_entries: Vec<(String, String, String)> = Vec::new();
    let mut expected_shas: Vec<String> = Vec::new();
    for (rp, bare) in &ws.manifest_bares {
        let local = ws.workspace.join(rp);
        std::fs::write(local.join("x.txt"), "x").unwrap();
        common::git_in(&local, &["add", "."]);
        common::git_in(&local, &["commit", "-m", "advance"]);
        let sha = common::git_in(&local, &["rev-parse", "HEAD"]);
        expected_shas.push(sha.clone());
        let bare_url = common::file_url(bare);
        lock_entries.push((rp.clone(), bare_url, sha));
    }
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let entries: Vec<(&str, &str, &str)> = lock_entries
        .iter()
        .map(|(p, u, s)| (p.as_str(), u.as_str(), s.as_str()))
        .collect();
    common::fixture_lock(&project_dir, &entries);
    common::git_in(&project_dir, &["add", "."]);
    common::git_in(&project_dir, &["commit", "-m", "relock"]);

    // Make repo B's remote refuse the push. Repo A pushes succeed; B fails;
    // project must not be pushed.
    common::refuse_pushes_to(&ws.manifest_bares[1].1, "refs/heads/main");

    let output = rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .output()
        .expect("rwv push");
    assert!(
        !output.status.success(),
        "push must fail when any manifest push fails"
    );
    assert_eq!(
        bare_main_sha(&ws.project_bare),
        baseline_project,
        "project bare must NOT advance when a manifest push fails"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("project repo not pushed") || stderr.contains("member-side partial state"),
        "error should mention partial state / project-not-pushed; got: {stderr}"
    );
}

// ============================================================================
// Negative: project-repo push failure — manifest repos already pushed
// ============================================================================

#[test]
fn push_surfaces_project_push_failure_after_manifest_pushed() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);

    // Advance the manifest repo and the lock so the precondition passes.
    let (_, manifest_bare) = &ws.manifest_bares[0];
    let local = ws.workspace.join("local/org/a");
    std::fs::write(local.join("x.txt"), "x").unwrap();
    common::git_in(&local, &["add", "."]);
    common::git_in(&local, &["commit", "-m", "advance"]);
    let manifest_sha = common::git_in(&local, &["rev-parse", "HEAD"]);

    let bare_url = common::file_url(manifest_bare);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    common::fixture_lock(&project_dir, &[("local/org/a", &bare_url, &manifest_sha)]);
    common::git_in(&project_dir, &["add", "."]);
    common::git_in(&project_dir, &["commit", "-m", "relock"]);

    // Make the project remote refuse the branch, not the record beside it.
    common::refuse_pushes_to(&ws.project_bare, "refs/heads/main");

    let output = rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .output()
        .expect("rwv push");
    assert!(
        !output.status.success(),
        "push must fail when project-repo push fails"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("projects/alpha: publish withheld"),
        "error should surface project-side failure clearly; got: {stderr}"
    );

    // The manifest bare DID move (manifest repos pushed before the project
    // attempt). This is the surface-clearly behavior the spec requires.
    assert_eq!(
        bare_main_sha(manifest_bare),
        Some(manifest_sha),
        "manifest repo should already be pushed before project-repo failure"
    );
}

// ============================================================================
// CLI plumbing
// ============================================================================

#[test]
fn push_command_is_registered() {
    let output = rwv()
        .args(["push", "--help"])
        .output()
        .expect("rwv push --help");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let combined = format!("{stdout}{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        combined.contains("--dry-run")
            && combined.contains("--overwrite")
            && combined.contains("--branch")
            && !combined.contains("--force"),
        "push --help should list --dry-run, --overwrite and --branch, and no --force; got: {combined}"
    );
}

#[test]
fn push_requires_a_workspace() {
    let tmp = common::tempdir().unwrap();
    let output = rwv()
        .args(["push"])
        .current_dir(tmp.path())
        .output()
        .expect("rwv push");
    assert!(
        !output.status.success(),
        "push outside a workspace must fail"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("no repoweave workspace"),
        "error should mention no workspace; got: {stderr}"
    );
}

// ============================================================================
// `--role` / `--repo` filter
// ============================================================================

/// Build a workspace + advance every manifest repo + write a matching lock.
/// Common setup for the filter tests so each test can focus on the
/// flag-specific assertions.
fn build_workspace_with_advances(
    project_name: &str,
    repos: &[(&str, &str)],
) -> (common::PushWorkspace, Vec<(String, String)>) {
    let ws = common::build_workspace(project_name, repos);

    // Advance each manifest repo with a distinct commit so SHAs differ.
    let mut manifest_yaml = String::from("[repositories]\n");
    let mut lock_entries: Vec<(String, String, String)> = Vec::new();
    let mut expected_shas: Vec<(String, String)> = Vec::new();
    for ((rp, bare), (_, role)) in ws.manifest_bares.iter().zip(repos.iter()) {
        let local = ws.workspace.join(rp);
        std::fs::write(local.join(format!("{}.txt", rp.replace('/', "_"))), rp).unwrap();
        common::git_in(&local, &["add", "."]);
        common::git_in(&local, &["commit", "-m", &format!("advance {rp}")]);
        let sha = common::git_in(&local, &["rev-parse", "HEAD"]);
        let bare_url = common::file_url(bare);
        manifest_yaml.push_str(&format!(
            "[repositories.\"{rp}\"]\ntype = \"git\"\nurl = \"{bare_url}\"\nbranch = \"main\"\nrole = \"{role}\"\n"
        ));
        lock_entries.push((rp.clone(), bare_url, sha.clone()));
        expected_shas.push((rp.clone(), sha));
    }
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    std::fs::write(project_dir.join("rwv.toml"), &manifest_yaml).unwrap();
    let entries: Vec<(&str, &str, &str)> = lock_entries
        .iter()
        .map(|(p, u, s)| (p.as_str(), u.as_str(), s.as_str()))
        .collect();
    common::fixture_lock(&project_dir, &entries);
    common::git_in(&project_dir, &["add", "."]);
    common::git_in(&project_dir, &["commit", "-m", "advance lock"]);

    (ws, expected_shas)
}

#[test]
fn push_role_filter_only_pushes_matching_role() {
    let (ws, expected_shas) = build_workspace_with_advances(
        "alpha",
        &[("local/org/p", "owned"), ("local/org/d", "dependency")],
    );
    let baseline_d = bare_main_sha(&ws.manifest_bares[1].1);

    rwv()
        .args(["push", "--role", "owned"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    let (p_path, p_expected) = &expected_shas[0];
    let (_, p_bare) = ws.manifest_bares.iter().find(|(p, _)| p == p_path).unwrap();
    assert_eq!(
        bare_main_sha(p_bare),
        Some(p_expected.clone()),
        "primary repo bare must advance"
    );

    assert_eq!(
        bare_main_sha(&ws.manifest_bares[1].1),
        baseline_d,
        "dependency bare must NOT advance under --role owned"
    );
}

#[test]
fn push_repo_exact_filter_pushes_only_that_path() {
    let (ws, expected_shas) = build_workspace_with_advances(
        "alpha",
        &[("local/org/a", "owned"), ("local/org/b", "owned")],
    );
    let baseline_b = bare_main_sha(&ws.manifest_bares[1].1);

    rwv()
        .args(["push", "--repo", "local/org/a"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    assert_eq!(
        bare_main_sha(&ws.manifest_bares[0].1),
        Some(expected_shas[0].1.clone())
    );
    assert_eq!(
        bare_main_sha(&ws.manifest_bares[1].1),
        baseline_b,
        "b bare must NOT advance"
    );
}

#[test]
fn push_repo_glob_filter_pushes_matching() {
    let (ws, expected_shas) = build_workspace_with_advances(
        "alpha",
        &[
            ("local/org/a", "owned"),
            ("local/org/b", "owned"),
            ("local/other/c", "owned"),
        ],
    );
    let baseline_c = bare_main_sha(&ws.manifest_bares[2].1);

    rwv()
        .args(["push", "--repo", "glob:local/org/*"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    for (i, (rp, expected)) in expected_shas.iter().enumerate() {
        let bare = &ws.manifest_bares[i].1;
        if rp.starts_with("local/org/") {
            assert_eq!(bare_main_sha(bare), Some(expected.clone()), "{rp}");
        }
    }
    assert_eq!(
        bare_main_sha(&ws.manifest_bares[2].1),
        baseline_c,
        "other/c must NOT advance"
    );
}

#[test]
fn push_repo_regex_filter_pushes_matching() {
    let (ws, expected_shas) = build_workspace_with_advances(
        "alpha",
        &[
            ("local/cwalv/a", "owned"),
            ("local/cwalv/b", "owned"),
            ("local/other/c", "owned"),
        ],
    );
    let baseline_c = bare_main_sha(&ws.manifest_bares[2].1);

    rwv()
        .args(["push", "--repo", "re:^local/cwalv/"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    for (i, (rp, expected)) in expected_shas.iter().enumerate() {
        if rp.starts_with("local/cwalv/") {
            assert_eq!(
                bare_main_sha(&ws.manifest_bares[i].1),
                Some(expected.clone())
            );
        }
    }
    assert_eq!(bare_main_sha(&ws.manifest_bares[2].1), baseline_c);
}

#[test]
fn push_union_role_and_repo_selectors() {
    let (ws, expected_shas) = build_workspace_with_advances(
        "alpha",
        &[
            ("local/me/p", "owned"),
            ("local/external/dep", "dependency"),
            ("local/external/other", "dependency"),
        ],
    );
    let baseline_other = bare_main_sha(&ws.manifest_bares[2].1);

    rwv()
        .args(["push", "--role", "owned", "--repo", "local/external/dep"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    // Primary advances via --role; external/dep via --repo.
    assert_eq!(
        bare_main_sha(&ws.manifest_bares[0].1),
        Some(expected_shas[0].1.clone()),
        "primary should advance"
    );
    assert_eq!(
        bare_main_sha(&ws.manifest_bares[1].1),
        Some(expected_shas[1].1.clone()),
        "exact-named dep should advance"
    );
    assert_eq!(
        bare_main_sha(&ws.manifest_bares[2].1),
        baseline_other,
        "unmatched dep must NOT advance"
    );
}

// ----------------------------------------------------------------------------
// A selector narrows what the push acts on: the members it does not select are
// not judged, and the project branch is not published unless it is named.
// ----------------------------------------------------------------------------

#[test]
fn push_judges_only_the_members_it_acts_on() {
    // Two owned members, both advanced locally, the lock updated for A only.
    // `--repo a` pushes A's branch and judges nothing of B, whose HEAD has
    // drifted from its pin; the project branch, which carries the lock, is
    // not published without `projects/<name>`.
    let ws = common::build_workspace(
        "alpha",
        &[("local/org/a", "owned"), ("local/org/b", "owned")],
    );
    let baseline_project = bare_main_sha(&ws.project_bare);

    let mut new_shas: Vec<String> = Vec::new();
    for (rp, _) in &ws.manifest_bares {
        let local = ws.workspace.join(rp);
        std::fs::write(local.join(format!("{}.txt", rp.replace('/', "_"))), rp).unwrap();
        common::git_in(&local, &["add", "."]);
        common::git_in(&local, &["commit", "-m", &format!("advance {rp}")]);
        new_shas.push(common::git_in(&local, &["rev-parse", "HEAD"]));
    }
    let (_, a_bare) = &ws.manifest_bares[0];
    let (_, b_bare) = &ws.manifest_bares[1];
    let stale_b_lock_sha =
        common::git_in(ws.workspace.join("local/org/b"), &["rev-parse", "HEAD~1"]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    common::fixture_lock(
        &project_dir,
        &[
            ("local/org/a", a_bare.to_str().unwrap(), &new_shas[0]),
            ("local/org/b", b_bare.to_str().unwrap(), &stale_b_lock_sha),
        ],
    );
    common::git_in(&project_dir, &["add", "."]);
    common::git_in(&project_dir, &["commit", "-m", "partial relock"]);

    rwv()
        .args(["push", "--repo", "local/org/a"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
    assert_eq!(bare_main_sha(a_bare), Some(new_shas[0].clone()));
    assert_ne!(
        bare_main_sha(b_bare),
        Some(new_shas[1].clone()),
        "the unselected member is not pushed"
    );
    assert_eq!(
        bare_main_sha(&ws.project_bare),
        baseline_project,
        "the project branch is not published without `projects/alpha`"
    );

    rwv()
        .args(["push", "--repo", "local/org/a", "--repo", "projects/alpha"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
    assert_eq!(
        bare_main_sha(&ws.project_bare),
        Some(common::git_in(&project_dir, &["rev-parse", "HEAD"])),
        "naming `projects/alpha` publishes the project branch"
    );
}

// ----------------------------------------------------------------------------
// What reaches the remote is what the push judged.
// ----------------------------------------------------------------------------

fn advance(dir: &Path, file: &str) -> String {
    std::fs::write(dir.join(file), file).unwrap();
    common::git_in(dir, &["add", "."]);
    common::git_in(dir, &["commit", "-qm", file]);
    common::git_in(dir, &["rev-parse", "HEAD"])
}

fn relock(ws: &common::PushWorkspace, member: &str, sha: &str) -> String {
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let (_, bare) = ws.manifest_bares.iter().find(|(p, _)| p == member).unwrap();
    common::fixture_lock(&project_dir, &[(member, &common::file_url(bare), sha)]);
    common::git_in(&project_dir, &["commit", "-qam", &format!("lock {sha}")]);
    common::git_in(&project_dir, &["rev-parse", "HEAD"])
}

#[cfg(feature = "test-pause")]
#[test]
fn a_branch_that_moves_while_the_push_runs_publishes_the_commit_it_judged() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let member = ws.workspace.join("local/org/a");
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let judged_member = advance(&member, "judged.txt");
    let judged_project = relock(&ws, "local/org/a", &judged_member);

    let mut push = common::rwv_std();
    push.args(["push"]).current_dir(&ws.workspace);
    let held = common::pause::Paused::spawn(push, "push-members", &ws._tmp.path().join("pause"))
        .expect("the push is held before the member pushes");
    let later_member = advance(&member, "later.txt");
    let later_project = relock(&ws, "local/org/a", &later_member);
    let out = held.release();

    assert!(
        out.status.success(),
        "{}",
        common::pause::describe("push", &out)
    );
    assert_eq!(
        bare_main_sha(&ws.manifest_bares[0].1),
        Some(judged_member),
        "the member's remote holds the commit the push judged"
    );
    assert_eq!(
        bare_main_sha(&ws.project_bare),
        Some(judged_project),
        "the project remote holds the lock the gate judged, not {later_project}"
    );
    assert_eq!(
        common::git_in(&project_dir, &["rev-parse", "HEAD"]),
        later_project,
        "the local branch keeps what was committed meanwhile"
    );
}

/// `--overwrite projects/<p>` asks about a remote tip the branch never held,
/// and by name keeps it as a restore point, as a member's overwrite does.
#[test]
fn a_project_overwrite_keeps_the_replaced_remote_tip_as_a_backup() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    common::git_in(&project_dir, &["checkout", "-qb", "feat/o"]);
    common::record_feature(&project_dir, "feat/o", "main");
    rwv()
        .args(["update"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
    rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    let other = ws._tmp.path().join("colleague");
    common::git_in(
        ws._tmp.path(),
        &[
            "clone",
            "-q",
            "-b",
            "feat/o",
            ws.project_bare.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    common::git_in(&other, &["config", "user.email", "c@c"]);
    common::git_in(&other, &["config", "user.name", "C"]);
    let replaced = advance(&other, "theirs.txt");
    common::git_in(&other, &["push", "-q", "origin", "feat/o"]);
    advance(&project_dir, "ours.txt");

    let refused = push(&ws, &["--overwrite", "projects/alpha"]);
    let stderr = common::cli::refused(&refused, State::PushBranchForeignTip);
    assert!(
        stderr.contains("rwv pull --merge-upstream"),
        "taking the commits in is the other way on:\n{stderr}"
    );
    assert_eq!(
        common::git_in(&ws.project_bare, &["rev-parse", "refs/heads/feat/o"]),
        replaced,
        "nothing was overwritten"
    );

    let out = push(
        &ws,
        &[
            "--overwrite",
            &format!("projects/alpha={}", &replaced[..12]),
        ],
    );
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(&format!(
            "projects/alpha: replaced {short} on origin, kept here as restore point feat/o/{short}",
            short = &replaced[..12]
        )),
        "{stdout}"
    );
    assert_eq!(
        common::git_in(&ws.project_bare, &["rev-parse", "refs/heads/feat/o"]),
        common::git_in(&project_dir, &["rev-parse", "HEAD"]),
    );
    let listed = rwv()
        .args(["restore-point", "list", "--json"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    let tips: Vec<&str> = doc["repos"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["path"] == "projects/alpha")
        .flat_map(|r| r["restore_points"].as_array().unwrap().iter())
        .map(|b| b["tip"].as_str().unwrap())
        .collect();
    assert_eq!(tips, vec![replaced.as_str()], "{doc}");
}

/// The pins of one member around a raw merge of two project branches that
/// each moved it: the commit both started from, and each side's.
struct RawMerge {
    ws: common::PushWorkspace,
    base: String,
    ours: String,
    theirs: String,
}

impl RawMerge {
    fn project_dir(&self) -> std::path::PathBuf {
        self.ws
            .workspace
            .join("projects")
            .join(&self.ws.project_name)
    }

    fn push_project(&self) -> std::process::Output {
        rwv()
            .args(["push", "--repo", "projects/alpha"])
            .current_dir(&self.ws.workspace)
            .output()
            .unwrap()
    }

    /// Commit, with git and `message`, a lock pinning the member at `pin`.
    fn commit_lock_by_hand(&self, pin: &str, message: &str) {
        let (_, bare) = &self.ws.manifest_bares[0];
        common::fixture_lock(
            &self.project_dir(),
            &[("local/org/a", &common::file_url(bare), pin)],
        );
        common::git_in(self.project_dir(), &["commit", "-qam", message]);
    }
}

/// A raw merge whose lock conflict was settled by hand with `side`'s lock.
fn raw_merge_settled_by(side: &str) -> RawMerge {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let member = ws.workspace.join("local/org/a");
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let base = common::git_in(&member, &["rev-parse", "HEAD"]);
    common::git_in(&member, &["branch", "side"]);
    let ours = advance(&member, "ours.txt");
    common::git_in(&member, &["switch", "-q", "side"]);
    let theirs = advance(&member, "theirs.txt");
    common::git_in(&member, &["switch", "-q", "main"]);

    common::git_in(&project_dir, &["branch", "other"]);
    relock(&ws, "local/org/a", &ours);
    common::git_in(&project_dir, &["switch", "-q", "other"]);
    relock(&ws, "local/org/a", &theirs);
    common::git_in(&project_dir, &["switch", "-q", "main"]);
    let merged = common::git()
        .args(["merge", "--no-edit", "other"])
        .current_dir(&project_dir)
        .output()
        .unwrap();
    assert!(!merged.status.success(), "the two locks conflict");
    common::git_in(&project_dir, &["checkout", side, "--", "rwv.lock"]);
    common::git_in(&project_dir, &["add", "rwv.lock"]);
    common::git_in(&project_dir, &["commit", "-q", "--no-edit"]);
    RawMerge {
        ws,
        base,
        ours,
        theirs,
    }
}

/// A raw merge whose lock conflict was settled by hand, by either side, is
/// `pin unmerged` at the push: a merge made outside rwv records no re-pin by
/// name, so it waives nothing.
#[test]
fn a_raw_merge_settled_with_this_sides_lock_is_pin_unmerged() {
    let out = raw_merge_settled_by("--ours").push_project();
    common::cli::refused(&out, State::PinUnmerged);
}

#[test]
fn a_raw_merge_settled_with_the_other_sides_lock_is_pin_unmerged() {
    let out = raw_merge_settled_by("--theirs").push_project();
    let stderr = common::cli::refused(&out, State::PinUnmerged);
    assert!(!stderr.contains("pin waived"), "{stderr}");
}

/// `pin unmerged` prints `member pin` as a choice; run as printed, at a
/// commit reaching neither side, the re-pin it records waives the merge.
#[test]
fn the_printed_member_pin_choice_waives_a_raw_merge() {
    let merge = raw_merge_settled_by("--ours");
    let stderr = common::cli::refused(&merge.push_project(), State::PinUnmerged);
    let printed = stderr
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("rwv member pin "))
        .unwrap_or_else(|| panic!("no member pin choice printed:\n{stderr}"));
    assert_eq!(printed, "rwv member pin local/org/a <rev> --commit");
    let words: Vec<String> = printed
        .replace("<rev>", &merge.base)
        .split_whitespace()
        .skip(1)
        .map(str::to_owned)
        .collect();
    rwv()
        .args(&words)
        .current_dir(&merge.ws.workspace)
        .assert()
        .success();

    let out = merge.push_project();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("pin waived"), "{stderr}");
    assert!(stderr.contains("by `rwv member pin`"), "{stderr}");
}

/// The same backward re-pin committed with git records nothing, and one whose
/// record says that nobody could say who set it names nobody: neither waives.
#[test]
fn a_backward_lock_nobody_is_named_for_does_not_waive() {
    let merge = raw_merge_settled_by("--ours");
    merge.commit_lock_by_hand(&merge.base, "lock: back to the base");
    let stderr = common::cli::refused(&merge.push_project(), State::PinUnmerged);
    assert!(!stderr.contains("pin waived"), "{stderr}");

    let merge = raw_merge_settled_by("--ours");
    let (from, to) = (&merge.ours, &merge.base);
    let unknown = format!("lock\n\nRwv-Repin: \"local/org/a\" {from} {to} unknown");
    merge.commit_lock_by_hand(to, &unknown);
    let stderr = common::cli::refused(&merge.push_project(), State::PinUnmerged);
    assert!(!stderr.contains("pin waived"), "{stderr}");
    assert!(!stderr.contains("records re-pinning it"), "{stderr}");
}

/// A record whose old pin is not the one the commit's parent held waives
/// nothing, and is listed.
#[test]
fn a_record_that_disagrees_with_its_lock_change_waives_nothing_and_is_listed() {
    let merge = raw_merge_settled_by("--ours");
    let forged = format!(
        "lock: back to the base\n\nRwv-Repin: \"local/org/a\" {} {} member pin",
        merge.theirs, merge.base
    );
    merge.commit_lock_by_hand(&merge.base, &forged);

    let stderr = common::cli::refused(&merge.push_project(), State::PinUnmerged);
    assert!(!stderr.contains("pin waived"), "{stderr}");
    assert!(
        stderr.contains("records re-pinning it by name to pins its lock does not hold"),
        "{stderr}"
    );
}

/// The merge's own commit waives when it carries a record that matches the
/// change its lock made against its first parent.
#[test]
fn a_merge_whose_own_commit_records_the_re_pin_waives_itself() {
    let merge = raw_merge_settled_by("--ours");
    let project_dir = merge.project_dir();
    common::git_in(&project_dir, &["reset", "-q", "--soft", "HEAD~1"]);
    let (_, bare) = &merge.ws.manifest_bares[0];
    common::fixture_lock(
        &project_dir,
        &[("local/org/a", &common::file_url(bare), &merge.base)],
    );
    common::git_in(&project_dir, &["add", "rwv.lock"]);
    let message = format!(
        "merge other\n\nRwv-Repin: \"local/org/a\" {} {} sync",
        merge.ours, merge.base
    );
    let tree = common::git_in(&project_dir, &["write-tree"]);
    let commit = common::git_in(
        &project_dir,
        &[
            "commit-tree",
            &tree,
            "-p",
            "HEAD",
            "-p",
            "other",
            "-m",
            &message,
        ],
    );
    common::git_in(&project_dir, &["reset", "-q", "--hard", &commit]);

    let out = merge.push_project();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("pin waived"), "{stderr}");
    assert!(
        stderr.contains(&format!("in {}, by `rwv sync`", &commit[..12])),
        "{stderr}"
    );
}

/// A feature, its member branch holding work, on a project whose `main` has
/// a commit `origin/main` lacks.
fn feature_with_work(ws: &common::PushWorkspace, name: &str) {
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    common::git_in(&project_dir, &["checkout", "-qb", name]);
    common::record_feature(&project_dir, name, "main");
    rwv()
        .args(["update"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
    advance(&ws.workspace.join("local/org/a"), "work.txt");
    rwv()
        .args(["lock", "--commit"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
}

/// Another clone of `bare` with one commit of its own on `main`, pushed to
/// `remote_bare`.
fn diverging_main(ws: &common::PushWorkspace, remote_bare: &Path, dir: &str) {
    let other = ws._tmp.path().join(dir);
    common::git_in(
        ws._tmp.path(),
        &[
            "clone",
            "-q",
            ws.project_bare.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    common::git_in(&other, &["config", "user.email", "c@c"]);
    common::git_in(&other, &["config", "user.name", "C"]);
    advance(&other, "theirs.txt");
    common::git_in(
        &other,
        &[
            "push",
            "-q",
            remote_bare.to_str().unwrap(),
            "HEAD:refs/heads/main",
        ],
    );
}

/// `T`'s tip is read from `T` and its own upstream: a colleague's remote whose
/// `main` went its own way does not stop a feature's push.
#[test]
fn a_feature_push_reads_only_the_targets_own_upstream() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let colleague = ws._tmp.path().join("colleague.git");
    common::git_in(
        ws._tmp.path(),
        &[
            "clone",
            "-q",
            "--bare",
            ws.project_bare.to_str().unwrap(),
            colleague.to_str().unwrap(),
        ],
    );
    diverging_main(&ws, &colleague, "colleague-clone");
    common::git_in(
        &project_dir,
        &["remote", "add", "colleague", colleague.to_str().unwrap()],
    );
    common::git_in(&project_dir, &["config", "remote.pushDefault", "origin"]);
    feature_with_work(&ws, "feat/c");

    let out = rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A target diverged from its own upstream has no one tip: the push refuses
/// on the `push-branch` axis, before anything is published.
#[test]
fn a_feature_push_whose_target_diverged_from_its_upstream_is_refused_as_push_branch_diverged() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let origin = ws.project_bare.clone();
    diverging_main(&ws, &origin, "upstream-clone");
    feature_with_work(&ws, "feat/d");

    let out = rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    let stderr = common::cli::refused(&out, State::PushBranchDiverged);
    assert!(
        stderr.contains("projects/alpha: push-branch diverged (main and origin/main)"),
        "{stderr}"
    );
    assert!(stderr.contains("rwv explain push-branch"), "{stderr}");
    let none = common::git()
        .args(["rev-parse", "--verify", "--quiet", "refs/heads/feat/d"])
        .current_dir(&ws.manifest_bares[0].1)
        .output()
        .unwrap();
    assert!(none.stdout.is_empty(), "nothing is published");
}

// ----------------------------------------------------------------------------
// The pin rule at a member `--overwrite`.
// ----------------------------------------------------------------------------

/// Feature `x`, published with member work `m1`; then the member branch is
/// rewritten to `m2`, diverged from its push branch. Returns `m1`.
fn rewritten_feature(ws: &common::PushWorkspace) -> String {
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let member = ws.workspace.join("local/org/a");
    feature_with_work(ws, "x");
    rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
    let m1 = common::git_in(&member, &["rev-parse", "HEAD"]);
    assert_eq!(
        common::git_in(&ws.manifest_bares[0].1, &["rev-parse", "refs/heads/x"]),
        m1
    );
    common::git_in(&member, &["reset", "-q", "--hard", "HEAD~1"]);
    advance(&member, "rewritten.txt");
    let _ = project_dir;
    m1
}

fn relock_by_name(ws: &common::PushWorkspace) {
    rwv()
        .args(["member", "pin", "local/org/a", "HEAD", "--commit"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
}

/// A project branch `name` cut from the checked-out one, published raw.
fn published_sibling(ws: &common::PushWorkspace, name: &str) {
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    common::git_in(&project_dir, &["branch", name]);
    common::git_in(&project_dir, &["push", "-q", "origin", name]);
}

fn member_tip_on_remote(ws: &common::PushWorkspace) -> String {
    common::git_in(&ws.manifest_bares[0].1, &["rev-parse", "refs/heads/x"])
}

#[test]
fn a_member_overwrite_that_publishes_no_project_branch_keeps_its_published_lock_reachable() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let m1 = rewritten_feature(&ws);
    relock_by_name(&ws);

    let out = rwv()
        .args([
            "push",
            "--repo",
            "local/org/a",
            "--overwrite",
            "local/org/a",
        ])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    common::cli::refused(&out, State::PinWouldBeUnreachable);
    assert_eq!(member_tip_on_remote(&ws), m1, "nothing was overwritten");
}

#[test]
fn a_member_overwrite_does_not_exempt_a_sibling_whose_name_ends_like_the_pushed_branch() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let m1 = rewritten_feature(&ws);
    published_sibling(&ws, "review/x");
    relock_by_name(&ws);

    let out = rwv()
        .args(["push", "--overwrite", "local/org/a"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    let stderr = common::cli::refused(&out, State::PinWouldBeUnreachable);
    assert!(stderr.contains("origin/review/x"), "{stderr}");
    assert_eq!(member_tip_on_remote(&ws), m1, "nothing was overwritten");
}

#[test]
fn a_published_lock_needs_a_remote_tracking_branch_not_a_local_one() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let m1 = rewritten_feature(&ws);
    published_sibling(&ws, "other");
    common::git_in(ws.workspace.join("local/org/a"), &["branch", "keep", &m1]);
    relock_by_name(&ws);

    let out = rwv()
        .args(["push", "--overwrite", "local/org/a"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    let stderr = common::cli::refused(&out, State::PinWouldBeUnreachable);
    assert!(stderr.contains("origin/other"), "{stderr}");
    assert_eq!(member_tip_on_remote(&ws), m1, "nothing was overwritten");
}

#[test]
fn a_member_overwrite_whose_own_project_branch_is_republished_runs() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let m1 = rewritten_feature(&ws);
    relock_by_name(&ws);

    let out = push(&ws, &["--overwrite", "local/org/a"]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(&format!(
            "rwv push: local/org/a: replaced {short} on origin, \
             kept here as restore point x/{short}\n",
            short = &m1[..12]
        )),
        "{stdout}"
    );
    assert_eq!(
        member_tip_on_remote(&ws),
        common::git_in(ws.workspace.join("local/org/a"), &["rev-parse", "HEAD"])
    );
}

fn push(ws: &common::PushWorkspace, args: &[&str]) -> std::process::Output {
    rwv()
        .arg("push")
        .args(args)
        .current_dir(&ws.workspace)
        .output()
        .unwrap()
}

/// A colleague's commit `file` on top of the first member's published `x`.
fn colleague_pushes(ws: &common::PushWorkspace, file: &str) -> String {
    colleague_pushes_to(ws, 0, file)
}

fn colleague_pushes_to(ws: &common::PushWorkspace, member: usize, file: &str) -> String {
    let other = ws._tmp.path().join(format!("colleague-{member}-{file}"));
    let (bare, clone) = (&ws.manifest_bares[member].1, other.to_str().unwrap());
    common::git_in(
        ws._tmp.path(),
        &["clone", "-q", "-b", "x", bare.to_str().unwrap(), clone],
    );
    common::git_in(&other, &["config", "user.email", "c@c"]);
    common::git_in(&other, &["config", "user.name", "C"]);
    advance(&other, file);
    let by = ["--author", "Colleague <c@c>"];
    common::git_in(
        &other,
        &["commit", "-q", "--amend", "--no-edit", by[0], by[1]],
    );
    common::git_in(&other, &["push", "-q", "origin", "x"]);
    common::git_in(&other, &["rev-parse", "HEAD"])
}

#[test]
fn an_overwrite_of_a_commit_the_branch_never_held_asks_and_runs_by_name() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let m1 = rewritten_feature(&ws);
    relock_by_name(&ws);
    let theirs = colleague_pushes(&ws, "theirs.txt");

    for _again in 0..2 {
        let out = push(&ws, &["--overwrite", "local/org/a"]);
        let stderr = common::cli::refused(&out, State::PushBranchForeignTip);
        assert!(
            stderr.contains(&format!("{} theirs.txt (Colleague)", &theirs[..12])),
            "{stderr}"
        );
        assert!(
            !stderr.contains(&m1[..12]),
            "a commit the branch held is not asked about:\n{stderr}"
        );
        assert!(
            stderr.contains(&format!(
                "    rwv push --overwrite local/org/a={}\n",
                &theirs[..12]
            )),
            "{stderr}"
        );
        assert_eq!(member_tip_on_remote(&ws), theirs, "nothing was overwritten");
    }

    let newer = colleague_pushes(&ws, "newer.txt");
    let by_name = format!("local/org/a={}", &theirs[..12]);
    let out = push(&ws, &["--overwrite", &by_name]);
    let stderr = common::cli::refused(&out, State::PushBranchForeignTip);
    assert!(
        stderr.contains(&format!("{} newer.txt (Colleague)", &newer[..12])),
        "{stderr}"
    );
    assert_eq!(member_tip_on_remote(&ws), newer, "nothing was overwritten");

    let by_name = format!("local/org/a={}", &newer[..12]);
    let out = push(&ws, &["--json", "--overwrite", &by_name]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let envelope: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        envelope["outcomes"][0]["replaced"],
        serde_json::json!({
            "commit": newer,
            "restore_point": format!("x/{}", &newer[..12]),
        }),
        "{envelope:#}"
    );
    assert_eq!(
        member_tip_on_remote(&ws),
        common::git_in(ws.workspace.join("local/org/a"), &["rev-parse", "HEAD"])
    );
}

#[test]
fn an_overwrite_by_name_is_no_word_for_another_commit_the_branch_once_held() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let m1 = rewritten_feature(&ws);
    relock_by_name(&ws);
    let other = common::git_in(ws.workspace.join("local/org/a"), &["rev-parse", "HEAD"]);

    let out = push(&ws, &["--overwrite", &format!("local/org/a={other}")]);

    common::cli::refused(&out, State::PushBranchForeignTip);
    assert_eq!(member_tip_on_remote(&ws), m1, "nothing was overwritten");
}

/// A log message that is not UTF-8, in the commit subject or through
/// `i18n.logOutputEncoding`, is no reason for an overwrite to stop.
#[test]
fn an_overwrite_goes_on_over_a_log_message_that_is_not_utf8() {
    for log_encoding in [false, true] {
        let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
        let member = ws.workspace.join("local/org/a");
        feature_with_work(&ws, "x");
        rwv()
            .args(["push"])
            .current_dir(&ws.workspace)
            .assert()
            .success();
        common::git_in(&member, &["reset", "-q", "--hard", "HEAD~1"]);
        if log_encoding {
            common::git_in(&member, &["config", "i18n.logOutputEncoding", "ISO-8859-1"]);
        }
        std::fs::write(member.join("rewritten.txt"), "r").unwrap();
        common::git_in(&member, &["add", "."]);
        let subject = member.join("subject.txt");
        std::fs::write(&subject, b"caf\xe9\n").unwrap();
        common::git_in(&member, &["commit", "-q", "-F", subject.to_str().unwrap()]);
        std::fs::remove_file(&subject).unwrap();
        relock_by_name(&ws);
        let theirs = colleague_pushes(&ws, "theirs.txt");

        let out = push(&ws, &["--overwrite", "local/org/a"]);
        let stderr = common::cli::refused(&out, State::PushBranchForeignTip);
        assert!(stderr.contains(&theirs[..12]), "{log_encoding}: {stderr}");

        let by_id = format!("local/org/a={}", &theirs[..12]);
        let out = push(&ws, &["--overwrite", &by_id]);
        assert!(
            out.status.success(),
            "{log_encoding}: {}",
            common::cli::describe(&out)
        );
        assert_eq!(
            member_tip_on_remote(&ws),
            common::git_in(&member, &["rev-parse", "HEAD"])
        );
    }
}

const BOTH: [&str; 4] = ["--overwrite", "local/org/a", "--overwrite", "local/org/b"];

/// Two members whose published `x` was rewritten here, the second's so that
/// what its push branch holds conflicts with it.
fn two_rewritten() -> common::PushWorkspace {
    let ws = common::build_workspace(
        "alpha",
        &[("local/org/a", "owned"), ("local/org/b", "owned")],
    );
    feature_with_work(&ws, "x");
    let [a, b] = ["local/org/a", "local/org/b"].map(|member| ws.workspace.join(member));
    advance(&b, "work.txt");
    let run = |args: &[&str]| {
        rwv()
            .args(args)
            .current_dir(&ws.workspace)
            .assert()
            .success();
    };
    run(&["lock", "--commit"]);
    run(&["push"]);
    common::git_in(&a, &["commit", "-q", "--amend", "-m", "reworded"]);
    for file in ["work.txt", "theirs.txt"] {
        std::fs::write(b.join(file), "mine\n").unwrap();
    }
    common::git_in(&b, &["add", "."]);
    common::git_in(&b, &["commit", "-q", "--amend", "-m", "reworded"]);
    for member in ["local/org/a", "local/org/b"] {
        run(&["member", "pin", member, "HEAD", "--commit"]);
    }
    ws
}

/// Both members' push branches merged in, which the second stops on a
/// conflict, `at_the_stop` run in the first, and the operation aborted.
fn merge_in_and_abort(ws: &common::PushWorkspace, at_the_stop: &[&[&str]]) {
    let run = |args: &[&str]| {
        let out = rwv()
            .args(args)
            .current_dir(&ws.workspace)
            .output()
            .unwrap();
        (out.status.success(), common::cli::describe(&out))
    };
    let (merged, said) = run(&["update", "--remote", "--merge-upstream", "--commit"]);
    assert!(
        !merged && said.contains("merge conflict in local/org/b"),
        "{said}"
    );
    for args in at_the_stop {
        common::git_in(ws.workspace.join("local/org/a"), args);
    }
    let (aborted, said) = run(&["abort"]);
    assert!(aborted, "{said}");
    let in_a = |args: &[&str]| common::git_in(ws.workspace.join("local/org/a"), args);
    assert_eq!(
        [
            in_a(&["log", "-g", "--format=%gs", "x@{1}", "-1"]),
            in_a(&["log", "--format=%s", "x", "-1"])
        ],
        ["rwv: concluded", "reworded"],
        "fixture: the first member merged and the abort took it back"
    );
}

/// Each way abort puts a branch back: through the checkout still on it, and as
/// a ref where the checkout was left on no branch or on another.
#[test]
fn a_colleagues_commit_an_abort_took_back_is_still_asked_about() {
    let of_my_own: &[&str] = &["commit", "-q", "--allow-empty", "-m", "of my own"];
    let ways: [&[&[&str]]; 5] = [
        &[],
        &[&["switch", "-q", "--detach"]],
        &[&["switch", "-q", "--detach"], of_my_own],
        &[&["switch", "-q", "-c", "side"]],
        &[&["switch", "-q", "-c", "side"], of_my_own],
    ];
    for way in ways {
        let ws = two_rewritten();
        let theirs = [0, 1].map(|member| colleague_pushes_to(&ws, member, "theirs.txt"));
        let before = push(&ws, &BOTH);
        let before = common::cli::refused(&before, State::PushBranchForeignTip);
        for (theirs, (member, _)) in theirs.iter().zip(&ws.manifest_bares) {
            let short = &theirs[..12];
            assert!(
                before.contains(&format!("{short} theirs.txt (Colleague)"))
                    && before.contains(&format!("--overwrite {member}={short}")),
                "{before}"
            );
        }

        merge_in_and_abort(&ws, way);
        common::git_in(ws.workspace.join("local/org/a"), &["switch", "-q", "x"]);
        let after = push(&ws, &BOTH);

        let after = common::cli::refused(&after, State::PushBranchForeignTip);
        assert_eq!(after, before, "{way:?}: the abort changes nothing about it");
        for (theirs, (_, bare)) in theirs.iter().zip(&ws.manifest_bares) {
            assert_eq!(
                &common::git_in(bare, &["rev-parse", "refs/heads/x"]),
                theirs,
                "{way:?}: nothing was overwritten"
            );
        }
    }
}

#[test]
fn an_abort_with_nothing_pushed_meanwhile_asks_about_nothing_new() {
    let ws = two_rewritten();
    merge_in_and_abort(&ws, &[]);

    let out = push(&ws, &BOTH);

    assert!(out.status.success(), "{}", common::cli::describe(&out));
}

/// The restore point a push made before the remote rejected it holds the
/// remote's tip, and does not make that tip one the branch held.
#[test]
fn a_rejected_overwrite_by_name_does_not_let_the_next_one_through() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    rewritten_feature(&ws);
    relock_by_name(&ws);
    let theirs = colleague_pushes(&ws, "theirs.txt");
    let bare = &ws.manifest_bares[0].1;
    common::git_in(bare, &["config", "receive.denyNonFastForwards", "true"]);
    let out = push(&ws, &["--overwrite", &format!("local/org/a={theirs}")]);
    common::cli::refused(&out, State::PublishWithheld);
    common::git_in(
        ws.workspace.join("local/org/a"),
        &[
            "rev-parse",
            "--verify",
            &format!("refs/rwv/backup/x/{}", &theirs[..12]),
        ],
    );
    common::git_in(bare, &["config", "receive.denyNonFastForwards", "false"]);

    let out = push(&ws, &["--overwrite", "local/org/a"]);

    common::cli::refused(&out, State::PushBranchForeignTip);
    assert_eq!(member_tip_on_remote(&ws), theirs, "nothing was overwritten");
}

#[test]
fn an_overwrite_where_the_branch_has_no_log_asks_and_runs_by_name() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let m1 = rewritten_feature(&ws);
    relock_by_name(&ws);
    common::git_in(
        ws.workspace.join("local/org/a"),
        &["reflog", "expire", "--expire=now", "--all"],
    );

    let out = push(&ws, &["--overwrite", "local/org/a"]);
    common::cli::refused(&out, State::PushBranchForeignTip);
    assert_eq!(member_tip_on_remote(&ws), m1, "nothing was overwritten");

    let out = push(&ws, &["--overwrite", &format!("local/org/a={m1}")]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
}

/// A workweave whose feature `x` is published. Returns the workweave.
fn published_from_a_workweave(ws: &common::PushWorkspace) -> std::path::PathBuf {
    let made = rwv()
        .args(["workweave", "create", "--project", &ws.project_name, "w1"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let seat = std::path::PathBuf::from(
        String::from_utf8_lossy(&made.stdout)
            .lines()
            .find_map(|line| line.strip_prefix("workweave w1: "))
            .expect("the workweave's path is printed")
            .trim(),
    );
    advance(&seat.join("local/org/a"), "feature.txt");
    for args in [
        &["lock", "--commit"][..],
        &["branch", "rename", "x"],
        &["push"],
    ] {
        rwv().args(args).current_dir(&seat).assert().success();
    }
    seat
}

/// They say what ran on this disk, and where.
#[test]
fn neither_a_push_nor_a_landing_sends_a_remote_what_rwv_keeps_for_itself() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project = ws.workspace.join("projects").join(&ws.project_name);
    let member = ws.workspace.join("local/org/a");
    common::git_in(&member, &["update-ref", "refs/rwv/backup/main/x", "main"]);
    let run = |args: &[&str], at: &Path| {
        rwv().args(args).current_dir(at).assert().success();
    };
    run(&["branch", "set-history", "merge"], &ws.workspace);
    let seat = published_from_a_workweave(&ws);
    run(&["land"], &seat);
    run(&["push"], &ws.workspace);
    let own = |at: &Path| common::git_in(at, &["for-each-ref", "refs/rwv/"]);
    assert!(own(&project).contains("refs/rwv/entries/log"));
    assert!(own(&member).contains("refs/rwv/backup/main/x"));
    let member_bare = &ws.manifest_bares[0].1;
    for (here, bare) in [(&project, &ws.project_bare), (&member, member_bare)] {
        let tip = common::git_in(here, &["rev-parse", "main"]);
        assert_eq!(bare_main_sha(bare), Some(tip), "it was pushed");
        assert_eq!(own(bare), "");
    }
}

/// [`published_from_a_workweave`], then rebased by `rwv sync` onto a `main`
/// that moved: its member and its project repo each diverge from their push
/// branch, a `rebased` restore point holding each published tip.
fn synced_after_publishing(ws: &common::PushWorkspace) -> std::path::PathBuf {
    let seat = published_from_a_workweave(ws);
    advance(&ws.workspace.join("local/org/a"), "main-moves.txt");
    rwv()
        .args(["lock", "--commit"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
    rwv()
        .args(["sync", "--history", "linear"])
        .current_dir(&seat)
        .assert()
        .success();
    seat
}

/// The one republish command a refused push prints, read from its choices.
fn printed_republish(stderr: &str) -> String {
    let mut lines = stderr
        .lines()
        .skip_while(|line| !line.contains("republish rwv's own rebase"));
    lines.next();
    let printed: Vec<&str> = lines
        .take_while(|line| line.starts_with("    "))
        .map(str::trim)
        .collect();
    assert_eq!(
        printed.len(),
        1,
        "one republish command, got {printed:?}:\n{stderr}"
    );
    printed[0].to_owned()
}

/// `line` as printed, run where the refused push ran.
fn run_as_printed(at: &Path, line: &str) -> std::process::Output {
    let args: Vec<&str> = line.split_whitespace().collect();
    assert_eq!(args.first(), Some(&"rwv"), "{line}");
    rwv().args(&args[1..]).current_dir(at).output().unwrap()
}

/// Two repos diverged from their push branches need one republish: the push
/// prints it once, naming both, and that line, run as printed, publishes both
/// and leaves nothing diverged.
#[test]
fn the_republish_a_push_prints_for_two_diverged_repos_runs_as_printed() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let seat = synced_after_publishing(&ws);

    let out = rwv().args(["push"]).current_dir(&seat).output().unwrap();
    let stderr = common::cli::refused(&out, State::PushBranchDiverged);
    let line = printed_republish(&stderr);
    assert!(line.contains("--overwrite local/org/a"), "{line}");
    assert!(line.contains("--overwrite projects/alpha"), "{line}");
    let json = rwv()
        .args(["push", "--json"])
        .current_dir(&seat)
        .output()
        .unwrap();
    let envelope: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    let republish: Vec<&serde_json::Value> = envelope["refused"]
        .as_array()
        .expect("refused is an array")
        .iter()
        .flat_map(|judged| judged["choices"].as_array().into_iter().flatten())
        .filter(|choice| {
            choice["phrase"]
                .as_str()
                .is_some_and(|p| p.contains("republish rwv's own rebase"))
        })
        .collect();
    assert_eq!(republish.len(), 2, "{envelope:#}");
    for choice in republish {
        assert_eq!(choice["run"], serde_json::json!([line]), "{envelope:#}");
    }

    let ran = run_as_printed(&seat, &line);
    assert!(
        ran.status.success(),
        "{line}:\n{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    assert_eq!(
        member_tip_on_remote(&ws),
        common::git_in(seat.join("local/org/a"), &["rev-parse", "HEAD"])
    );
    rwv().args(["push"]).current_dir(&seat).assert().success();
}

/// A push given one repo's `--overwrite` that the other's divergence still
/// refuses prints the republish with the flag it was given and the one it
/// lacks, and that line runs.
#[test]
fn the_republish_a_push_prints_carries_the_overwrite_it_was_given() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let seat = synced_after_publishing(&ws);

    let out = rwv()
        .args(["push", "--overwrite", "local/org/a"])
        .current_dir(&seat)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let line = printed_republish(&stderr);
    assert!(line.contains("--overwrite local/org/a"), "{line}");
    assert!(line.contains("--overwrite projects/alpha"), "{line}");

    let ran = run_as_printed(&seat, &line);
    assert!(
        ran.status.success(),
        "{line}:\n{}",
        String::from_utf8_lossy(&ran.stderr)
    );
}

/// The commands `stderr` prints under the choice whose phrase holds `phrase`.
fn printed_under<'a>(stderr: &'a str, phrase: &str) -> Vec<&'a str> {
    stderr
        .lines()
        .skip_while(|line| !line.contains(phrase))
        .skip(1)
        .take_while(|line| line.starts_with("    "))
        .map(str::trim)
        .collect()
}

#[test]
fn the_republish_a_narrowed_push_of_another_branch_prints_repeats_its_flags() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    synced_after_publishing(&ws);

    let out = push(&ws, &["--branch", "x", "--repo", "glob:*/org/a"]);

    let stderr = common::cli::refused(&out, State::PushBranchDiverged);
    assert_eq!(
        printed_republish(&stderr),
        "rwv push --overwrite local/org/a --branch x --repo \"glob:*/org/a\""
    );
}

#[test]
fn what_a_push_of_a_branch_checked_out_elsewhere_prints_acts_on_that_branch() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let seat = published_from_a_workweave(&ws);
    let member = seat.join("local/org/a");
    common::git_in(&member, &["commit", "-q", "--amend", "-m", "reworded"]);
    rwv()
        .args(["member", "pin", "local/org/a", "HEAD", "--commit"])
        .current_dir(&seat)
        .assert()
        .success();
    let theirs = colleague_pushes(&ws, "theirs.txt");

    let given = ["--branch", "x", "--repo", "glob:*/org/a"];
    let foreign = push(&ws, &[&given[..], &["--overwrite", "local/org/a"]].concat());

    let foreign = common::cli::refused(&foreign, State::PushBranchForeignTip);
    assert_eq!(
        printed_under(&foreign, "replace the push branch"),
        [format!(
            "rwv push --overwrite local/org/a={} --branch x --repo \"glob:*/org/a\"",
            &theirs[..12]
        )]
    );
    let [merge] = printed_under(&foreign, "merge yours and the incoming")[..] else {
        panic!("one merge line:\n{foreign}");
    };
    let ran = run_as_printed(&ws.workspace, merge);
    assert!(
        ran.status.success(),
        "{merge}:\n{}",
        common::cli::describe(&ran)
    );
    common::git_in(&member, &["merge-base", "--is-ancestor", &theirs, "x"]);
}

#[test]
fn what_a_push_of_a_branch_checked_out_nowhere_prints_switches_to_it_before_the_merge() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    rewritten_feature(&ws);
    relock_by_name(&ws);
    let theirs = colleague_pushes(&ws, "theirs.txt");
    rwv()
        .args(["switch", "main"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    let out = push(&ws, &["--branch", "x", "--overwrite", "local/org/a"]);

    let stderr = common::cli::refused(&out, State::PushBranchForeignTip);
    let lines = printed_under(&stderr, "merge yours and the incoming");
    assert_eq!(lines.len(), 2, "{stderr}");
    for line in lines {
        let ran = run_as_printed(&ws.workspace, line);
        assert!(
            ran.status.success(),
            "{line}:\n{}",
            common::cli::describe(&ran)
        );
    }
    common::git_in(
        ws.workspace.join("local/org/a"),
        &["merge-base", "--is-ancestor", &theirs, "x"],
    );
}

/// The gate judges every pin the project branch's lock holds: a member not
/// materialized here cannot place its pin, so the branch is withheld.
#[test]
fn a_pin_of_a_member_not_materialized_here_withholds_the_project_branch() {
    let ws = common::build_workspace(
        "alpha",
        &[("local/org/a", "owned"), ("local/org/c", "dependency")],
    );
    let before = bare_main_sha(&ws.project_bare);
    std::fs::remove_dir_all(ws.workspace.join("local/org/c")).unwrap();

    let out = rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    common::cli::refused(&out, State::PinUnreachable);
    assert_eq!(bare_main_sha(&ws.project_bare), before);
}

// ----------------------------------------------------------------------------
// A push branch gone from its remote: the choices by what the branch is.
// ----------------------------------------------------------------------------

/// Publish `branch` of the member with an upstream, remove it from the
/// remote, prune, and commit on it: its push branch is gone with work on it.
fn gone_with_work(ws: &common::PushWorkspace, branch: &str) -> String {
    let member = ws.workspace.join("local/org/a");
    common::git_in(&member, &["push", "-q", "-u", "origin", branch]);
    common::git_in(&ws.manifest_bares[0].1, &["branch", "-D", branch]);
    common::git_in(&member, &["fetch", "-q", "--prune", "origin"]);
    advance(&member, "after-gone.txt");
    rwv()
        .args(["lock", "--commit"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
    let out = rwv()
        .args(["push"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_declared_branch_whose_push_branch_is_gone_offers_declaring_another() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    let project_dir = ws.workspace.join("projects").join(&ws.project_name);
    let member = ws.workspace.join("local/org/a");
    common::git_in(&member, &["switch", "-qc", "dev"]);
    let manifest = std::fs::read_to_string(project_dir.join("rwv.toml")).unwrap();
    std::fs::write(
        project_dir.join("rwv.toml"),
        manifest.replace("branch = \"main\"", "branch = \"dev\""),
    )
    .unwrap();
    common::git_in(&project_dir, &["commit", "-qam", "declare dev"]);

    let stderr = gone_with_work(&ws, "dev");

    assert!(stderr.contains("local/org/a: push-branch gone"), "{stderr}");
    assert!(
        stderr.contains("rwv member set-branch local/org/a"),
        "{stderr}"
    );
    assert!(stderr.contains("rwv push --repo local/org/a"), "{stderr}");
    assert!(!stderr.contains("cherry-pick"), "{stderr}");
}

#[test]
fn a_features_member_branch_whose_push_branch_is_gone_offers_its_deletion() {
    let ws = common::build_workspace("alpha", &[("local/org/a", "owned")]);
    feature_with_work(&ws, "x");

    let stderr = gone_with_work(&ws, "x");

    assert!(stderr.contains("local/org/a: push-branch gone"), "{stderr}");
    assert!(
        stderr.contains("rwv branch delete x --discard-unlanded"),
        "{stderr}"
    );
    assert!(stderr.contains("rwv push --repo local/org/a"), "{stderr}");
    assert!(!stderr.contains("cherry-pick"), "{stderr}");
    assert!(!stderr.contains("rwv member set-branch"), "{stderr}");
}
