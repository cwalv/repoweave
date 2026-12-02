//! A verb that reads a lock out of history, or out of the target's checkout,
//! and then writes a lock built from what it read refuses a lock a newer rwv
//! wrote, as the verbs that read the working lock do: nothing is written, no
//! operation is left, and the lock the newer rwv wrote is not dropped.

use std::path::{Path, PathBuf};

use crate::common::{self, cli};

const MEMBER: &str = "github/acme/lib";

fn add_unknown_field(project: &Path) {
    let path = project.join("rwv.lock");
    let mut lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    for entry in lock["repositories"].as_object_mut().unwrap().values_mut() {
        entry["shallow"] = serde_json::Value::Bool(true);
    }
    // raw lock bytes: a field this rwv's builder cannot write is the subject.
    std::fs::write(&path, serde_json::to_string_pretty(&lock).unwrap()).unwrap();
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

fn assert_refused_as_newer(out: &std::process::Output, label: &str) {
    let said = cli::describe(out);
    assert!(!out.status.success(), "{label}: {said}");
    assert!(
        said.contains("written by a newer rwv than this one") && said.contains("upgrade"),
        "{label}: {said}"
    );
}

/// The lock of a branch other than the one checked out is read from history
/// alone: a landing into it is the way to reach one a newer rwv wrote.
#[test]
fn a_landing_refuses_a_newer_rwvs_lock_on_a_target_that_is_not_checked_out() {
    for history in ["merge", "linear"] {
        let w = common::build_workspace("app", &[(MEMBER, "owned")]);
        let root = w.workspace.clone();
        cli::succeed(&["branch", "set-history", history], &root);
        cli::succeed(&["branch", "create", "stable", "--declared"], &root);
        let project = root.join("projects/app");
        add_unknown_field(&project);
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

        assert_refused_as_newer(&out, history);
        assert_eq!(describe_state(&refs), before, "{history}");
        assert!(!seat.join(".rwv-op").exists(), "{history}");
    }
}

#[test]
fn a_cherry_pick_refuses_a_newer_rwvs_lock_on_either_side() {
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
            add_unknown_field(&project);
            commit_all(&project, "newer lock");
        }
        cli::succeed(&["switch", "stable"], &root);
        cli::succeed(&["workweave", "create", "--project", "app", "p"], &root);
        let seat = root.parent().unwrap().join(".workweaves/app--p");
        if newer == "ours" {
            let seat_project = seat.join("projects/app");
            add_unknown_field(&seat_project);
            commit_all(&seat_project, "newer lock");
        }
        let dirs = [seat.join(MEMBER), seat.join("projects/app")];
        let refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
        let before = describe_state(&refs);

        let out = cli::run(&["cherry-pick", "main"], &seat);

        assert_refused_as_newer(&out, newer);
        assert_eq!(describe_state(&refs), before, "{newer}");
        assert!(!seat.join(".rwv-op").exists(), "{newer}");
    }
}

#[test]
fn a_sync_refuses_a_newer_rwvs_lock_on_the_branch_it_takes_in() {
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
        add_unknown_field(&project);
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

        assert_refused_as_newer(&out, history);
        assert_eq!(describe_state(&refs), before, "{history}");
        assert!(!seat.join(".rwv-op").exists(), "{history}");
    }
}

/// A member verb commits the lock HEAD holds with its edit, whatever the
/// working lock says: a newer rwv's lock in HEAD refuses it where the working
/// lock was put back by hand.
#[test]
fn a_member_verb_refuses_a_newer_rwvs_lock_at_head_under_a_working_lock_that_reads() {
    for args in [
        &["member", "set-branch", MEMBER, "dev", "--new"][..],
        &["member", "remove", MEMBER],
    ] {
        let w = common::build_workspace("app", &[(MEMBER, "owned")]);
        let root = w.workspace.clone();
        let project = root.join("projects/app");
        let readable = std::fs::read_to_string(project.join("rwv.lock")).unwrap();
        add_unknown_field(&project);
        commit_all(&project, "newer lock");
        // raw lock bytes: the working lock reads while the committed one does not.
        std::fs::write(project.join("rwv.lock"), readable).unwrap();
        let before = describe_state(&[&project]);

        let out = cli::run(args, &root);

        assert_refused_as_newer(&out, &args.join(" "));
        assert_eq!(describe_state(&[&project]), before, "{args:?}");
    }
}
