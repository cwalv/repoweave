//! A sync that cannot file the starting state of a repo does not start: the
//! ones it filed are dropped, nothing moves, no op is left in either workspace.

use std::path::{Path, PathBuf};

use crate::common;

const PROJECT: &str = "app";
const LIB: &str = "local/owner/lib";

fn project_dir(workspace: &Path) -> PathBuf {
    workspace.join("projects").join(PROJECT)
}

#[test]
fn a_sync_that_cannot_file_a_starting_state_does_not_start() {
    let tmp = common::tempdir().unwrap();
    let root = tmp.path().join("ws");
    std::fs::create_dir_all(root.join("projects")).unwrap();
    let upstream = tmp.path().join("upstream/owner/lib");
    std::fs::create_dir_all(&upstream).unwrap();
    common::git_in(&upstream, &["init", "-b", "main"]);
    std::fs::write(upstream.join("README.md"), "init\n").unwrap();
    common::git_in(&upstream, &["add", "."]);
    common::git_in(&upstream, &["commit", "-m", "initial"]);
    let lib = common::under(&root, LIB);
    common::git_in(
        tmp.path(),
        &[
            "clone",
            &common::file_url(&upstream),
            &lib.to_string_lossy(),
        ],
    );
    let project = project_dir(&root);
    std::fs::create_dir_all(&project).unwrap();
    common::git_in(&project, &["init", "-b", "main"]);
    common::record_trunk(&project);
    common::set_up_lock_driver(&project);
    std::fs::write(project.join(".gitignore"), "*.code-workspace\n").unwrap();
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{}\"\nbranch = \"main\"\nrole = \"owned\"\n",
            common::file_url(&upstream)
        ),
    )
    .unwrap();
    std::fs::write(root.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    common::pin_every_member(&root);
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "initial"]);

    let seat_out = common::rwv()
        .args(["workweave", "create", "--project", PROJECT, "s1"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(seat_out.status.success());
    let seat = tmp
        .path()
        .join(".workweaves")
        .join(format!("{PROJECT}--s1"));

    std::fs::write(lib.join("target.txt"), "target\n").unwrap();
    common::git_in(&lib, &["add", "target.txt"]);
    common::commit_staged(&lib, "target work");
    let lock = common::rwv()
        .args(["lock", "--commit"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(lock.status.success());

    let seat_lib = common::under(&seat, LIB);
    let before = common::git_in(&seat_lib, &["rev-parse", "HEAD"]);
    let seat_project = common::git_in(project_dir(&seat), &["rev-parse", "HEAD"]);
    common::git_in(&lib, &["update-ref", "refs/rwv/pre-op", "HEAD"]);

    let out = common::rwv()
        .args(["sync"])
        .current_dir(&seat)
        .output()
        .unwrap();
    let stderr = common::cli::refused(&out, repoweave::refusal::RefusalKind::StartingStateUnfiled);
    assert!(
        stderr.contains("so the operation did not start"),
        "{stderr}"
    );
    assert_eq!(common::git_in(&seat_lib, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        common::git_in(project_dir(&seat), &["rev-parse", "HEAD"]),
        seat_project
    );
    for dir in [project_dir(&seat), project_dir(&root)] {
        assert_eq!(
            common::git_in(&dir, &["for-each-ref", "refs/rwv/pre-op/"]),
            "",
            "{}",
            dir.display()
        );
    }
    for workspace in [&seat, &root] {
        assert!(!workspace.join(".rwv-op").exists());
        assert!(!workspace.join(common::OP_LEASE).exists());
    }

    common::git_in(&lib, &["update-ref", "-d", "refs/rwv/pre-op"]);
    let again = common::rwv()
        .args(["sync"])
        .current_dir(&seat)
        .output()
        .unwrap();
    assert!(
        again.status.success(),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
    assert_ne!(common::git_in(&seat_lib, &["rev-parse", "HEAD"]), before);
}
