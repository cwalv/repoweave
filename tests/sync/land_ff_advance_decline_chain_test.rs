//! `land`'s ff-advance of a target an untracked file blocks must name what
//! it blocks and leave the file as it was.
//!
//! Drives a real primary + workweave sharing one repo store via
//! `git worktree add`, so a fast-forward attempted from `land` against the
//! target is a real git operation rather than a hand-built error.

use std::path::{Path, PathBuf};

use crate::common;

const SERVER_URL: &str = "https://github.com/example/server.git";
const SERVER_PATH: &str = "github/example/server";

struct Workspace {
    root: PathBuf,
    project_dir: PathBuf,
    server_dir: PathBuf,
}

fn init_repo(path: &Path) -> String {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "-b", "main"]);
    std::fs::write(path.join("README.md"), "init\n").unwrap();
    common::git_in(path, &["add", "."]);
    common::git_in(path, &["commit", "-m", "initial"]);
    common::git_in(path, &["rev-parse", "HEAD"])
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

/// Build a primary workspace + a workweave that shares its repos via
/// `git worktree add`. Returns `(primary, workweave)`, both at the same
/// initial server-repo SHA. `land` treats CWD (the workweave in these
/// tests) as the side already advanced, and the named argument (primary) as
/// the target it fast-forwards.
fn make_shared(parent: &Path) -> (Workspace, Workspace) {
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
    )
}

/// The incoming commit adds `foo/bar.txt` and the target's working tree holds
/// an untracked plain file named `foo`, where the directory goes. The move's
/// plan finds it in the way before git runs: the landing refuses naming the
/// path it blocks, and the file stands.
#[test]
fn a_ff_advance_an_untracked_file_blocks_names_the_path_and_leaves_the_file() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww) = make_shared(tmp.path());

    // CWD (ww) advances with a commit that adds a new directory+file; this is
    // the commit land will try to fast-forward primary onto.
    std::fs::create_dir_all(ww.server_dir.join("foo")).unwrap();
    std::fs::write(ww.server_dir.join("foo/bar.txt"), "hi\n").unwrap();
    common::git_in(&ww.server_dir, &["add", "foo/bar.txt"]);
    common::git_in(&ww.server_dir, &["commit", "-m", "add foo/bar.txt"]);
    let ww_server_tip = common::git_in(&ww.server_dir, &["rev-parse", "HEAD"]);
    common::fixture_lock(
        &ww.project_dir,
        &[(SERVER_PATH, SERVER_URL, &ww_server_tip)],
    );
    common::git_in(&ww.project_dir, &["add", "rwv.lock"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "lock: add foo/bar.txt"]);

    // primary (the land TARGET) has an untracked plain file named `foo`
    // occupying the path the incoming directory needs.
    std::fs::write(primary.server_dir.join("foo"), "blocking\n").unwrap();

    let assert = common::rwv()
        .args(["land", "--history=ff-only"])
        .current_dir(&ww.root)
        .output()
        .unwrap();
    assert!(
        !assert.status.success(),
        "the untracked file must block the advance:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&assert.stdout),
        String::from_utf8_lossy(&assert.stderr)
    );
    let stderr = String::from_utf8_lossy(&assert.stderr).into_owned();

    // The jj engine names the file in the way, git the path it blocks.
    let named = match cfg!(feature = "jj-engine") {
        true => "\n  foo\n",
        false => "foo/bar.txt",
    };
    assert!(
        stderr.contains("ff-advance failed")
            && stderr.contains("untracked file(s) that collide")
            && stderr.contains(named),
        "the obstruction must reach the operator by name:\n{stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(primary.server_dir.join("foo")).unwrap(),
        "blocking\n",
        "the untracked file is left as it was"
    );
}

/// The same obstruction in the project repo, which the landing advances once
/// every manifest repo has landed.
#[test]
fn a_project_ff_advance_an_untracked_file_blocks_names_the_path_and_leaves_the_file() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww) = make_shared(tmp.path());

    // Manifest repo advances cleanly — nothing blocks it, so `any_ff_failure`
    // stays false and control reaches the project-repo advance below.
    std::fs::write(ww.server_dir.join("ww.txt"), "workweave\n").unwrap();
    common::git_in(&ww.server_dir, &["add", "ww.txt"]);
    common::git_in(&ww.server_dir, &["commit", "-m", "ww: advance"]);
    let ww_server_tip = common::git_in(&ww.server_dir, &["rev-parse", "HEAD"]);
    common::fixture_lock(
        &ww.project_dir,
        &[(SERVER_PATH, SERVER_URL, &ww_server_tip)],
    );
    common::git_in(&ww.project_dir, &["add", "rwv.lock"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "lock: ww advance"]);

    // The project repo's own next commit adds a new directory+file — this is
    // what land will try to fast-forward primary's project repo onto.
    std::fs::create_dir_all(ww.project_dir.join("newdir")).unwrap();
    std::fs::write(ww.project_dir.join("newdir/newfile.txt"), "hi\n").unwrap();
    common::git_in(&ww.project_dir, &["add", "newdir/newfile.txt"]);
    common::git_in(&ww.project_dir, &["commit", "-m", "add newdir/newfile.txt"]);

    // primary's project repo has an untracked plain file named `newdir`
    // occupying the path the incoming directory needs.
    std::fs::write(primary.project_dir.join("newdir"), "blocking\n").unwrap();

    let assert = common::rwv()
        .args(["land", "--history=ff-only"])
        .current_dir(&ww.root)
        .output()
        .unwrap();
    assert!(
        !assert.status.success(),
        "the untracked file must block the project-repo advance:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&assert.stdout),
        String::from_utf8_lossy(&assert.stderr)
    );
    let stderr = String::from_utf8_lossy(&assert.stderr).into_owned();

    assert!(
        stderr.contains("(project): ff-advance failed") && stderr.contains("newdir"),
        "the obstruction must reach the operator, named by the path it blocks:\n{stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(primary.project_dir.join("newdir")).unwrap(),
        "blocking\n",
        "the untracked file is left as it was"
    );
}
