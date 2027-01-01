//! `rwv abort` of a parked `land` gives the same verdict on every repo
//! whichever of the op's two workspaces it is invoked from.
//!
//! Which workspace abort runs in decides only which side's lines go
//! unlabeled.

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;

const PROJECT: &str = "app";
const LIB: &str = "local/owner/lib";

struct Side {
    root: PathBuf,
    project: PathBuf,
    lib: PathBuf,
}

struct Parked {
    _tmp: tempfile::TempDir,
    primary: Side,
    seat: Side,
}

#[derive(Clone, Copy, Debug)]
enum Invoked {
    Target,
    Workweave,
}

impl Parked {
    fn dir(&self, from: Invoked) -> &Path {
        match from {
            Invoked::Target => &self.primary.root,
            Invoked::Workweave => &self.seat.root,
        }
    }

    fn abort(&self, from: Invoked) -> Output {
        common::rwv()
            .arg("abort")
            .current_dir(self.dir(from))
            .output()
            .unwrap()
    }
}

fn side(root: PathBuf) -> Side {
    Side {
        project: root.join("projects").join(PROJECT),
        lib: common::under(&root, LIB),
        root,
    }
}

fn head(repo: &Path) -> String {
    common::git_in(repo, &["rev-parse", "HEAD"])
}

fn commit_file(repo: &Path, file: &str, text: &str, message: &str) {
    std::fs::write(repo.join(file), text).unwrap();
    common::git_in(repo, &["add", file]);
    common::git_in(repo, &["commit", "-m", message]);
}

fn succeed(dir: &Path, args: &[&str]) {
    let out = common::rwv().args(args).current_dir(dir).output().unwrap();
    assert!(
        out.status.success(),
        "rwv {args:?} in {} failed:\n{}",
        dir.display(),
        transcript(&out)
    );
}

fn transcript(out: &Output) -> String {
    format!(
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// A primary weave with one member, and a seat forked from it by `rwv
/// workweave create`. Both then commit to the same file of the member, and
/// the primary relocks, so the seat's `land` replays the primary's project
/// repo onto the seat and parks on the member's rebase conflict.
///
/// `seat_project_commit` gives the seat a project commit of its own, so the
/// replay rebases it into a commit only the seat's branch holds instead of
/// fast-forwarding the seat onto the primary's tip.
fn park(seat_project_commit: bool) -> Parked {
    let tmp = common::tempdir().unwrap();
    let upstream = tmp.path().join("upstream/owner/lib");
    std::fs::create_dir_all(&upstream).unwrap();
    common::git_in(&upstream, &["init", "-b", "main"]);
    commit_file(&upstream, "README.md", "init\n", "initial");

    let primary = side(tmp.path().join("ws"));
    common::git_in(
        tmp.path(),
        &[
            "clone",
            &common::file_url(&upstream),
            &primary.lib.to_string_lossy(),
        ],
    );
    std::fs::create_dir_all(&primary.project).unwrap();
    common::git_in(&primary.project, &["init", "-b", "main"]);
    common::record_trunk(&primary.project);
    common::set_up_lock_driver(&primary.project);
    std::fs::write(primary.project.join(".gitignore"), "*.code-workspace\n").unwrap();
    std::fs::write(
        primary.project.join("rwv.toml"),
        format!(
            "[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{}\"\nbranch = \"main\"\nrole = \"owned\"\n",
            common::file_url(&upstream)
        ),
    )
    .unwrap();
    std::fs::write(primary.root.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    common::pin_every_member(&primary.root);
    common::git_in(&primary.project, &["add", "-A"]);
    common::git_in(&primary.project, &["commit", "-m", "initial"]);

    succeed(
        &primary.root,
        &["workweave", "create", "--project", PROJECT, "s1"],
    );
    let seat = side(
        tmp.path()
            .join(".workweaves")
            .join(format!("{PROJECT}--s1")),
    );

    commit_file(&seat.lib, "c.txt", "seat\n", "seat: lib");
    if seat_project_commit {
        commit_file(&seat.project, "notes.txt", "seat\n", "seat: notes");
    }
    commit_file(&primary.lib, "c.txt", "primary\n", "primary: lib");
    succeed(&primary.root, &["lock"]);
    common::git_in(&primary.project, &["add", "rwv.lock"]);
    common::git_in(&primary.project, &["commit", "-m", "primary: relock"]);

    Parked {
        _tmp: tmp,
        primary,
        seat,
    }
}

struct PreOp {
    primary_lib: String,
    primary_project: String,
    seat_lib: String,
    seat_project: String,
}

fn pre_op(parked: &Parked) -> PreOp {
    PreOp {
        primary_lib: head(&parked.primary.lib),
        primary_project: head(&parked.primary.project),
        seat_lib: head(&parked.seat.lib),
        seat_project: head(&parked.seat.project),
    }
}

fn run_land_into_park(parked: &Parked) {
    let out = common::rwv()
        .args(["land", "--history", "linear"])
        .current_dir(&parked.seat.root)
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "the member conflict must park land:\n{}",
        transcript(&out)
    );
    assert!(parked.seat.root.join(".rwv-op").exists());
    assert!(parked.primary.root.join(common::OP_LEASE).exists());
}

fn assert_restored(parked: &Parked, pre: &PreOp, out: &Output) {
    for (repo, expected) in [
        (&parked.primary.lib, &pre.primary_lib),
        (&parked.primary.project, &pre.primary_project),
        (&parked.seat.lib, &pre.seat_lib),
        (&parked.seat.project, &pre.seat_project),
    ] {
        assert_eq!(
            &head(repo),
            expected,
            "{} must be back at its pre-op tip\n{}",
            repo.display(),
            transcript(out)
        );
    }
    assert!(!parked.seat.root.join(".rwv-op").exists());
    assert!(!parked.primary.root.join(common::OP_LEASE).exists());
}

fn abort_restores_both_workspaces(from: Invoked) {
    let parked = park(false);
    let pre = pre_op(&parked);
    run_land_into_park(&parked);
    assert_ne!(
        head(&parked.seat.project),
        pre.seat_project,
        "replay must have moved the seat's project repo, or no restore is \
         under test"
    );

    let out = parked.abort(from);
    assert!(out.status.success(), "{from:?}:\n{}", transcript(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let seat_label = match from {
        Invoked::Target => "[source] ",
        Invoked::Workweave => "",
    };
    for (line, said) in [
        (format!("  {seat_label}projects/{PROJECT}: "), "restored"),
        (
            format!("  {seat_label}{LIB}: "),
            "canceled the rebase in progress",
        ),
    ] {
        assert!(
            stdout
                .lines()
                .any(|l| l.starts_with(&line) && l.contains(said)),
            "{from:?}: expected the line {line:?}\n{}",
            transcript(&out)
        );
    }
    if let Invoked::Target = from {
        assert!(
            !stdout.contains("[target]"),
            "invoked from the target, no line may call a repo the target's:\n{}",
            transcript(&out)
        );
    }
    assert_restored(&parked, &pre, &out);
}

#[test]
fn abort_from_the_target_restores_both_workspaces() {
    abort_restores_both_workspaces(Invoked::Target);
}

#[test]
fn abort_from_the_workweave_restores_both_workspaces() {
    abort_restores_both_workspaces(Invoked::Workweave);
}

/// The target's project repo is moved, by hand, onto the commit the seat's
/// replay rebased its own project commit into. That commit is in the seat's
/// replay journal, but the op never put the target there: from either side
/// the seat's journal does not attribute it, so abort does not restore it,
/// and since the landing never fast-forwarded the target it is left where it
/// stands rather than refused.
fn target_at_the_seats_journaled_tip_is_left(from: Invoked) {
    let parked = park(true);
    let pre = pre_op(&parked);
    run_land_into_park(&parked);
    let journaled = head(&parked.seat.project);
    assert_ne!(journaled, pre.seat_project);
    assert_ne!(journaled, pre.primary_project);
    common::git_in(&parked.primary.project, &["merge", "--ff-only", &journaled]);

    let out = parked.abort(from);
    assert!(out.status.success(), "{from:?}:\n{}", transcript(&out));
    let target_label = match from {
        Invoked::Target => "",
        Invoked::Workweave => "[target] ",
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let left = format!("  {target_label}projects/{PROJECT}: left at ");
    assert!(
        stdout.lines().any(|l| l.starts_with(&left)),
        "{from:?}: expected {left:?}\n{}",
        transcript(&out)
    );
    assert_eq!(
        head(&parked.primary.project),
        journaled,
        "a repo the op never moved keeps its tip"
    );
    assert_eq!(head(&parked.seat.project), pre.seat_project);
}

#[test]
fn from_the_target_its_tip_at_the_seats_journaled_tip_is_left() {
    target_at_the_seats_journaled_tip_is_left(Invoked::Target);
}

#[test]
fn from_the_workweave_the_targets_tip_at_its_journaled_tip_is_left() {
    target_at_the_seats_journaled_tip_is_left(Invoked::Workweave);
}

/// What `path` holds in each restore point abort printed a show line for: each
/// line run as printed names `path`, and run again for it prints its version.
fn shown_backups(out: &Output, path: &str) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut shown = String::new();
    for line in stdout.lines() {
        let Some((_, show)) = line.split_once("kept as restore point ") else {
            continue;
        };
        let Some((_, show)) = show.split_once("this shows it: ") else {
            panic!("{}", transcript(out));
        };
        for command in show.split(", ") {
            let words: Vec<&str> = command.split_whitespace().collect();
            assert_eq!(words[0], "rwv", "{command}");
            let listed = common::rwv().args(&words[1..]).output().unwrap();
            assert!(listed.status.success(), "{command}: {listed:?}");
            if !String::from_utf8_lossy(&listed.stdout).contains(path) {
                continue;
            }
            let held = common::rwv()
                .args(&words[1..])
                .args(["--", path])
                .output()
                .unwrap();
            assert!(held.status.success(), "{command} -- {path}: {held:?}");
            shown.push_str(&String::from_utf8_lossy(&held.stdout));
            shown.push('\n');
        }
    }
    shown
}

/// A commit the operator makes in the project repo while the landing stands
/// stopped in the member: no stop of the landing's stands in the project
/// repo, whose replay it had finished, so the commit is not the operation's
/// and abort leaves it where it stands, from either workspace, while it
/// cancels the member's stop, keeping its files as a restore point.
fn a_commit_beside_the_stop_is_left_where_it_stands(from: Invoked) {
    let parked = park(false);
    let pre = pre_op(&parked);
    run_land_into_park(&parked);
    commit_file(
        &parked.seat.project,
        "hand.txt",
        "hand\n",
        "HAND commit beside the stop",
    );
    let hand = head(&parked.seat.project);

    let out = parked.abort(from);
    assert!(out.status.success(), "{from:?}:\n{}", transcript(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let seat_label = match from {
        Invoked::Target => "[source] ",
        Invoked::Workweave => "",
    };
    for (line, said) in [
        (
            format!("  {seat_label}projects/{PROJECT}: left at "),
            "which this operation did not write",
        ),
        (
            format!("  {seat_label}{LIB}: what abort discarded is kept as restore point"),
            "canceled the rebase in progress",
        ),
    ] {
        assert!(
            stdout
                .lines()
                .any(|l| l.starts_with(&line) && l.contains(said)),
            "{from:?}: expected the line {line:?}\n{}",
            transcript(&out)
        );
    }
    assert_eq!(head(&parked.seat.project), hand, "{}", transcript(&out));
    for (repo, expected) in [
        (&parked.primary.lib, &pre.primary_lib),
        (&parked.primary.project, &pre.primary_project),
        (&parked.seat.lib, &pre.seat_lib),
    ] {
        assert_eq!(&head(repo), expected, "{}", transcript(&out));
    }
    assert!(!parked.seat.root.join(".rwv-op").exists());
    assert!(!parked.primary.root.join(common::OP_LEASE).exists());
}

#[test]
fn from_the_workweave_a_commit_beside_the_stop_is_left_where_it_stands() {
    a_commit_beside_the_stop_is_left_where_it_stands(Invoked::Workweave);
}

#[test]
fn from_the_target_a_commit_beside_the_stop_is_left_where_it_stands() {
    a_commit_beside_the_stop_is_left_where_it_stands(Invoked::Target);
}

/// A conflict resolution the operator staged at the stop is kept as a restore point
/// by abort, typed in either workspace, before it cancels the stopped
/// operation.
fn a_staged_resolution_is_kept_as_a_backup(from: Invoked) {
    let parked = park(false);
    let pre = pre_op(&parked);
    run_land_into_park(&parked);
    std::fs::write(parked.seat.lib.join("c.txt"), "RESOLVED\n").unwrap();
    common::git_in(&parked.seat.lib, &["add", "c.txt"]);

    let out = parked.abort(from);
    assert!(out.status.success(), "{from:?}:\n{}", transcript(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .contains("what abort discarded is kept as restore point"),
        "{from:?}:\n{}",
        transcript(&out)
    );
    assert_restored(&parked, &pre, &out);
    assert!(
        shown_backups(&out, "c.txt").contains("RESOLVED"),
        "{from:?}: the printed show line returns the resolution\n{}",
        transcript(&out)
    );
}

#[test]
fn from_the_workweave_a_staged_resolution_is_kept_as_a_backup() {
    a_staged_resolution_is_kept_as_a_backup(Invoked::Workweave);
}

#[test]
fn from_the_target_a_staged_resolution_is_kept_as_a_backup() {
    a_staged_resolution_is_kept_as_a_backup(Invoked::Target);
}

/// An edit left uncommitted in a tracked file of a checkout the landing moved
/// is kept as a restore point by abort typed in either workspace, before the reset
/// that would discard it.
fn an_uncommitted_edit_is_kept_as_a_backup(from: Invoked) {
    let parked = park(false);
    let pre = pre_op(&parked);
    run_land_into_park(&parked);
    std::fs::write(
        parked.seat.project.join(".gitignore"),
        "EDITED at the stop\n",
    )
    .unwrap();

    let out = parked.abort(from);
    assert!(out.status.success(), "{from:?}:\n{}", transcript(&out));
    let seat_label = match from {
        Invoked::Target => "[source] ",
        Invoked::Workweave => "",
    };
    let line = format!("  {seat_label}projects/{PROJECT}: ");
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .any(|l| l.starts_with(&line)
                && l.contains("what abort discarded is kept as restore point")),
        "{from:?}: expected {line:?}\n{}",
        transcript(&out)
    );
    assert_restored(&parked, &pre, &out);
    assert!(
        shown_backups(&out, ".gitignore").contains("EDITED at the stop"),
        "{from:?}: the printed show line returns the edit\n{}",
        transcript(&out)
    );
}

#[test]
fn from_the_workweave_an_uncommitted_edit_is_kept_as_a_backup() {
    an_uncommitted_edit_is_kept_as_a_backup(Invoked::Workweave);
}

#[test]
fn from_the_target_an_uncommitted_edit_is_kept_as_a_backup() {
    an_uncommitted_edit_is_kept_as_a_backup(Invoked::Target);
}

/// A member whose folder in the seat was deleted while the landing stood
/// stopped, and whose starting state the landing filed, is named in the last
/// line as left; the abort still ends the operation.
#[test]
fn a_member_deleted_during_the_stop_is_named_in_the_last_line() {
    let parked = park(false);
    run_land_into_park(&parked);
    std::fs::remove_dir_all(&parked.seat.lib).unwrap();

    let out = parked.abort(Invoked::Workweave);
    assert!(out.status.success(), "{}", transcript(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.ends_with(&format!(
            "rwv abort: done: every other repo the operation moved is back as it was; left \
             where each stands: {LIB} (its checkout is missing)\n"
        )),
        "{}",
        transcript(&out)
    );
}
