//! A linear sync or landing stopped on `app`'s conflict, whose checkout the
//! operator then resets or skips past: the `--continue` leaves out the commit
//! it stopped at, as git's own continue does, and says so, never that the
//! commit is already on the target.

use crate::common::scenario_runner as runner;
use crate::common::scenario_sandbox::{Repo, Seed};
use crate::common::scenario_steps::{a, create, dependent_of, ww};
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

/// `w1`'s dependent `w2` commits `readme-w2`, pinned by `w2`'s lock, which
/// conflicts with `main`'s `readme-main`; `verb` in `w1` stops carrying `w2`,
/// the operator resets `app`, and the continue carries `w2` without it,
/// saying nothing of the dropped commit being on the target.
fn carried_left_out(verb: &'static str, name: &'static str) {
    green(
        name,
        vec![
            Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
            create("w1"),
            Step::commit(&ww("w1"), Repo::App, "w1-app"),
            Step::rwv(&ww("w1"), &["lock", "--commit"]).expect(Exit::Succeeds),
            dependent_of(&ww("w1"), "w2", "proj--w1"),
            Step::commit_file(&ww("w1"), Repo::App, "readme-w2", "README", "app in w2\n"),
            Step::rwv(&ww("w1"), &["lock", "--commit"]).expect(Exit::Succeeds),
            Step::rwv(&ww("w1"), &["switch", "proj--w1"]).expect(Exit::Succeeds),
            Step::commit_file(&a(), Repo::App, "readme-main", "README", "app on main\n"),
            Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
            Step::rwv(&ww("w1"), &[verb])
                .expect(Exit::refuses_kind(RefusalKind::OpParked))
                .may_strand(&[Repo::Proj])
                .may_rewind(&[Repo::App]),
            Step::git(&ww("w1"), Repo::App, &["reset", "-q", "--hard"]),
            Step::rwv(&ww("w1"), &[verb, "--continue"])
                .expect(Exit::Succeeds)
                .may_strand(&[Repo::App, Repo::Proj])
                .may_rewind(&[Repo::App])
                .claim(Claim::OutputContains("carried 'w2' along"))
                .claim(Claim::OutputContains("re-pinned"))
                .claim(Claim::OutputLacks("already on")),
        ],
    );
}

#[test]
fn a_sync_carrying_a_dependent_past_a_reset_never_says_already_on() {
    carried_left_out(
        "sync",
        "a sync carrying a dependent past a reset never says already on",
    );
}

#[test]
fn a_landing_carrying_a_dependent_past_a_reset_never_says_already_on() {
    carried_left_out(
        "land",
        "a landing carrying a dependent past a reset never says already on",
    );
}

/// The same carry stop, `w1` holding a commit past its pin, reached by a
/// landing killed after its relock commit and continued: the resumed landing reports the carry's re-pin from what
/// its earlier run made, and never says the dropped commit is on the target.
#[test]
fn a_resumed_landing_carrying_a_dependent_past_a_reset_never_says_already_on() {
    green(
        "a resumed landing carrying a dependent past a reset never says already on",
        vec![
            Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
            create("w1"),
            Step::commit(&ww("w1"), Repo::App, "w1-app"),
            Step::rwv(&ww("w1"), &["lock", "--commit"]).expect(Exit::Succeeds),
            Step::commit(&ww("w1"), Repo::App, "w1-unpinned"),
            dependent_of(&ww("w1"), "w2", "proj--w1"),
            Step::git(
                &ww("w1"),
                Repo::App,
                &["merge", "--ff-only", "-q", "proj--w1"],
            ),
            Step::commit_file(&ww("w1"), Repo::App, "readme-w2", "README", "app in w2\n"),
            Step::rwv(&ww("w1"), &["lock", "--commit"]).expect(Exit::Succeeds),
            Step::rwv(&ww("w1"), &["switch", "proj--w1"]).expect(Exit::Succeeds),
            Step::commit_file(&a(), Repo::App, "readme-main", "README", "app on main\n"),
            Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
            Step::rwv_paused(&ww("w1"), &["land"], "relock-committed", "relocking"),
            Step::kill("relocking"),
            Step::rwv(&ww("w1"), &["land", "--continue"])
                .expect(Exit::refuses_kind(RefusalKind::OpParked))
                .may_strand(&[Repo::Proj])
                .may_rewind(&[Repo::App])
                .claim(Claim::OutputContains("carrying 'w2' along")),
            Step::git(&ww("w1"), Repo::App, &["reset", "-q", "--hard"]),
            Step::rwv(&ww("w1"), &["land", "--continue"])
                .expect(Exit::Succeeds)
                .may_strand(&[Repo::App, Repo::Proj])
                .may_rewind(&[Repo::App])
                .claim(Claim::OutputContains("re-pinned"))
                .claim(Claim::OutputLacks("already on")),
        ],
    );
}
