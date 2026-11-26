//! A project with no members has no `rwv.lock` to land from: `rwv init`
//! writes none, and an absent lock is the lock of a project that pins nothing.
//! A project whose manifest lists members and has no lock is refused as `pin` `none`.

use crate::common;
use std::path::Path;

fn project(ws: &Path) -> std::path::PathBuf {
    ws.join("projects").join("p")
}

fn fresh() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    common::cli::succeed(&["init", "p", "--history", "linear"], &ws);
    (tmp, ws)
}

#[test]
fn a_project_with_no_members_lands_its_own_change() {
    let (tmp, ws) = fresh();
    common::cli::succeed(&["workweave", "create", "--project", "p", "ww"], &ws);
    let seat = tmp.path().join(".workweaves").join("p--ww");
    let dir = project(&seat);
    std::fs::write(dir.join("notes.txt"), "x").unwrap();
    common::git_in(&dir, &["add", "notes.txt"]);
    common::git_in(&dir, &["commit", "-q", "-m", "notes"]);

    common::cli::succeed(&["land"], &seat);

    assert!(project(&ws).join("notes.txt").exists());
}

#[test]
fn a_project_with_members_and_no_lock_is_refused_as_unpinned() {
    let w = common::build_workspace("p", &[("github/o/lib", "owned")]);
    let seat_name = "ww";
    common::cli::succeed(
        &["workweave", "create", "--project", "p", seat_name],
        &w.workspace,
    );
    let seat = w
        .workspace
        .parent()
        .unwrap()
        .join(".workweaves")
        .join("p--ww");
    let dir = project(&seat);
    common::git_in(&dir, &["rm", "-q", "rwv.lock"]);
    common::git_in(&dir, &["commit", "-q", "-m", "drop the lock"]);

    let out = common::cli::run(&["land"], &seat);

    let said = common::cli::describe(&out);
    assert!(said.contains("pin none"), "{said}");
}
