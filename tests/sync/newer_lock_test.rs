//! A lock whose only defect is a field this rwv does not read is a newer
//! rwv's, which this one cannot recompute: every verb that would write the
//! lock refuses, naming the upgrade, and leaves the lock, the commits and the
//! members as they were. A lock that is corrupt otherwise is still written
//! afresh.

use std::path::{Path, PathBuf};

use crate::common;

const LIB: &str = "github/acme/lib";
const PROJECT: &str = "app";

struct Fixture {
    _tmp: tempfile::TempDir,
    weave: PathBuf,
    lib: PathBuf,
    project: PathBuf,
}

fn commit_file(repo: &Path, file: &str, content: &str, msg: &str) -> String {
    std::fs::write(repo.join(file), content).unwrap();
    common::git_in(repo, &["add", file]);
    common::git_in(repo, &["commit", "-q", "-m", msg]);
    common::git_in(repo, &["rev-parse", "HEAD"])
}

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "-q", "-b", "main"]);
    common::git_in(path, &["config", "user.email", "test@test.com"]);
    common::git_in(path, &["config", "user.name", "Test"]);
    common::git_in(path, &["config", "core.autocrlf", "false"]);
}

fn fixture() -> Fixture {
    let tmp = common::tempdir().unwrap();
    let weave = tmp.path().join("weave");
    let lib = common::under(&weave, LIB);
    init_repo(&lib);
    commit_file(&lib, "README.md", "init\n", "init");
    let two = commit_file(&lib, "notes.txt", "two\n", "two");

    let project = weave.join("projects").join(PROJECT);
    init_repo(&project);
    common::set_up_lock_driver(&project);
    let url = common::file_url(&lib);
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\n\
             role = \"owned\"\n"
        ),
    )
    .unwrap();
    common::fixture_lock(&project, &[(LIB, &url, &two)]);
    common::git_in(&project, &["add", ".gitattributes", "rwv.toml", "rwv.lock"]);
    common::git_in(&project, &["commit", "-q", "-m", "lock: initial"]);
    common::record_trunk(&project);
    std::fs::write(weave.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    commit_file(&lib, "notes.txt", "three\n", "three");

    Fixture {
        _tmp: tmp,
        weave,
        lib,
        project,
    }
}

fn newer_lock(f: &Fixture) {
    let path = f.project.join("rwv.lock");
    let mut lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    for entry in lock["repositories"].as_object_mut().unwrap().values_mut() {
        entry["shallow"] = serde_json::Value::Bool(true);
    }
    // raw lock bytes: a field this rwv's builder cannot write is the subject.
    std::fs::write(&path, serde_json::to_string_pretty(&lock).unwrap()).unwrap();
    common::git_in(&f.project, &["commit", "-qam", "newer lock"]);
}

fn run(f: &Fixture, args: &[&str]) -> std::process::Output {
    common::cli::run(args, &f.weave)
}

fn state(f: &Fixture) -> (String, String, String, String) {
    (
        std::fs::read_to_string(f.project.join("rwv.lock")).unwrap(),
        common::git_in(&f.project, &["rev-parse", "HEAD"]),
        common::git_in(&f.project, &["status", "--porcelain"]),
        common::git_in(&f.lib, &["rev-parse", "HEAD"])
            + &common::git_in(&f.lib, &["branch", "--list"]),
    )
}

fn refused_as_newer(f: &Fixture, args: &[&str]) {
    let before = state(f);
    let out = run(f, args);
    let said = common::cli::describe(&out);
    assert!(!out.status.success(), "{args:?}: {said}");
    assert!(
        said.contains("written by a newer rwv than this one") && said.contains("upgrade"),
        "{args:?}: {said}"
    );
    assert!(!said.contains("written afresh"), "{args:?}: {said}");
    assert_eq!(state(f), before, "{args:?} changed something: {said}");
}

#[test]
fn the_lock_verbs_refuse_a_newer_rwvs_lock_and_write_nothing() {
    for args in [
        &["lock"][..],
        &["lock", "--commit"],
        &["member", "pin", LIB, "HEAD"],
        &["member", "set-branch", LIB, "dev"],
        &["member", "remove", LIB],
    ] {
        let f = fixture();
        newer_lock(&f);
        refused_as_newer(&f, args);
    }
}

fn a_second_project(f: &Fixture) {
    let other = f.weave.join("projects").join("other");
    init_repo(&other);
    common::set_up_lock_driver(&other);
    std::fs::write(other.join("rwv.toml"), "[repositories]\n").unwrap();
    common::fixture_lock(&other, &[]);
    common::git_in(&other, &["add", ".gitattributes", "rwv.toml", "rwv.lock"]);
    common::git_in(&other, &["commit", "-q", "-m", "lock: initial"]);
    common::record_trunk(&other);
}

#[test]
fn a_member_move_refuses_a_newer_rwvs_lock_on_either_side() {
    for newer_side in ["app", "other"] {
        let f = fixture();
        a_second_project(&f);
        let dir = f.weave.join("projects").join(newer_side);
        let path = dir.join("rwv.lock");
        let mut lock: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        lock["format"] = serde_json::json!(2);
        // raw lock bytes: a field this rwv's builder cannot write is the subject.
        std::fs::write(&path, serde_json::to_string_pretty(&lock).unwrap()).unwrap();
        common::git_in(&dir, &["commit", "-qam", "newer lock"]);
        refused_as_newer(&f, &["member", "move", LIB, "--to", "other"]);
    }
}

#[test]
fn a_member_add_refuses_a_newer_rwvs_lock_before_it_registers_anything() {
    let f = fixture();
    newer_lock(&f);
    let other = common::under(&f.weave, "github/acme/other");
    init_repo(&other);
    commit_file(&other, "README.md", "other\n", "other");
    common::git_in(
        &other,
        &["remote", "add", "origin", &common::file_url(&other)],
    );
    refused_as_newer(&f, &["member", "add", "--adopt", "github/acme/other"]);
    assert!(
        !std::fs::read_to_string(f.project.join("rwv.toml"))
            .unwrap()
            .contains("other"),
        "the manifest was edited"
    );
}

#[test]
fn a_lock_corrupt_otherwise_is_refused_and_left_as_it_is() {
    let f = fixture();
    // raw lock bytes: a lock that is not JSON is the subject.
    let lock = f.project.join("rwv.lock");
    std::fs::write(&lock, "{ not json").unwrap();
    common::git_in(&f.project, &["commit", "-qam", "corrupt lock"]);
    for args in [&["lock"][..], &["lock", "--commit"]] {
        let out = run(&f, args);
        let said = common::cli::describe(&out);
        assert!(!out.status.success(), "{said}");
        assert!(said.contains("does not parse"), "{said}");
        assert_eq!(std::fs::read_to_string(&lock).unwrap(), "{ not json");
        assert!(
            said.contains("move rwv.lock out of the folder")
                && said.contains("member pin <member> HEAD --commit"),
            "{said}"
        );
    }
}

/// Where no commit has a lock that reads: the way the refusal names, walked.
#[test]
fn with_the_unreadable_lock_moved_away_each_member_is_pinned_again() {
    let members = ["github/acme/app", "github/acme/lib"];
    let w = common::build_workspace("app", &members.map(|member| (member, "owned")));
    let project = w.workspace.join("projects/app");
    let lock = project.join("rwv.lock");
    // raw lock bytes: a lock that is not JSON is the subject.
    std::fs::write(&lock, "{ not json").unwrap();
    common::git_in(&project, &["commit", "-qam", "corrupt lock"]);
    std::fs::rename(&lock, w._tmp.path().join("moved-away")).unwrap();
    let mut tips = Vec::new();
    for member in members {
        common::cli::succeed(&["member", "pin", member, "HEAD", "--commit"], &w.workspace);
        let tip = common::git_in(w.workspace.join(member), &["rev-parse", "HEAD"]);
        let committed = common::git_in(&project, &["show", "HEAD:rwv.lock"]);
        assert!(committed.contains(&tip), "{member}: {committed}");
        tips.push(tip);
    }
    common::cli::succeed(&["lock", "--commit"], &w.workspace);
    let committed = common::git_in(&project, &["show", "HEAD:rwv.lock"]);
    let read = repoweave::manifest::LockFile::from_json_str(&committed).unwrap();
    assert_eq!(read.len(), tips.len());
    assert_eq!(common::git_in(&project, &["status", "--porcelain"]), "");
}
