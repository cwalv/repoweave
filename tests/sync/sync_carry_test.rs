//! A seat whose parent was rewritten under it (an amend, or a landing that
//! rebased) takes the parent in with `rwv sync`: its own commits, those
//! beyond the base the target's lock history pinned, are carried onto the
//! parent's new tip, locked or not, as an operation `rwv abort` undoes.

use std::path::{Path, PathBuf};

use crate::common;

const MEMBER: &str = "github/acme/lib";

struct Seats {
    _w: common::PushWorkspace,
    parent: PathBuf,
    seat: PathBuf,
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

fn subjects(dir: &Path) -> Vec<String> {
    common::git_in(dir, &["log", "--format=%s"])
        .lines()
        .map(str::to_owned)
        .collect()
}

/// A parent seat with one locked commit, a child seat forked from it with a
/// locked commit and an unlocked one, then the parent's commit rewritten:
/// `rewrite` edits the parent's member before the amend.
fn rewritten(rewrite: impl Fn(&Path)) -> Seats {
    let w = common::build_workspace_with("app", &[(MEMBER, "owned")], None);
    let sandbox = w._tmp.path().to_path_buf();
    ok(
        &w.workspace,
        &["workweave", "create", "--project", "app", "parent"],
    );
    let parent = sandbox.join(".workweaves/app--parent");
    commit(&parent.join(MEMBER), "parent.txt", "one\n", "parent: first");
    ok(&parent, &["lock", "--commit"]);
    ok(
        &parent,
        &["workweave", "create", "--project", "app", "seat"],
    );
    let seat = sandbox.join(".workweaves/app--seat");
    commit(&seat.join(MEMBER), "seat.txt", "mine\n", "seat: locked");
    ok(&seat, &["lock", "--commit"]);
    commit(&seat.join(MEMBER), "seat2.txt", "more\n", "seat: unlocked");

    let member = parent.join(MEMBER);
    rewrite(&member);
    common::git_in(&member, &["add", "-A"]);
    common::git_in(
        &member,
        &["commit", "-q", "--amend", "-m", "parent: first, rewritten"],
    );
    let amended = common::git_in(&member, &["rev-parse", "HEAD"]);
    ok(&parent, &["member", "pin", MEMBER, &amended, "--commit"]);
    Seats {
        _w: w,
        parent,
        seat,
    }
}

#[test]
fn sync_carries_a_seats_own_commits_onto_an_amended_parent() {
    let s = rewritten(|_| {});
    let member = s.seat.join(MEMBER);

    let out = ok(&s.seat, &["sync", "--history", "linear"]);

    assert!(out.contains("carrying its 2 own commit(s)"), "{out}");
    assert_eq!(
        subjects(&member),
        [
            "seat: unlocked",
            "seat: locked",
            "parent: first, rewritten",
            "initial"
        ],
        "{out}"
    );
    assert!(!s.seat.join(".rwv-op").exists(), "{out}");
    let parent_tip = common::git_in(s.parent.join(MEMBER), &["rev-parse", "HEAD"]);
    common::git_in(
        &member,
        &["merge-base", "--is-ancestor", &parent_tip, "HEAD"],
    );
}

#[test]
fn abort_puts_a_carry_stopped_on_a_conflict_back() {
    let s = rewritten(|member| std::fs::write(member.join("seat.txt"), "theirs\n").unwrap());
    let member = s.seat.join(MEMBER);
    let before = common::git_in(&member, &["rev-parse", "HEAD"]);

    let out = rwv(&s.seat, &["sync", "--history", "linear"]);
    assert!(!out.status.success(), "{}", said(&out));
    assert!(s.seat.join(".rwv-op").exists(), "{}", said(&out));

    let out = ok(&s.seat, &["abort"]);

    assert!(!s.seat.join(".rwv-op").exists(), "{out}");
    assert_eq!(
        common::git_in(&member, &["rev-parse", "HEAD"]),
        before,
        "{out}"
    );
    assert_eq!(
        common::git_in(&member, &["symbolic-ref", "--short", "HEAD"]),
        "app--seat"
    );
}

/// A merge does not carry: under `merge` the seat's own commits are not
/// replayed, and the base off the parent's lineage refuses as before.
#[test]
fn an_off_lineage_base_still_refuses_where_the_sync_merges() {
    let s = rewritten(|_| {});
    let member = s.seat.join(MEMBER);
    let before = common::git_in(&member, &["rev-parse", "HEAD"]);

    let out = rwv(&s.seat, &["sync", "--history", "merge"]);

    assert!(!out.status.success(), "{}", said(&out));
    assert!(said(&out).contains("pin off lineage"), "{}", said(&out));
    assert_eq!(common::git_in(&member, &["rev-parse", "HEAD"]), before);
}

#[test]
fn a_carry_stopped_on_a_conflict_continues_once_resolved() {
    let s = rewritten(|member| std::fs::write(member.join("seat.txt"), "theirs\n").unwrap());
    let member = s.seat.join(MEMBER);
    let out = rwv(&s.seat, &["sync", "--history", "linear"]);
    assert!(!out.status.success(), "{}", said(&out));

    std::fs::write(member.join("seat.txt"), "both\n").unwrap();
    common::git_in(&member, &["add", "seat.txt"]);
    let out = ok(&s.seat, &["sync", "--continue"]);

    assert!(!s.seat.join(".rwv-op").exists(), "{out}");
    assert_eq!(
        subjects(&member),
        [
            "seat: unlocked",
            "seat: locked",
            "parent: first, rewritten",
            "initial"
        ],
        "{out}"
    );
}

/// The shape that bit: the parent's commits, which the seat forked on, are
/// rewritten onto a moved target with a fix folded in, and its lock history
/// rewritten with them, so no pin of the target's history marks where the
/// seat forked and no rewritten commit is patch-identical to the one it
/// stands on. The sync carries the seat's own commits alone, those beyond
/// the commit it recorded taking in when it forked.
#[test]
fn sync_carries_only_the_seats_own_commits_across_a_parent_rewritten_onto_a_moved_target() {
    let w = common::build_workspace_with("app", &[(MEMBER, "owned")], None);
    let sandbox = w._tmp.path().to_path_buf();
    ok(
        &w.workspace,
        &["workweave", "create", "--project", "app", "parent"],
    );
    let parent = sandbox.join(".workweaves/app--parent");
    let parent_member = parent.join(MEMBER);
    commit(&parent_member, "parent.txt", "one\n", "parent: first");
    ok(&parent, &["lock", "--commit"]);
    ok(
        &parent,
        &["workweave", "create", "--project", "app", "seat"],
    );
    let seat = sandbox.join(".workweaves/app--seat");
    let seat_member = seat.join(MEMBER);
    commit(&seat_member, "seat.txt", "mine\n", "seat: locked");
    ok(&seat, &["lock", "--commit"]);
    commit(&seat_member, "seat2.txt", "more\n", "seat: unlocked");

    let main_member = w.workspace.join(MEMBER);
    commit(&main_member, "main.txt", "moved\n", "main: moved");
    ok(&w.workspace, &["lock", "--commit"]);
    let moved = common::git_in(&main_member, &["rev-parse", "HEAD"]);
    common::git_in(&parent_member, &["reset", "-q", "--hard", &moved]);
    commit(
        &parent_member,
        "parent.txt",
        "one, fixed\n",
        "parent: first, fixed",
    );
    let parent_project = parent.join("projects/app");
    common::git_in(&parent_project, &["reset", "-q", "--hard", "main"]);
    ok(&parent, &["lock", "--commit"]);

    let out = ok(&seat, &["sync", "--history", "linear"]);

    assert!(out.contains("carrying its 2 own commit(s)"), "{out}");
    assert_eq!(
        subjects(&seat_member),
        [
            "seat: unlocked",
            "seat: locked",
            "parent: first, fixed",
            "main: moved",
            "initial"
        ],
        "{out}"
    );
}
