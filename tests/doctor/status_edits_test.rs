//! `rwv status` counts each checkout's uncommitted files on its row, and
//! `--json` carries the same counts as the repo's `edits`.

use serde_json::Value;

use crate::common;

const APP: &str = "github/acme/app";

#[test]
fn status_counts_a_seats_changed_marked_and_untracked_files() {
    let w = common::build_workspace("proj", &[(APP, "owned")]);
    let out = common::rwv()
        .args(["workweave", "create", "--project", "proj", "seat"])
        .current_dir(&w.workspace)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let seat = w.workspace.parent().unwrap().join(".workweaves/proj--seat");
    let app = seat.join(APP);
    let tracked: Vec<String> = common::git_in(&app, &["ls-files"])
        .lines()
        .map(str::to_owned)
        .collect();
    let first = tracked.first().expect("the member tracks a file");
    std::fs::write(app.join(first), "changed\n").unwrap();
    std::fs::write(app.join("marked.txt"), "marked\n").unwrap();
    common::git_in(&app, &["add", "marked.txt"]);
    std::fs::write(app.join("loose.txt"), "loose\n").unwrap();

    let text = common::rwv()
        .args(["status"])
        .current_dir(&seat)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&text.stdout).into_owned();
    let row = text
        .lines()
        .find(|line| line.starts_with(APP))
        .unwrap_or_else(|| panic!("no row for {APP}:\n{text}"));
    assert!(
        row.contains("[edits: 1 changed, 1 marked for commit, 1 untracked]"),
        "{row}"
    );

    let json = common::rwv()
        .args(["status", "--json"])
        .current_dir(&seat)
        .output()
        .unwrap();
    let json: Value = serde_json::from_slice(&json.stdout).unwrap();
    let repo = json["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == APP)
        .unwrap();
    assert_eq!(
        repo["edits"],
        serde_json::json!({"changed": 1, "marked_for_commit": 1, "unresolved": 0, "untracked": 1})
    );

    let clean = common::rwv()
        .args(["status"])
        .current_dir(&w.workspace)
        .output()
        .unwrap();
    let clean = String::from_utf8_lossy(&clean.stdout).into_owned();
    assert!(!clean.contains("[edits:"), "{clean}");
}
