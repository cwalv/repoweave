//! How many git processes a verb starts in each member checkout, observed
//! through git's own `GIT_TRACE2_EVENT` log:
//!
//!   - a verb that needs no member's state starts none in any member;
//!   - `member set-role` reads the member it names and no other;
//!   - `status` asks each checkout's topology of git once;
//!   - `workweave create` lists each member's checkouts once;
//!   - a verb that puts members on another branch reads the store of each once, and
//!     the project's, however many members move, lists each one's index as it's planned
//!     and once more as it's written, and asks and moves several members at once.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::common;

const PROJECT: &str = "p";
const MEMBERS: [&str; 3] = ["github/o/lib", "github/o/app", "github/o/tool"];

fn weave() -> common::PushWorkspace {
    let roles: Vec<(&str, &str)> = MEMBERS.iter().map(|m| (*m, "owned")).collect();
    common::build_workspace(PROJECT, &roles)
}

struct Started {
    argv: Vec<String>,
    worktree: Option<PathBuf>,
}

fn traced(args: &[&str], dir: &Path, log: &Path) -> Vec<Started> {
    let out = common::rwv()
        .args(args)
        .current_dir(dir)
        .env("GIT_TRACE2_EVENT", log)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "`rwv {}` failed:\n{}{}",
        args.join(" "),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let mut starts: BTreeMap<String, Started> = BTreeMap::new();
    for line in std::fs::read_to_string(log).unwrap().lines() {
        let event: serde_json::Value = serde_json::from_str(line).unwrap();
        let sid = event["sid"].as_str().unwrap().to_owned();
        match event["event"].as_str() {
            Some("start") => {
                let argv: Vec<String> = event["argv"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|a| a.as_str().unwrap().to_owned())
                    .collect();
                starts.insert(
                    sid,
                    Started {
                        argv,
                        worktree: None,
                    },
                );
            }
            Some("def_repo") => {
                if let (Some(started), Some(tree)) =
                    (starts.get_mut(&sid), event["worktree"].as_str())
                {
                    started.worktree = Some(PathBuf::from(tree));
                }
            }
            _ => {}
        }
    }
    starts
        .into_values()
        .filter(|s| {
            s.argv
                .first()
                .is_some_and(|a| a.rsplit('/').next() == Some("git"))
        })
        .collect()
}

fn in_checkout(started: &Started, checkout: &Path) -> bool {
    let checkout = repoweave::path_spelling::resolve(checkout).unwrap();
    started
        .worktree
        .as_ref()
        .and_then(|tree| repoweave::path_spelling::resolve(tree).ok())
        .is_some_and(|tree| tree == checkout)
}

fn started_in(all: &[Started], checkout: &Path) -> usize {
    all.iter().filter(|s| in_checkout(s, checkout)).count()
}

fn topology_probes_in(all: &[Started], checkout: &Path) -> usize {
    all.iter()
        .filter(|s| in_checkout(s, checkout))
        .filter(|s| s.argv.get(1).map(String::as_str) == Some("rev-parse"))
        .filter(|s| {
            s.argv.iter().any(|a| {
                matches!(
                    a.as_str(),
                    "--git-common-dir" | "--show-toplevel" | "--git-dir" | "--absolute-git-dir"
                )
            })
        })
        .count()
}

#[test]
fn materialize_and_integration_set_enabled_start_no_git_in_any_member() {
    let w = weave();
    let ws = &w.workspace;
    let scratch = w._tmp.path();
    for (n, args) in [
        &["materialize"][..],
        &["integration", "set-enabled", "static-files", "false"][..],
    ]
    .into_iter()
    .enumerate()
    {
        let all = traced(args, ws, &scratch.join(format!("trace-{n}.json")));
        for member in MEMBERS {
            assert_eq!(
                started_in(&all, &ws.join(member)),
                0,
                "`rwv {}` started git in {member}",
                args.join(" ")
            );
        }
    }
}

#[test]
fn member_set_role_reads_the_member_it_names_and_no_other() {
    let w = weave();
    let ws = &w.workspace;
    let all = traced(
        &["member", "set-role", MEMBERS[0], "reference"],
        ws,
        &w._tmp.path().join("trace.json"),
    );
    assert!(started_in(&all, &ws.join(MEMBERS[0])) > 0);
    for other in &MEMBERS[1..] {
        assert_eq!(started_in(&all, &ws.join(other)), 0, "{other}");
    }
}

#[test]
fn status_asks_each_checkouts_topology_once() {
    let w = weave();
    let ws = &w.workspace;
    let all = traced(&["status"], ws, &w._tmp.path().join("trace.json"));
    for member in MEMBERS {
        assert_eq!(topology_probes_in(&all, &ws.join(member)), 1, "{member}");
    }
    assert_eq!(
        topology_probes_in(&all, &ws.join("projects").join(PROJECT)),
        1
    );
}

#[test]
fn branch_set_mode_of_a_record_already_as_asked_starts_no_git_in_any_member() {
    let w = weave();
    let ws = &w.workspace;
    let scratch = w._tmp.path();
    let created = common::rwv()
        .args(["branch", "create", "f"])
        .current_dir(ws)
        .output()
        .unwrap();
    assert!(created.status.success());

    let unchanged = traced(
        &["branch", "set-mode", "f", "feature", "--target", "main"],
        ws,
        &scratch.join("unchanged.json"),
    );
    for member in MEMBERS {
        assert_eq!(started_in(&unchanged, &ws.join(member)), 0, "{member}");
    }

    let changed = traced(
        &["branch", "set-mode", "f", "declared"],
        ws,
        &scratch.join("changed.json"),
    );
    assert!(MEMBERS
        .iter()
        .any(|member| started_in(&changed, &ws.join(member)) > 0));
}

fn reads_edits_in(all: &[Started], checkout: &Path) -> usize {
    all.iter()
        .filter(|s| in_checkout(s, checkout))
        .filter(|s| {
            s.argv.iter().any(|a| a == "status")
                || (s.argv.iter().any(|a| a == "ls-files") && s.argv.iter().any(|a| a == "-v"))
        })
        .count()
}

#[test]
fn update_decides_that_members_at_rest_need_not_move_without_reading_their_edits() {
    let w = weave();
    let ws = &w.workspace;
    let all = traced(&["update"], ws, &w._tmp.path().join("trace.json"));
    for member in MEMBERS {
        assert_eq!(reads_edits_in(&all, &ws.join(member)), 0, "{member}");
    }
}

fn ran(all: &[Started], checkout: &Path, verb: &str) -> usize {
    all.iter()
        .filter(|s| in_checkout(s, checkout))
        .filter(|s| s.argv.iter().skip(1).any(|a| a == verb))
        .count()
}

#[test]
fn an_update_that_moves_no_member_lists_no_files_and_resolves_no_pin_in_any_of_them() {
    let w = weave();
    let ws = &w.workspace;
    let log = w._tmp.path().join("trace.json");
    traced(&["update"], ws, &log);
    std::fs::remove_file(&log).unwrap();

    let all = traced(&["update"], ws, &log);

    for member in MEMBERS {
        let checkout = ws.join(member);
        for verb in ["ls-files", "check-attr", "--verify"] {
            assert_eq!(ran(&all, &checkout, verb), 0, "{member}: git {verb}");
        }
    }
}

/// The listing it judges by shows a record of a checkout that is gone, if there is
/// one. The other is for the files to share; who has a branch the files say.
#[test]
fn a_create_over_no_gone_checkout_lists_no_members_checkouts_for_one() {
    let w = weave();
    let ws = &w.workspace;
    let all = traced(
        &["workweave", "create", "feat"],
        ws,
        &w._tmp.path().join("trace.json"),
    );
    for member in MEMBERS {
        let started: Vec<&[String]> = all
            .iter()
            .filter(|s| in_checkout(s, &ws.join(member)))
            .map(|s| &s.argv[1..])
            .collect();
        let lists = started
            .iter()
            .filter(|args| args.windows(2).any(|two| two == ["worktree", "list"]))
            .count();
        let judges_and_shares = 2;
        assert_eq!(lists, judges_and_shares, "in {member}: {started:#?}");
    }
}

#[test]
fn a_verb_that_moves_members_reads_each_ones_store_and_the_projects_once() {
    let w = weave();
    let ws = &w.workspace;
    let project = ws.join("projects").join(PROJECT);
    let to_say_how_its_target_differs = 1;
    let moves: [(&[&str], usize); 4] = [
        (&["branch", "create", "f"], to_say_how_its_target_differs),
        (&["branch", "set-mode", "f", "declared"], 0),
        (
            &["branch", "set-mode", "f", "feature", "--target", "main"],
            to_say_how_its_target_differs,
        ),
        (&["switch", "main"], 0),
    ];
    for (n, (args, once_written)) in moves.into_iter().enumerate() {
        let on = |member| common::git_in(ws.join(member), &["branch", "--show-current"]);
        let stood = MEMBERS.map(on);

        let all = traced(args, ws, &w._tmp.path().join(format!("trace-{n}.json")));

        let came = MEMBERS.map(on);
        let verb = args.join(" ");
        for (member, (was, is)) in MEMBERS.iter().zip(stood.iter().zip(&came)) {
            assert_ne!(was, is, "`rwv {verb}` moves {member}");
            let as_planned_and_as_written = 2;
            for (read, as_often) in [
                ("--show-toplevel", 1),
                ("--get-regexp", 1),
                ("worktree", 1),
                ("-s", as_planned_and_as_written),
                ("diff-tree", 0),
                ("checkout-index", 0),
            ] {
                let times = ran(&all, &ws.join(member), read);
                assert_eq!(times, as_often, "`rwv {verb}` in {member}: git {read}");
            }
        }
        assert_eq!(
            ran(&all, &project, "worktree"),
            1 + once_written,
            "`rwv {verb}` in the project: git worktree list"
        );
    }
}

/// One status before the plan and one of what stays uncommitted. The pin leaves the
/// checkout ahead by a commit that is pushed, so no other lock is asked about it.
#[test]
fn a_setter_that_commits_reads_the_project_once_and_has_git_repeat_nothing_it_knows() {
    let w = weave();
    let ws = &w.workspace;
    let project = ws.join("projects").join(PROJECT);
    let lib = ws.join(MEMBERS[0]);
    let older = common::git_in(&lib, &["rev-parse", "HEAD"]);
    common::git_in(&lib, &["commit", "-q", "--allow-empty", "-m", "newer"]);
    common::git_in(&lib, &["push", "-q", "origin", "main"]);
    common::rwv()
        .args(["lock", "--commit"])
        .current_dir(ws)
        .assert()
        .success();

    let setters: [(&[&str], usize, usize); 2] = [
        (&["member", "set-role", MEMBERS[0], "dependency"], 0, 0),
        (&["member", "pin", MEMBERS[0], &older, "--commit"], 1, 1),
    ];
    for (n, (args, lists_checkouts, refuses_without_an_author)) in setters.into_iter().enumerate() {
        let tip = common::git_in(&project, &["rev-parse", "HEAD"]);

        let all = traced(args, ws, &w._tmp.path().join(format!("trace-{n}.json")));

        let verb = args[1];
        assert_eq!(common::git_in(&project, &["rev-parse", "HEAD^"]), tip);
        assert_eq!(ran(&all, &project, "status"), 2, "{verb}");
        assert_eq!(ran(&all, &project, "worktree"), lists_checkouts, "{verb}");
        assert_eq!(
            ran(&all, &project, "GIT_COMMITTER_IDENT"),
            refuses_without_an_author,
            "{verb}"
        );
        let args = all.iter().flat_map(|started| &started.argv);
        let known = args.filter(|arg| *arg == "read-tree" || arg.starts_with("rwv-scratch-"));
        assert_eq!(Vec::from_iter(known), Vec::<&String>::new(), "{verb}");
    }
}

/// Stands before git: the first of a kind in one member waits for one in another, and
/// says so where none comes.
#[cfg(unix)]
const WAITS_FOR_ANOTHER: &str = r#"#!/bin/sh
PATH=${PATH#*:}
case " $* " in
  *" ls-files -s "*) does=look ;;
  *" symbolic-ref -m "*) does=turn ;;
  *" update-ref "*" -m rwv ") does=hold ;;
  *" hook list "* | *" hooks/post-checkout "*) does=hook ;;
  *) exec git "$@" ;;
esac
case "$PWD" in
  */github/o/*) ;;
  *) exec git "$@" ;;
esac
of="${PWD%/.git}"
at="${0%/*}"
: > "$at/$does-${of##*/}"
left=500
while [ "$(ls "$at" | grep -c "^$does-")" -lt 2 ]; do
  left=$((left - 1))
  [ "$left" -gt 0 ] || { : > "$at/alone-$does"; break; }
  sleep 0.02
done
exec git "$@"
"#;

#[cfg(unix)]
#[test]
fn a_verb_that_moves_members_asks_and_turns_several_at_once() {
    if std::thread::available_parallelism().is_ok_and(|n| n.get() < 2) {
        return common::report_skip("this machine does one thing at once");
    }
    let w = weave();
    let ws = &w.workspace;
    for (n, args) in [
        &["branch", "create", "f"][..],
        &["update"],
        &["switch", "main"],
    ]
    .into_iter()
    .enumerate()
    {
        if args == ["update"] {
            for member in MEMBERS {
                common::git_in(ws.join(member), &["switch", "-q", "-c", "away"]);
            }
        }
        let shim = w._tmp.path().join(format!("shim-{n}"));
        std::fs::create_dir(&shim).unwrap();
        common::write_executable(&shim.join("git"), WAITS_FOR_ANOTHER);
        let path = common::path_finding_this_rwv();
        let path =
            std::env::join_paths(std::iter::once(shim.clone()).chain(std::env::split_paths(&path)));
        let out = common::rwv()
            .args(args)
            .current_dir(ws)
            .env("PATH", path.unwrap())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "`rwv {}`: {said}", args.join(" "));
        let stands = |name: &str| shim.join(name).exists();
        for does in ["look", "hold", "turn", "hook"] {
            for member in ["lib", "app", "tool"] {
                let (one, verb) = (format!("{does}-{member}"), args.join(" "));
                assert!(stands(&one), "`rwv {verb}`: {one}");
            }
            let verb = args.join(" ");
            assert!(!stands(&format!("alone-{does}")), "`rwv {verb}`: {does}");
        }
    }
}
