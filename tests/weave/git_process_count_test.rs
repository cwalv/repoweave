//! How many git processes a verb starts in each member checkout, observed
//! through git's own `GIT_TRACE2_EVENT` log:
//!
//!   - a verb that needs no member's state starts none in any member;
//!   - `member set-role` reads the member it names and no other;
//!   - `status` asks each checkout's topology of git once.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::common;

const PROJECT: &str = "p";
const MEMBERS: [&str; 3] = ["github/o/lib", "github/o/app", "github/o/tool"];

fn weave() -> common::PushWorkspace {
    let roles: Vec<(&str, &str)> = MEMBERS.iter().map(|m| (*m, "owned")).collect();
    common::build_workspace(PROJECT, &roles)
}

fn path_with_bins() -> std::ffi::OsString {
    let bins = PathBuf::from(env!("CARGO_BIN_EXE_rwv"))
        .parent()
        .unwrap()
        .to_path_buf();
    let rest = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(std::iter::once(bins).chain(std::env::split_paths(&rest))).unwrap()
}

struct Started {
    argv: Vec<String>,
    worktree: Option<PathBuf>,
}

fn traced(args: &[&str], dir: &Path, log: &Path) -> Vec<Started> {
    let out = common::rwv()
        .args(args)
        .current_dir(dir)
        .env("PATH", path_with_bins())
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

#[cfg(not(feature = "jj-engine"))]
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
fn each_dry_run_and_status_manifest_only_start_no_git_in_any_member() {
    let w = weave();
    let ws = &w.workspace;
    let scratch = w._tmp.path();
    for (n, args) in [
        &[
            "each",
            "--dry-run",
            "--json",
            "--repo",
            "re:.",
            "--",
            "true",
        ][..],
        &["status", "--manifest-only", "--json"][..],
    ]
    .into_iter()
    .enumerate()
    {
        let all = traced(args, ws, &scratch.join(format!("manifest-trace-{n}.json")));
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

#[cfg(not(feature = "jj-engine"))]
#[test]
fn member_set_role_reads_the_member_it_names_and_no_other() {
    let w = weave();
    let ws = &w.workspace;
    let all = traced(
        &["member", "set-role", MEMBERS[0], "reference"],
        ws,
        &w._tmp.path().join("trace.json"),
    );
    common::spawn_count::some_git_started(started_in(&all, &ws.join(MEMBERS[0])), MEMBERS[0]);
    for other in &MEMBERS[1..] {
        assert_eq!(started_in(&all, &ws.join(other)), 0, "{other}");
    }
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn status_asks_each_checkouts_topology_once() {
    let w = weave();
    let ws = &w.workspace;
    let all = traced(&["status"], ws, &w._tmp.path().join("trace.json"));
    for member in MEMBERS {
        let probes = topology_probes_in(&all, &ws.join(member));
        common::spawn_count::some_git_started(probes, member);
        assert_eq!(probes, 1, "{member}");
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
