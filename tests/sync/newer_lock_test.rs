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
fn a_lock_corrupt_otherwise_is_still_written_afresh_saying_so_once() {
    let f = fixture();
    // raw lock bytes: a lock that is not JSON is the subject.
    std::fs::write(f.project.join("rwv.lock"), "{ not json").unwrap();
    common::git_in(&f.project, &["commit", "-qam", "corrupt lock"]);
    let out = run(&f, &["lock"]);
    let said = common::cli::describe(&out);
    assert!(out.status.success(), "{said}");
    assert_eq!(said.matches("written afresh").count(), 1, "{said}");
    repoweave::manifest::LockFile::from_json_str(
        &std::fs::read_to_string(f.project.join("rwv.lock")).unwrap(),
    )
    .unwrap_or_else(|e| panic!("the lock written afresh parses: {e:#}"));
}
