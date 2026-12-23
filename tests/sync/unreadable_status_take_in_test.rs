//! A take-in over a checkout whose status does not read refuses with the
//! read's cause before it begins an operation: nothing moves, and nothing is
//! left to continue or abort.

use std::path::{Path, PathBuf};

use crate::common;

use common::{git_in, rwv, PushWorkspace};

const PROJECT: &str = "p";
const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";

fn commit_in(dir: &Path, file: &str) {
    std::fs::write(dir.join(file), file).unwrap();
    git_in(dir, &["add", file]);
    git_in(dir, &["commit", "-qm", file]);
}

fn tip(dir: &Path) -> String {
    git_in(dir, &["rev-parse", "HEAD"])
}

fn colleague_publishes(w: &PushWorkspace, bare: &Path, as_named: &str) {
    let other = w._tmp.path().join(as_named);
    git_in(
        w._tmp.path(),
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    commit_in(&other, "theirs");
    git_in(&other, &["push", "-q", "origin", "main"]);
}

/// Two members that each diverged from their upstream, the second holding an
/// edit and a setting under which its status fails while fetches and resets
/// still run.
fn diverged_with_an_unreadable_member() -> (PushWorkspace, [PathBuf; 2]) {
    let w = common::build_workspace(PROJECT, &[(APP, "owned"), (LIB, "owned")]);
    let members = [APP, LIB].map(|repo| w.workspace.join(repo));
    for (dir, repo) in members.iter().zip([APP, LIB]) {
        commit_in(dir, "ours");
        let bare = &w.manifest_bares.iter().find(|(p, _)| p == repo).unwrap().1;
        colleague_publishes(&w, bare, &repo.replace('/', "-"));
    }
    std::fs::write(members[1].join("ours"), "an edit nobody committed").unwrap();
    git_in(
        &members[1],
        &["config", "status.showUntrackedFiles", "no-such-setting"],
    );
    (w, members)
}

fn refuses_and_leaves_nothing_begun(w: &PushWorkspace, args: &[&str], checkouts: &[&Path]) {
    let before: Vec<String> = checkouts.iter().map(|dir| tip(dir)).collect();
    let out = rwv().args(args).current_dir(&w.workspace).output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);

    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("status.showuntrackedfiles"), "{said}");
    assert!(!said.contains("edits dirty"), "{said}");
    assert!(
        !w.workspace.join(".rwv-op").exists(),
        "an operation was begun:\n{said}"
    );
    let after: Vec<String> = checkouts.iter().map(|dir| tip(dir)).collect();
    assert_eq!(after, before, "{said}");
}

#[test]
fn update_remote_reset_begins_nothing_over_a_member_that_does_not_read() {
    let (w, [app, lib]) = diverged_with_an_unreadable_member();
    refuses_and_leaves_nothing_begun(
        &w,
        &[
            "update",
            "--remote",
            "--reset-to-upstream",
            APP,
            "--reset-to-upstream",
            LIB,
        ],
        &[&app, &lib],
    );
    assert_eq!(
        std::fs::read_to_string(lib.join("ours")).unwrap(),
        "an edit nobody committed"
    );
}

#[test]
fn update_remote_merge_begins_nothing_over_a_member_that_does_not_read() {
    let (w, [app, lib]) = diverged_with_an_unreadable_member();
    refuses_and_leaves_nothing_begun(
        &w,
        &["update", "--remote", "--merge-upstream"],
        &[&app, &lib],
    );
    assert_eq!(
        std::fs::read_to_string(lib.join("ours")).unwrap(),
        "an edit nobody committed"
    );
}

#[test]
fn pull_reset_begins_nothing_over_a_project_repo_that_does_not_read() {
    let w = common::build_workspace(PROJECT, &[(APP, "owned")]);
    let project = w.workspace.join("projects").join(PROJECT);
    let url = git_in(&project, &["remote", "get-url", "origin"]);
    colleague_publishes(&w, Path::new(&url), "project-colleague");
    commit_in(&project, "ours");
    std::fs::write(project.join("ours"), "an edit nobody committed").unwrap();
    git_in(
        &project,
        &["config", "status.showUntrackedFiles", "no-such-setting"],
    );

    refuses_and_leaves_nothing_begun(&w, &["pull", "--reset-to-upstream"], &[&project]);
    assert_eq!(
        std::fs::read_to_string(project.join("ours")).unwrap(),
        "an edit nobody committed"
    );
}
