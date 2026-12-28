//! Enabling an integration in `rwv.toml` and running `rwv doctor --fix` authors
//! it.
//!
//! `--fix` regenerates only on a fixable finding, so an enabled integration
//! with nothing on disk has to report one.

use std::path::{Path, PathBuf};

use crate::common;

fn git_init_with_commit(dir: &Path) {
    common::git_in(dir, &["init", "--initial-branch=main"]);
    common::git_in(dir, &["config", "user.email", "test@test.com"]);
    common::git_in(dir, &["config", "user.name", "Test"]);
    common::git_in(dir, &["add", "-A"]);
    common::git_in(dir, &["commit", "-m", "init"]);
}

const FILE: &str = "app.code-workspace";

fn doctor_fix(ws: &Path) -> String {
    let output = common::rwv()
        .args(["doctor", "--fix"])
        .current_dir(ws)
        .output()
        .expect("rwv should run");
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn doctor_json(ws: &Path) -> serde_json::Value {
    let output = common::rwv()
        .args(["doctor", "--json"])
        .current_dir(ws)
        .output()
        .expect("rwv should run");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "`rwv doctor --json` must emit JSON ({e}):\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn vscode_issues(report: &serde_json::Value) -> Vec<serde_json::Value> {
    report["issues"]
        .as_array()
        .expect("`issues` must be an array")
        .iter()
        .filter(|issue| issue["integration"] == "vscode-workspace")
        .cloned()
        .collect()
}

/// An activated weave whose one member has no ecosystem manifest, with
/// vscode-workspace turned on in `rwv.toml` after the activation, so nothing
/// has authored it.
fn weave_with_vscode_newly_enabled(root: &Path) -> PathBuf {
    let ws = root.join("ws");
    let project_dir = ws.join("projects/app");
    std::fs::create_dir_all(&project_dir).unwrap();

    let member = ws.join("github/acme/lib");
    std::fs::create_dir_all(&member).unwrap();
    std::fs::write(member.join("README"), "lib\n").unwrap();
    git_init_with_commit(&member);

    let manifest = "[repositories.\"github/acme/lib\"]\n\
                    type = \"git\"\n\
                    url = \"https://github.com/acme/lib.git\"\n\
                    branch = \"main\"\n\
                    role = \"owned\"\n";
    let vscode =
        |on: bool| format!("{manifest}\n[integrations.vscode-workspace]\nenabled = {on}\n");
    std::fs::write(project_dir.join("rwv.toml"), vscode(false)).unwrap();
    git_init_with_commit(&project_dir);
    std::fs::write(ws.join(".rwv-active"), "app\n").unwrap();

    let ctx = repoweave::workspace::WorkspaceContext::resolve_invocation(&ws, None).unwrap();
    repoweave::activate::activate_intent_with_options(
        &repoweave::manifest::ProjectName::new("app").unwrap(),
        &ctx,
        repoweave::activate::ActivateOptions {
            no_materialize: true,
            ..Default::default()
        },
    )
    .expect("intent activation should author the managed files");

    std::fs::write(project_dir.join("rwv.toml"), vscode(true)).unwrap();
    assert!(
        !project_dir.join(FILE).exists(),
        "fixture: nothing must have authored it yet"
    );
    ws
}

#[test]
fn doctor_reports_a_newly_enabled_integration_missing_and_fix_authors_it() {
    let tmp = common::tempdir().unwrap();
    let ws = weave_with_vscode_newly_enabled(tmp.path());

    let issues = vscode_issues(&doctor_json(&ws));
    assert!(
        issues.iter().any(|i| i["kind"] == "managed-file-missing"
            && i["safe_to_fix"] == true
            && i["message"].as_str().is_some_and(|m| m.contains(FILE))),
        "the unauthored file must be a fixable managed-file-missing finding:\n{issues:#?}"
    );

    let fixed = doctor_fix(&ws);
    assert!(
        ws.join("projects/app").join(FILE).is_file(),
        "`doctor --fix` must author it:\n{fixed}"
    );
    assert!(
        ws.join(FILE).symlink_metadata().is_ok(),
        "`doctor --fix` must surface it at the weave root"
    );

    let after = vscode_issues(&doctor_json(&ws));
    assert!(
        after.is_empty(),
        "the authored file clears the finding that named it:\n{after:#?}"
    );
}
