//! What a verb's `Views` reads of a checkout, and what it keeps across a wait.

use crate::common;

use std::path::{Path, PathBuf};

use repoweave::vcs::RawRefName;

fn repo(root: &Path, name: &str) -> PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    common::git_in(&dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    common::git_in(&dir, &["add", "."]);
    common::git_in(&dir, &["commit", "-qm", "init"]);
    dir
}

fn advance(dir: &Path) {
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    common::git_in(dir, &["add", "."]);
    common::git_in(dir, &["commit", "-qm", "advance"]);
}

fn tip(views: &repoweave::views::Views, dir: &Path) -> String {
    let vcs = repoweave::git::git_vcs();
    views
        .store(vcs.as_ref(), dir)
        .unwrap()
        .resolved_tip(&RawRefName::new("main"))
        .unwrap()
        .id()
        .to_string()
}

#[test]
fn a_wait_over_one_checkout_reads_that_one_again_and_keeps_the_rest() {
    let tmp = common::tempdir().unwrap();
    let (a, b) = (repo(tmp.path(), "a"), repo(tmp.path(), "b"));
    let views = repoweave::views::Views::new();
    let (a_was, b_was) = (tip(&views, &a), tip(&views, &b));
    advance(&a);
    advance(&b);

    views.waited_over(std::slice::from_ref(&a));

    assert_ne!(
        tip(&views, &a),
        a_was,
        "the checkout waited over reads again"
    );
    assert_eq!(tip(&views, &b), b_was, "the other keeps what it held");
    views.waited();
    assert_ne!(
        tip(&views, &b),
        b_was,
        "a wait over everything reads every one again"
    );
}

#[test]
fn a_checkout_at_rest_whose_record_names_its_commit_stands_at_head() {
    let tmp = common::tempdir().unwrap();
    let dir = repo(tmp.path(), "a");
    let views = repoweave::views::Views::new();
    let vcs = repoweave::git::git_vcs();
    assert!(views.files_stand_at_head(vcs.as_ref(), &dir));

    advance(&dir);
    assert!(views.files_stand_at_head(vcs.as_ref(), &dir));
}

#[test]
fn a_branch_moved_from_another_checkout_does_not_stand_at_head() {
    let tmp = common::tempdir().unwrap();
    let main = repo(tmp.path(), "a");
    let seat = tmp.path().join("seat");
    common::git_in(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "seat",
            &seat.to_string_lossy(),
        ],
    );
    advance(&main);
    common::git_in(&main, &["update-ref", "refs/heads/seat", "main"]);
    let views = repoweave::views::Views::new();
    let vcs = repoweave::git::git_vcs();

    assert!(!views.files_stand_at_head(vcs.as_ref(), &seat));
}

#[test]
fn a_checkout_stopped_in_an_operation_does_not_stand_at_head() {
    let tmp = common::tempdir().unwrap();
    let dir = repo(tmp.path(), "a");
    common::git_in(&dir, &["checkout", "-q", "-b", "other"]);
    std::fs::write(dir.join("a.txt"), "other\n").unwrap();
    common::git_in(&dir, &["commit", "-qam", "other"]);
    common::git_in(&dir, &["checkout", "-q", "main"]);
    std::fs::write(dir.join("a.txt"), "main\n").unwrap();
    common::git_in(&dir, &["commit", "-qam", "main"]);
    let merged = crate::common::cleared_env::command("git")
        .args(["merge", "other"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!merged.status.success(), "fixture: the merge conflicts");
    let views = repoweave::views::Views::new();
    let vcs = repoweave::git::git_vcs();

    assert!(!views.files_stand_at_head(vcs.as_ref(), &dir));
    assert!(views
        .checkout(vcs.as_ref(), &dir)
        .unwrap()
        .mid_operation()
        .is_some());
}
