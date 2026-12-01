//! The `rwv.toml` changes whose verbs are `rwv workweave set-link`, `rwv
//! workweave set-copy`, `set-disposable`, `set-discard-unrecognized` and `rwv integration set --unset`: each writes its key,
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
fn set_disposable_and_set_discard_unrecognized_write_their_keys_and_clear_them() {
    let w = common::build_workspace(PROJECT, &[(LIB, "owned")]);
    let ws = &w.workspace;

    rwv(ws, &["workweave", "set-disposable", "notes", "scratch"]);
    rwv(ws, &["workweave", "set-discard-unrecognized", "true"]);
    clean(ws);
    let table = committed(ws);
    assert_eq!(
        table["workweave"]["disposable"],
        toml::Value::Array(vec!["notes".into(), "scratch".into()])
    );
    assert_eq!(
        table["workweave"]["discard-unrecognized"],
        toml::Value::Boolean(true)
    );

    let again = rwv(ws, &["workweave", "set-discard-unrecognized", "true"]);
    assert!(again.contains("nothing to change"), "{again}");

    rwv(ws, &["workweave", "set-disposable"]);
    rwv(ws, &["workweave", "set-discard-unrecognized", "false"]);
    clean(ws);
    assert!(
        !committed(ws).contains_key("workweave"),
        "both cleared leave no [workweave] table"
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
