//! A land parked on a conflict, then the member's checkout moved by
//! something other than the parked replay (another tool's commit, its rebase
//! dropped): `rwv land --continue` refuses, naming what moved, and `rwv abort`
//! still puts everything back.

use assert_cmd::Command as AssertCommand;
use std::path::{Path, PathBuf};

use crate::common;

// ---------------------------------------------------------------------------
// Git helpers (mirroring e2e_sync_abort_test.rs pattern)
// ---------------------------------------------------------------------------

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
    std::fs::write(project_dir.join("rwv.toml"), &manifest_toml).unwrap();
}

fn rwv() -> AssertCommand {
    common::rwv()
}

const SERVER_URL: &str = "https://github.com/chatly/server.git";
const SERVER_PATH: &str = "github/chatly/server";

// ---------------------------------------------------------------------------
// Workspace fixture helpers
// ---------------------------------------------------------------------------

struct Workspace {
    root: PathBuf,
    project_dir: PathBuf,
    server_dir: PathBuf,
}

/// Build a workspace:
///   root/
///     github/chatly/server/   (git repo, initial commit)
///     projects/web-app/       (git repo, rwv.toml + rwv.lock committed)
fn make_locked_workspace(parent: &Path, name: &str) -> (Workspace, String) {
    let root = parent.join(name);
    std::fs::create_dir_all(root.join("github/chatly")).unwrap();
    std::fs::create_dir_all(root.join("projects")).unwrap();

    let server_dir = root.join(SERVER_PATH);
    let sha = init_repo(&server_dir);

    let project_dir = root.join("projects/web-app");
    init_repo(&project_dir);
    common::set_up_lock_driver(&project_dir);
    write_manifest(&project_dir, &[(SERVER_PATH, SERVER_URL)]);
    common::fixture_lock(&project_dir, &[(SERVER_PATH, SERVER_URL, &sha)]);
    common::git_in(
        &project_dir,
        &["add", ".gitattributes", "rwv.toml", "rwv.lock"],
    );
    common::git_in(&project_dir, &["commit", "-m", "lock: initial"]);
    common::record_trunk(&project_dir);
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

/// Build two workspaces sharing objects via git worktrees.
///
/// Layout:
///   parent/primary/   (primary workspace)
///   parent/ww/        (workweave workspace, repos are worktrees of primary's)
fn make_shared_workspaces(parent: &Path) -> (Workspace, Workspace, String) {
    let (primary, c1) = make_locked_workspace(parent, "primary");

    let ww_root = parent.join("ww");
    std::fs::create_dir_all(ww_root.join("github/chatly")).unwrap();
    std::fs::create_dir_all(ww_root.join("projects")).unwrap();

    let ww_server = ww_root.join(SERVER_PATH);
    common::git_in(
        &primary.server_dir,
        &[
            "worktree",
            "add",
            &ww_server.to_string_lossy(),
            "-b",
            "ww/project",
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
    common::record_feature(&primary.project_dir, "ww/project", "main");
    std::fs::write(ww_root.join(".rwv-active"), "web-app\n").unwrap();

    let ww = Workspace {
        root: ww_root,
        project_dir: ww_project,
        server_dir: ww_server,
    };
    (primary, ww, c1)
}

fn git_ok(dir: &Path, args: &[&str]) {
    let out = common::git()
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@test.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@test.com")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The land parked on a conflict in the member: `(primary, ww, ww's tip)`.
fn parked(tmp: &Path) -> (Workspace, Workspace, String) {
    parked_with(tmp, "linear")
}

fn parked_with(tmp: &Path, history: &str) -> (Workspace, Workspace, String) {
    let (primary, ww, _c1) = make_shared_workspaces(tmp);
    let c2 = make_commit(&primary.server_dir, "shared.txt", "primary\n", "primary");
    common::fixture_lock(&primary.project_dir, &[(SERVER_PATH, SERVER_URL, &c2)]);
    common::git_in(&primary.project_dir, &["add", "rwv.lock"]);
    common::git_in(&primary.project_dir, &["commit", "-m", "lock: C2"]);
    let c_ww = make_commit(&ww.server_dir, "shared.txt", "ww\n", "ww");
    common::fixture_lock(&ww.project_dir, &[(SERVER_PATH, SERVER_URL, &c_ww)]);
    common::git_in(&ww.project_dir, &["add", "rwv.lock"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "lock: ww"]);
    rwv()
        .args(["land", "--history", history])
        .current_dir(&ww.root)
        .assert()
        .failure();
    assert!(ww.root.join(".rwv-op").exists());
    (primary, ww, c_ww)
}

fn assert_refused_naming_the_move(ww: &Workspace, primary: &Workspace, before: &str) {
    let out = rwv()
        .args(["land", "--continue"])
        .current_dir(&ww.root)
        .output()
        .unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.status.success(), "{said}");
    assert!(said.contains(SERVER_PATH), "{said}");
    assert_eq!(
        common::git_in(&primary.server_dir, &["rev-parse", "main"]),
        before,
        "the target moved: {said}"
    );
    let out = rwv()
        .args(["abort"])
        .current_dir(&ww.root)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!ww.root.join(".rwv-op").exists());
}

/// Abort put the branch back where the land found it and left the checkout
/// where the other tool put it, so neither side's work is lost.
fn assert_branch_back_and_checkout_left(ww: &Workspace, branch_tip: &str, foreign: &str) {
    assert_eq!(
        common::git_in(&ww.server_dir, &["rev-parse", "ww/project"]),
        branch_tip
    );
    assert_eq!(
        common::git_in(&ww.server_dir, &["rev-parse", "HEAD"]),
        foreign
    );
}

/// Another tool drops the replay and commits the resolution itself, as jj
/// does when it imports the replay's checkout and commits its working copy.
#[test]
fn a_continue_after_another_tool_dropped_the_replay_and_committed_refuses() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, c_ww) = parked(tmp.path());
    let before = common::git_in(&primary.server_dir, &["rev-parse", "main"]);
    git_ok(&ww.server_dir, &["rebase", "--quit"]);
    std::fs::write(ww.server_dir.join("shared.txt"), "resolved\n").unwrap();
    git_ok(
        &ww.server_dir,
        &["commit", "-qam", "resolved by another tool"],
    );

    let foreign = common::git_in(&ww.server_dir, &["rev-parse", "HEAD"]);
    assert_refused_naming_the_move(&ww, &primary, &before);
    assert_branch_back_and_checkout_left(&ww, &c_ww, &foreign);
}

/// Another tool moves the checkout elsewhere while the replay stands: here onto
/// the commit the replay stopped on, where the jj engine reads the stop as
/// standing still, so its abort puts the checkout back too.
#[test]
fn a_continue_after_another_tool_moved_the_checkout_refuses() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, c_ww) = parked(tmp.path());
    let before = common::git_in(&primary.server_dir, &["rev-parse", "main"]);
    git_ok(&ww.server_dir, &["rebase", "--quit"]);
    git_ok(&ww.server_dir, &["checkout", "-qf", "--detach", &before]);

    let stands = match common::ENGINE {
        "jj" => &c_ww,
        _ => &before,
    };
    assert_refused_naming_the_move(&ww, &primary, &before);
    assert_branch_back_and_checkout_left(&ww, &c_ww, stands);
}

/// A merge stopped the same way: another tool drops it, detaches and commits.
#[test]
fn a_continue_after_another_tool_dropped_the_merge_and_committed_detached_refuses() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww, c_ww) = parked_with(tmp.path(), "merge");
    let before = common::git_in(&primary.server_dir, &["rev-parse", "main"]);
    git_ok(&ww.server_dir, &["merge", "--abort"]);
    git_ok(&ww.server_dir, &["checkout", "-q", "--detach"]);
    std::fs::write(ww.server_dir.join("shared.txt"), "resolved\n").unwrap();
    git_ok(
        &ww.server_dir,
        &["commit", "-qam", "resolved by another tool"],
    );
    let foreign = common::git_in(&ww.server_dir, &["rev-parse", "HEAD"]);

    assert_refused_naming_the_move(&ww, &primary, &before);
    assert_branch_back_and_checkout_left(&ww, &c_ww, &foreign);
}

/// No replay starts from a detached checkout: land and sync refuse a member
/// that is not on its branch before anything is replayed, so every replay a
/// continue meets was journaled with the branch it moves.
#[test]
fn no_replay_starts_from_a_detached_member() {
    for verb in [
        &["land", "--history", "linear"][..],
        &["sync", "--history", "linear"],
    ] {
        let tmp = common::tempdir().unwrap();
        let (primary, ww, _c1) = make_shared_workspaces(tmp.path());
        let c2 = make_commit(&primary.server_dir, "shared.txt", "primary\n", "primary");
        common::fixture_lock(&primary.project_dir, &[(SERVER_PATH, SERVER_URL, &c2)]);
        common::git_in(&primary.project_dir, &["add", "rwv.lock"]);
        common::git_in(&primary.project_dir, &["commit", "-m", "lock: C2"]);
        let c_ww = make_commit(&ww.server_dir, "other.txt", "ww\n", "ww");
        common::fixture_lock(&ww.project_dir, &[(SERVER_PATH, SERVER_URL, &c_ww)]);
        common::git_in(&ww.project_dir, &["add", "rwv.lock"]);
        common::git_in(&ww.project_dir, &["commit", "-m", "lock: ww"]);
        git_ok(&ww.server_dir, &["checkout", "-q", "--detach"]);
        let bare = tmp.path().join("server.git");
        common::git_in(
            tmp.path(),
            &[
                "clone",
                "-q",
                "--bare",
                &primary.server_dir.to_string_lossy(),
                &bare.to_string_lossy(),
            ],
        );
        common::git_in(
            &primary.server_dir,
            &[
                "config",
                &format!("url.{}.insteadOf", common::file_url(&bare)),
                SERVER_URL,
            ],
        );

        let out = rwv().args(verb).current_dir(&ww.root).output().unwrap();

        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success(), "{verb:?}: {said}");
        assert!(said.contains("alignment detached"), "{verb:?}: {said}");
        assert!(!ww.root.join(".rwv-op").exists(), "{verb:?}: {said}");
        assert_eq!(
            common::git_in(&ww.server_dir, &["rev-parse", "HEAD"]),
            c_ww,
            "{verb:?}: nothing replayed"
        );
    }
}
