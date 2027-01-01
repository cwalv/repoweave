//! Tier-0 topology behavior for `workweave delete`.
//!
//! These tests pin the bug-fix: under the clone-topology
//! joint, `workweave delete` (and the delete step of `land --retire`)
//! MUST resolve each per-repo worktree's actual canonical store on disk
//! rather than assuming `<ws_root>/<repo_path>` is the parent. When the
//! resolved parent reveals a topology violation that delete cannot
//! safely handle (the checkout IS a canonical store with foreign
//! dependents), the verb refuses, naming the condition it carries and
//! pointing at `rwv doctor`.
//!
//! All fixtures here are SYNTHETIC — the verb is destructive and we
//! never exercise it against the live weave.

use repoweave::manifest::{ProjectName, WorkweaveName};
use repoweave::refusal::RefusalKind;
use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;

const BOTH_WAIVERS: &[&str] = &["--discard-uncommitted", "--discard-unlanded"];

fn delete(ws: &Path, name: &str, flags: &[&str]) -> Output {
    common::rwv()
        .args(["workweave", "delete", "--project", "web-app", name])
        .args(flags)
        .current_dir(ws)
        .output()
        .expect("run rwv")
}

fn stderr_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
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

/// Build a primary workspace plus a manifest-repo clone. Returns
/// `(ws_root, manifest_repo_path)`.
fn make_workspace(tmp: &Path, project: &str) -> (PathBuf, PathBuf) {
    let ws = tmp.join("ws");
    let repo_path = ws.join("github/org/repo");
    init_repo_with_commit(&repo_path);
    // Mark workspace root.
    std::fs::create_dir_all(ws.join("github")).unwrap();

    // Project repo so `workweave delete` finds something to delete in
    // `projects/<project>/`.
    let project_dir = ws.join("projects").join(project);
    init_repo_with_commit(&project_dir);

    let manifest = format!(
        r#"[repositories."github/org/repo"]
type = "git"
url = "file://{repo}"
branch = "main"
role = "owned"
"#,
        repo = common::url_path(&repo_path)
    );
    std::fs::write(project_dir.join("rwv.toml"), &manifest).unwrap();
    common::git_in(&project_dir, &["add", "rwv.toml"]);
    common::git_in(&project_dir, &["commit", "-m", "add manifest"]);
    common::set_up_lock_driver_committed(&project_dir);

    (ws, repo_path)
}

/// Build a workweave at `ww_dir` whose per-repo checkout under
/// `ws_root/<repo_path>` is added as a worktree of `canonical_repo`.
/// Mirrors what `create_workweave` does but lets the test choose the
/// canonical store the worktree is linked into (so we can construct
/// inverted-topology fixtures).
fn add_workweave_checkout(canonical_repo: &Path, ww_dir: &Path, rel_repo_path: &str, branch: &str) {
    let dest = ww_dir.join(rel_repo_path);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let dest_str = dest.to_str().unwrap();
    common::git_in(
        canonical_repo,
        &["worktree", "add", "-b", branch, dest_str, "main"],
    );
}

fn write_marker(ww_dir: &Path, primary: &Path, project: &str) {
    let marker = common::workweave_marker(
        primary,
        project,
        &common::workweave_name_of(ww_dir),
        primary,
    );
    std::fs::write(ww_dir.join(".rwv-workweave"), marker).unwrap();
    // Register in the primary-side `.rwv-workweave-index` so the
    // registry-backed delete path can find this hand-crafted fixture.
    // Real `rwv workweave create` writes both the marker AND the index
    // entry; the fixtures here don't go through that entry point.
    let name = ww_dir
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.rsplit_once("--"))
        .map(|(_, n)| repoweave::manifest::WorkweaveName::new(n).unwrap())
        .expect("workweave dir name must be `<project>--<name>`");
    common::register_workweave(primary, project, name.as_str(), ww_dir);
}

/// Sanity test: under correct topology, `store_of`
/// resolves a workweave checkout's store path back to the canonical clone
/// it links into (via `.parent()`).
#[test]
fn canonical_store_resolves_to_linked_clone_under_correct_topology() {
    let tmp = common::tempdir().unwrap();
    let (ws, repo) = make_workspace(tmp.path(), "web-app");
    let ww_root = tmp.path().join(".workweaves").join("web-app--probe");
    add_workweave_checkout(&repo, &ww_root, "github/org/repo", "web-app--probe");

    let checkout = ww_root.join("github/org/repo");
    let store_path = repoweave::git::git_vcs()
        .open(&checkout)
        .expect("the workweave checkout opens")
        .store()
        .shared_dir()
        .to_path_buf();
    // `.parent()` strips the trailing `.git` component to get the clone directory.
    let resolved = repoweave::path_spelling::resolve(
        store_path
            .parent()
            .expect("store path should have a parent"),
    )
    .unwrap();
    let expected = repoweave::path_spelling::resolve(&repo).unwrap();
    assert_eq!(
        resolved,
        expected,
        "checkout should resolve to its canonical clone (the linked-in repo at \
         {})",
        expected.display()
    );
    let _ = ws; // silence unused
}

/// Under inverted topology — the workweave checkout links to a DIFFERENT
/// canonical store than `<ws_root>/<repo_path>` — a delete takes nothing away,
/// whatever word is given, and writes nothing in that store.
#[test]
fn delete_writes_nothing_in_another_clone_a_checkout_is_linked_to_and_names_it() {
    let tmp = common::tempdir().unwrap();
    let (ws, primary_slot) = make_workspace(tmp.path(), "web-app");

    // Fabricate the "real" canonical store living OUTSIDE the primary
    // slot — this is the inverted-topology hazard. Clone from the
    // primary slot so the SHAs line up (the new clone has the same
    // initial commit), then make `<ws>/.workweaves/...` and add a
    // worktree FROM this disconnected canonical store.
    let real_canonical = tmp.path().join("real-canonical/github/org/repo");
    std::fs::create_dir_all(real_canonical.parent().unwrap()).unwrap();
    let primary_slot_str = primary_slot.to_str().unwrap();
    let real_canonical_str = real_canonical.to_str().unwrap();
    let status = common::git()
        .args(["clone", primary_slot_str, real_canonical_str])
        .status()
        .expect("git clone");
    assert!(status.success(), "clone failed");
    // Re-configure user so commits don't fail if needed downstream.
    common::git_in(&real_canonical, &["config", "user.email", "test@test.com"]);
    common::git_in(&real_canonical, &["config", "user.name", "Test"]);

    let weaveroot = tmp.path().join(".workweaves");
    let ww_dir = weaveroot.join("web-app--ww");
    // Per-repo checkout linked into the REAL canonical store, not the
    // primary slot.
    add_workweave_checkout(&real_canonical, &ww_dir, "github/org/repo", "web-app--ww");
    // Project worktree is a normal one — linked into primary's project.
    let project_dir = ws.join("projects/web-app");
    add_workweave_checkout(&project_dir, &ww_dir, "projects/web-app", "web-app--ww");
    write_marker(&ww_dir, &ws, "web-app");

    // Confirm the inverted topology: the worktree in the workweave is
    // registered in `real_canonical`, not in `primary_slot`.
    let real_worktrees = common::git_in(&real_canonical, &["worktree", "list", "--porcelain"]);
    assert!(
        real_worktrees.contains("web-app--ww"),
        "real canonical should know about the workweave worktree:\n{real_worktrees}"
    );
    let primary_worktrees = common::git_in(&primary_slot, &["worktree", "list", "--porcelain"]);
    assert!(
        !primary_worktrees.contains("web-app--ww"),
        "primary slot should NOT know about the workweave worktree:\n{primary_worktrees}"
    );

    let out = delete(&ws, "ww", BOTH_WAIVERS);
    let said = stderr_of(&out);
    assert!(!out.status.success(), "{said}");
    assert!(
        said.contains("a checkout of another clone") && said.contains("real-canonical"),
        "{said}"
    );
    let real_after = common::git_in(&real_canonical, &["worktree", "list", "--porcelain"]);
    assert_eq!(real_after, real_worktrees);
    assert!(ww_dir.join("github/org/repo/README").exists(), "{said}");
}

/// When a workweave checkout is itself a canonical store that OTHER
/// worktrees link into (the catastrophic case the joint flags as
/// hazard 2), delete must refuse. The condition it
/// carries is the one doctor reports for this topology, so the operator meets
/// one name for it rather than two. The refusal is NOT bypassable with the
/// discard waivers.
#[test]
fn delete_refuses_when_checkout_hosts_foreign_worktrees_even_with_waivers() {
    let tmp = common::tempdir().unwrap();
    let (ws, primary_slot) = make_workspace(tmp.path(), "web-app");

    // The workweave's per-repo checkout will BE the canonical store. To
    // arrange this synthetically, build a standalone clone INSIDE the
    // workweave directory at the manifest-repo slot, then add a
    // "foreign" worktree from that clone living somewhere ELSE on disk.
    let weaveroot = tmp.path().join(".workweaves");
    let ww_dir = weaveroot.join("web-app--bad");
    let ww_repo_slot = ww_dir.join("github/org/repo");
    std::fs::create_dir_all(ww_repo_slot.parent().unwrap()).unwrap();
    let status = common::git()
        .args([
            "clone",
            primary_slot.to_str().unwrap(),
            ww_repo_slot.to_str().unwrap(),
        ])
        .status()
        .expect("git clone");
    assert!(status.success(), "clone failed");
    common::git_in(&ww_repo_slot, &["config", "user.email", "test@test.com"]);
    common::git_in(&ww_repo_slot, &["config", "user.name", "Test"]);

    // Add a foreign worktree linked into ww_repo_slot (outside the
    // workweave dir). Deleting the workweave would orphan this.
    let foreign = tmp.path().join("foreign-checkout");
    common::git_in(
        &ww_repo_slot,
        &[
            "worktree",
            "add",
            "-b",
            "stranger",
            foreign.to_str().unwrap(),
            "main",
        ],
    );

    // Project worktree: a normal linked workspace under primary.
    let project_dir = ws.join("projects/web-app");
    add_workweave_checkout(&project_dir, &ww_dir, "projects/web-app", "web-app--bad");
    write_marker(&ww_dir, &ws, "web-app");

    // Even with both waivers, delete must refuse.
    let out = delete(&ws, "bad", BOTH_WAIVERS);
    let msg = stderr_of(&out);
    assert!(
        !out.status.success(),
        "delete should refuse when a checkout hosts foreign worktrees:\n{msg}"
    );
    assert!(
        msg.contains("a clone of its own stands") && msg.contains("out of the workweave"),
        "refusal must name what it found and the way on. got:\n{msg}"
    );
    assert!(
        msg.contains("worktree repair") && msg.contains("foreign-checkout"),
        "moving the clone cuts off what is linked to it, so the line that links it again is \
         named:\n{msg}"
    );
    assert!(
        msg.contains(&format!(
            "\n\nrwv explain {}\n",
            RefusalKind::StandaloneInWorkweave.token()
        )),
        "the refusal must carry doctor's own name for this topology. got:\n{msg}"
    );
    // Workweave dir must STILL EXIST — the refusal must not have
    // partially destroyed it.
    assert!(
        ww_dir.exists(),
        "workweave dir should be preserved by a refusing delete"
    );
    // The foreign worktree must still exist and be a registered worktree.
    assert!(
        foreign.exists(),
        "foreign worktree must not be orphaned by the refusing delete"
    );
    let registrations = common::git_in(&ww_repo_slot, &["worktree", "list", "--porcelain"]);
    assert!(
        registrations.contains("foreign-checkout"),
        "foreign worktree registration must remain intact:\n{registrations}"
    );
}

/// The step-out that releases delete's own directory handle on Windows is
/// a process-global mutation, and this test binary is a process whose cwd
/// every concurrently running test shares. Invoked from a directory
/// OUTSIDE the workweave, delete must leave that directory alone: a cwd
/// moved into fixture territory dies with the fixture's tempdir, and the
/// next test to spawn a subprocess inherits the deleted directory. Driven
/// through the library rather than the binary because the cwd under test is
/// this process's own.
///
/// The inverse arm — cwd inside the workweave steps out to the parent —
/// is exercised only by production topology (`land --retire` stands
/// inside the workweave it deletes); a test that moved this binary's
/// shared cwd into a fixture to probe it would itself recreate the
/// poisoning this test pins against.
#[test]
fn delete_from_outside_leaves_the_process_cwd_alone() {
    let tmp = common::tempdir().unwrap();
    let (ws, repo) = make_workspace(tmp.path(), "web-app");

    let weaveroot = tmp.path().join(".workweaves");
    let ww_dir = weaveroot.join("web-app--bystander");
    add_workweave_checkout(&repo, &ww_dir, "github/org/repo", "web-app--bystander");
    let project_dir = ws.join("projects/web-app");
    add_workweave_checkout(
        &project_dir,
        &ww_dir,
        "projects/web-app",
        "web-app--bystander",
    );
    write_marker(&ww_dir, &ws, "web-app");

    let cwd_before = std::env::current_dir().expect("the harness cwd is live at test entry");
    let result = repoweave::workweave::delete_workweave(
        &ws,
        &ProjectName::new("web-app").unwrap(),
        &WorkweaveName::new("bystander").unwrap(),
        None,
        None,
        None,
        None,
        None,
        &repoweave::deletion::RemoteDeletes::default(),
    );
    assert!(result.is_ok(), "delete should succeed; got: {result:?}");
    assert!(
        !ww_dir.exists(),
        "the workweave directory should be gone — the cwd check below is \
         vacuous if delete never reached the removal step"
    );
    let cwd_after = std::env::current_dir()
        .expect("the process cwd must still resolve after a delete invoked from outside it");
    assert_eq!(
        cwd_after, cwd_before,
        "deleting a workweave from outside it moved the process cwd"
    );
}
