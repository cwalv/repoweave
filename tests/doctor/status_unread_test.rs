//! A `rwv status` that could not read part of what it reports exits 3 and
//! names each read it could not make, in text and in `--json`.

use crate::common;

fn seat_with_a_broken_project_link() -> (common::PushWorkspace, std::path::PathBuf) {
    let ws = common::build_workspace("app", &[("github/acme/lib", "owned")]);
    common::rwv()
        .args(["workweave", "create", "--project", "app", "w"])
        .current_dir(&ws.workspace)
        .assert()
        .success();
    let seat = ws._tmp.path().join(".workweaves/app--w");
    std::fs::write(
        seat.join("projects/app/.git"),
        format!("gitdir: {}\n", ws._tmp.path().join("gone").display()),
    )
    .unwrap();
    (ws, seat)
}

#[test]
fn a_status_whose_reads_fail_exits_three_and_says_why() {
    let (_ws, seat) = seat_with_a_broken_project_link();
    let out = common::rwv()
        .arg("status")
        .current_dir(&seat)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(3),
        "{}",
        common::cli::describe(&out)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("rwv status: could not read"),
        "{}",
        common::cli::describe(&out)
    );
}

#[test]
fn a_status_whose_reads_fail_carries_each_in_its_json() {
    let (_ws, seat) = seat_with_a_broken_project_link();
    let out = common::rwv()
        .args(["status", "--json"])
        .current_dir(&seat)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(3),
        "{}",
        common::cli::describe(&out)
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let unread = json["unread"].as_array().expect("unread is an array");
    assert!(
        unread.iter().any(|r| r["subject"] == "app"
            && r["reading"] == "workspace-alignment"
            && r["error"].as_str().is_some_and(|e| !e.is_empty())),
        "{json:#}"
    );
}

#[test]
fn a_status_that_reads_everything_exits_zero_with_nothing_unread() {
    let ws = common::build_workspace("app", &[("github/acme/lib", "owned")]);
    let out = common::rwv()
        .args(["status", "--json"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        common::cli::describe(&out)
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["unread"], serde_json::json!([]), "{json:#}");
}
