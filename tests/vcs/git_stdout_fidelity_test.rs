//! git's stdout is data, and the seam must not edit it on the way through.

use crate::common;

use std::path::Path;

use repoweave::manifest::Role;

const LEADING_SPACE: &str = " leading-space.txt";

fn repo_with_one_commit(root: &Path) {
    common::git_in(root, &["init", "-q", "-b", "main"]);
    std::fs::write(root.join("keep.txt"), "one\n").unwrap();
    std::fs::write(root.join(LEADING_SPACE), "one\n").unwrap();
    common::git_in(root, &["add", "."]);
    common::git_in(root, &["commit", "-qm", "init"]);
}

fn commit_edit_to_leading_space_file(root: &Path) {
    std::fs::write(root.join(LEADING_SPACE), "two\n").unwrap();
    common::git_in(root, &["commit", "-qam", "edit"]);
}

#[test]
fn a_changed_path_keeps_its_leading_whitespace() {
    let tmp = common::tempdir().unwrap();
    let repo = tmp.path();
    repo_with_one_commit(repo);
    let vcs = repoweave::git::git_vcs();
    let from = repoweave::views::Views::new().head(&*vcs, repo).unwrap();
    commit_edit_to_leading_space_file(repo);
    let to = repoweave::views::Views::new().head(&*vcs, repo).unwrap();

    assert_eq!(
        vcs.open_store(repo)
            .unwrap()
            .history()
            .changed_paths(from.id(), to.id())
            .unwrap(),
        vec![LEADING_SPACE.to_owned()]
    );
}

#[test]
fn a_moved_member_reshares_the_file_whose_name_begins_with_whitespace() {
    let tmp = common::tempdir().unwrap();
    let repo = tmp.path();
    repo_with_one_commit(repo);
    let vcs = repoweave::git::git_vcs();
    let from = repoweave::views::Views::new().head(&*vcs, repo).unwrap();
    commit_edit_to_leading_space_file(repo);

    let settled = repoweave::settle::settle_moved(
        vcs.as_ref(),
        &repoweave::views::Views::new(),
        repo,
        Role::Reference,
        repoweave::settle::Moved::From(&from),
    )
    .unwrap();

    let placement = settled.files.expect("git answers population questions");
    assert_eq!(
        placement.reflinked + placement.hardlinked + placement.written,
        1,
        "the rewritten file with a leading-space name is counted"
    );
}

#[test]
fn a_directory_whose_git_entry_is_invalid_is_not_a_repo_inside_an_enclosing_one() {
    let tmp = common::tempdir().unwrap();
    let outer = tmp.path();
    repo_with_one_commit(outer);
    let inner = outer.join("inner");
    std::fs::create_dir_all(inner.join(".git")).unwrap();

    let vcs = repoweave::git::git_vcs();
    assert!(vcs.open(outer).is_ok());
    assert!(!vcs.open(&inner).is_ok());
}
