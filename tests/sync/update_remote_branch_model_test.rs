//! E2E tests for what `rwv update` does to a checkout's ref.
//!
//! Before the branch model, `rwv update` resolved the remote branch tip and
//! ran `git checkout <sha>`, which detaches. That made "detached" the normal
//! resting state of every member, and inside a workweave it
//! detached the ephemeral branch at the *identical* SHA while reporting
//! "advanced 1 repo(s)".
//!
//! The assertion shape the suite was missing is "which ref is this checkout
//! on". Every test here asserts it, because a run that lands on the
//! right SHA by detaching is exactly the outcome being ruled out.

use assert_cmd::Command;
use predicates::prelude::*;
use std::path::{Path, PathBuf};

use crate::common;

fn rwv() -> Command {
    common::rwv()
}

/// The ref this checkout is on, or `None` when HEAD is detached.
///
/// Delegates to the shared §4.7 primitive, which asks `Views::on`
/// — the production classifier — rather than `git symbolic-ref --short HEAD`.
/// `--short` returns the shortest *unambiguous* name, so a same-named tag
/// makes it answer `heads/main`; and its failure exit collapses detached,
/// unborn, and not-a-repo into one `None` (§4.5).
fn current_branch(repo: &Path) -> Option<String> {
    common::checkout_ref(repo)
}

fn init_bare_repo_with_commit(bare: &Path) {
    let parent = bare.parent().expect("bare repo path needs a parent");
    let stem = bare.file_stem().unwrap().to_string_lossy().into_owned();
    common::git_in(
        parent,
        &[
            "init",
            "--bare",
            "--initial-branch=main",
            bare.to_str().unwrap(),
        ],
    );
    let seed = parent.join(format!("__seed_{stem}"));
    common::git_in(
        parent,
        &["clone", bare.to_str().unwrap(), seed.to_str().unwrap()],
    );
    common::git_in(&seed, &["config", "user.email", "test@test.com"]);
    common::git_in(&seed, &["config", "user.name", "Test"]);
    std::fs::write(seed.join("README"), "seed").unwrap();
    common::git_in(&seed, &["add", "."]);
    common::git_in(&seed, &["commit", "-m", "initial"]);
    common::git_in(&seed, &["push", "origin", "main"]);
}

struct Fixture {
    _tmp: tempfile::TempDir,
    workspace: PathBuf,
    repo_path: String,
    bare: PathBuf,
    canonical: PathBuf,
}

impl Fixture {
    /// Advance `main` on the bare remote and return its new tip.
    fn advance_remote(&self) -> String {
        self.advance_remotes("main")
    }

    /// [`Self::advance_remote`] for `branch`, which starts at `main`.
    fn advance_remotes(&self, branch: &str) -> String {
        let parent = self.bare.parent().unwrap();
        let work = parent.join("__adv");
        common::git_in(
            parent,
            &["clone", self.bare.to_str().unwrap(), work.to_str().unwrap()],
        );
        common::git_in(&work, &["config", "user.email", "test@test.com"]);
        common::git_in(&work, &["config", "user.name", "Test"]);
        std::fs::write(work.join("advance.txt"), "advance").unwrap();
        common::git_in(&work, &["add", "."]);
        common::git_in(&work, &["commit", "-m", "advance"]);
        let to = format!("HEAD:refs/heads/{branch}");
        common::git_in(&work, &["push", "origin", &to]);
        common::git_in(&work, &["rev-parse", "HEAD"])
    }

    fn head(&self) -> String {
        common::git_in(&self.canonical, &["rev-parse", "HEAD"])
    }
}

/// Workspace with one manifest repo (`version: main`), cloned on `main`, and
/// a lock recording its current tip.
fn build_workspace() -> Fixture {
    let tmp = common::tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(workspace.join("projects")).unwrap();

    let repo_path = "github/acme/a".to_string();
    let bare = tmp.path().join("a.git");
    init_bare_repo_with_commit(&bare);

    let canonical = workspace.join(&repo_path);
    std::fs::create_dir_all(canonical.parent().unwrap()).unwrap();
    common::git_in(
        tmp.path(),
        &[
            "clone",
            "--origin",
            "origin",
            bare.to_str().unwrap(),
            canonical.to_str().unwrap(),
        ],
    );
    common::git_in(&canonical, &["config", "user.email", "test@test.com"]);
    common::git_in(&canonical, &["config", "user.name", "Test"]);
    let head = common::git_in(&canonical, &["rev-parse", "HEAD"]);

    let project_dir = workspace.join("projects").join("my-app");
    std::fs::create_dir_all(&project_dir).unwrap();
    let bare_url = common::file_url(&bare);
    std::fs::write(
        project_dir.join("rwv.toml"),
        format!(
            "[repositories.\"{repo_path}\"]\ntype = \"git\"\nurl = \"{bare_url}\"\nbranch = \"main\"\nrole = \"owned\"\n"
        ),
    )
    .unwrap();
    common::fixture_lock(&project_dir, &[(&repo_path, &bare_url, &head)]);
    std::fs::write(workspace.join(".rwv-active"), "my-app\n").unwrap();
    common::make_project_repo(&project_dir);

    Fixture {
        _tmp: tmp,
        workspace,
        repo_path,
        bare,
        canonical,
    }
}

// ============================================================================
// Canonical, attached to the tracking declaration's local counterpart:
// a MOVE of that branch, not a detach.
// ============================================================================

#[test]
fn update_fast_forwards_the_counterpart_and_stays_attached() {
    let fx = build_workspace();
    let tip = fx.advance_remote();

    rwv()
        .args(["update", "--remote"])
        .current_dir(&fx.workspace)
        .assert()
        .success();

    assert_eq!(fx.head(), tip, "the checkout must land on the remote tip");
    assert_eq!(
        current_branch(&fx.canonical).as_deref(),
        Some("main"),
        "update advances the counterpart under the checkout; it does not \
         abandon the branch the operator's commits hang off"
    );
    assert_eq!(
        common::git_in(&fx.canonical, &["rev-parse", "main"]),
        tip,
        "the branch ref itself is what moved"
    );
}

#[test]
fn update_is_a_no_op_when_the_counterpart_is_already_at_the_tip() {
    let fx = build_workspace();
    let before = fx.head();

    rwv()
        .args(["update", "--remote"])
        .current_dir(&fx.workspace)
        .assert()
        .success();

    assert_eq!(fx.head(), before);
    assert_eq!(current_branch(&fx.canonical).as_deref(), Some("main"));
}

// ============================================================================
// §5.3 — update MOVEs only the tracking declaration's local counterpart.
// ============================================================================

#[test]
fn update_refuses_when_attached_to_a_branch_the_manifest_does_not_declare() {
    let fx = build_workspace();
    let before = fx.head();
    common::git_in(&fx.canonical, &["checkout", "-b", "feature"]);
    let tip = fx.advance_remote();

    // `feature` is at the merge-base of the remote tip, so advancing it WOULD
    // be a fast-forward. The refusal is therefore provably the relatedness
    // guard and not the fast-forward check: attachment is operator state, and
    // moving a personal bookmark changes what it means even when it strands
    // nothing (§8.3).
    rwv()
        .args(["update", "--remote"])
        .current_dir(&fx.workspace)
        .assert()
        .failure()
        .stderr(predicate::str::contains("alignment on branch (feature)"))
        .stderr(predicate::str::contains("rwv update\n"))
        .stderr(predicate::str::contains("--detach-checkouts").not())
        .stderr(predicate::str::contains("is not a fast-forward").not());

    assert_eq!(current_branch(&fx.canonical).as_deref(), Some("feature"));
    assert_eq!(fx.head(), before, "the refusal moved nothing");
    assert_ne!(fx.head(), tip);
}

// ============================================================================
// A non-fast-forward refuses, naming the reconcile.
// ============================================================================

#[test]
fn update_refuses_a_diverged_branch_naming_the_merge_and_the_reset() {
    let fx = build_workspace();
    std::fs::write(fx.canonical.join("local.txt"), "local work").unwrap();
    common::git_in(&fx.canonical, &["add", "."]);
    common::git_in(&fx.canonical, &["commit", "-m", "local"]);
    let local = fx.head();
    let tip = fx.advance_remote();
    assert_ne!(local, tip);

    rwv()
        .args(["update", "--remote"])
        .current_dir(&fx.workspace)
        .assert()
        .failure()
        .stderr(predicate::str::contains("push-branch diverged"))
        .stderr(predicate::str::contains("--merge-upstream"))
        .stderr(predicate::str::contains("--detach-checkouts").not());

    assert_eq!(current_branch(&fx.canonical).as_deref(), Some("main"));
    assert_eq!(
        fx.head(),
        local,
        "the diverged commit is still checked out and still on the branch"
    );
    assert_eq!(common::git_in(&fx.canonical, &["rev-parse", "main"]), local);
}

// ============================================================================
// Detached members: a MOVE of HEAD, subject to §3.6.
// ============================================================================

#[test]
fn update_moves_an_already_detached_member_and_leaves_it_detached() {
    let fx = build_workspace();
    common::git_in(&fx.canonical, &["checkout", "--detach", "HEAD"]);
    let tip = fx.advance_remote();

    // Nothing is attached, so nothing can be abandoned: no consent required.
    rwv()
        .args(["update", "--remote"])
        .current_dir(&fx.workspace)
        .assert()
        .success();

    assert_eq!(fx.head(), tip);
    assert_eq!(
        current_branch(&fx.canonical),
        None,
        "update --remote does not reattach a detached member — `rwv update` does"
    );
}

#[test]
fn update_refuses_to_move_a_detached_member_that_is_mid_operation() {
    let fx = build_workspace();
    common::git_in(&fx.canonical, &["checkout", "--detach", "HEAD"]);
    let before = fx.head();
    // `Detached` collapses "rwv left this at a lock SHA" and "the operator is
    // stopped mid-bisect". Only the first is rwv's to move (§3.6).
    common::git_in(&fx.canonical, &["bisect", "start"]);
    let tip = fx.advance_remote();

    rwv()
        .args(["update", "--remote"])
        .current_dir(&fx.workspace)
        .assert()
        .failure()
        .stderr(predicate::str::contains("mid-bisect"));

    assert_eq!(fx.head(), before, "the bisect's HEAD must not be yanked");
    assert_ne!(fx.head(), tip);
}

// ============================================================================
// §6.2 — "advanced N repo(s)" counts SHA deltas, not repos visited.
// ============================================================================

#[test]
fn update_counts_sha_deltas_not_repos_visited() {
    let fx = build_workspace();
    fx.advance_remote();

    rwv()
        .args(["update", "--remote"])
        .current_dir(&fx.workspace)
        .assert()
        .success()
        .stdout(predicate::str::contains("advanced 1 repo(s)"));

    // Second run: nothing on the remote has moved, so nothing advances. The
    // old count reported every non-`Err` outcome, so this said "advanced 1".
    rwv()
        .args(["update", "--remote"])
        .current_dir(&fx.workspace)
        .assert()
        .success()
        .stdout(predicate::str::contains("advanced 0 repo(s)"));
}

// ============================================================================
// Q8 — update inside a workweave advances the ephemeral ref, and points at
// `rwv sync` when it cannot.
// ============================================================================

/// A workweave with no worktree for the manifest repo.
fn add_workweave_without_slot(fx: &Fixture, name: &str) -> PathBuf {
    let dir = fx.workspace.join(".workweaves").join(name);
    let (project, checkout) = (
        fx.workspace.join("projects/my-app"),
        dir.join("projects/my-app"),
    );
    std::fs::create_dir_all(checkout.parent().unwrap()).unwrap();
    let checkout = checkout.to_str().unwrap();
    common::git_in(&project, &["worktree", "add", "-q", "-b", name, checkout]);
    common::record_feature(&project, name, "main");
    std::fs::write(
        dir.join(".rwv-workweave"),
        common::workweave_marker(
            &fx.workspace,
            "my-app",
            &common::workweave_name_of(&dir),
            &fx.workspace,
        ),
    )
    .unwrap();
    dir
}

/// Add a workweave whose slot for the manifest repo is a real worktree of the
/// canonical store, on its own ephemeral branch.
fn add_workweave(fx: &Fixture, ephemeral: &str) -> PathBuf {
    let dir = add_workweave_without_slot(fx, "my-app--dev");
    let slot = dir.join(&fx.repo_path);
    std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
    common::git_in(
        &fx.canonical,
        &[
            "worktree",
            "add",
            "-b",
            ephemeral,
            slot.to_str().unwrap(),
            "HEAD",
        ],
    );
    dir
}

#[test]
fn update_inside_a_workweave_advances_the_ephemeral_ref_without_detaching() {
    let fx = build_workspace();
    let ww = add_workweave(&fx, "my-app--dev");
    let slot = ww.join(&fx.repo_path);
    let tip = fx.advance_remotes("my-app--dev");

    rwv()
        .args(["update", "--remote", "--repo", &fx.repo_path])
        .current_dir(&ww)
        .assert()
        .success();

    assert_eq!(common::git_in(&slot, &["rev-parse", "HEAD"]), tip);
    assert_eq!(
        current_branch(&slot).as_deref(),
        Some("my-app--dev"),
        "the ephemeral ref is advanced, not abandoned — the shipped path \
         detached it (at the identical SHA) while claiming to have advanced it"
    );
    assert_eq!(common::git_in(&slot, &["rev-parse", "my-app--dev"]), tip);
}

#[test]
fn update_inside_a_workweave_refuses_a_diverged_branch_naming_the_merge() {
    let fx = build_workspace();
    let ww = add_workweave(&fx, "my-app--dev");
    let slot = ww.join(&fx.repo_path);
    common::git_in(&slot, &["config", "user.email", "test@test.com"]);
    common::git_in(&slot, &["config", "user.name", "Test"]);
    std::fs::write(slot.join("ww.txt"), "workweave work").unwrap();
    common::git_in(&slot, &["add", "."]);
    common::git_in(&slot, &["commit", "-m", "workweave work"]);
    let diverged = common::git_in(&slot, &["rev-parse", "HEAD"]);
    fx.advance_remotes("my-app--dev");

    rwv()
        .args(["update", "--remote", "--repo", &fx.repo_path])
        .current_dir(&ww)
        .assert()
        .failure()
        .stderr(predicate::str::contains("push-branch diverged"))
        .stderr(predicate::str::contains("--merge-upstream"))
        .stderr(predicate::str::contains("--detach-checkouts").not());

    assert_eq!(common::git_in(&slot, &["rev-parse", "HEAD"]), diverged);
    assert_eq!(current_branch(&slot).as_deref(), Some("my-app--dev"));
}

// ============================================================================
// A workweave that has not materialized a given member: the run is inside a
// workweave, and the canonical clone is another workspace's checkout.
// ============================================================================

#[test]
fn update_inside_a_workweave_leaves_the_canonical_clone_when_the_member_has_no_slot() {
    let fx = build_workspace();
    let ww = add_workweave_without_slot(&fx, "my-app--dev");
    let before = fx.head();
    fx.advance_remote();

    rwv()
        .args(["update", "--remote"])
        .current_dir(&ww)
        .assert()
        .success();

    assert_eq!(
        fx.head(),
        before,
        "the primary's own checkout is not this workweave's to advance"
    );
    assert_eq!(current_branch(&fx.canonical).as_deref(), Some("main"));
    assert!(
        !ww.join(&fx.repo_path).exists(),
        "the run must not have materialized a slot as a side effect"
    );
}

// ============================================================================
// A branch checked out nowhere, merged as refs before another member stops.
// ============================================================================

fn commit_file(repo: &Path, file: &str, text: &str) {
    std::fs::write(repo.join(file), text).unwrap();
    common::git_in(repo, &["add", "."]);
    common::git_in(repo, &["commit", "-qm", file]);
}

fn push_from_a_clone_of(bare: &Path, file: &str, text: &str) {
    let work = bare.with_extension("pushing");
    common::git_in(
        bare.parent().unwrap(),
        &["clone", bare.to_str().unwrap(), work.to_str().unwrap()],
    );
    common::git_in(&work, &["config", "user.email", "test@test.com"]);
    common::git_in(&work, &["config", "user.name", "Test"]);
    commit_file(&work, file, text);
    common::git_in(&work, &["push", "origin", "main"]);
}

/// `a-lib`'s `main`, checked out nowhere, merges as refs; `b-app` then stops
/// on its conflict. The continue finds `main` already holding its upstream:
/// it pins `main`'s tip and the detached checkout follows it.
#[test]
fn a_continue_pins_a_branch_merged_as_refs_before_the_stop_and_its_detached_checkout_follows() {
    let lib = "github/acme/a-lib";
    let app = "github/acme/b-app";
    let ws = common::build_workspace("my-app", &[(lib, "owned"), (app, "owned")]);
    let bare_of = |path: &str| {
        ws.manifest_bares
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, bare)| bare.clone())
            .unwrap()
    };
    let lib_dir = ws.workspace.join(lib);
    let app_dir = ws.workspace.join(app);

    push_from_a_clone_of(&bare_of(lib), "lib-remote.txt", "remote");
    commit_file(&lib_dir, "lib-local.txt", "local");
    common::git_in(&lib_dir, &["switch", "-q", "--detach"]);
    push_from_a_clone_of(&bare_of(app), "README", "beta");
    commit_file(&app_dir, "README", "alpha");

    rwv()
        .args(["update", "--remote", "--merge-upstream"])
        .current_dir(&ws.workspace)
        .assert()
        .failure()
        .stderr(predicate::str::contains("rwv update --remote --continue"));
    common::git_in(&lib_dir, &["rev-parse", "--verify", "-q", "main^2"]);

    common::git_in(&app_dir, &["checkout", "--theirs", "README"]);
    common::git_in(&app_dir, &["add", "README"]);
    rwv()
        .args(["update", "--remote", "--continue"])
        .current_dir(&ws.workspace)
        .assert()
        .success();

    let main = common::git_in(&lib_dir, &["rev-parse", "main"]);
    common::assert_detached(&lib_dir);
    assert_eq!(common::git_in(&lib_dir, &["rev-parse", "HEAD"]), main);
    let lock: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            ws.workspace
                .join("projects")
                .join(&ws.project_name)
                .join("rwv.lock"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(lock["repositories"][lib]["version"], main.as_str());
}

#[test]
fn an_update_that_cannot_file_a_starting_state_does_not_start() {
    let lib = "github/acme/a-lib";
    let ws = common::build_workspace("my-app", &[(lib, "owned")]);
    let bare = ws.manifest_bares[0].1.clone();
    let lib_dir = ws.workspace.join(lib);
    push_from_a_clone_of(&bare, "lib-remote.txt", "remote");
    commit_file(&lib_dir, "lib-local.txt", "local");
    let local = common::git_in(&lib_dir, &["rev-parse", "HEAD"]);
    common::git_in(&lib_dir, &["update-ref", "refs/rwv/pre-op", "HEAD"]);

    let out = rwv()
        .args(["update", "--remote", "--merge-upstream"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    let stderr = common::cli::refused(&out, repoweave::refusal::RefusalKind::StartingStateUnfiled);
    assert!(
        stderr.contains("so the operation did not start"),
        "{stderr}"
    );
    assert_eq!(common::git_in(&lib_dir, &["rev-parse", "HEAD"]), local);
    let project = ws.workspace.join("projects").join(&ws.project_name);
    for repo in [&project, &lib_dir] {
        assert_eq!(
            common::git_in(repo, &["for-each-ref", "refs/rwv/pre-op/"]),
            "",
            "{}",
            repo.display()
        );
    }
    assert!(!ws.workspace.join(".rwv-op").exists());
    assert!(!ws.workspace.join(common::OP_LEASE).exists());

    common::git_in(&lib_dir, &["update-ref", "-d", "refs/rwv/pre-op"]);
    rwv()
        .args(["update", "--remote", "--merge-upstream"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
    assert_ne!(common::git_in(&lib_dir, &["rev-parse", "HEAD"]), local);
}
