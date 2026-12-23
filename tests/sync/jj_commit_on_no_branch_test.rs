//! A commit made with jj on no bookmark is work: a removal of the clone that
//! alone holds it refuses and names it. What git let go, what was abandoned
//! and what jj makes for itself go with the clone without a word.

use crate::common;
use crate::common::jj_command::{commit_at, jj};
use jj_lib::object_id::ObjectId as _;
use pollster::FutureExt as _;
use repoweave::refusal::RefusalKind;
use std::path::{Path, PathBuf};
use std::process::Output;

const APP: &str = "github/acme/app";

struct Weave {
    _w: common::PushWorkspace,
    root: PathBuf,
    app: PathBuf,
}

/// A weave of one member that rwv has opened, so that its clone is jj's too.
fn weave() -> Weave {
    let w = common::build_workspace("proj", &[(APP, "owned")]);
    let root = w.workspace.clone();
    let app = common::under(&root, APP);
    succeed(&root, &["workweave", "create", "--project", "proj", "seat"]);
    assert!(app.join(".jj").exists(), "fixture: jj has the clone");
    Weave { _w: w, root, app }
}

fn seat(w: &Weave) -> PathBuf {
    w.root.parent().unwrap().join(".workweaves/proj--seat")
}

fn run(dir: &Path, args: &[&str]) -> Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

fn succeed(dir: &Path, args: &[&str]) -> String {
    let out = run(dir, args);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    common::cli::describe(&out)
}

/// A commit on `main` made with jj, which no bookmark names.
fn commit_with_jj(app: &Path, subject: &str) -> String {
    let main = common::git_in(app, &["rev-parse", "main"]);
    let mut made = String::new();
    jj(app, |repo| {
        let main = commit_at(repo, main.trim());
        let commit = repo
            .new_commit(vec![main.id().clone()], main.tree())
            .set_description(subject)
            .write()
            .block_on()
            .unwrap();
        made = commit.id().hex();
    });
    made
}

fn abandon(app: &Path, commit: &str) {
    jj(app, |repo| {
        let commit = commit_at(repo, commit);
        repo.record_abandoned_commit(&commit);
    });
}

fn delete_seat(w: &Weave) {
    succeed(
        &w.root,
        &["workweave", "delete", "--project", "proj", "seat"],
    );
}

#[test]
fn member_remove_names_a_commit_jj_made_on_no_branch_and_takes_the_clone_once_it_is_abandoned() {
    let w = weave();
    delete_seat(&w);
    let made = commit_with_jj(&w.app, "made with jj");

    let out = run(&w.root, &["member", "remove", APP, "--delete"]);

    let said = common::cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    let token = RefusalKind::DroppedRepoHasUniqueCommits.token();
    assert!(said.contains(&token), "{said}");
    let named = format!("commit {} on no branch (", &made[..12]);
    assert!(
        said.contains(&named) && said.contains(": made with jj)"),
        "{said}"
    );
    assert!(said.contains("branch <name> <commit>"), "{said}");
    assert!(said.contains("--discard-unpublished"), "{said}");
    assert!(w.app.is_dir());

    abandon(&w.app, &made);
    succeed(&w.root, &["member", "remove", APP, "--delete"]);
    assert!(!w.app.exists());
}

#[test]
fn a_landings_prune_keeps_a_clone_with_a_commit_jj_made_on_no_branch() {
    let w = weave();
    let made = commit_with_jj(&w.app, "made with jj");
    let seat = seat(&w);
    succeed(&seat, &["member", "remove", APP, "--delete"]);

    let said = succeed(&seat, &["land", "--allow-member-change", APP]);

    let named = format!("commit {} on no branch (", &made[..12]);
    assert!(said.contains(&named), "{said}");
    assert!(w.app.is_dir());
}

#[test]
fn a_landings_prune_takes_a_clone_with_nothing_but_what_jj_makes_for_itself() {
    let w = weave();
    let seat = seat(&w);
    succeed(&seat, &["member", "remove", APP, "--delete"]);
    succeed(&seat, &["land", "--allow-member-change", APP]);
    assert!(!w.app.exists());
}

#[test]
fn a_commit_amended_just_before_the_removal_goes_with_the_clone() {
    let w = weave();
    delete_seat(&w);
    std::fs::write(w.app.join("work.txt"), "work\n").unwrap();
    common::git_in(&w.app, &["add", "."]);
    common::git_in(&w.app, &["commit", "-q", "-m", "first said"]);
    succeed(&w.root, &["lock", "--commit"]);
    common::git_in(&w.app, &["commit", "-q", "--amend", "-m", "said better"]);
    common::git_in(&w.app, &["push", "-q", "origin", "main"]);

    succeed(&w.root, &["member", "remove", APP, "--delete"]);

    assert!(!w.app.exists());
}
