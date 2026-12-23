//! A member clone whose config records `core.bare = true` while it holds a
//! working tree: doctor names it and `--fix` repairs it, and a verb that
//! opens the clone refuses naming the clone and that fix, where git's own
//! message was `this operation must be run in a work tree`.
//!
//! The checkouts of a workweave are linked to the clone and keep working, so
//! the seat looks healthy until a verb reaches the clone itself.

use std::path::{Path, PathBuf};

use crate::common;

pub(crate) const MEMBER: &str = "github/org/widget";
const PROJECT: &str = "app";
pub(crate) const SEAT: &str = "seat";

pub(crate) struct Weave {
    pub(crate) primary: PathBuf,
    pub(crate) seat: PathBuf,
    pub(crate) clone: PathBuf,
}

pub(crate) fn weave_with_a_seat(tmp: &Path) -> Weave {
    let primary = tmp.join("primary");
    let clone = primary.join(MEMBER);
    std::fs::create_dir_all(&clone).unwrap();
    common::git_in(&clone, &["init", "-b", "main"]);
    std::fs::write(clone.join("README.md"), "widget\n").unwrap();
    common::git_in(&clone, &["add", "."]);
    common::git_in(&clone, &["commit", "-m", "initial"]);
    let pin = common::git_in(&clone, &["rev-parse", "HEAD"]);

    let project_dir = primary.join("projects").join(PROJECT);
    std::fs::create_dir_all(&project_dir).unwrap();
    common::git_in(&project_dir, &["init", "-b", "main"]);
    common::set_up_lock_driver(&project_dir);
    let url = common::file_url(&clone);
    std::fs::write(
        project_dir.join("rwv.toml"),
        format!(
            "history = \"linear\"\n[repositories.\"{MEMBER}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\nrole = \"owned\"\n"
        ),
    )
    .unwrap();
    common::fixture_lock(&project_dir, &[(MEMBER, url.as_str(), pin.as_str())]);
    common::git_in(&project_dir, &["add", "."]);
    common::git_in(&project_dir, &["commit", "-m", "manifest and lock"]);
    common::record_trunk(&project_dir);
    std::fs::write(primary.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();

    common::rwv()
        .args(["workweave", "create", "--project", PROJECT, SEAT])
        .current_dir(&primary)
        .assert()
        .success();
    let seat = tmp.join(".workweaves").join(format!("{PROJECT}--{SEAT}"));
    Weave {
        primary,
        seat,
        clone,
    }
}

fn mark_bare(weave: &Weave) {
    common::git_in(&weave.clone, &["config", "core.bare", "true"]);
}

fn recorded_bare(weave: &Weave) -> String {
    common::git_in(&weave.clone, &["config", "--get", "core.bare"])
}

fn doctor_kinds(dir: &Path) -> Vec<String> {
    let out = common::rwv()
        .args(["doctor", "--json"])
        .current_dir(dir)
        .output()
        .unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "doctor --json must print JSON ({e}); stdout:\n{}",
            String::from_utf8_lossy(&out.stdout)
        )
    });
    doc["violations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["kind"].as_str().unwrap().to_owned())
        .collect()
}

fn refusal_of(dir: &Path, args: &[&str]) -> String {
    let out = common::rwv().args(args).current_dir(dir).output().unwrap();
    assert!(!out.status.success(), "rwv {args:?} must refuse");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn doctor_names_the_marked_clone_from_the_primary_and_from_a_seat() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_a_seat(tmp.path());
    mark_bare(&weave);

    assert!(doctor_kinds(&weave.primary).contains(&"marked-bare".to_owned()));
    assert!(doctor_kinds(&weave.seat).contains(&"marked-bare".to_owned()));
    assert!(!doctor_kinds(&weave.primary).contains(&"dangling-reference".to_owned()));
}

#[test]
fn doctor_fix_records_that_the_clone_has_a_working_copy() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_a_seat(tmp.path());
    mark_bare(&weave);

    let out = common::rwv()
        .args(["doctor", "--fix"])
        .current_dir(&weave.seat)
        .output()
        .unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    assert!(out.status.success(), "{said}");
    assert!(
        said.contains(
            "[fixed] core: github/org/widget: recorded that the clone has a working copy"
        ),
        "{said}"
    );
    assert_eq!(recorded_bare(&weave), "false");
    assert!(!doctor_kinds(&weave.primary).contains(&"marked-bare".to_owned()));
}

#[test]
fn a_verb_that_opens_the_clone_refuses_with_the_clone_and_the_fix() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_a_seat(tmp.path());
    mark_bare(&weave);

    for (dir, args) in [
        (&weave.seat, vec!["fetch"]),
        (&weave.seat, vec!["workweave", "delete", SEAT]),
        (&weave.primary, vec!["fetch"]),
    ] {
        let said = refusal_of(dir, &args);
        assert!(
            said.contains(&weave.clone.display().to_string()) && said.contains("rwv doctor --fix"),
            "rwv {args:?} in {dir:?}: {said}"
        );
        assert!(!said.contains("must be run in a work tree"), "{said}");
    }
}

#[test]
fn a_seat_whose_clone_was_marked_is_deleted_once_the_clone_is_mended() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_a_seat(tmp.path());
    mark_bare(&weave);
    common::rwv()
        .args(["doctor", "--fix"])
        .current_dir(&weave.seat)
        .assert()
        .success();

    common::rwv()
        .args(["workweave", "delete", SEAT, "--discard-uncommitted"])
        .current_dir(&weave.primary)
        .assert()
        .success();
    assert!(!weave.seat.exists());
}

#[test]
fn status_names_the_marked_member_by_its_state_in_text_and_json() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_a_seat(tmp.path());
    mark_bare(&weave);

    let text = common::rwv()
        .args(["status"])
        .current_dir(&weave.primary)
        .output()
        .unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&text.stdout),
        String::from_utf8_lossy(&text.stderr)
    );
    let row = said
        .lines()
        .find(|line| line.starts_with(MEMBER))
        .unwrap_or_else(|| panic!("no row for {MEMBER}:\n{said}"));
    assert!(row.contains("[no-working-copy]"), "{row}");
    assert!(
        !row.contains("[no-lock]") && !row.contains("[unreachable]"),
        "{row}"
    );
    assert!(said.contains("rwv doctor --fix"), "{said}");

    let json = common::rwv()
        .args(["status", "--json"])
        .current_dir(&weave.primary)
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    let repo = &json["repos"][0];
    assert_eq!(repo["path"], MEMBER);
    assert_eq!(repo["relation"], "no-working-copy");
    assert!(repo["lock_sha"].is_string(), "{repo}");
}
