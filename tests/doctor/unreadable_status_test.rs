//! A checkout whose status cannot be read refuses with the cause of the failed
//! read. It is never called dirty, and no choice offered for dirty edits is
//! printed for it.

use std::path::{Path, PathBuf};

use crate::common;
use crate::marked_bare_test::{weave_with_a_seat, Weave, MEMBER};

fn commit_in_seat(weave: &Weave) {
    let member = weave.seat.join(MEMBER);
    std::fs::write(member.join("feature.txt"), "feature\n").unwrap();
    common::git_in(&member, &["add", "."]);
    common::git_in(&member, &["commit", "-m", "feature"]);
}

fn tip(dir: &Path) -> String {
    common::git_in(dir, &["rev-parse", "HEAD"])
}

fn corrupt_index(dir: &Path) {
    let index = PathBuf::from(common::git_in(dir, &["rev-parse", "--git-path", "index"]));
    std::fs::write(dir.join(index), "not an index").unwrap();
}

fn refusal(dir: &Path, args: &[&str]) -> String {
    let out = common::rwv().args(args).current_dir(dir).output().unwrap();
    assert!(!out.status.success(), "rwv {args:?} must refuse");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn assert_no_edits_judgement(said: &str) {
    for absent in ["edits dirty", "unreadable)", "add --all", "stash"] {
        assert!(!said.contains(absent), "`{absent}` in:\n{said}");
    }
}

#[test]
fn land_over_a_marked_bare_target_refuses_naming_the_state_and_moves_nothing() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_a_seat(tmp.path());
    commit_in_seat(&weave);
    let before = tip(&weave.clone);
    common::git_in(&weave.clone, &["config", "core.bare", "true"]);

    let said = refusal(&weave.seat, &["land"]);

    assert!(
        said.contains(&weave.clone.display().to_string())
            && said.contains("is recorded as having none")
            && said.contains("rwv doctor --fix"),
        "{said}"
    );
    assert_no_edits_judgement(&said);

    common::rwv()
        .args(["doctor", "--fix"])
        .current_dir(&weave.seat)
        .assert()
        .success();
    assert_eq!(tip(&weave.clone), before);
    common::rwv()
        .args(["land"])
        .current_dir(&weave.seat)
        .assert()
        .success();
    assert_eq!(tip(&weave.clone), tip(&weave.seat.join(MEMBER)));
}

#[test]
fn land_over_a_target_whose_index_does_not_read_refuses_with_the_read_failure() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_a_seat(tmp.path());
    commit_in_seat(&weave);
    let before = tip(&weave.clone);
    corrupt_index(&weave.clone);

    let said = refusal(&weave.seat, &["land"]);

    assert!(
        said.contains(&weave.clone.display().to_string()) && said.contains("index"),
        "{said}"
    );
    assert_no_edits_judgement(&said);
    assert_eq!(tip(&weave.clone), before);
}

#[test]
fn land_from_a_source_whose_index_does_not_read_refuses_with_the_read_failure() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_a_seat(tmp.path());
    commit_in_seat(&weave);
    let member = weave.seat.join(MEMBER);
    let before = tip(&weave.clone);
    corrupt_index(&member);

    let said = refusal(&weave.seat, &["land", "--retire"]);

    assert!(
        said.contains(&member.display().to_string()) && said.contains("index"),
        "{said}"
    );
    assert_no_edits_judgement(&said);
    assert_eq!(tip(&weave.clone), before);
}

#[test]
fn land_retire_over_an_unlisted_checkout_that_does_not_read_refuses_with_the_read_failure() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_a_seat(tmp.path());
    let stray = weave.seat.join("github/org/stray");
    std::fs::create_dir_all(&stray).unwrap();
    common::git_in(&stray, &["init", "-b", "main"]);
    corrupt_index(&stray);

    let said = refusal(&weave.seat, &["land", "--retire"]);

    assert!(
        said.contains(&stray.display().to_string()) && said.contains("index"),
        "{said}"
    );
    assert_no_edits_judgement(&said);
    assert!(weave.seat.exists());
}
