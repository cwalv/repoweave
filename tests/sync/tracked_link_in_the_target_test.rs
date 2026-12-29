//! A checkout tracks a symlink to a directory and the move replaces it by a
//! directory of that name, or the other way round. What lies behind the link
//! is not at the path the move writes.
#![cfg(unix)]

use std::path::{Path, PathBuf};

use crate::common;

const PROJECT: &str = "p";
const LIB: &str = "github/o/lib";

fn run(args: &[&str], dir: &Path) -> std::process::Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

fn describe(out: &std::process::Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn succeed(args: &[&str], dir: &Path) {
    let out = run(args, dir);
    assert!(
        out.status.success(),
        "`rwv {}` failed; {}",
        args.join(" "),
        describe(&out)
    );
}

fn commit(member: &Path, message: &str) {
    common::git_in(member, &["add", "-A"]);
    common::git_in(member, &["commit", "-q", "-m", message]);
}

fn write(member: &Path, path: &str, text: &str) {
    let at = member.join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, text).unwrap();
}

struct Fixture {
    _ws: common::PushWorkspace,
    root: PathBuf,
    seat: PathBuf,
}

impl Fixture {
    fn target(&self) -> PathBuf {
        self.root.join(LIB)
    }

    fn seat_member(&self) -> PathBuf {
        self.seat.join(LIB)
    }
}

fn fixture(target_tracks: impl Fn(&Path)) -> Fixture {
    let ws = common::build_workspace(PROJECT, &[(LIB, "owned")]);
    let root = ws.workspace.clone();
    succeed(&["doctor", "--fix"], &root);
    target_tracks(&root.join(LIB));
    succeed(&["lock", "--commit"], &root);
    succeed(&["workweave", "create", "--project", PROJECT, "s"], &root);
    let seat = root
        .parent()
        .unwrap()
        .join(".workweaves")
        .join(format!("{PROJECT}--s"));
    Fixture {
        _ws: ws,
        root,
        seat,
    }
}

fn a_link_to_a_folder_that_holds_the_file(target: &Path) {
    write(target, "d/real/f", "behind\n");
    std::os::unix::fs::symlink("real", target.join("d/link")).unwrap();
    commit(target, "a link");
}

fn a_link_to_a_folder_that_lacks_the_file(target: &Path) {
    write(target, "d/real/other", "other\n");
    std::os::unix::fs::symlink("real", target.join("d/link")).unwrap();
    commit(target, "a link");
}

fn the_link_becomes_a_folder(member: &Path) {
    common::git_in(member, &["rm", "-q", "d/link"]);
    write(member, "d/link/f", "landed\n");
    commit(member, "a folder in place of the link");
}

fn seat_holds_the_folder(f: &Fixture) {
    the_link_becomes_a_folder(&f.seat_member());
    succeed(&["lock", "--commit"], &f.seat);
}

#[test]
fn a_landing_that_replaces_a_tracked_link_by_a_folder_leaves_what_lies_behind_the_link() {
    let f = fixture(a_link_to_a_folder_that_holds_the_file);
    seat_holds_the_folder(&f);

    succeed(&["land", "--history", "linear"], &f.seat);

    let target = f.target();
    assert_eq!(
        std::fs::read_to_string(target.join("d/real/f")).unwrap(),
        "behind\n"
    );
    assert_eq!(
        std::fs::read_to_string(target.join("d/link/f")).unwrap(),
        "landed\n"
    );
    assert!(!target.join("d/link").is_symlink());
    assert_eq!(common::git_in(&target, &["status", "--porcelain"]), "");
}

#[test]
fn a_landing_that_replaces_a_tracked_link_by_a_folder_leaves_an_untracked_file_behind_the_link() {
    let f = fixture(a_link_to_a_folder_that_lacks_the_file);
    write(&f.target(), "d/real/f", "mine\n");
    seat_holds_the_folder(&f);

    succeed(&["land", "--history", "linear"], &f.seat);

    let target = f.target();
    assert_eq!(
        std::fs::read_to_string(target.join("d/real/f")).unwrap(),
        "mine\n"
    );
    assert_eq!(
        std::fs::read_to_string(target.join("d/link/f")).unwrap(),
        "landed\n"
    );
}

#[test]
fn a_sync_that_replaces_a_tracked_link_by_a_folder_leaves_what_lies_behind_the_link() {
    let f = fixture(a_link_to_a_folder_that_holds_the_file);
    the_link_becomes_a_folder(&f.target());
    succeed(&["lock", "--commit"], &f.root);

    succeed(&["sync"], &f.seat);

    let seat = f.seat_member();
    assert_eq!(
        std::fs::read_to_string(seat.join("d/real/f")).unwrap(),
        "behind\n"
    );
    assert_eq!(
        std::fs::read_to_string(seat.join("d/link/f")).unwrap(),
        "landed\n"
    );
    assert_eq!(common::git_in(&seat, &["status", "--porcelain"]), "");
}

#[test]
fn a_sync_that_replaces_a_tracked_link_by_a_folder_leaves_an_untracked_file_behind_the_link() {
    let f = fixture(a_link_to_a_folder_that_lacks_the_file);
    write(&f.seat_member(), "d/real/f", "mine\n");
    the_link_becomes_a_folder(&f.target());
    succeed(&["lock", "--commit"], &f.root);

    succeed(&["sync"], &f.seat);

    let seat = f.seat_member();
    assert_eq!(
        std::fs::read_to_string(seat.join("d/real/f")).unwrap(),
        "mine\n"
    );
    assert_eq!(
        std::fs::read_to_string(seat.join("d/link/f")).unwrap(),
        "landed\n"
    );
}

#[test]
fn a_landing_that_replaces_a_tracked_folder_by_a_link_puts_the_link_there() {
    let f = fixture(|target| {
        write(target, "d/real/other", "other\n");
        write(target, "d/link/f", "was\n");
        commit(target, "a folder");
    });
    let member = f.seat_member();
    common::git_in(&member, &["rm", "-q", "-r", "d/link"]);
    std::os::unix::fs::symlink("real", member.join("d/link")).unwrap();
    commit(&member, "a link in place of the folder");
    succeed(&["lock", "--commit"], &f.seat);

    succeed(&["land", "--history", "linear"], &f.seat);

    let target = f.target();
    assert!(target.join("d/link").is_symlink());
    assert_eq!(common::git_in(&target, &["status", "--porcelain"]), "");
}

#[test]
fn a_landing_over_an_untracked_link_names_the_link_and_not_a_file_behind_it() {
    let f = fixture(|target| {
        write(target, "d/real/f", "behind\n");
        commit(target, "a folder");
    });
    let target = f.target();
    std::os::unix::fs::symlink("real", target.join("d/link")).unwrap();
    write(&f.seat_member(), "d/link/f", "landed\n");
    commit(&f.seat_member(), "a folder");
    succeed(&["lock", "--commit"], &f.seat);

    let out = run(&["land", "--history", "linear"], &f.seat);

    let told = describe(&out);
    assert!(!out.status.success(), "{told}");
    assert!(told.contains("d/link"), "{told}");
    assert!(!told.contains("d/link/f"), "{told}");
}
