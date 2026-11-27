//! The git an `rwv` command starts, as a `test-pause` build records them in
//! `RWV_TEST_GIT_TRACE`; the harness is `tests/common/spawn_count.rs`.
//!
//! The checked tests hold that the trace records what rwv starts, that every
//! rwv sharing a file appends to it, and that two measurements of one command
//! in one state agree, so a count reported from it can be taken again. The
//! ignored one prints, for a fixed set of commands in a project of three
//! members and two workweaves, how many git each starts with a tally by
//! arguments. It is an instrument: no test holds a command to a count.

use crate::common;
use crate::common::scenario_steps::{a, ww};
use crate::common::spawn_count::{
    project_with_two_workweaves, reported_commands, started_by, table,
};

fn needs_trace() -> bool {
    if cfg!(feature = "test-pause") {
        return false;
    }
    common::report_skip("rwv traces the git it starts only in a test-pause build");
    true
}

#[test]
fn the_trace_holds_each_git_a_command_starts_and_every_rwv_appends_to_it() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    let status = started_by(&sb, &ww("w1"), &["status"], &sb.root.join("status"));
    assert!(
        status.lines().iter().any(|line| line
            == "rev-parse --path-format=absolute --show-toplevel --git-dir --git-common-dir"),
        "rwv status asks where each checkout's top level is; traced:\n{}",
        status.lines().join("\n")
    );
    let listed = started_by(&sb, &a(), &["workweave", "list"], &sb.root.join("list"));
    assert!(listed.total() > 0, "rwv workweave list traced no git");

    let shared = sb.root.join("shared");
    let first = sb
        .rwv_command(&sb.place_root(&ww("w1")), &["status"])
        .env("RWV_TEST_GIT_TRACE", &shared)
        .output()
        .unwrap();
    assert!(first.status.success());
    let second = sb
        .rwv_command(&sb.place_root(&a()), &["workweave", "list"])
        .env("RWV_TEST_GIT_TRACE", &shared)
        .output()
        .unwrap();
    assert!(second.status.success());
    let both: Vec<String> = std::fs::read_to_string(&shared)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        both,
        [status.lines(), listed.lines()].concat(),
        "a second rwv appends its git after the first's, and runs alike trace alike"
    );
}

#[test]
fn a_command_measured_twice_in_one_state_starts_the_same_git() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    for (at, args) in [
        (ww("w1"), &["status"][..]),
        (a(), &["workweave", "list"][..]),
        (ww("w1"), &["doctor"][..]),
    ] {
        let trace = sb.root.join("trace");
        let one = started_by(&sb, &at, args, &trace);
        let two = started_by(&sb, &at, args, &trace);
        assert_eq!(
            one, two,
            "rwv {args:?} started different git on a second run"
        );
        assert_eq!(
            one.tally().iter().map(|(n, _)| n).sum::<usize>(),
            one.total(),
            "the tally accounts for every start"
        );
    }
}

#[test]
fn a_command_that_starts_no_git_counts_zero() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    let started = started_by(&sb, &a(), &["explain", "doctor"], &sb.root.join("explain"));
    assert_eq!(started.total(), 0, "{:?}", started.lines());
}

/// `cargo test --release --features test-pause --test scenario --
/// git_spawns_test::git_started_per_command --ignored --nocapture`
#[test]
#[ignore = "an instrument: prints how many git each command starts"]
fn git_started_per_command() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    eprintln!("{}", table(&sb, &reported_commands()));
}
