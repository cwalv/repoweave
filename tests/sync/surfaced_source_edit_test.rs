//! A `static-files` source is the operator's file, surfaced at the weave root
//! and written by no integration, so a verb that moves the project branch
//! treats an uncommitted edit to it as it treats any other edit in the
//! project repo: the verb refuses, naming the file, and the edit stays.

use std::path::{Path, PathBuf};

use crate::common;
use repoweave::diagnosis::State;

const MEMBER: &str = "github/acme/lib";
const NOTES: &str = "NOTES.md";
const EDIT: &str = "an edit not yet committed\n";

struct Weave {
    w: common::PushWorkspace,
    primary_project: PathBuf,
    seat: PathBuf,
}

impl Weave {
    fn seat_project(&self) -> PathBuf {
        self.seat.join("projects/app")
    }

    fn seat_notes(&self) -> PathBuf {
        self.seat_project().join(NOTES)
    }
}

fn rwv(dir: &Path, args: &[&str]) -> std::process::Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

fn said(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let out = rwv(dir, args);
    assert!(out.status.success(), "rwv {args:?}: {}", said(&out));
    said(&out)
}

fn commit(dir: &Path, file: &str, text: &str, message: &str) {
    std::fs::write(dir.join(file), text).unwrap();
    common::git_in(dir, &["add", file]);
    common::git_in(dir, &["commit", "-q", "-m", message]);
}

/// A project surfacing its tracked `NOTES.md` at the weave root, and a seat
/// made from the primary on `main`.
fn weave() -> Weave {
    let w = common::build_workspace_with("app", &[(MEMBER, "owned")], Some("linear"));
    let primary_project = w.workspace.join("projects/app");
    let manifest = std::fs::read_to_string(primary_project.join("rwv.toml")).unwrap();
    std::fs::write(
        primary_project.join("rwv.toml"),
        format!("{manifest}\n[integrations.static-files]\nenabled = true\nfiles = [\"{NOTES}\"]\n"),
    )
    .unwrap();
    std::fs::write(primary_project.join(NOTES), "committed\n").unwrap();
    common::git_in(&primary_project, &["add", "-A"]);
    common::git_in(&primary_project, &["commit", "-q", "-m", "surface notes"]);
    ok(
        &w.workspace,
        &["workweave", "create", "--project", "app", "seat"],
    );
    let seat = w._tmp.path().join(".workweaves/app--seat");
    assert!(
        std::fs::symlink_metadata(seat.join(NOTES))
            .unwrap()
            .file_type()
            .is_symlink(),
        "fixture: the seat surfaces {NOTES}"
    );
    Weave {
        w,
        primary_project,
        seat,
    }
}

fn assert_refused_keeping(out: &std::process::Output, notes: &Path) {
    assert_eq!(out.status.code(), Some(1), "{}", said(out));
    assert!(said(out).contains(NOTES), "{}", said(out));
    assert_eq!(
        std::fs::read_to_string(notes).unwrap(),
        EDIT,
        "{}",
        said(out)
    );
}

#[test]
fn sync_refuses_over_an_edited_surfaced_source_and_keeps_the_edit() {
    let s = weave();
    std::fs::write(s.seat_notes(), EDIT).unwrap();
    commit(&s.primary_project, "other.txt", "x\n", "main moves");
    let before = common::git_in(s.seat_project(), &["rev-parse", "HEAD"]);

    let out = rwv(&s.seat, &["sync"]);

    common::cli::refused(&out, State::EditsDirty);
    assert_refused_keeping(&out, &s.seat_notes());
    assert_eq!(
        common::git_in(s.seat_project(), &["rev-parse", "HEAD"]),
        before
    );
}

#[test]
fn the_edit_written_through_the_root_link_is_the_one_kept() {
    let s = weave();
    std::fs::write(s.seat.join(NOTES), EDIT).unwrap();
    commit(&s.primary_project, "other.txt", "x\n", "main moves");

    let out = rwv(&s.seat, &["sync"]);

    common::cli::refused(&out, State::EditsDirty);
    assert_refused_keeping(&out, &s.seat.join(NOTES));
}

#[test]
fn cherry_pick_refuses_over_an_edited_surfaced_source_and_keeps_the_edit() {
    let s = weave();
    ok(&s.w.workspace, &["branch", "create", "side", "--declared"]);
    commit(&s.primary_project, "port.txt", "port me\n", "port me");
    ok(&s.w.workspace, &["switch", "main"]);
    std::fs::write(s.seat_notes(), EDIT).unwrap();

    let out = rwv(&s.seat, &["cherry-pick", "side"]);

    common::cli::refused(&out, State::EditsDirty);
    assert_refused_keeping(&out, &s.seat_notes());
    assert!(!s.seat_project().join("port.txt").exists());
}

#[test]
fn land_refuses_over_an_edited_surfaced_source_in_the_seat_and_keeps_the_edit() {
    let s = weave();
    commit(&s.seat.join(MEMBER), "work.txt", "work\n", "work");
    std::fs::write(s.seat_notes(), EDIT).unwrap();

    let out = rwv(&s.seat, &["land"]);

    common::cli::refused(&out, State::EditsDirty);
    assert_refused_keeping(&out, &s.seat_notes());
}

#[test]
fn land_refuses_over_an_edited_surfaced_source_in_the_target_and_keeps_the_edit() {
    let s = weave();
    commit(&s.seat.join(MEMBER), "work.txt", "work\n", "work");
    let target_notes = s.primary_project.join(NOTES);
    std::fs::write(&target_notes, EDIT).unwrap();

    let out = rwv(&s.seat, &["land"]);

    common::cli::refused(&out, State::EditsDirty);
    assert_refused_keeping(&out, &target_notes);
}

#[test]
fn sync_takes_in_once_the_edit_is_committed() {
    let s = weave();
    std::fs::write(s.seat_notes(), EDIT).unwrap();
    commit(&s.primary_project, "other.txt", "x\n", "main moves");
    common::git_in(s.seat_project(), &["commit", "-qam", "notes"]);

    ok(&s.seat, &["sync"]);

    assert_eq!(
        std::fs::read_to_string(s.seat_notes())
            .unwrap()
            .replace("\r\n", "\n"),
        EDIT,
        "the replayed commit is checked out as git writes it"
    );
    assert!(s.seat_project().join("other.txt").exists());
}

#[test]
fn an_intent_verbs_commit_leaves_an_edited_surfaced_source_uncommitted() {
    let s = weave();
    std::fs::write(s.seat_notes(), EDIT).unwrap();

    ok(&s.seat, &["member", "set-role", MEMBER, "reference"]);

    let committed = common::git_in(
        s.seat_project(),
        &["show", "--name-only", "--format=", "HEAD"],
    );
    assert!(committed.lines().any(|l| l == "rwv.toml"), "{committed}");
    assert!(!committed.lines().any(|l| l == NOTES), "{committed}");
    assert_eq!(std::fs::read_to_string(s.seat_notes()).unwrap(), EDIT);
    assert_eq!(
        common::git_in(s.seat_project(), &["diff", "--name-only"]),
        NOTES
    );
    assert_eq!(
        common::git_in(s.seat_project(), &["diff", "--cached", "--name-only"]),
        ""
    );
}

#[test]
fn a_setter_commits_the_file_it_newly_surfaces_and_no_other_edit() {
    let s = weave();
    std::fs::write(s.seat_notes(), EDIT).unwrap();
    std::fs::write(s.seat_project().join("EXTRA.md"), "extra\n").unwrap();

    ok(
        &s.seat,
        &[
            "integration",
            "set",
            "static-files",
            "files",
            "[\"NOTES.md\", \"EXTRA.md\"]",
        ],
    );

    let committed = common::git_in(
        s.seat_project(),
        &["show", "--name-only", "--format=", "HEAD"],
    );
    assert!(committed.lines().any(|l| l == "EXTRA.md"), "{committed}");
    assert!(!committed.lines().any(|l| l == NOTES), "{committed}");
    assert_eq!(
        common::git_in(s.seat_project(), &["diff", "--name-only"]),
        NOTES
    );
}
