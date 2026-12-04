//! A member's checkout records what its last settle brought its files to, and
//! a settle after an operation that wrote nothing in the member reads no file
//! list while that record still names the member's role and commit.
#![cfg(unix)]

use crate::common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use repoweave::manifest::Role;
use repoweave::settle::{settle, settle_moved, Moved};

fn member(root: &Path) -> PathBuf {
    let dir = root.join("member");
    std::fs::create_dir_all(&dir).unwrap();
    common::git_in(&dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    common::git_in(&dir, &["add", "."]);
    common::git_in(&dir, &["commit", "-qm", "init"]);
    dir
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn make_writable(path: &Path) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
}

fn record_of(dir: &Path) -> PathBuf {
    PathBuf::from(common::git_in(dir, &["rev-parse", "--absolute-git-dir"])).join("rwv-settled")
}

fn settle_after(dir: &Path, role: Role, moved: Moved<'_>) -> usize {
    let vcs = repoweave::git::git_vcs();
    settle_moved(
        vcs.as_ref(),
        &repoweave::views::Views::new(),
        dir,
        role,
        moved,
    )
    .unwrap()
    .permissions
}

#[test]
fn a_settle_records_the_role_and_commit_it_settled() {
    let tmp = common::tempdir().unwrap();
    let dir = member(tmp.path());
    assert!(!record_of(&dir).exists());

    settle(repoweave::git::git_vcs().as_ref(), &dir, Role::Reference).unwrap();

    let head = common::git_in(&dir, &["rev-parse", "HEAD"]);
    assert_eq!(
        std::fs::read_to_string(record_of(&dir)).unwrap(),
        format!("{head} read-only\n")
    );
}

#[test]
fn an_operation_that_wrote_nothing_leaves_files_of_a_settled_member_as_they_are() {
    let tmp = common::tempdir().unwrap();
    let dir = member(tmp.path());
    settle(repoweave::git::git_vcs().as_ref(), &dir, Role::Reference).unwrap();
    make_writable(&dir.join("a.txt"));

    assert_eq!(settle_after(&dir, Role::Reference, Moved::Not), 0);

    assert_eq!(mode(&dir.join("a.txt")), 0o644);
}

#[test]
fn an_operation_that_may_have_written_settles_a_settled_member() {
    let tmp = common::tempdir().unwrap();
    let dir = member(tmp.path());
    let vcs = repoweave::git::git_vcs();
    settle(vcs.as_ref(), &dir, Role::Reference).unwrap();
    make_writable(&dir.join("a.txt"));
    let head = repoweave::views::Views::new()
        .head(vcs.as_ref(), &dir)
        .unwrap();

    assert_eq!(settle_after(&dir, Role::Reference, Moved::From(&head)), 1);
    assert_eq!(mode(&dir.join("a.txt")), 0o444);

    make_writable(&dir.join("a.txt"));
    assert_eq!(settle_after(&dir, Role::Reference, Moved::Unknown), 1);
    assert_eq!(mode(&dir.join("a.txt")), 0o444);
}

#[test]
fn a_role_the_record_does_not_name_is_settled() {
    let tmp = common::tempdir().unwrap();
    let dir = member(tmp.path());
    settle(repoweave::git::git_vcs().as_ref(), &dir, Role::Reference).unwrap();

    assert_eq!(settle_after(&dir, Role::Owned, Moved::Not), 1);
    assert_eq!(mode(&dir.join("a.txt")), 0o644);
    assert_eq!(settle_after(&dir, Role::Reference, Moved::Not), 1);
    assert_eq!(mode(&dir.join("a.txt")), 0o444);
}

#[test]
fn a_commit_the_record_does_not_name_is_settled() {
    let tmp = common::tempdir().unwrap();
    let dir = member(tmp.path());
    settle(repoweave::git::git_vcs().as_ref(), &dir, Role::Reference).unwrap();
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    common::git_in(&dir, &["add", "."]);
    common::git_in(&dir, &["commit", "-qm", "moved by git"]);

    assert_eq!(settle_after(&dir, Role::Reference, Moved::Not), 1);
    assert_eq!(mode(&dir.join("b.txt")), 0o444);
}

#[test]
fn a_record_that_is_absent_or_does_not_read_is_settled() {
    let tmp = common::tempdir().unwrap();
    let dir = member(tmp.path());
    settle(repoweave::git::git_vcs().as_ref(), &dir, Role::Reference).unwrap();

    for damage in [None, Some("garbage\n")] {
        make_writable(&dir.join("a.txt"));
        match damage {
            None => std::fs::remove_file(record_of(&dir)).unwrap(),
            Some(text) => std::fs::write(record_of(&dir), text).unwrap(),
        }

        assert_eq!(
            settle_after(&dir, Role::Reference, Moved::Not),
            1,
            "{damage:?}"
        );
        assert_eq!(mode(&dir.join("a.txt")), 0o444);
    }
}

#[test]
fn a_settle_that_finds_its_record_current_does_not_rewrite_it() {
    let tmp = common::tempdir().unwrap();
    let dir = member(tmp.path());
    let vcs = repoweave::git::git_vcs();
    settle(vcs.as_ref(), &dir, Role::Reference).unwrap();
    let written = std::fs::metadata(record_of(&dir))
        .unwrap()
        .modified()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));

    settle(vcs.as_ref(), &dir, Role::Reference).unwrap();

    assert_eq!(
        std::fs::metadata(record_of(&dir))
            .unwrap()
            .modified()
            .unwrap(),
        written
    );
}
