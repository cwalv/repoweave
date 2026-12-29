//! `rwv -C <parent> workweave create <name> --project <p> --dir <dir>` over a
//! directory that already is a workweave checkout: it records the directory
//! under a current marker where the marker is not usable, and refuses over a
//! newer marker or a usable one naming another workweave.

use std::path::{Path, PathBuf};

use crate::common;
use common::rwv;

const PROJECT: &str = "web-app";

fn init_repo_with_commit(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "--initial-branch=main"]);
    common::git_in(path, &["config", "user.email", "test@test.com"]);
    common::git_in(path, &["config", "user.name", "Test"]);
    std::fs::write(path.join("README"), "init").unwrap();
    common::git_in(path, &["add", "."]);
    common::git_in(path, &["commit", "-m", "initial"]);
}

fn weave_with_seat(tmp: &Path) -> (PathBuf, PathBuf) {
    let ws = tmp.join("ws");
    let member = ws.join("github/org/repo");
    init_repo_with_commit(&member);
    let project_dir = ws.join("projects").join(PROJECT);
    std::fs::create_dir_all(&project_dir).unwrap();
    std::fs::write(
        project_dir.join("rwv.toml"),
        format!(
            "[repositories.\"github/org/repo\"]\ntype = \"git\"\nurl = \"file://{}\"\n\
             branch = \"main\"\nrole = \"owned\"\n",
            common::url_path(&member)
        ),
    )
    .unwrap();
    common::make_project_repo(&project_dir);
    common::cli::succeed(&["workweave", "create", "ww", "--project", PROJECT], &ws);
    let seat = tmp.join(".workweaves").join(format!("{PROJECT}--ww"));
    (ws, seat)
}

fn forget_in_the_index(ws: &Path, name: &str) {
    let index = common::index_file_of(ws.join("projects").join(PROJECT));
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&index).unwrap()).unwrap();
    json["workweaves"].as_object_mut().unwrap().remove(name);
    std::fs::write(&index, serde_json::to_string(&json).unwrap()).unwrap();
}

fn adopt(ws: &Path, name: &str, dir: &Path) -> std::process::Output {
    rwv()
        .args(["workweave", "create", name, "--project", PROJECT, "--dir"])
        .arg(dir)
        .current_dir(ws)
        .output()
        .unwrap()
}

fn marker(dir: &Path) -> String {
    std::fs::read_to_string(dir.join(".rwv-workweave")).unwrap()
}

fn index_names(ws: &Path) -> Vec<String> {
    let index = common::index_file_of(ws.join("projects").join(PROJECT));
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(index).unwrap()).unwrap();
    json["workweaves"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}

#[test]
fn a_yaml_marker_in_a_workweave_the_index_lists_is_restored_by_doctor_fix() {
    let tmp = common::tempdir().unwrap();
    let (ws, seat) = weave_with_seat(tmp.path());
    std::fs::write(
        seat.join(".rwv-workweave"),
        "primary: /x\nproject: web-app\n",
    )
    .unwrap();

    let out = rwv()
        .args(["doctor", "--fix"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("[fixed]"),
        "{}",
        common::cli::describe(&out)
    );

    let json: serde_json::Value = serde_json::from_str(&marker(&seat)).unwrap();
    assert_eq!(json["name"], "ww");
    assert_eq!(json["project"], PROJECT);
}

#[test]
fn a_yaml_marker_in_a_workweave_the_index_does_not_list_is_recorded_by_the_adopt() {
    let tmp = common::tempdir().unwrap();
    let (ws, seat) = weave_with_seat(tmp.path());
    std::fs::write(
        seat.join(".rwv-workweave"),
        "primary: /x\nproject: web-app\n",
    )
    .unwrap();
    forget_in_the_index(&ws, "ww");
    assert_eq!(index_names(&ws), Vec::<String>::new());

    let out = adopt(&ws, "ww", &seat);
    assert!(out.status.success(), "{}", common::cli::describe(&out));

    let json: serde_json::Value = serde_json::from_str(&marker(&seat)).unwrap();
    assert_eq!(json["name"], "ww");
    assert_eq!(json["project"], PROJECT);
    assert_eq!(index_names(&ws), vec!["ww".to_owned()]);
    let doctor = rwv()
        .args(["doctor", "--all"])
        .current_dir(&ws)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&doctor.stdout);
    assert!(!said.contains("workweave-tree-integrity"), "{said}");
}

#[test]
fn the_adopt_records_a_directory_whose_marker_is_gone() {
    let tmp = common::tempdir().unwrap();
    let (ws, seat) = weave_with_seat(tmp.path());
    std::fs::remove_file(seat.join(".rwv-workweave")).unwrap();
    forget_in_the_index(&ws, "ww");

    let out = adopt(&ws, "ww", &seat);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(
        marker(&seat).contains("\"name\": \"ww\""),
        "{}",
        marker(&seat)
    );
}

#[test]
fn the_adopt_refuses_a_directory_that_lacks_a_member_and_writes_nothing() {
    let tmp = common::tempdir().unwrap();
    let (ws, seat) = weave_with_seat(tmp.path());
    let member = common::under(&seat, "github/org/repo");
    std::fs::rename(&member, tmp.path().join("aside")).unwrap();
    std::fs::remove_file(seat.join(".rwv-workweave")).unwrap();
    forget_in_the_index(&ws, "ww");

    let out = adopt(&ws, "ww", &seat);

    let said = common::cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("it lacks github/org/repo"), "{said}");
    assert!(!seat.join(".rwv-workweave").exists(), "{said}");
    assert_eq!(index_names(&ws), Vec::<String>::new(), "{said}");
}

#[test]
fn an_empty_directory_is_taken() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave_with_seat(tmp.path());
    let empty = tmp.path().join("empty");
    std::fs::create_dir(&empty).unwrap();

    let out = adopt(&ws, "second", &empty);

    let said = common::cli::describe(&out);
    assert!(out.status.success(), "{said}");
    assert!(marker(&empty).contains("second"), "{said}");
    assert!(common::under(&empty, "github/org/repo/README").exists());
}

#[test]
fn the_adopt_refuses_over_a_newer_marker_and_writes_nothing() {
    let tmp = common::tempdir().unwrap();
    let (ws, seat) = weave_with_seat(tmp.path());
    let mut json: serde_json::Value = serde_json::from_str(&marker(&seat)).unwrap();
    json["later"] = serde_json::json!(1);
    let newer = serde_json::to_string(&json).unwrap();
    std::fs::write(seat.join(".rwv-workweave"), &newer).unwrap();
    forget_in_the_index(&ws, "ww");

    let out = adopt(&ws, "ww", &seat);
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("newer"),
        "{}",
        common::cli::describe(&out)
    );
    assert_eq!(marker(&seat), newer);
    assert_eq!(index_names(&ws), Vec::<String>::new());
}

#[test]
fn the_adopt_refuses_over_a_usable_marker_naming_another_workweave() {
    let tmp = common::tempdir().unwrap();
    let (ws, seat) = weave_with_seat(tmp.path());
    let before = marker(&seat);

    let out = adopt(&ws, "other", &seat);
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("taken") && said.contains("ww"), "{said}");
    assert_eq!(marker(&seat), before);
    assert_eq!(index_names(&ws), vec!["ww".to_owned()]);
}

#[test]
fn the_adopt_refuses_a_directory_that_is_no_checkout_of_the_clone() {
    let tmp = common::tempdir().unwrap();
    let (ws, _seat) = weave_with_seat(tmp.path());
    let stranger = tmp.path().join("stranger");
    std::fs::create_dir_all(&stranger).unwrap();
    std::fs::write(stranger.join("theirs"), "").unwrap();

    let out = adopt(&ws, "ww2", &stranger);
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    assert!(!stranger.join(".rwv-workweave").exists());
}
