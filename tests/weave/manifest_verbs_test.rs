//! The `rwv.toml` changes whose verbs are `rwv workweave set-link`, `rwv
//! workweave set-copy`, `set-disposable` and `rwv integration set --unset`: each writes its key,
//! commits only that, and running it again over the same value changes
//! nothing.

use std::path::{Path, PathBuf};

use crate::common;

const PROJECT: &str = "p";
const LIB: &str = "github/o/lib";

fn project(ws: &Path) -> PathBuf {
    ws.join("projects").join(PROJECT)
}

fn rwv(ws: &Path, args: &[&str]) -> String {
    let out = common::rwv().args(args).current_dir(ws).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "rwv {args:?}: {stderr}");
    stderr
}

fn committed(ws: &Path) -> toml::Table {
    common::git_in(project(ws), &["show", "HEAD:rwv.toml"])
        .parse()
        .unwrap()
}

fn clean(ws: &Path) {
    assert_eq!(
        common::git_in(project(ws), &["status", "--porcelain", "--", "rwv.toml"]),
        "",
        "the verb commits its change"
    );
}

#[test]
fn set_link_and_set_copy_write_the_workweave_lists_and_none_clears_them() {
    let w = common::build_workspace(PROJECT, &[(LIB, "owned")]);
    let ws = &w.workspace;

    rwv(
        ws,
        &["workweave", "set-link", ".env.local", "config/dev.key"],
    );
    rwv(ws, &["workweave", "set-copy", ".cache/seed"]);
    clean(ws);
    let table = committed(ws);
    assert_eq!(
        table["workweave"]["link"],
        toml::Value::Array(vec![".env.local".into(), "config/dev.key".into()])
    );
    assert_eq!(
        table["workweave"]["copy"],
        toml::Value::Array(vec![".cache/seed".into()])
    );

    let again = rwv(ws, &["workweave", "set-copy", ".cache/seed"]);
    assert!(again.contains("nothing to change"), "{again}");

    rwv(ws, &["workweave", "set-link"]);
    rwv(ws, &["workweave", "set-copy"]);
    clean(ws);
    assert!(
        !committed(ws).contains_key("workweave"),
        "both lists cleared leave no [workweave] table"
    );
}

#[test]
fn set_disposable_writes_its_key_and_clears_it() {
    let w = common::build_workspace(PROJECT, &[(LIB, "owned")]);
    let ws = &w.workspace;

    rwv(ws, &["workweave", "set-disposable", "notes", "scratch"]);
    clean(ws);
    assert_eq!(
        committed(ws)["workweave"]["disposable"],
        toml::Value::Array(vec!["notes".into(), "scratch".into()])
    );

    let again = rwv(ws, &["workweave", "set-disposable", "notes", "scratch"]);
    assert!(again.contains("nothing to change"), "{again}");

    rwv(ws, &["workweave", "set-disposable"]);
    clean(ws);
    assert!(
        !committed(ws).contains_key("workweave"),
        "a cleared list leaves no [workweave] table"
    );
}

#[test]
fn integration_set_unset_removes_a_key_so_the_default_applies() {
    let w = common::build_workspace(PROJECT, &[(LIB, "owned")]);
    let ws = &w.workspace;

    rwv(
        ws,
        &[
            "integration",
            "set",
            "cargo-workspace",
            "exclude",
            r#"["github/o/lib"]"#,
        ],
    );
    rwv(
        ws,
        &[
            "integration",
            "set",
            "cargo-workspace",
            "members",
            r#"{ "github/o/lib" = { include = ["crates/a"] } }"#,
        ],
    );
    let table = committed(ws);
    assert!(table["integrations"]["cargo-workspace"]
        .as_table()
        .unwrap()
        .contains_key("exclude"));

    rwv(
        ws,
        &[
            "integration",
            "set",
            "cargo-workspace",
            "exclude",
            "--unset",
        ],
    );
    rwv(
        ws,
        &[
            "integration",
            "set",
            "cargo-workspace",
            "members",
            "--unset",
        ],
    );
    clean(ws);
    let table = committed(ws);
    let settings = table
        .get("integrations")
        .and_then(|i| i.get("cargo-workspace"))
        .and_then(toml::Value::as_table);
    assert!(
        settings.is_none_or(|s| !s.contains_key("exclude") && !s.contains_key("members")),
        "{table:#?}"
    );

    let again = rwv(
        ws,
        &[
            "integration",
            "set",
            "cargo-workspace",
            "exclude",
            "--unset",
        ],
    );
    assert!(again.contains("nothing to change"), "{again}");
}

/// A key a newer rwv wrote, which `ignore-if-unknown` lists, is read as
/// absent: status and doctor report it, a verb's write keeps it and its
/// entry, and the same key unlisted refuses.
#[test]
fn a_listed_key_this_release_does_not_know_is_reported_and_kept_by_a_write() {
    let w = common::build_workspace(PROJECT, &[(LIB, "owned")]);
    let ws = &w.workspace;
    let path = project(ws).join("rwv.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        format!(
            "ignore-if-unknown = [\"workweave.scratch-patterns\"]\n{text}\n[workweave]\n\
             scratch-patterns = [\"*.log\"]\n"
        ),
    )
    .unwrap();
    common::git_in(project(ws), &["commit", "-qam", "a newer rwv's key"]);

    let status = common::rwv()
        .arg("status")
        .current_dir(ws)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&status.stdout);
    assert!(status.status.success(), "{said}");
    assert!(
        said.contains("ignoring `workweave.scratch-patterns`: listed in `ignore-if-unknown`"),
        "{said}"
    );
    let doctor = common::rwv()
        .args(["doctor", "--json"])
        .current_dir(ws)
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&doctor.stdout).unwrap();
    assert!(
        report["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |v| v["kind"] == "ignored-manifest-key" && v["key"] == "workweave.scratch-patterns"
            ),
        "{report:#}"
    );

    rwv(ws, &["workweave", "set-link", ".env"]);
    clean(ws);
    let table = committed(ws);
    assert_eq!(
        table["workweave"]["scratch-patterns"],
        toml::Value::Array(vec!["*.log".into()])
    );
    assert_eq!(
        table["ignore-if-unknown"],
        toml::Value::Array(vec!["workweave.scratch-patterns".into()])
    );

    let unlisted = std::fs::read_to_string(&path)
        .unwrap()
        .replace("ignore-if-unknown = [\"workweave.scratch-patterns\"]\n", "");
    std::fs::write(&path, unlisted).unwrap();
    let out = common::rwv()
        .args(["workweave", "set-link", ".env2"])
        .current_dir(ws)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    assert!(
        said.contains("unknown key") && said.contains("`scratch-patterns` in `[workweave]`"),
        "{said}"
    );
}

/// An entry naming a key this release reads is reported, and the next write
/// drops it.
#[test]
fn a_listed_known_key_is_reported_and_the_next_write_drops_its_entry() {
    let w = common::build_workspace(PROJECT, &[(LIB, "owned")]);
    let ws = &w.workspace;
    let path = project(ws).join("rwv.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        format!(
            "ignore-if-unknown = [\"workweave.link\"]\n{text}\n[workweave]\nlink = [\".env\"]\n"
        ),
    )
    .unwrap();
    common::git_in(project(ws), &["commit", "-qam", "a hand-listed known key"]);

    let status = common::rwv()
        .arg("status")
        .current_dir(ws)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&status.stdout);
    assert!(
        said.contains("lists \"workweave.link\", which names `workweave.link`"),
        "{said}"
    );
    let doctor = common::rwv()
        .args(["doctor", "--json"])
        .current_dir(ws)
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&doctor.stdout).unwrap();
    assert!(
        report["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["kind"] == "listed-known-key" && v["entry"] == "workweave.link"),
        "{report:#}"
    );

    rwv(ws, &["workweave", "set-copy", ".cache"]);
    clean(ws);
    assert!(!committed(ws).contains_key("ignore-if-unknown"));
}
