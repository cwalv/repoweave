//! A seat holds an owned generated file untracked, and the branch it lands
//! into or syncs from comes to track the same bytes.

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

fn succeed(args: &[&str], dir: &Path) -> String {
    let out = run(args, dir);
    assert!(
        out.status.success(),
        "`rwv {}` failed; {}",
        args.join(" "),
        describe(&out)
    );
    describe(&out)
}

struct Fixture {
    _ws: common::PushWorkspace,
    seat: PathBuf,
    generated: String,
}

fn fixture() -> Fixture {
    let ws = common::build_workspace(PROJECT, &[(LIB, "owned")]);
    let root = ws.workspace.clone();
    succeed(&["doctor", "--fix"], &root);
    let generated = format!("{PROJECT}.code-workspace");
    let project = root.join("projects").join(PROJECT);
    assert!(
        project.join(&generated).is_file(),
        "fixture check: generated"
    );
    assert!(
        !common::git_in(&project, &["ls-files"]).contains(&generated),
        "fixture check: main does not track the generated file"
    );
    succeed(&["workweave", "create", "--project", PROJECT, "s"], &root);
    let seat = root
        .parent()
        .unwrap()
        .join(".workweaves")
        .join(format!("{PROJECT}--s"));
    let seat_project = seat.join("projects").join(PROJECT);
    assert_eq!(
        std::fs::read(seat_project.join(&generated)).unwrap(),
        std::fs::read(project.join(&generated)).unwrap(),
        "fixture check: the seat holds the same bytes"
    );
    common::git_in(&project, &["add", &generated]);
    common::git_in(
        &project,
        &["commit", "-q", "-m", "track the generated file"],
    );
    Fixture {
        _ws: ws,
        seat,
        generated,
    }
}

fn seat_project(f: &Fixture) -> PathBuf {
    f.seat.join("projects").join(PROJECT)
}

fn commit_seat_work(f: &Fixture) {
    let member = f.seat.join(LIB);
    std::fs::write(member.join("seat.txt"), "seat\n").unwrap();
    common::git_in(&member, &["add", "seat.txt"]);
    common::git_in(&member, &["commit", "-q", "-m", "seat work"]);
    succeed(&["lock", "--commit"], &f.seat);
}

fn assert_tracked_and_clean(f: &Fixture) {
    let project = seat_project(f);
    assert!(
        common::git_in(&project, &["ls-files"]).contains(&f.generated),
        "the seat's project repo does not track {}",
        f.generated
    );
    assert_eq!(common::git_in(&project, &["status", "--porcelain"]), "");
}

#[test]
fn a_sync_takes_in_a_target_that_tracks_the_generated_file_the_seat_holds_untracked() {
    let f = fixture();

    succeed(&["sync"], &f.seat);

    assert_tracked_and_clean(&f);
}

#[test]
fn a_landing_into_a_target_that_tracks_the_generated_file_the_seat_holds_untracked_completes() {
    let f = fixture();
    commit_seat_work(&f);

    succeed(&["land", "--history", "linear"], &f.seat);

    assert_tracked_and_clean(&f);
}

#[test]
fn a_sync_refuses_a_generated_file_held_untracked_with_other_bytes() {
    let f = fixture();
    let held = seat_project(&f).join(&f.generated);
    std::fs::write(&held, "{\"edited\": true}\n").unwrap();

    let out = run(&["sync"], &f.seat);

    assert!(!out.status.success(), "{}", describe(&out));
    assert!(describe(&out).contains(&f.generated), "{}", describe(&out));
    assert_eq!(
        std::fs::read_to_string(&held).unwrap(),
        "{\"edited\": true}\n",
        "the refused sync changed the held file"
    );
}

#[test]
fn update_leaves_the_project_repo_where_it_is() {
    let f = fixture();
    let project = seat_project(&f);
    let before = common::git_in(&project, &["rev-parse", "HEAD"]);

    succeed(&["update"], &f.seat);

    assert_eq!(common::git_in(&project, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        common::git_in(&project, &["status", "--porcelain"]),
        format!("?? {}", f.generated)
    );
}

fn park_a_landing_over_other_bytes(f: &Fixture) -> (String, String) {
    commit_seat_work(f);
    let project = seat_project(f);
    let before = common::git_in(&project, &["rev-parse", "HEAD"]);
    std::fs::write(project.join(&f.generated), "{\"edited\": true}\n").unwrap();
    let out = run(&["land", "--history", "linear"], &f.seat);
    assert!(!out.status.success(), "{}", describe(&out));
    assert!(
        describe(&out).contains("rwv land --continue"),
        "fixture check: the landing parks; {}",
        describe(&out)
    );
    (
        before,
        common::git_in(&f.seat.join(LIB), &["rev-parse", "HEAD"]),
    )
}

#[test]
fn abort_puts_back_a_landing_parked_on_a_generated_file_held_with_other_bytes() {
    let f = fixture();
    let (project_before, member_before) = park_a_landing_over_other_bytes(&f);

    succeed(&["abort"], &f.seat);

    let project = seat_project(&f);
    assert_eq!(
        common::git_in(&project, &["rev-parse", "HEAD"]),
        project_before
    );
    assert_eq!(
        common::git_in(&f.seat.join(LIB), &["rev-parse", "HEAD"]),
        member_before
    );
    assert_eq!(
        std::fs::read_to_string(project.join(&f.generated)).unwrap(),
        "{\"edited\": true}\n"
    );
    assert_eq!(
        common::git_in(&project, &["status", "--porcelain"]),
        format!("?? {}", f.generated)
    );
}

#[test]
fn a_landing_parked_on_a_generated_file_held_with_other_bytes_continues_once_it_is_removed() {
    let f = fixture();
    park_a_landing_over_other_bytes(&f);
    std::fs::remove_file(seat_project(&f).join(&f.generated)).unwrap();

    succeed(&["land", "--continue"], &f.seat);

    assert_tracked_and_clean(&f);
}

fn killed_after_the_clear(f: &Fixture, args: &[&str]) {
    let mut command = common::rwv_std();
    command.args(args).current_dir(&f.seat);
    let held = common::pause::Paused::spawn(command, "cleared", &f._ws._tmp.path().join("pause"))
        .unwrap_or_else(|e| panic!("{e}"));
    held.kill();
    assert!(
        !seat_project(f).join(&f.generated).exists(),
        "fixture check: the kill came after the clear"
    );
}

fn assert_put_back(f: &Fixture, project_before: &str) {
    let project = seat_project(f);
    assert_eq!(
        common::git_in(&project, &["rev-parse", "HEAD"]),
        project_before
    );
    let primary = f
        ._ws
        .workspace
        .join("projects")
        .join(PROJECT)
        .join(&f.generated);
    assert_eq!(
        std::fs::read(project.join(&f.generated)).unwrap(),
        std::fs::read(primary).unwrap(),
        "abort did not put the cleared file back as it stood"
    );
    assert_eq!(
        common::git_in(&project, &["status", "--porcelain"]),
        format!("?? {}", f.generated)
    );
}

#[test]
fn abort_after_a_landing_killed_between_the_clear_and_the_move_puts_the_file_back() {
    let f = fixture();
    commit_seat_work(&f);
    let before = common::git_in(&seat_project(&f), &["rev-parse", "HEAD"]);
    killed_after_the_clear(&f, &["land", "--history", "linear"]);

    succeed(&["abort"], &f.seat);

    assert_put_back(&f, &before);
}

#[test]
fn a_landing_killed_between_the_clear_and_the_move_continues() {
    let f = fixture();
    commit_seat_work(&f);
    killed_after_the_clear(&f, &["land", "--history", "linear"]);

    succeed(&["land", "--continue"], &f.seat);

    assert_tracked_and_clean(&f);
}

#[test]
fn abort_after_a_sync_killed_between_the_clear_and_the_move_puts_the_file_back() {
    let f = fixture();
    let before = common::git_in(&seat_project(&f), &["rev-parse", "HEAD"]);
    killed_after_the_clear(&f, &["sync"]);

    succeed(&["abort"], &f.seat);

    assert_put_back(&f, &before);
}

#[test]
fn a_sync_killed_between_the_clear_and_the_move_continues() {
    let f = fixture();
    killed_after_the_clear(&f, &["sync"]);

    succeed(&["sync", "--continue"], &f.seat);

    assert_tracked_and_clean(&f);
}
