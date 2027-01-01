//! E2E acceptance tests for `rwv abort` keeping tips it did not write on the
//! land TWO-WORKSPACE path.
//!
//! `abort_hardening_test.rs` pins the rule for a sync-shaped op in one
//! workspace. A land op adds a second workspace whose repos are worktree
//! pairs of the first, sharing one refdb. The shared refdb is exactly where
//! a misrouted restore point would let one side's kept tip stand in for the
//! other's, so the test here asserts that each side's restore point is named for
//! its own branch and holds its own tip.
//!
//! Fixture shape mirrors `phase_reentry_test.rs` / `crash_matrix_test.rs`:
//! the op-state file, lease, and starting states are planted by hand so the unit
//! under test is the abort path itself.

use assert_cmd::Command as AssertCommand;
use std::path::{Path, PathBuf};

use crate::common;

const SERVER_PATH: &str = "github/example/server";
const SERVER_URL: &str = "https://github.com/example/server";

fn rwv() -> AssertCommand {
    common::rwv()
}

struct Workspace {
    root: PathBuf,
    project_dir: PathBuf,
    server_dir: PathBuf,
}

fn init_repo(path: &Path) -> String {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "-q", "-b", "main"]);
    common::git_in(path, &["config", "user.email", "t@example.com"]);
    common::git_in(path, &["config", "user.name", "Test"]);
    common::git_in(path, &["config", "commit.gpgsign", "false"]);
    std::fs::write(path.join("README.md"), "init\n").unwrap();
    common::git_in(path, &["add", "README.md"]);
    common::git_in(path, &["commit", "-m", "init"]);
    common::git_in(path, &["rev-parse", "HEAD"])
}

fn make_commit(repo: &Path, filename: &str, content: &str, msg: &str) -> String {
    std::fs::write(repo.join(filename), content).unwrap();
    common::git_in(repo, &["add", filename]);
    common::git_in(repo, &["commit", "-m", msg]);
    common::git_in(repo, &["rev-parse", "HEAD"])
}

fn write_manifest(project_dir: &Path) {
    let body = format!(
        "[repositories.\"{SERVER_PATH}\"]\ntype = \"git\"\nurl = \"{SERVER_URL}\"\nbranch = \"main\"\nrole = \"owned\"\n"
    );
    std::fs::write(project_dir.join("rwv.toml"), body).unwrap();
}

fn write_lock(project_dir: &Path, sha: &str) {
    common::fixture_lock(project_dir, &[(SERVER_PATH, SERVER_URL, sha)]);
}

fn make_locked_workspace(parent: &Path, name: &str) -> (Workspace, String) {
    let root = parent.join(name);
    std::fs::create_dir_all(root.join("github/example")).unwrap();
    std::fs::create_dir_all(root.join("projects")).unwrap();

    let server_dir = root.join(SERVER_PATH);
    let sha = init_repo(&server_dir);

    let project_dir = root.join("projects/web-app");
    init_repo(&project_dir);
    common::set_up_lock_driver(&project_dir);
    write_manifest(&project_dir);
    write_lock(&project_dir, &sha);
    common::git_in(
        &project_dir,
        &["add", ".gitattributes", "rwv.toml", "rwv.lock"],
    );
    common::git_in(&project_dir, &["commit", "-m", "lock: initial"]);
    std::fs::write(root.join(".rwv-active"), "web-app\n").unwrap();

    (
        Workspace {
            root,
            project_dir,
            server_dir,
        },
        sha,
    )
}

/// primary (the land TARGET) plus ww (the owner/source), with ww's repos
/// worktree-linked to primary's — one refdb per repo pair, which is the
/// state the `<op-id>-target` namespace exists for.
fn make_shared_workspaces(parent: &Path) -> (Workspace, Workspace) {
    let (primary, _c1) = make_locked_workspace(parent, "primary");
    let ww_root = parent.join("ww");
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
            "ww/main",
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
            "ww/project",
        ],
    );
    std::fs::write(ww_root.join(".rwv-active"), "web-app\n").unwrap();

    let ww = Workspace {
        root: ww_root,
        project_dir: ww_project,
        server_dir: ww_server,
    };
    (primary, ww)
}

/// Owner record for a land op stopped in advance-target after it
/// fast-forwarded the target's `server` to `landed_server` and its project
/// repo to `landed_project`: both journaled as fast-forwarded, both tips its
/// converged tips.
fn plant_land_owner_record(
    owner: &Path,
    target: &Path,
    op_id: &str,
    landed_server: &str,
    landed_project: &str,
) {
    let mut plan: repoweave::op_state::TakeInRecord =
        serde_json::from_str(&common::land_plan_json(owner, target, "web-app")).unwrap();
    let server = repoweave::manifest::RepoKey::Member(
        repoweave::manifest::RepoPath::new(SERVER_PATH).unwrap(),
    );
    let tips = std::collections::BTreeMap::from([
        (
            server.clone(),
            repoweave::vcs::CommitId::parse(landed_server).unwrap(),
        ),
        (
            repoweave::manifest::RepoKey::Project,
            repoweave::vcs::CommitId::parse(landed_project).unwrap(),
        ),
    ]);
    common::journal_relocked(&mut plan, &tips);
    common::journal_advanced(
        &mut plan,
        vec![server, repoweave::manifest::RepoKey::Project],
        &tips,
    );
    let body = format!(
        "{{\"id\": \"{op_id}\", \"verb\": \"land\", \"history\": null, \"project\": \"web-app\", \
         \"source\": \"{src}\", \"target\": \"{tgt}\", \"retire\": false, \
         \"phase\": \"advance-target\", \
         \"backends\": {{\"(project)\": \"git\", \"github/example/server\": \"git\"}}, \"started_at\": \"2026-06-10T00:00:00Z\", \"schema\": 12, \"release\": \"0.0.0\", \"take_in\": {plan}}}",
        src = common::json_escaped(owner),
        tgt = common::json_escaped(target),
        plan = serde_json::to_string(&plan).unwrap(),
    );
    std::fs::write(owner.join(".rwv-op"), body).unwrap();
}

fn plant_lease(workspace: &Path, owner: &Path, op_id: &str) {
    let body = format!(
        "{{\"schema\": 1, \"release\": \"0.0.0\", \"id\": \"{op_id}\", \"owner\": \"{owner}\", \"created_at\": \"2026-06-10T00:00:00Z\"}}",
        owner = common::json_escaped(owner),
    );
    std::fs::write(workspace.join(common::OP_LEASE), body).unwrap();
}

fn plant_savepoint(repo: &Path, restore_id: &str) -> String {
    common::savepoint::plant(repo, restore_id);
    common::git_in(repo, &["rev-parse", "HEAD"])
}

/// The target side's restore id: starting states for repos in the op's target
/// workspace are keyed `<op-id>-target` so worktree pairs sharing one refdb
/// do not collide on ref names.
fn target_restore_id(op_id: &str) -> String {
    format!("{op_id}-target")
}

const BACKUP: &str = "refs/rwv/backup/";
const PRE_ABORT: &str = "refs/rwv/pre-abort/";

/// Every ref under `prefix` in `repo`, as `(refname, sha)`.
fn refs_under(repo: &Path, prefix: &str) -> Vec<(String, String)> {
    let out = common::git_in(
        repo,
        &["for-each-ref", "--format=%(refname) %(objectname)", prefix],
    );
    out.lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(r, o)| (r.to_owned(), o.to_owned()))
        .collect()
}

/// Plant the state of a land stopped after it fast-forwarded the target:
/// owner record at ww, lease at primary, starting states on both sides under
/// their side-specific restore ids, and one commit on the target's server
/// and project repo standing for what the landing moved them to, so a
/// commit on top of either is a tip the landing moved and someone moved
/// again. The two sides' server branches are first advanced to
/// DISTINCT commits so their starting states are distinguishable SHAs — a
/// restore that lands on the other side's starting state fails the assertion
/// rather than passing by coincidence of shared history.
/// Returns (ww server starting state, primary server starting state).
fn plant_crashed_land(primary: &Workspace, ww: &Workspace, op_id: &str) -> (String, String) {
    make_commit(&ww.server_dir, "owner-base.txt", "owner\n", "base: owner");
    make_commit(
        &primary.server_dir,
        "target-base.txt",
        "target\n",
        "base: target",
    );
    plant_lease(&primary.root, &ww.root, op_id);
    let ww_server_sp = plant_savepoint(&ww.server_dir, op_id);
    plant_savepoint(&ww.project_dir, op_id);
    let tid = target_restore_id(op_id);
    let primary_server_sp = plant_savepoint(&primary.server_dir, &tid);
    plant_savepoint(&primary.project_dir, &tid);
    let landed_server = make_commit(&primary.server_dir, "landed.txt", "landed\n", "landed");
    let landed_project = make_commit(&primary.project_dir, "landed.txt", "landed\n", "landed");
    plant_land_owner_record(
        &ww.root,
        &primary.root,
        op_id,
        &landed_server,
        &landed_project,
    );
    assert_ne!(
        ww_server_sp, primary_server_sp,
        "fixture invariant: the two sides' starting states must be distinct commits"
    );
    (ww_server_sp, primary_server_sp)
}

// ---------------------------------------------------------------------------
// Refusal without the flag, and rail 1 on the target side
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Both copies kept, each under its own side's reference
// ---------------------------------------------------------------------------

/// Tips the landing did not write on BOTH copies of one repo: the target's
/// branch moved since the landing left it, so the whole abort refuses as
/// `foreign-tip` and neither copy moves; `--leave-target` then ends the
/// landing, leaving each copy where it stands: no stop of the landing's
/// stands in the owner's copy, so its tip is not the landing's to move.
#[test]
fn a_target_moved_since_refuses_the_abort_and_leave_target_leaves_both_copies() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww) = make_shared_workspaces(tmp.path());
    let op_id = "land-abandon-both";

    plant_crashed_land(&primary, &ww, op_id);
    let src_foreign = make_commit(&ww.server_dir, "src.txt", "src\n", "foreign: on owner");
    let tgt_foreign = make_commit(
        &primary.server_dir,
        "tgt.txt",
        "tgt\n",
        "foreign: on target",
    );
    assert_ne!(src_foreign, tgt_foreign, "fixture: copies diverge");

    let refused = rwv()
        .arg("abort")
        .current_dir(&ww.root)
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("foreign-tip"), "{stderr}");
    assert!(
        stderr.contains("nothing of either side is restored"),
        "{stderr}"
    );
    assert_eq!(
        common::git_in(&ww.server_dir, &["rev-parse", "HEAD"]),
        src_foreign
    );
    assert_eq!(
        common::git_in(&primary.server_dir, &["rev-parse", "HEAD"]),
        tgt_foreign
    );
    assert_eq!(
        refs_under(&primary.server_dir, BACKUP),
        Vec::<(String, String)>::new()
    );
    assert!(
        ww.root.join(".rwv-op").exists(),
        "a refused abort keeps the op"
    );

    let left = rwv()
        .args(["abort", "--leave-target"])
        .current_dir(&ww.root)
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&left.stdout);
    assert!(
        stdout.contains("which this operation did not write"),
        "{stdout}"
    );
    assert!(
        stdout.ends_with(&format!(
            "rwv abort: done: the source is back as it was, but for {SERVER_PATH}, left where \
             each stands; the target is left as it stands\n"
        )),
        "{stdout}"
    );
    assert_eq!(
        common::git_in(&ww.server_dir, &["rev-parse", "HEAD"]),
        src_foreign,
        "the owner's copy is left as it stands"
    );
    assert_eq!(
        common::git_in(&primary.server_dir, &["rev-parse", "HEAD"]),
        tgt_foreign,
        "the target is left as it stands"
    );
    assert_eq!(refs_under(&ww.server_dir, BACKUP), vec![]);
    assert_eq!(refs_under(&primary.server_dir, PRE_ABORT), vec![]);
    assert!(
        !ww.root.join(".rwv-op").exists(),
        "owner record must be cleared"
    );
    assert!(
        !primary.root.join(common::OP_LEASE).exists(),
        "target lease must be cleared"
    );
}

/// Where the source is all back, `--leave-target` ends with the line it
/// always had.
#[test]
fn leave_target_with_the_source_all_back_ends_with_the_old_line() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww) = make_shared_workspaces(tmp.path());
    plant_crashed_land(&primary, &ww, "land-abandon-clean");
    make_commit(
        &primary.server_dir,
        "tgt.txt",
        "tgt\n",
        "foreign: on target",
    );

    rwv()
        .args(["abort", "--leave-target"])
        .current_dir(&ww.root)
        .assert()
        .success()
        .stdout(predicates::str::ends_with(
            "rwv abort: done: the source is back as it was; the target is left as it stands\n",
        ));
}

// ---------------------------------------------------------------------------
// Consent does not reach an unnamed repo on the target side
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// A foreign agent that keeps going between a refusal and the consented rerun
// ---------------------------------------------------------------------------
