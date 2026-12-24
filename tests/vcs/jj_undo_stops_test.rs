//! A verb that stops and goes on moves some things in two rounds of one
//! entry; what a person does on those between the rounds, and what `rwv undo`
//! and `rwv abort` then do.

use super::jj_log_test::{conflicting, entries_of, primary, project, run, stands};
use super::jj_write_race_test::{git, write, Landing, APP};
use crate::common::cleared_env;
use crate::common::cli::describe;
use crate::common::pause::Paused;
use std::path::Path;

fn commit_by_hand(dir: &Path, path: &str) -> String {
    write(dir, path, "by hand\n");
    git(dir, &["add", path]);
    git(dir, &["commit", "-qm", "by hand"]);
    git(dir, &["rev-parse", "HEAD"])
}

const BY_HAND: &str = "by-hand.txt";

/// A landing that stopped, a commit by hand on the seat's project branch,
/// the landing gone on with, and then undone: what the undo said.
struct Undone {
    l: Landing,
    mine: String,
    said: String,
    before: String,
}

fn undone_after_a_commit_at_the_stop(args: &[&str]) -> Undone {
    let l = conflicting().l;
    let seat = l.seat.join(APP);
    let seat_project = l.seat.join("projects/proj");
    let before = git(&project(&l), &["rev-parse", "proj--seat"]);
    assert!(!run(&l, args).status.success(), "{args:?} was to stop");
    let mine = commit_by_hand(&seat_project, BY_HAND);
    write(&seat, "a.txt", "both\n");
    git(&seat, &["add", "a.txt"]);
    let on = run(&l, &["land", "--continue"]);
    assert!(on.status.success(), "{}", describe(&on));
    let entry = entries_of(&l)
        .into_iter()
        .rev()
        .find(|e| e["verb"] == "land")
        .unwrap();
    let id = entry["head"]["id"].as_str().unwrap().to_owned();
    let out = run_in(&l, &project(&l), &["undo", &id]);
    assert!(out.status.success(), "{}", describe(&out));
    Undone {
        l,
        mine,
        said: describe(&out),
        before,
    }
}

fn run_in(l: &Landing, dir: &Path, args: &[&str]) -> std::process::Output {
    l.rwv(args).current_dir(dir).output().unwrap()
}

/// The command the undo printed to bring the commits back as a branch.
fn printed_command(said: &str) -> Vec<String> {
    let line = said
        .lines()
        .find_map(|line| line.split_once("this brings them back as a branch: "))
        .unwrap_or_else(|| panic!("no way back is named:\n{said}"));
    line.1.split_whitespace().map(str::to_owned).collect()
}

fn branches_holding(dir: &Path, commit: &str) -> String {
    git(dir, &["branch", "--contains", commit])
}

#[test]
fn what_a_person_commits_at_a_landings_stop_is_kept_and_named_by_its_undo() {
    for args in [&["land"][..], &["land", "--retire"]] {
        let u = undone_after_a_commit_at_the_stop(args);
        let proj = project(&u.l);
        assert!(u.said.contains("made by hand at its stop"), "{}", u.said);
        assert!(
            u.said.contains(BY_HAND) || u.said.contains("by hand"),
            "{}",
            u.said
        );
        assert_eq!(
            git(&proj, &["rev-parse", "proj--seat"]),
            u.before,
            "{}",
            u.said
        );
        assert_eq!(branches_holding(&proj, &u.mine), "", "{}", u.said);
        let point = git(
            &proj,
            &["for-each-ref", "--contains", &u.mine, "refs/rwv/backup"],
        );
        assert!(point.contains(&u.mine), "{point}\n{}", u.said);

        let command = printed_command(&u.said);
        let out = cleared_env::command(&command[0])
            .args(&command[1..])
            .current_dir(primary(&u.l).parent().unwrap())
            .output()
            .unwrap();
        assert!(out.status.success(), "{command:?}: {}", describe(&out));
        assert!(
            branches_holding(&proj, &u.mine).contains("kept-"),
            "{command:?}"
        );
    }
}

#[test]
fn the_branch_the_undo_names_is_one_nothing_has() {
    let l = conflicting().l;
    let seat = l.seat.join(APP);
    let seat_project = l.seat.join("projects/proj");
    assert!(!run(&l, &["land"]).status.success());
    let mine = commit_by_hand(&seat_project, BY_HAND);
    git(
        &project(&l),
        &["branch", &format!("kept-{}", &mine[..7]), "main"],
    );
    write(&seat, "a.txt", "both\n");
    git(&seat, &["add", "a.txt"]);
    assert!(run(&l, &["land", "--continue"]).status.success());
    let id = entries_of(&l).last().unwrap()["head"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let out = run_in(&l, &project(&l), &["undo", &id]);
    let said = describe(&out);
    assert!(out.status.success(), "{said}");
    let command = printed_command(&said);
    let made = cleared_env::command(&command[0])
        .args(&command[1..])
        .output()
        .unwrap();
    assert!(made.status.success(), "{command:?}: {}", describe(&made));
}

#[test]
fn what_a_stop_leaves_to_an_abort_stays_on_the_branch() {
    let l = conflicting().l;
    let seat_project = l.seat.join("projects/proj");
    assert!(!run(&l, &["land"]).status.success());
    let mine = commit_by_hand(&seat_project, BY_HAND);
    let out = run(&l, &["abort"]);
    assert!(out.status.success(), "{}", describe(&out));
    assert!(branches_holding(&seat_project, &mine).contains("proj--seat"));
}

#[test]
fn a_restore_point_of_an_undo_stands_when_the_entries_are_gone_and_the_store_collected() {
    let u = undone_after_a_commit_at_the_stop(&["land"]);
    let proj = project(&u.l);
    let log = primary(&u.l).join(".rwv/log");
    for file in std::fs::read_dir(&log).unwrap() {
        std::fs::remove_file(file.unwrap().path()).unwrap();
    }
    run_in(&u.l, &proj, &["lock"]);
    git(&proj, &["reflog", "expire", "--expire=now", "--all"]);
    git(&proj, &["gc", "-q", "--prune=now"]);
    git(&proj, &["cat-file", "-e", &u.mine]);
    let listed = run_in(&u.l, &proj, &["restore-point", "list"]);
    assert!(
        describe(&listed).contains(&u.mine[..7]),
        "{}",
        describe(&listed)
    );
}

fn land_entry(l: &Landing) -> String {
    let all = entries_of(l);
    let land = all.iter().rev().find(|e| e["verb"] == "land").unwrap();
    land["head"]["id"].as_str().unwrap().to_owned()
}

#[test]
fn the_undo_of_such_an_undo_brings_the_branch_forward_and_says_nothing_is_missing() {
    let u = undone_after_a_commit_at_the_stop(&["land"]);
    let proj = project(&u.l);
    let undo = entries_of(&u.l).pop().unwrap();
    let id = undo["head"]["id"].as_str().unwrap().to_owned();
    let out = run_in(&u.l, &proj, &["undo", &id]);
    let said = describe(&out);
    assert!(out.status.success(), "{said}");
    assert!(!said.contains("made by hand"), "{said}");
    assert!(
        branches_holding(&proj, &u.mine).contains("proj--seat"),
        "{said}"
    );
}

#[test]
fn a_commit_a_branch_beside_holds_is_not_said_to_be_missing() {
    let l = conflicting().l;
    let seat = l.seat.join(APP);
    let seat_project = l.seat.join("projects/proj");
    assert!(!run(&l, &["land"]).status.success());
    let mine = commit_by_hand(&seat_project, BY_HAND);
    git(&project(&l), &["branch", "mine-too", &mine]);
    write(&seat, "a.txt", "both\n");
    git(&seat, &["add", "a.txt"]);
    assert!(run(&l, &["land", "--continue"]).status.success());
    let out = run_in(&l, &project(&l), &["undo", &land_entry(&l)]);
    let said = describe(&out);
    assert!(out.status.success(), "{said}");
    assert!(!said.contains("made by hand"), "{said}");
}

#[test]
fn an_undo_killed_after_the_restore_point_and_before_the_move_loses_nothing() {
    let l = conflicting().l;
    let seat = l.seat.join(APP);
    let seat_project = l.seat.join("projects/proj");
    let proj = project(&l);
    assert!(!run(&l, &["land"]).status.success());
    let mine = commit_by_hand(&seat_project, BY_HAND);
    write(&seat, "a.txt", "both\n");
    git(&seat, &["add", "a.txt"]);
    assert!(run(&l, &["land", "--continue"]).status.success());
    let landed = land_entry(&l);
    let mut undo = l.rwv(&["undo", &landed]);
    undo.current_dir(primary(&l))
        .env("RWV_TEST_PAUSE_IN", project(&l));
    let dir = primary(&l).parent().unwrap().join("hold-undo-held");
    Paused::spawn(undo, "undo-held", &dir)
        .unwrap_or_else(|e| panic!("{e}"))
        .kill();
    let points = git(
        &proj,
        &["for-each-ref", "--contains", &mine, "refs/rwv/backup"],
    );
    assert!(points.contains(&mine), "{points}");

    let settled = run_in(&l, &proj, &["lock"]);
    assert!(settled.status.success(), "{}", describe(&settled));
    let again = run_in(&l, &proj, &["undo", &land_entry(&l)]);
    let said = describe(&again);
    let taken = !branches_holding(&proj, &mine).contains("proj--seat");
    let named = said.contains("made by hand") && said.contains("restore point");
    let already = said.contains("already") || said.contains("taken back");
    assert!(
        (again.status.success() && named) || (!again.status.success() && already) || taken,
        "{said}"
    );
    let listed = run_in(&l, &proj, &["restore-point", "list"]);
    assert!(
        describe(&listed).contains(&mine[..7]),
        "{}",
        describe(&listed)
    );
}

#[test]
fn a_conflict_the_person_concluded_with_a_commit_of_their_own_is_kept_and_said_so() {
    let l = conflicting().l;
    let seat = l.seat.join(APP);
    assert!(!run(&l, &["land"]).status.success());
    write(&seat, "a.txt", "both\n");
    git(&seat, &["add", "a.txt"]);
    git(&seat, &["commit", "-qm", "resolved by hand"]);
    let mine = git(&seat, &["rev-parse", "HEAD"]);
    let on = run(&l, &["land", "--continue"]);
    assert!(on.status.success(), "{}", describe(&on));
    let out = run_in(&l, &project(&l), &["undo", &land_entry(&l)]);
    let said = describe(&out);
    assert!(out.status.success(), "{said}");
    let points = git(
        &l.app,
        &["for-each-ref", "--contains", &mine, "refs/rwv/backup"],
    );
    assert!(points.contains(&mine), "{points}\n{said}");
    assert!(said.contains("resolved by hand"), "{said}");
}
