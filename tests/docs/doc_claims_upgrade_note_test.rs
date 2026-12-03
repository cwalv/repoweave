//! Doc-claim anchor for `docs/how-to/upgrade-rwv.md`'s migrate step: a
//! workweave marker with no `name` refuses every verb run inside its workweave,
//! naming the line that migrates it, and that line runs from where it is
//! printed.

use crate::common;

use predicates::prelude::*;
use std::path::{Path, PathBuf};

fn init_repo_with_commit(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "--initial-branch=main"]);
    common::git_in(path, &["config", "user.email", "test@test.com"]);
    common::git_in(path, &["config", "user.name", "Test"]);
    std::fs::write(path.join("README"), "init").unwrap();
    common::git_in(path, &["add", "."]);
    common::git_in(path, &["commit", "-m", "initial"]);
}

/// A primary weave of project `web-app`, and the three workweaves a 0.25.0
/// weave holds, each marker with no name and the index at the old path. The
/// first of the three is returned beside the primary.
fn earlier_release_weave(tmp: &Path) -> (PathBuf, PathBuf) {
    let ws = tmp.join("ws");
    let repo_path = ws.join("github/org/repo");
    init_repo_with_commit(&repo_path);
    let project_dir = ws.join("projects/web-app");
    std::fs::create_dir_all(&project_dir).unwrap();
    std::fs::write(
        project_dir.join("rwv.toml"),
        format!(
            "history = \"linear\"\n[repositories.\"github/org/repo\"]\ntype = \"git\"\nurl = \"file://{}\"\n\
             branch = \"main\"\nrole = \"owned\"\n",
            common::url_path(&repo_path)
        ),
    )
    .unwrap();
    common::make_project_repo(&project_dir);
    let dirs = common::earlier_release_weave(&ws, tmp, "web-app", &["ww", "far", "nest"]);
    (ws, dirs[0].clone())
}

/// The line the refusal names, run verbatim with cwd never leaving the
/// workweave, migrates the marker.
#[test]
fn the_refusal_names_a_repair_that_works_from_the_shell_showing_it() {
    let tmp = common::tempdir().unwrap();
    let (_, ww_dir) = earlier_release_weave(tmp.path());
    let marker_path = ww_dir.join(".rwv-workweave");

    let refusal = String::from_utf8(
        common::rwv()
            .arg("status")
            .current_dir(&ww_dir)
            .assert()
            .failure()
            .get_output()
            .stderr
            .clone(),
    )
    .unwrap();
    let line = refusal
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("rwv ") && line.ends_with("doctor --migrate"))
        .unwrap_or_else(|| panic!("the refusal must name the migration, got: {refusal}"));

    common::run_advised(line, &ww_dir);

    let migrated: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&marker_path).unwrap()).unwrap();
    assert_eq!(migrated["name"], "ww", "{migrated}");
}

/// `rwv doctor --fix` run from inside the workweave refuses as every verb
/// does and leaves the marker as it was: it migrates nothing.
#[test]
fn doctor_fix_run_from_inside_the_workweave_does_not_migrate_its_own_marker() {
    let tmp = common::tempdir().unwrap();
    let (_, ww_dir) = earlier_release_weave(tmp.path());
    let marker_path = ww_dir.join(".rwv-workweave");
    let before = std::fs::read_to_string(&marker_path).unwrap();

    common::rwv()
        .args(["doctor", "--fix"])
        .current_dir(&ww_dir)
        .assert()
        .failure()
        .stderr(predicate::str::contains("rwv doctor --migrate"));

    assert_eq!(std::fs::read_to_string(&marker_path).unwrap(), before);
}

/// Pointing `-C` at the primary from that same shell is a working order too:
/// the migration is weave-wide, wherever it is placed.
#[test]
fn doctor_migrate_dash_c_primary_migrates_the_marker_from_inside_the_workweave() {
    let tmp = common::tempdir().unwrap();
    let (primary, ww_dir) = earlier_release_weave(tmp.path());
    let marker_path = ww_dir.join(".rwv-workweave");

    common::rwv()
        .args(["doctor", "--migrate", "-C"])
        .arg(&primary)
        .current_dir(&ww_dir)
        .assert()
        .success()
        .stdout(predicate::str::contains("[migrated] marker-name"));

    let migrated: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&marker_path).unwrap()).unwrap();
    assert_eq!(migrated["project"], "web-app");
    assert!(migrated["parent"].is_string(), "{migrated}");
}
