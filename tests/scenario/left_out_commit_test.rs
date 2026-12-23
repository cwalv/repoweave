//! A linear sync or landing stopped on `app`'s conflict, whose checkout the
//! operator then resets or skips past: the `--continue` leaves out the commit
//! it stopped at, as git's own continue does, and says so, never that the
//! commit is already on the target.

use crate::common::scenario_runner as runner;
use crate::common::scenario_sandbox::{Repo, Seed};
use crate::common::scenario_steps::{a, create, ww};
use repoweave::refusal::RefusalKind;
use runner::{Claim, Exit, Scenario, Step};

fn green(name: &'static str, steps: Vec<Step>) {
    runner::run(Scenario {
        name,
        seed: Seed::default(),
        steps,
    })
    .assert_fully_decided_green();
}

/// `w` commits `w-first`, then `readme-w`, which conflicts with `main`'s
/// `readme-main` and which `w`'s lock pins; `verb` stops on `readme-w`, the
/// operator runs `hand_off` in `app`, and the continue finishes without it.
fn left_out(verb: &'static str, hand_off: &[&str], name: &'static str) {
    let stop = Step::rwv(&ww("w"), &[verb]).expect(Exit::refuses_kind(RefusalKind::OpParked));
    let stop = match verb {
        "land" => stop.may_strand(&[Repo::Proj]).may_rewind(&[Repo::App]),
        _ => stop,
    };
    green(
        name,
        vec![
            Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
            create("w"),
            Step::commit_file(&ww("w"), Repo::App, "w-first", "first", "first\n"),
            Step::commit_file(&ww("w"), Repo::App, "readme-w", "README", "app in w\n"),
            Step::rwv(&ww("w"), &["lock", "--commit"]).expect(Exit::Succeeds),
            Step::commit_file(&a(), Repo::App, "readme-main", "README", "app on main\n"),
            Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
            stop,
            Step::git(&ww("w"), Repo::App, hand_off),
            Step::rwv(&ww("w"), &[verb, "--continue"])
                .expect(Exit::Succeeds)
                .may_strand(&[Repo::App, Repo::Proj])
                .may_rewind(&[Repo::App])
                .claim(Claim::OutputContains("left out the commit"))
                .claim(Claim::OutputContains("(readme-w)"))
                .claim(Claim::OutputLacks("already on")),
        ],
    );
}

#[test]
fn a_sync_continued_after_a_reset_says_it_left_the_commit_out() {
    left_out(
        "sync",
        &["reset", "-q", "--hard"],
        "a sync continued after a reset says it left the commit out",
    );
}

#[test]
fn a_sync_continued_after_a_skip_says_it_left_the_commit_out() {
    left_out(
        "sync",
        &["rebase", "--skip"],
        "a sync continued after a skip says it left the commit out",
    );
}

#[test]
fn a_landing_continued_after_a_reset_says_it_left_the_commit_out() {
    left_out(
        "land",
        &["reset", "-q", "--hard"],
        "a landing continued after a reset says it left the commit out",
    );
}

#[test]
fn a_landing_continued_after_a_skip_says_it_left_the_commit_out() {
    left_out(
        "land",
        &["rebase", "--skip"],
        "a landing continued after a skip says it left the commit out",
    );
}

#[test]
fn a_dropped_commit_whose_change_is_on_the_target_is_said_to_be_there() {
    green(
        "a dropped commit whose change is on the target is said to be there",
        vec![
            Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
            create("w"),
            Step::commit_file(&ww("w"), Repo::App, "x-in-w", "x", "x\n"),
            Step::rwv(&ww("w"), &["lock", "--commit"]).expect(Exit::Succeeds),
            Step::commit_file(&a(), Repo::App, "x-on-main", "x", "x\n"),
            Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
            Step::rwv(&ww("w"), &["sync"])
                .expect(Exit::Succeeds)
                .claim(Claim::OutputContains("already on main"))
                .claim(Claim::OutputLacks("left out")),
        ],
    );
}
