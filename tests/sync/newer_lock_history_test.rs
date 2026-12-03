//! A verb that reads a lock out of history, or out of the target's checkout,
//! and then writes a lock built from what it read refuses a lock it cannot
//! read, a newer rwv's or a truncated one: nothing is written, no operation is
//! left, and the pins and fields it could not read are not dropped.

use std::path::{Path, PathBuf};

use crate::common::{self, cli};

const MEMBER: &str = "github/acme/lib";

#[derive(Clone, Copy)]
enum Damage {
    Newer,
    Truncated,
}

impl Damage {
    const ALL: [Damage; 2] = [Damage::Newer, Damage::Truncated];
}

fn damage(project: &Path, kind: Damage) {
    let path = project.join("rwv.lock");
    let text = std::fs::read_to_string(&path).unwrap();
    let damaged = match kind {
        Damage::Newer => {
            let mut lock: serde_json::Value = serde_json::from_str(&text).unwrap();
            for entry in lock["repositories"].as_object_mut().unwrap().values_mut() {
                entry["shallow"] = serde_json::Value::Bool(true);
            }
            serde_json::to_string_pretty(&lock).unwrap()
        }
        Damage::Truncated => text[..text.len() / 2].to_owned(),
    };
    // raw lock bytes: a lock this rwv's builder cannot write is the subject.
    std::fs::write(&path, damaged).unwrap();
}

fn commit_all(dir: &Path, message: &str) {
    common::git_in(dir, &["add", "-A"]);
    common::git_in(dir, &["commit", "-q", "-m", message]);
}

fn commit_file(dir: &Path, file: &str, text: &str, message: &str) {
    std::fs::write(dir.join(file), text).unwrap();
    commit_all(dir, message);
}

fn describe_state(dirs: &[&Path]) -> Vec<String> {
    dirs.iter()
        .flat_map(|dir| {
            [
                common::git_in(dir, &["rev-parse", "HEAD"]),
                common::git_in(dir, &["status", "--porcelain"]),
            ]
        })
        .collect()
}

fn assert_refused(out: &std::process::Output, label: &str, kind: Damage) {
    let said = cli::describe(out);
    assert!(!out.status.success(), "{label}: {said}");
    let named = match kind {
        Damage::Newer => {
            said.contains("written by a newer rwv than this one") && said.contains("upgrade")
        }
        Damage::Truncated => said.contains("does not parse") && said.contains("rwv lock --commit"),
    };
    assert!(named, "{label}: {said}");
}

/// The lock of a branch other than the one checked out is read from history
/// alone: a landing into it is the way to reach one a newer rwv wrote.
fn a_landing_refuses_a_newer_rwvs_lock_on_a_target_that_is_not_checked_out_as(kind: Damage) {
    for history in ["merge", "linear"] {
        let w = common::build_workspace("app", &[(MEMBER, "owned")]);
        let root = w.workspace.clone();
        cli::succeed(&["branch", "set-history", history], &root);
        cli::succeed(&["branch", "create", "stable", "--declared"], &root);
        let project = root.join("projects/app");
        damage(&project, kind);
        commit_all(&project, "newer lock");
        cli::succeed(&["switch", "main"], &root);
        cli::succeed(&["branch", "set-history", history], &root);
        cli::succeed(&["workweave", "create", "--project", "app", "p"], &root);
        let seat = root.parent().unwrap().join(".workweaves/app--p");
        commit_file(&seat.join(MEMBER), "seat.txt", "seat\n", "seat work");
        cli::succeed(&["lock", "--commit"], &seat);
        let dirs = [
            root.join(MEMBER),
            project.clone(),
            seat.join(MEMBER),
            seat.join("projects/app"),
        ];
        let refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
        let before = describe_state(&refs);

        let out = cli::run(&["land", "--target", "stable"], &seat);

        assert_refused(&out, history, kind);
        assert_eq!(describe_state(&refs), before, "{history}");
        assert!(!seat.join(".rwv-op").exists(), "{history}");
    }
}

fn a_cherry_pick_refuses_a_newer_rwvs_lock_on_either_side_as(kind: Damage) {
    for newer in ["ours", "theirs"] {
        let w = common::build_workspace("app", &[(MEMBER, "owned")]);
        let root = w.workspace.clone();
        cli::succeed(&["branch", "create", "stable", "--declared"], &root);
        cli::succeed(&["switch", "main"], &root);
        let lib = root.join(MEMBER);
        commit_file(&lib, "README", "lib on main\n", "readme-main");
        cli::succeed(&["lock", "--commit"], &root);
        let project = root.join("projects/app");
        if newer == "theirs" {
            damage(&project, kind);
            commit_all(&project, "newer lock");
        }
        cli::succeed(&["switch", "stable"], &root);
        cli::succeed(&["workweave", "create", "--project", "app", "p"], &root);
        let seat = root.parent().unwrap().join(".workweaves/app--p");
        if newer == "ours" {
            let seat_project = seat.join("projects/app");
            damage(&seat_project, kind);
            commit_all(&seat_project, "newer lock");
        }
        let dirs = [seat.join(MEMBER), seat.join("projects/app")];
        let refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
        let before = describe_state(&refs);

        let out = cli::run(&["cherry-pick", "main"], &seat);

        assert_refused(&out, newer, kind);
        assert_eq!(describe_state(&refs), before, "{newer}");
        assert!(!seat.join(".rwv-op").exists(), "{newer}");
    }
}

fn a_sync_refuses_a_newer_rwvs_lock_on_the_branch_it_takes_in_as(kind: Damage) {
    for history in ["merge", "linear"] {
        let w = common::build_workspace("app", &[(MEMBER, "owned")]);
        let root = w.workspace.clone();
        cli::succeed(&["workweave", "create", "--project", "app", "p"], &root);
        let seat = root.parent().unwrap().join(".workweaves/app--p");
        commit_file(&seat.join(MEMBER), "seat.txt", "seat\n", "seat work");
        cli::succeed(&["lock", "--commit"], &seat);
        commit_file(&root.join(MEMBER), "root.txt", "root\n", "root work");
        cli::succeed(&["lock", "--commit"], &root);
        let project = root.join("projects/app");
        damage(&project, kind);
        commit_all(&project, "newer lock");
        let dirs = [
            root.join(MEMBER),
            project.clone(),
            seat.join(MEMBER),
            seat.join("projects/app"),
        ];
        let refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
        let before = describe_state(&refs);

        let out = cli::run(&["sync", "--history", history], &seat);

        assert_refused(&out, history, kind);
        assert_eq!(describe_state(&refs), before, "{history}");
        assert!(!seat.join(".rwv-op").exists(), "{history}");
    }
}

/// A member verb commits the lock HEAD holds with its edit, whatever the
/// working lock says: a newer rwv's lock in HEAD refuses it where the working
/// lock was put back by hand.
fn a_member_verb_refuses_a_newer_rwvs_lock_at_head_under_a_working_lock_that_reads_as(
    kind: Damage,
) {
    for args in [
        &["member", "set-branch", MEMBER, "dev", "--new"][..],
        &["member", "remove", MEMBER],
    ] {
        let w = common::build_workspace("app", &[(MEMBER, "owned")]);
        let root = w.workspace.clone();
        let project = root.join("projects/app");
        let readable = std::fs::read_to_string(project.join("rwv.lock")).unwrap();
        damage(&project, kind);
        commit_all(&project, "newer lock");
        // raw lock bytes: the working lock reads while the committed one does not.
        std::fs::write(project.join("rwv.lock"), readable).unwrap();
        let before = describe_state(&[&project]);

        let out = cli::run(args, &root);

        assert_refused(&out, &args.join(" "), kind);
        assert_eq!(describe_state(&[&project]), before, "{args:?}");
    }
}

#[test]
fn a_landing_refuses_a_newer_rwvs_lock_on_a_target_that_is_not_checked_out() {
    for kind in Damage::ALL {
        a_landing_refuses_a_newer_rwvs_lock_on_a_target_that_is_not_checked_out_as(kind);
    }
}

#[test]
fn a_cherry_pick_refuses_a_newer_rwvs_lock_on_either_side() {
    for kind in Damage::ALL {
        a_cherry_pick_refuses_a_newer_rwvs_lock_on_either_side_as(kind);
    }
}

#[test]
fn a_sync_refuses_a_newer_rwvs_lock_on_the_branch_it_takes_in() {
    for kind in Damage::ALL {
        a_sync_refuses_a_newer_rwvs_lock_on_the_branch_it_takes_in_as(kind);
    }
}

#[test]
fn a_member_verb_refuses_a_newer_rwvs_lock_at_head_under_a_working_lock_that_reads() {
    for kind in Damage::ALL {
        a_member_verb_refuses_a_newer_rwvs_lock_at_head_under_a_working_lock_that_reads_as(kind);
    }
}

/// A verb that keeps the pins it does not touch reads the working lock as it
/// stands: a truncated one refuses, naming `rwv lock --commit`, which writes
/// it afresh and is not refused.
#[test]
fn a_member_verb_refuses_a_truncated_working_lock_and_lock_still_mends_it() {
    for args in [
        &["member", "pin", MEMBER, "HEAD"][..],
        &["member", "set-branch", MEMBER, "dev", "--new"],
        &["member", "remove", MEMBER],
    ] {
        let w = common::build_workspace("app", &[(MEMBER, "owned")]);
        let root = w.workspace.clone();
        let project = root.join("projects/app");
        damage(&project, Damage::Truncated);
        let before = describe_state(&[&project]);

        let out = cli::run(args, &root);

        assert_refused(&out, &args.join(" "), Damage::Truncated);
        assert_eq!(describe_state(&[&project]), before, "{args:?}");

        cli::succeed(&["lock", "--commit"], &root);
        repoweave::manifest::LockFile::from_json_str(
            &std::fs::read_to_string(project.join("rwv.lock")).unwrap(),
        )
        .unwrap_or_else(|e| panic!("{args:?}: the lock written afresh parses: {e:#}"));
    }
}
