//! What the everyday verbs print when nothing goes wrong: each line says what
//! happened, in the order it happened, and no line reports a skip or a cost
//! that did not occur.

use std::path::{Path, PathBuf};

use crate::common;

struct Weave {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    primary: PathBuf,
}

fn run(dir: &Path, args: &[&str]) -> (String, String) {
    let output = common::rwv().args(args).current_dir(dir).output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success(),
        "rwv {args:?} failed:\n{stdout}{stderr}"
    );
    (stdout, stderr)
}

/// A primary with project `demo` and members `lib` and `app`, none of which
/// any integration installs for.
fn weave() -> (Weave, String) {
    let tmp = common::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let primary = root.join("w");
    std::fs::create_dir_all(primary.join("projects")).unwrap();
    std::fs::create_dir_all(root.join("remotes")).unwrap();
    for repo in ["lib", "app"] {
        common::init_bare_repo_with_commit(&root.join("remotes").join(format!("{repo}.git")));
    }
    run(&primary, &["init", "demo", "--history", "linear"]);
    let (_, lib_add) = run(
        &primary,
        &[
            "member",
            "add",
            &common::file_url(root.join("remotes/lib.git")),
        ],
    );
    run(
        &primary,
        &[
            "member",
            "add",
            &common::file_url(root.join("remotes/app.git")),
        ],
    );
    (
        Weave {
            _tmp: tmp,
            root,
            primary,
        },
        lib_add,
    )
}

fn member_path(weave: &Weave, repo: &str) -> String {
    let (stdout, _) = run(&weave.primary, &["status", "--json"]);
    let status: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    status["repos"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["path"].as_str())
        .find(|path| path.ends_with(&format!("/{repo}")))
        .unwrap_or_else(|| panic!("no member {repo} in:\n{stdout}"))
        .to_owned()
}

fn position(stderr: &str, needle: &str) -> usize {
    stderr
        .lines()
        .position(|line| line.starts_with(needle))
        .unwrap_or_else(|| panic!("no line opening `{needle}` in:\n{stderr}"))
}

#[test]
fn member_add_reports_what_it_committed_and_then_the_member_and_its_pin() {
    let (_weave, lib_add) = weave();
    let added = position(&lib_add, "Added '");
    let pinned = position(&lib_add, "Pinned '");
    let committed = position(&lib_add, "Committed ");
    assert!(committed < added && added < pinned, "{lib_add}");
}

#[test]
fn a_clean_doctor_says_it_found_nothing() {
    let (weave, _) = weave();
    let (stdout, stderr) = run(&weave.primary, &["doctor"]);
    assert_eq!(stdout, "");
    assert!(
        stderr.lines().any(|line| line == "doctor: no findings"),
        "{stderr}"
    );
}

#[test]
fn activate_names_the_project_it_made_active() {
    let (weave, _) = weave();
    let (_, stderr) = run(&weave.primary, &["activate", "demo"]);
    assert!(
        stderr
            .lines()
            .any(|line| line == "rwv activate: demo is the active project"),
        "{stderr}"
    );
}

#[test]
fn workweave_create_totals_its_placements_in_one_line_and_names_where_it_lands() {
    let (weave, _) = weave();
    let (_, stderr) = run(&weave.primary, &["workweave", "create", "feat"]);
    let placed: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains(" reflinked, "))
        .collect();
    assert_eq!(placed.len(), 1, "{stderr}");
    assert!(
        placed[0].starts_with("rwv workweave create: files of 2 member(s): "),
        "{stderr}"
    );
    assert!(
        stderr
            .lines()
            .any(|line| line == "rwv workweave create: target-recorded: demo--feat lands into main"),
        "{stderr}"
    );
}

#[test]
fn update_reports_no_skipped_hooks_where_no_hook_has_work() {
    let (weave, _) = weave();
    let lib = member_path(&weave, "lib");
    std::fs::remove_dir_all(weave.primary.join(&lib)).unwrap();
    let (stdout, stderr) = run(&weave.primary, &["update"]);
    let said = format!("{stdout}{stderr}");
    assert!(said.contains(&format!("cloned {lib}")), "{said}");
    assert!(!said.contains("[skipped]"), "{said}");
}

#[test]
fn push_says_the_entry_change_it_reports_is_published_by_it() {
    let (weave, _) = weave();
    let remote = weave.root.join("remotes/demo.git");
    common::git_in(
        &weave.root,
        &[
            "init",
            "--bare",
            "--initial-branch=main",
            remote.to_str().unwrap(),
        ],
    );
    run(
        &weave.primary,
        &[
            "member",
            "set-url",
            "projects/demo",
            &common::file_url(&remote),
        ],
    );
    run(&weave.primary, &["push"]);
    let app = member_path(&weave, "app");
    run(&weave.primary, &["member", "set-role", &app, "dependency"]);
    let (_, stderr) = run(&weave.primary, &["push"]);
    assert!(
        stderr.contains(&format!(
            "rwv push: {app}: member-changed role: owned -> dependency\n    \
             alignment follows the new entry; this push publishes it\n"
        )),
        "{stderr}"
    );
}

#[test]
fn member_set_role_reports_the_commit_then_the_change() {
    let (weave, _) = weave();
    let app = member_path(&weave, "app");
    let (_, stderr) = run(&weave.primary, &["member", "set-role", &app, "dependency"]);
    let changed = position(
        &stderr,
        &format!("Changed the role of '{app}' from owned to dependency"),
    );
    let committed = position(&stderr, "Committed ");
    assert!(committed < changed, "{stderr}");
}
