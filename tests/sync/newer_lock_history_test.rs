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

/// The command in backticks in `said` that holds `holding`, run as printed
/// from `from`.
fn run_printed(said: &str, holding: &str, from: &Path) {
    let line = said
        .split('`')
        .skip(1)
        .step_by(2)
        .find(|span| span.contains(holding))
        .unwrap_or_else(|| panic!("no printed command holding `{holding}` in:\n{said}"));
    let words: Vec<&str> = line.split_whitespace().collect();
    match words[0] {
        "rwv" => {
            cli::succeed(&words[1..], from);
        }
        "git" => {
            common::git_in(from, &words[1..]);
        }
        other => panic!("`{line}` runs `{other}`, neither rwv nor git"),
    }
}

fn pins(project: &Path) -> usize {
    let lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(project.join("rwv.lock")).unwrap()).unwrap();
    lock["repositories"].as_object().unwrap().len()
}

fn assert_refused(out: &std::process::Output, label: &str, kind: Damage) {
    let said = cli::describe(out);
    assert!(!out.status.success(), "{label}: {said}");
    let named = match kind {
        Damage::Newer => {
            said.contains("written by a newer rwv than this one") && said.contains("upgrade")
        }
        Damage::Truncated => {
            said.contains("does not parse")
                && (said.contains("lock --commit --project app")
                    || said.contains("no project checkout stands on that commit"))
        }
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

        if let Damage::Truncated = kind {
            let said = cli::describe(&out);
            match newer {
                "ours" => {
                    run_printed(&said, "lock --commit", &seat);
                    assert_eq!(pins(&seat.join("projects/app")), 0, "{said}");
                    let again = cli::describe(&cli::run(&["cherry-pick", "main"], &seat));
                    assert!(!again.contains("does not parse"), "{again}");
                }
                _ => assert!(
                    said.contains("no project checkout stands on that commit"),
                    "{said}"
                ),
            }
        }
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

        if let Damage::Truncated = kind {
            let said = cli::describe(&out);
            assert!(said.contains("pinning nothing"), "{history}: {said}");
            run_printed(&said, "lock --commit", &seat);
            assert_eq!(pins(&project), 0, "{history}: the mended lock pins nothing");
            cli::succeed(&["sync"], &seat);
        }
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

        if let Damage::Truncated = kind {
            let said = cli::describe(&out);
            run_printed(&said, "lock --commit", &root);
            assert_eq!(
                pins(&project),
                1,
                "{args:?}: the working lock's pin is committed"
            );
            cli::succeed(args, &root);
        }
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
/// stands: a truncated one refuses, naming first the restore of the lock HEAD
/// holds, which keeps its pins, then `rwv lock --commit`, which writes it
/// afresh pinning nothing. Each runs as printed.
#[test]
fn a_member_verb_refuses_a_truncated_working_lock_and_each_printed_mend_runs() {
    for (mend, kept) in [("restore", 1), ("lock --commit", 0)] {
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
            let said = cli::describe(&out);
            let restore = said.find("restore").expect("the restore is named");
            let lock = said.find("lock --commit").expect("the lock is named");
            assert!(restore < lock, "{args:?}: the lossless mend first: {said}");
            assert!(said.contains("pinning nothing"), "{args:?}: {said}");

            run_printed(&said, mend, &root);
            assert_eq!(pins(&project), kept, "{mend} {args:?}");
            if kept == 0 {
                cli::succeed(&["member", "pin", MEMBER, "HEAD"], &root);
            }
            cli::succeed(args, &root);
        }
    }
}

/// A lock entry pinned by a tag or branch name is state an earlier release
/// wrote and rwv 0.27.2 still read: every verb that writes the lock refuses
/// it, `rwv lock` among them, rather than writing one that drops the commit-id
/// pins beside it, and names rwv 0.27.2's `rwv lock --commit` as the bridge.
/// What that bridge leaves, the name's commit id in its place, is a lock
/// this release reads with every pin.
#[test]
fn a_name_pinned_lock_refuses_every_writer_naming_the_bridge_and_its_result_reads() {
    const OTHER: &str = "github/acme/util";
    let w = common::build_workspace("app", &[(MEMBER, "owned"), (OTHER, "owned")]);
    let root = w.workspace.clone();
    let project = root.join(repoweave::path_spelling::native_relative("projects/app"));
    let path = project.join("rwv.lock");
    let mut lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let branch = common::git_in(root.join(MEMBER), &["branch", "--show-current"]);
    let branch = branch.trim();
    lock["repositories"][MEMBER]["version"] = serde_json::Value::String(branch.to_owned());
    // raw lock bytes: a name pin is what this rwv's builder cannot write.
    std::fs::write(&path, serde_json::to_string_pretty(&lock).unwrap()).unwrap();
    commit_all(&project, "name pin");
    let before = std::fs::read_to_string(&path).unwrap();
    let state = describe_state(&[&project]);

    for args in [
        &["lock", "--commit"][..],
        &["lock"],
        &["member", "pin", OTHER, "HEAD"],
    ] {
        let out = cli::run(args, &root);

        let said = cli::refused(&out, repoweave::refusal::RefusalKind::Unmigrated);
        assert!(said.contains("unmigrated below-floor"), "{args:?}: {said}");
        assert!(
            said.contains("pinned by a tag or branch name"),
            "{args:?}: {said}"
        );
        assert!(
            said.contains("install rwv 0.27.2 and run") && said.contains("lock --commit"),
            "{args:?}: {said}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before, "{args:?}");
        assert_eq!(describe_state(&[&project]), state, "{args:?}");
    }

    let out = cli::run(&["doctor", "--migrate"], &root);
    let said = cli::refused(&out, repoweave::refusal::RefusalKind::Unmigrated);
    assert!(
        common::says(
            &said,
            &format!("{}: unmigrated below-floor", path.display())
        ),
        "{said}"
    );

    let id = common::git_in(root.join(MEMBER), &["rev-parse", branch]);
    lock["repositories"][MEMBER]["version"] = serde_json::Value::String(id.trim().to_owned());
    // raw lock bytes: what rwv 0.27.2's `rwv lock --commit` leaves.
    std::fs::write(&path, serde_json::to_string_pretty(&lock).unwrap()).unwrap();
    commit_all(&project, "the bridge");
    cli::succeed(&["lock", "--commit"], &root);
    assert_eq!(pins(&project), 2, "both pins survive the bridge");
    cli::succeed(&["member", "pin", OTHER, "HEAD"], &root);
}

/// A workspace's update clones members into the shared store where the
/// primary's working lock says: a sync in a workweave reads that lock, and
/// one a newer rwv wrote refuses before the sync replays anything, started or
/// continued, naming the primary's lock.
#[test]
fn a_sync_in_a_workweave_refuses_a_newer_rwvs_working_lock_in_the_primary_before_it_replays() {
    for continued in [false, true] {
        let w = common::build_workspace("app", &[(MEMBER, "owned")]);
        let root = w.workspace.clone();
        let project = root.join(repoweave::path_spelling::native_relative("projects/app"));
        cli::succeed(&["workweave", "create", "--project", "app", "p"], &root);
        let seat = root.parent().unwrap().join(".workweaves/app--p");
        let seat_project = seat.join("projects/app");
        let file = if continued { "same.txt" } else { "seat.txt" };
        commit_file(&seat.join(MEMBER), file, "seat\n", "seat work");
        cli::succeed(&["lock", "--commit"], &seat);
        let file = if continued { "same.txt" } else { "root.txt" };
        commit_file(&root.join(MEMBER), file, "root\n", "root work");
        cli::succeed(&["lock", "--commit"], &root);
        let args: &[&str] = if continued {
            let stopped = cli::run(&["sync"], &seat);
            assert!(seat.join(".rwv-op").exists(), "{}", cli::describe(&stopped));
            std::fs::write(seat.join(MEMBER).join("same.txt"), "both\n").unwrap();
            common::git_in(seat.join(MEMBER), &["add", "same.txt"]);
            &["sync", "--continue"]
        } else {
            &["sync"]
        };
        damage(&project, Damage::Newer);
        let primary_lock = std::fs::read(project.join("rwv.lock")).unwrap();
        let before = describe_state(&[&seat_project]);

        let out = cli::run(args, &seat);

        let said = cli::refused(
            &out,
            repoweave::diagnosis::State::UnparseableProjectMalformed,
        );
        assert!(
            said.contains("written by a newer rwv than this one")
                && common::names_path(&said, &project.join("rwv.lock")),
            "{args:?}: {said}"
        );
        assert_eq!(
            describe_state(&[&seat_project]),
            before,
            "{args:?}: replayed"
        );
        assert_eq!(
            std::fs::read(project.join("rwv.lock")).unwrap(),
            primary_lock
        );
    }
}
