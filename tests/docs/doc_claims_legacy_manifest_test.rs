//! Doc-claim anchor for a project directory that holds no `rwv.toml`: a
//! repository whose manifest is a file rwv does not read is reported as
//! `projectless-dir`, and the verbs that finding names make it a project.

use crate::common;

use std::path::{Path, PathBuf};

fn rwv() -> assert_cmd::Command {
    common::rwv()
}

fn git() -> std::process::Command {
    common::git()
}

/// Build a workspace at `parent/<name>` holding one project whose manifest is
/// written under `manifest_name`. The project repo is a real git repo so
/// workspace context resolves cleanly.
///
/// Returns `(workspace_root, project_dir, manifest_path)`.
fn make_workspace(
    parent: &Path,
    name: &str,
    manifest_name: &str,
    manifest: &str,
) -> (PathBuf, PathBuf, PathBuf) {
    let workspace = parent.join(name);
    std::fs::create_dir_all(workspace.join("github")).unwrap();
    std::fs::create_dir_all(workspace.join("projects")).unwrap();
    let project_dir = workspace.join("projects").join("alpha");
    std::fs::create_dir_all(&project_dir).unwrap();
    let manifest_path = project_dir.join(manifest_name);
    std::fs::write(&manifest_path, manifest).unwrap();
    let run_git = |args: &[&str], dir: &Path| {
        let out = git()
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .expect("git command failed to start");
        assert!(out.status.success(), "git {:?} failed", args);
    };
    run_git(&["init", "-b", "main"], &project_dir);
    run_git(&["add", manifest_name], &project_dir);
    run_git(&["commit", "-m", "init"], &project_dir);
    common::record_trunk(&project_dir);
    std::fs::write(workspace.join(".rwv-active"), "alpha\n").unwrap();
    (workspace, project_dir, manifest_path)
}

/// Capture stdout + stderr regardless of exit status.
fn output(workspace: &Path, args: &[&str]) -> String {
    let assertion = {
        let mut cmd = rwv();
        for a in args {
            cmd.arg(a);
        }
        cmd.current_dir(workspace).assert()
    };
    let out = assertion.get_output();
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// `(kind, path)` of every finding `rwv doctor --all --json` reports.
fn findings(workspace: &Path) -> Vec<(String, String)> {
    let out = rwv()
        .args(["doctor", "--all", "--json"])
        .current_dir(workspace)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let report: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("doctor --json must parse ({e}):\n{stdout}"));
    report["violations"]
        .as_array()
        .expect("the report carries a violations array")
        .iter()
        .map(|v| {
            (
                v["kind"].as_str().unwrap_or_default().to_owned(),
                v["path"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

/// A project directory holding a repository and no `rwv.toml` reaches a clean
/// `rwv doctor --all` by the verbs its finding names, with no hand edit:
/// `rwv init --adopt-project-repo` makes the repository the project, and
/// `rwv member add --adopt` declares the member. A bare `rwv init` over that
/// directory still refuses, naming the flag.
#[test]
fn a_project_directory_with_no_manifest_becomes_a_project_by_the_verbs_its_finding_names() {
    let tmp = common::tempdir().unwrap();
    let bare = common::under(tmp.path(), "origins/acme/lib.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    common::init_bare_repo_with_commit(&bare);
    let yaml = format!(
        "repositories:\n  local/acme/lib:\n    type: git\n    url: {}\n    version: main\n    role: owned\n",
        common::file_url(&bare)
    );
    let (workspace, _, _) = make_workspace(tmp.path(), "ws", "rwv.yaml", &yaml);
    let member = workspace.join("local/acme/lib");
    std::fs::create_dir_all(member.parent().unwrap()).unwrap();
    common::git_in(
        member.parent().unwrap(),
        &["clone", &common::file_url(&bare), "lib"],
    );

    let finding = output(&workspace, &["doctor", "--all"]);
    assert!(
        finding.contains("projectless-dir")
            && finding
                .contains("rwv init alpha --history <linear|merge|ff-only> --adopt-project-repo")
            && finding.contains("rwv member add --adopt <path> --role <role>"),
        "{finding}"
    );

    let bare_init = rwv()
        .args(["init", "alpha", "--history", "linear"])
        .current_dir(&workspace)
        .output()
        .unwrap();
    let refused = common::cli::refused(
        &bare_init,
        repoweave::refusal::RefusalKind::ProjectDirOccupied,
    );
    assert!(
        refused.contains("rwv init alpha --history linear --adopt-project-repo"),
        "{refused}"
    );

    rwv()
        .args([
            "init",
            "alpha",
            "--history",
            "linear",
            "--adopt-project-repo",
        ])
        .current_dir(&workspace)
        .assert()
        .success();
    rwv()
        .args([
            "member",
            "add",
            "--adopt",
            "local/acme/lib",
            "--role",
            "owned",
        ])
        .current_dir(&workspace)
        .assert()
        .success();

    let left = findings(&workspace);
    assert!(left.is_empty(), "{left:?}");
}
