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

/// The subjects of the commits `tip` reaches that `main` never held.
fn never_held(dir: &Path, tip: &str) -> Vec<String> {
    let vcs = repoweave::git::git_vcs();
    let tip = repoweave::vcs::CommitId::parse(tip).unwrap();
    repoweave::views::Views::new()
        .never_held_by(vcs.as_ref(), dir, &RawRefName::new("main"), &tip)
        .unwrap()
        .into_iter()
        .map(|commit| commit.summary)
        .collect()
}

/// `main` left at a commit beside the two of `above`, which are on no branch.
fn left_two_commits(dir: &Path) -> (String, String) {
    let rev = |of: &str| common::git_in(dir, &["rev-parse", of]);
    common::git_in(dir, &["switch", "-q", "--detach"]);
    common::git_in(dir, &["commit", "-qm", "below", "--allow-empty"]);
    common::git_in(dir, &["commit", "-qm", "above", "--allow-empty"]);
    let (below, above) = (rev("HEAD~1"), rev("HEAD"));
    common::git_in(dir, &["switch", "-q", "main"]);
    (below, above)
}

#[test]
fn a_branch_held_what_its_log_stood_at_or_above_and_not_what_a_fetch_brought() {
    let tmp = common::tempdir().unwrap();
    let dir = repo(tmp.path(), "a");
    let (below, above) = left_two_commits(&dir);
    common::git_in(&dir, &["update-ref", "refs/remotes/origin/main", &above]);
    assert_eq!(never_held(&dir, &above), ["above", "below"]);

    common::git_in(&dir, &["reset", "-q", "--hard", &above]);
    common::git_in(&dir, &["reset", "-q", "--hard", "HEAD~2"]);
    assert_eq!(never_held(&dir, &above), [""; 0], "it stood at it");
    assert_eq!(never_held(&dir, &below), [""; 0], "it stood above it");

    common::git_in(&dir, &["reflog", "expire", "--expire=now", "--all"]);
    assert_eq!(never_held(&dir, &above), ["above", "below"]);
}

#[test]
fn a_restore_point_of_the_branch_is_a_witness_where_its_mark_says_the_branch_stood_there() {
    let tmp = common::tempdir().unwrap();
    let dir = repo(tmp.path(), "a");
    let (_, above) = left_two_commits(&dir);
    let short = &above[..12];
    for (kept, never) in [
        (format!("main/{short}"), 2),
        (format!("other/rebased-{short}"), 2),
        ("main/aborted".to_owned(), 2),
        (format!("main/rebased-{short}"), 0),
    ] {
        let name = format!("refs/rwv/backup/{kept}");
        common::git_in(&dir, &["update-ref", &name, &above]);
        assert_eq!(never_held(&dir, &above).len(), never, "{kept}");
    }
}

/// `main` moved to each of `tips`, oldest first, with the entry `message`.
fn moved(dir: &Path, tips: &[(&str, &str)]) {
    for (tip, message) in tips {
        common::git_in(dir, &["update-ref", "-m", message, "refs/heads/main", tip]);
    }
}

const TAKEN_IN: &str = "rwv: concluded";
const TAKEN_BACK: &str = "rwv: restored";

/// `main` at a commit of its own, `own`, rewritten as `now`, beside `one` and
/// `two`, the subjects of commits it never held.
fn own_and_foreign(dir: &Path) -> [String; 4] {
    let start = common::git_in(dir, &["rev-parse", "HEAD"]);
    let on_start = |subject: &str| {
        common::git_in(
            dir,
            &["commit-tree", "-p", &start, "-m", subject, "HEAD^{tree}"],
        )
    };
    let [own, now, one, two] = ["own", "now", "one", "two"].map(on_start);
    moved(dir, &[(&own, "commit"), (&now, "commit (amend)")]);
    [own, now, one, two]
}

#[test]
fn a_branch_never_held_what_an_abort_took_back() {
    let tmp = common::tempdir().unwrap();
    let dir = repo(tmp.path(), "a");
    let [own, now, one, two] = own_and_foreign(&dir);

    moved(&dir, &[(&one, TAKEN_IN)]);
    assert_eq!(never_held(&dir, &one), [""; 0], "it stands there");
    moved(&dir, &[(&now, TAKEN_BACK)]);
    assert_eq!(never_held(&dir, &one), ["one"]);

    moved(&dir, &[(&two, TAKEN_IN), (&now, TAKEN_BACK)]);
    assert_eq!(
        never_held(&dir, &one),
        ["one"],
        "the older abort still counts"
    );
    assert_eq!(never_held(&dir, &two), ["two"]);
    for held in [&own, &now] {
        assert_eq!(never_held(&dir, held), [""; 0], "held before both");
    }
}

#[test]
fn an_abort_inside_what_another_took_back_ends_where_its_own_operation_began() {
    let tmp = common::tempdir().unwrap();
    let dir = repo(tmp.path(), "a");
    let [own, now, one, two] = own_and_foreign(&dir);

    moved(
        &dir,
        &[
            (&one, TAKEN_IN),
            (&now, "rwv: moved"),
            (&two, TAKEN_IN),
            (&one, TAKEN_BACK),
            (&now, TAKEN_BACK),
        ],
    );

    assert_eq!(never_held(&dir, &one), ["one"]);
    assert_eq!(never_held(&dir, &two), ["two"]);
    for held in [&own, &now] {
        assert_eq!(never_held(&dir, held), [""; 0], "held before both");
    }
}

#[test]
fn where_the_log_lost_what_an_abort_put_back_nothing_older_counts_as_held() {
    let tmp = common::tempdir().unwrap();
    let dir = repo(tmp.path(), "a");
    let [own, now, one, _] = own_and_foreign(&dir);
    moved(&dir, &[(&one, TAKEN_IN), (&now, TAKEN_BACK)]);

    common::git_in(&dir, &["reflog", "delete", "refs/heads/main@{2}"]);

    assert_eq!(never_held(&dir, &one), ["one"]);
    assert_eq!(never_held(&dir, &own), ["own"]);
    assert_eq!(never_held(&dir, &now), [""; 0], "it stands there");
}
