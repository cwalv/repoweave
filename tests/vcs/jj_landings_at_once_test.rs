//! Verbs that run at once in workspaces they share: each one's log entry
//! holds a workspace for as long as its operation does and no longer.

use super::jj_log_test::{entries_of, primary, stands};
use super::jj_write_race_test::{git, ok, seat_of, write, Landing, APP};
use crate::common::cli::describe;
use crate::common::pause::Paused;
use std::path::{Path, PathBuf};
use std::process::Output;

/// Two seats, each with a commit of its own to land on `main`.
pub(super) struct Two {
    pub(super) l: Landing,
    pub(super) seats: [PathBuf; 2],
}

const MINE: [&str; 2] = ["new.txt", "other.txt"];

impl Two {
    pub(super) fn new() -> Self {
        let l = Landing::new();
        let other = seat_of(&l.w, "other");
        let theirs = other.join(APP);
        write(&theirs, MINE[1], "landed\n");
        git(&theirs, &["add", "."]);
        git(&theirs, &["commit", "-qm", "the other landing"]);
        let seats = [repoweave::path_spelling::resolve(&l.seat).unwrap(), other];
        Self { l, seats }
    }

    fn run(&self, at: &Path, args: &[&str]) -> Output {
        self.l.rwv(args).current_dir(at).output().unwrap()
    }

    pub(super) fn held(&self, at: &Path, args: &[&str], step: &str) -> Paused {
        let mut verb = self.l.rwv(args);
        verb.current_dir(at);
        let of = at.file_name().unwrap().to_str().unwrap();
        let dir = primary(&self.l).with_file_name(format!("hold-{of}-{step}"));
        Paused::spawn(verb, step, &dir).unwrap_or_else(|e| panic!("{step}: {e}"))
    }

    pub(super) fn landed(&self, which: usize) -> bool {
        let listed = git(&self.l.app, &["ls-tree", "--name-only", "main"]);
        listed.lines().any(|name| name == MINE[which])
    }

    #[track_caller]
    fn assert_both_landed(&self, when: &str) {
        assert!(self.landed(0) && self.landed(1), "{when}");
        assert_eq!(git(&self.l.app, &["status", "--porcelain"]), "", "{when}");
        let entries = entries_of(&self.l);
        for entry in &entries {
            let id = &entry["head"]["id"];
            let taken_back = entries.iter().any(|e| e["head"]["takes_back"] == *id);
            assert!(taken_back || stands(entry) == "ended", "{when}: {entry:#}");
        }
    }
}

const LAND: &[&str] = &["land"];
const RETIRE: &[&str] = &["land", "--retire"];

/// Each point of a landing after it let its target go.
const LET_GO: [(&[&str], &str); 6] = [
    (LAND, "ending"),
    (LAND, "aligning-source"),
    (LAND, "log-round-ended"),
    (RETIRE, "retire"),
    (RETIRE, "ending"),
    (RETIRE, "log-round-ended"),
];

#[test]
fn a_landing_lands_beside_one_that_let_its_target_go() {
    for (args, step) in LET_GO {
        for (first, second) in [(0, 1), (1, 0)] {
            let two = Two::new();
            let when = format!("{args:?} of {first} held at {step}");
            let held = two.held(&two.seats[first], args, step);
            let out = two.run(&two.seats[second], args);
            assert!(out.status.success(), "{when}: {}", describe(&out));
            ok(&held.release());
            two.assert_both_landed(&when);
        }
    }
}

#[test]
fn two_landings_that_end_at_the_same_moment_both_end() {
    for (args, step) in LET_GO {
        for ends_first in [0, 1] {
            let two = Two::new();
            let when = format!("{args:?} at {step}, {ends_first} first");
            let mut both = two.seats.each_ref().map(|seat| {
                let held = two.held(seat, args, step);
                Some(held)
            });
            for which in [ends_first, 1 - ends_first] {
                let out = both[which].take().unwrap().release();
                assert!(out.status.success(), "{when}: {}", describe(&out));
            }
            two.assert_both_landed(&when);
        }
    }
}

#[test]
fn a_landing_killed_once_it_let_its_target_go_holds_up_no_other() {
    for (args, step) in LET_GO {
        let two = Two::new();
        two.held(&two.seats[0], args, step).kill();
        let out = two.run(&two.seats[1], RETIRE);
        let when = format!("{args:?} killed at {step}");
        assert!(out.status.success(), "{when}: {}", describe(&out));
        assert!(two.landed(0) && two.landed(1), "{when}");
    }
}

/// A `--continue` that takes the target again and is refused gives it up
/// again, in its entry too.
#[test]
fn a_refused_continue_of_a_landing_that_let_its_target_go_holds_up_no_other() {
    let two = Two::new();
    two.held(&two.seats[0], LAND, "ending").kill();
    ok(&two.run(&two.seats[1], RETIRE));
    let third = seat_of(&two.l.w, "third");
    write(&third.join(APP), "third.txt", "landed\n");
    git(&third.join(APP), &["add", "."]);
    git(&third.join(APP), &["commit", "-qm", "the third landing"]);

    let refused = two.run(&two.seats[0], &["land", "--continue"]);
    assert!(!refused.status.success(), "{}", describe(&refused));
    let out = two.run(&third, RETIRE);
    assert!(out.status.success(), "{}", describe(&out));

    ok(&two.run(&two.seats[0], &["abort", "--leave-target"]));
    two.assert_both_landed("once the first is taken out");
}

/// A landing killed as it retires, continued, waits for no one and holds no
/// one up.
#[test]
fn a_retire_continued_after_a_kill_holds_only_its_seat() {
    let two = Two::new();
    two.held(&two.seats[0], RETIRE, "retiring").kill();
    let mut on = two.l.rwv(&["land", "--continue"]);
    on.current_dir(&two.seats[0]);
    let dir = primary(&two.l).parent().unwrap().join("hold-continued");
    let held = Paused::spawn(on, "retire", &dir).unwrap_or_else(|e| panic!("{e}"));
    let out = two.run(&two.seats[1], RETIRE);
    assert!(out.status.success(), "{}", describe(&out));
    ok(&held.release());
    two.assert_both_landed("continued");
}

/// The entry lets go of the target while the claim still keeps the next
/// landing out, so no landing let in finds it.
#[test]
fn the_entry_lets_the_target_go_before_the_claim_does() {
    let runs: [&[&[&str]]; 3] = [&[LAND], &[RETIRE], &[LAND, &["abort"]]];
    for args in runs {
        let two = Two::new();
        let seat = &two.seats[0];
        if let [first, _] = args {
            two.held(seat, first, "landed").kill();
        }
        let held = two.held(seat, args[args.len() - 1], "log-let-go");
        let entry = entries_of(&two.l).pop().unwrap();
        assert_ne!(stands(&entry), "ended", "{args:?}");
        let workspaces = entry["head"]["workspaces"].as_array().unwrap();
        let named = workspaces.iter().map(|w| Path::new(w.as_str().unwrap()));
        assert!(named.eq([seat.as_path()]), "{args:?}: {workspaces:?}");
        let claims = primary(&two.l).join("projects/proj/.git/rwv-landings");
        assert!(claims.exists(), "{args:?}");
        ok(&held.release());
        assert!(!claims.exists(), "{args:?}");
    }
}

#[test]
fn a_landing_killed_as_its_entry_let_the_target_go_ends_when_it_goes_on() {
    for args in [LAND, RETIRE] {
        let two = Two::new();
        two.held(&two.seats[0], args, "log-let-go").kill();
        ok(&two.run(&two.seats[0], &["land", "--continue"]));
        ok(&two.run(&two.seats[1], args));
        two.assert_both_landed(&format!("{args:?}"));
    }
}

/// The target's workspace names the landing no more, and an abort typed there
/// takes it back all the same.
#[test]
fn an_abort_typed_in_a_target_that_was_let_go_takes_the_landing_back() {
    let two = Two::new();
    let kept = two.seats[0].join("kept.txt");
    std::fs::write(&kept, "mine\n").unwrap();
    let stopped = two.run(&two.seats[0], RETIRE);
    assert!(!stopped.status.success(), "{}", describe(&stopped));
    let landed = entries_of(&two.l).pop().unwrap();
    assert_eq!(stands(&landed), "stopped");
    let out = two.run(&primary(&two.l), &["abort"]);
    ok(&out);
    let said = describe(&out);
    let abort = entries_of(&two.l).pop().unwrap();
    assert_eq!(abort["head"]["takes_back"], landed["head"]["id"], "{said}");
    assert_eq!(stands(&abort), "ended", "{said}");
    assert!(!two.landed(0), "{said}");
    std::fs::remove_file(kept).unwrap();
    ok(&two.run(&two.seats[1], LAND));
    ok(&two.run(&two.seats[0], LAND));
    assert!(two.landed(0) && two.landed(1));
}

/// An undo holds each workspace whose checkouts it moves, whatever the entry
/// it takes back still held when it ended, and a landing into one is refused
/// before it begins.
#[test]
fn an_undo_of_a_landing_keeps_other_verbs_out_of_the_target() {
    let two = Two::new();
    ok(&two.run(&two.seats[0], LAND));
    let landed = entries_of(&two.l).pop().unwrap();
    let landed = landed["head"]["id"].as_str().unwrap();
    let mut undo = two.l.rwv(&["undo", landed]);
    undo.env("RWV_TEST_PAUSE_IN", primary(&two.l));
    let dir = primary(&two.l).parent().unwrap().join("hold-undo");
    let held = Paused::spawn(undo, "undo-logged", &dir).unwrap_or_else(|e| panic!("{e}"));
    let seat = &two.seats[1];
    let tips = || {
        [&two.l.app, &seat.join(APP), &seat.join("projects/proj")]
            .map(|dir| git(dir, &["rev-parse", "HEAD"]))
    };
    let stood = tips();
    let out = two.run(seat, LAND);
    let said = describe(&out);
    crate::common::cli::refused(&out, repoweave::refusal::RefusalKind::UnfinishedVerb);
    assert!(said.contains("`rwv undo` is not finished in"), "{said}");
    assert!(!said.contains("land --continue"), "{said}");
    assert_eq!(tips(), stood, "{said}");
    let none = describe(&two.run(seat, &["abort"]));
    assert!(none.contains("no-op-recorded"), "{none}");
    ok(&held.release());
    ok(&two.run(&two.seats[1], LAND));
    assert!(!two.landed(0) && two.landed(1));
}

/// A landing that finds another verb's entry unfinished in its target says so
/// as an unfinished verb, names the way on, and leaves no claim and no
/// starting state of its own; once the verb it names is killed, the same
/// landing runs.
#[test]
fn a_landing_beside_an_unfinished_verb_names_the_way_on_and_leaves_nothing_behind() {
    let two = Two::new();
    ok(&two.run(&two.seats[0], LAND));
    let landed = landed_entry(&two);
    let mut undo = two.l.rwv(&["undo", &landed]);
    undo.env("RWV_TEST_PAUSE_IN", primary(&two.l));
    let dir = primary(&two.l).parent().unwrap().join("hold-ways");
    let held = Paused::spawn(undo, "undo-logged", &dir).unwrap_or_else(|e| panic!("{e}"));
    let project = primary(&two.l).join("projects/proj");
    let standing = || {
        [
            git(&two.l.app, &["for-each-ref", "refs/rwv"]),
            git(&project, &["for-each-ref", "refs/rwv"]),
            std::fs::read_dir(project.join(".git/rwv-landings"))
                .map(|all| all.flatten().count().to_string())
                .unwrap_or_default(),
        ]
    };
    let stood = standing();

    let out = two.run(&two.seats[1], LAND);

    let said = describe(&out);
    crate::common::cli::refused(&out, repoweave::refusal::RefusalKind::UnfinishedVerb);
    assert!(said.contains("`rwv undo` is not finished in"), "{said}");
    assert!(said.contains("wait for it, then run this again"), "{said}");
    assert!(
        !said.contains("abort") && !said.contains("--continue"),
        "{said}"
    );
    assert_eq!(standing(), stood, "{said}");
    held.kill();
    ok(&two.run(&two.seats[1], LAND));
}

/// An undo `entry`, held after its plan is made and before its entry begins.
pub(super) fn undo_held_after_its_plan(two: &Two, entry: &str) -> Paused {
    let mut undo = two.l.rwv(&["undo", entry]);
    undo.env("RWV_TEST_PAUSE_IN", primary(&two.l));
    let dir = primary(&two.l).parent().unwrap().join("hold-planned");
    Paused::spawn(undo, "undo-planned", &dir).unwrap_or_else(|e| panic!("{e}"))
}

fn landed_entry(two: &Two) -> String {
    let landed = entries_of(&two.l).pop().unwrap();
    landed["head"]["id"].as_str().unwrap().to_owned()
}

#[test]
fn an_undo_planned_before_another_undo_of_the_entry_ended_changes_nothing() {
    let two = Two::new();
    ok(&two.run(&two.seats[0], LAND));
    let landed = landed_entry(&two);
    let before = git(&two.l.app, &["rev-parse", "main"]);
    let held = undo_held_after_its_plan(&two, &landed);
    let whole = two.run(&two.seats[1], &["undo", &landed]);
    ok(&whole);
    let after_whole = git(&two.l.app, &["rev-parse", "main"]);
    assert_ne!(after_whole, before);
    let late = held.release();
    let said = format!("{}\n{}", describe(&whole), describe(&late));
    assert!(!late.status.success(), "{said}");
    assert_eq!(
        git(&two.l.app, &["rev-parse", "main"]),
        after_whole,
        "{said}"
    );
    assert!(!two.landed(0), "{said}");
    for entry in entries_of(&two.l) {
        assert_eq!(stands(&entry), "ended", "{said}");
    }
}

#[test]
fn an_undo_planned_before_a_landing_on_what_it_takes_back_changes_nothing() {
    let two = Two::new();
    ok(&two.run(&two.seats[0], LAND));
    let landed = landed_entry(&two);
    let held = undo_held_after_its_plan(&two, &landed);
    let landing = two.run(&two.seats[1], LAND);
    let landing_said = describe(&landing);
    let late = held.release();
    let said = format!("{landing_said}\n{}", describe(&late));
    assert!(!late.status.success(), "{said}");
    assert!(landing.status.success(), "{said}");
    two.assert_both_landed(&said);
    for entry in entries_of(&two.l) {
        assert_eq!(stands(&entry), "ended", "{said}");
    }
}
