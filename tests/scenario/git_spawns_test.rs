//! The git an `rwv` command starts, as a `test-pause` build records them in
//! `RWV_TEST_GIT_TRACE`; the harness is `tests/common/spawn_count.rs`.
//!
//! The checked tests hold that the trace records what rwv starts, that every
//! rwv sharing a file appends to it, and that two measurements of one command
//! in one state agree, so a count reported from it can be taken again. The
//! ignored one prints, for a fixed set of commands in a project of three
//! members and two workweaves, how many git each starts with a tally by
//! arguments. The last checked test holds `workweave create` to a count.

use crate::common;
use common::scenario_sandbox::Repo;
use common::scenario_steps::{a, ww};
#[cfg(not(feature = "jj-engine"))]
use common::spawn_count::some_git_started;
use common::spawn_count::{project_with_two_workweaves, reported_commands, started_by, table};

fn needs_trace() -> bool {
    if cfg!(feature = "test-pause") {
        return false;
    }
    common::report_skip("rwv traces the git it starts only in a test-pause build");
    true
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn the_trace_holds_each_git_a_command_starts_and_every_rwv_appends_to_it() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    let status = started_by(&sb, &ww("w1"), &["status"], &sb.root.join("status"));
    let top_levels = status.lines().into_iter().filter(|line| {
        line == "rev-parse --path-format=absolute --show-toplevel --git-dir --git-common-dir"
    });
    some_git_started(
        top_levels.count(),
        format_args!(
            "rwv status asks where each checkout's top level is; traced:\n{}",
            status.lines().join("\n")
        ),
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
        both.iter()
            .map(|line| line
                .split_once('\t')
                .map_or(line.as_str(), |(_, args)| args))
            .map(str::to_owned)
            .collect::<Vec<_>>(),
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

const GIT_PER_MEMBER_IN_THE_PARENT: usize = 15;
const GIT_PER_MEMBER_IN_THE_NEW_SEAT: usize = 29;

#[test]
fn creating_a_seat_starts_a_fixed_number_of_git_per_member_and_none_in_a_sibling_seat() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    let mut siblings = vec![ww("w1"), ww("w2")];
    // A filesystem that clones files adds one hash of the source's files in
    // the parent and one verification of the placed files in the seat.
    for (withheld, name, extra) in [(Some("reflink,hard-link"), "w3", 0), (None, "w4", 1)] {
        sb.withhold(withheld);
        let started = started_by(
            &sb,
            &a(),
            &["workweave", "create", "--project", "proj", name],
            &sb.root.join("create"),
        );
        for sibling in &siblings {
            assert_eq!(
                started.touching(&sb.place_root(sibling)),
                Vec::<&str>::new(),
                "creating {name} reads no sibling seat: nothing it creates is checked out there"
            );
        }
        for member in Repo::MEMBERS {
            let in_parent = started.touching(&sb.checkout(&a(), member));
            assert!(
                in_parent.len() <= GIT_PER_MEMBER_IN_THE_PARENT + extra,
                "{} git in the parent's {member:?} creating {name}, at most {}:\n{}",
                in_parent.len(),
                GIT_PER_MEMBER_IN_THE_PARENT + extra,
                in_parent.join("\n")
            );
            let in_seat = started.touching(&sb.checkout(&ww(name), member));
            assert!(
                in_seat.len() <= GIT_PER_MEMBER_IN_THE_NEW_SEAT + extra,
                "{} git in {name}'s {member:?}, at most {}:\n{}",
                in_seat.len(),
                GIT_PER_MEMBER_IN_THE_NEW_SEAT + extra,
                in_seat.join("\n")
            );
        }
        siblings.push(ww(name));
    }
    sb.withhold(None);
}
