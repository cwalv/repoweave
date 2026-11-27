//! `git status --porcelain` is a fixed-column grammar, and a checkout's view
//! reads its edits' next-commit and file sides from it.
//!
//! Porcelain v1 writes `XY<space>path`, where `X` is the index column and `Y`
//! the working-tree column, and a *leading space* is meaningful: `" M foo"` is
//! modified-but-not-staged. Trimming the output deletes that space on the
//! first record and leaves `"M foo"`, which is what a *staged* modification
//! looks like. Any reader that wants the staged/unstaged distinction therefore
//! cannot be built on trimmed output at all.
//!
//! Only one dirty file is planted in each fixture below, because the hazard
//! lives on the first record and a second entry would mask it.

use crate::common;

use std::path::Path;

/// A repo with one committed file, ready to be dirtied one way.
fn repo_with_one_commit(root: &Path) -> &Path {
    common::git_in(root, &["init", "-q"]);
    common::git_in(root, &["config", "user.email", "t@example.invalid"]);
    common::git_in(root, &["config", "user.name", "t"]);
    std::fs::write(root.join("tracked.txt"), "original\n").unwrap();
    common::git_in(root, &["add", "tracked.txt"]);
    common::git_in(root, &["commit", "-qm", "init"]);
    root
}

/// An unstaged modification is not a staged path.
///
/// The whole point. Porcelain reports this as `" M tracked.txt"`, and a reader
/// built on trimmed output sees `"M tracked.txt"` and reports it as staged —
/// which would make `doctor --fix`'s bundling refusal fire on a repo with
/// nothing staged at all, and would let the migration commit sweep up an edit
/// the operator never staged.
#[test]
fn an_unstaged_modification_is_not_reported_as_staged() {
    let tmp = common::tempdir().expect("tempdir");
    let repo = repo_with_one_commit(tmp.path());
    std::fs::write(repo.join("tracked.txt"), "edited\n").unwrap();

    let vcs = repoweave::git::git_vcs();
    assert_eq!(
        repoweave::views::Views::new()
            .checkout(&*vcs, repo)
            .map(|view| view.marked_for_next_commit())
            .expect("read staged paths"),
        Vec::<String>::new(),
        "an edit that was never `git add`ed is not staged"
    );
    assert!(
        repoweave::views::Views::new()
            .checkout(&*vcs, repo)
            .map(|view| view.reported().next().is_some())
            .expect("read status"),
        "the repo is still dirty — the point is which column says so"
    );

    // The same line, read by the listing that wants only the path. This is
    // the one shape where a trimming reader and a column-preserving one could
    // disagree about where the path starts, so it is pinned rather than
    // reasoned about: the path must come back whole and unprefixed.
    assert_eq!(
        repoweave::views::Views::new()
            .checkout(&*vcs, repo)
            .map(|view| view.reported_paths())
            .expect("read dirty names"),
        vec!["tracked.txt".to_owned()],
        "the dirt listing reports the path itself, not a status-shifted slice"
    );
}

/// A staged modification is reported, so the test above is not passing
/// because the view marks nothing for the next commit at all.
#[test]
fn a_staged_modification_is_reported_as_staged() {
    let tmp = common::tempdir().expect("tempdir");
    let repo = repo_with_one_commit(tmp.path());
    std::fs::write(repo.join("tracked.txt"), "edited\n").unwrap();
    common::git_in(repo, &["add", "tracked.txt"]);

    assert_eq!(
        repoweave::views::Views::new()
            .checkout(&*repoweave::git::git_vcs(), repo)
            .map(|view| view.marked_for_next_commit())
            .expect("read staged paths"),
        vec!["tracked.txt".to_owned()],
        "a staged edit is staged"
    );
}

/// An untracked file is dirt but is not staged.
///
/// Its index column is `?`, which is neither "staged" nor a space, so it is
/// the one entry a column test could plausibly get backwards.
#[test]
fn an_untracked_file_is_dirty_but_not_staged() {
    let tmp = common::tempdir().expect("tempdir");
    let repo = repo_with_one_commit(tmp.path());
    std::fs::write(repo.join("scratch.txt"), "new\n").unwrap();

    let vcs = repoweave::git::git_vcs();
    assert_eq!(
        repoweave::views::Views::new()
            .checkout(&*vcs, repo)
            .map(|view| view.marked_for_next_commit())
            .expect("read staged paths"),
        Vec::<String>::new(),
        "an untracked file has never been staged"
    );
    assert_eq!(
        repoweave::views::Views::new()
            .checkout(&*vcs, repo)
            .map(|view| view.reported_paths())
            .expect("read dirty names"),
        vec!["scratch.txt".to_owned()],
        "but it is dirt, and the untracked-inclusive listing reports it"
    );
    assert_eq!(
        repoweave::views::Views::new()
            .checkout(&*vcs, repo)
            .map(|view| view.tracked_paths())
            .expect("read tracked dirty names"),
        Vec::<String>::new(),
        "and the tracked-only listing does not"
    );
}

/// A staged rename changes two paths, and every listing reports both: a
/// commit of what is staged deletes the old name as it adds the new, so a
/// commit of the post-rename name alone would keep the old one.
#[test]
fn a_staged_rename_reads_differently_to_each_listing() {
    let tmp = common::tempdir().expect("tempdir");
    let repo = repo_with_one_commit(tmp.path());
    common::git_in(repo, &["mv", "tracked.txt", "renamed.txt"]);

    let vcs = repoweave::git::git_vcs();
    for listing in [
        repoweave::views::Views::new()
            .checkout(&*vcs, repo)
            .map(|view| view.marked_for_next_commit())
            .expect("read staged paths"),
        repoweave::views::Views::new()
            .checkout(&*vcs, repo)
            .map(|view| view.reported_paths())
            .expect("read dirty names"),
        repoweave::views::Views::new()
            .checkout(&*vcs, repo)
            .map(|view| view.tracked_paths())
            .expect("read tracked dirty names"),
    ] {
        let mut names = listing.clone();
        names.sort();
        assert_eq!(
            names,
            vec!["renamed.txt".to_owned(), "tracked.txt".to_owned()],
            "a rename leaves both its names changed, got {listing:?}"
        );
    }
}

/// A path git would quote in line-oriented status comes back as the name
/// itself, so a caller comparing it against a file it owns can match.
#[test]
fn a_dirty_path_comes_back_unquoted() {
    let tmp = common::tempdir().expect("tempdir");
    let repo = repo_with_one_commit(tmp.path());
    std::fs::write(repo.join("caf\u{e9}.txt"), "new\n").unwrap();

    assert_eq!(
        repoweave::views::Views::new()
            .checkout(&*repoweave::git::git_vcs(), repo)
            .map(|view| view.reported_paths())
            .expect("read dirty names"),
        vec!["caf\u{e9}.txt".to_owned()],
    );
}
