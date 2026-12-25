//! What a branch with dependents is offered: a one-run sync of a sibling
//! leaves dependents checked out in seats where they stand, a dependent the
//! sync cannot carry is offered merging the sibling in instead, and a
//! dependent checked out nowhere is offered choices that run without a
//! workspace.

use crate::common;
use crate::common::scenario_runner as runner;
use crate::common::scenario_sandbox as sandbox;
use common::scenario_steps::{a, create, dependent_of, main_moves_app, ww};
use repoweave::diagnosis::State;
use runner::{Claim, Exit, Scenario, Step};
use sandbox::{Repo, Seed};

fn scenario(name: &'static str, steps: Vec<Step>) -> Scenario {
    Scenario {
        name,
        seed: Seed::default(),
        steps,
    }
}

fn linear() -> Step {
    Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds)
}

fn work(at: &str, mark: &'static str) -> [Step; 2] {
    [
        Step::commit(&ww(at), Repo::App, mark),
        Step::rwv(&ww(at), &["lock", "--commit"]).expect(Exit::Succeeds),
    ]
}

/// `w1` with two seats `w2` and `w3` made inside it, each holding work of its
/// own; `w0`, a sibling of `w1`, holds work too. `sync --target proj--w0` in
/// `w1` rebases `w1` onto `w0` and leaves both dependents where they stand,
/// and `w2`'s own sync then carries its work onto `w1`'s new tip.
#[test]
fn a_one_run_sync_of_a_sibling_leaves_two_seated_dependents_where_they_stand() {
    let mut steps = vec![linear(), create("w0")];
    steps.extend(work("w0", "w0-app"));
    steps.push(create("w1"));
    steps.extend(work("w1", "w1-app"));
    for seat in ["w2", "w3"] {
        steps.push(
            Step::rwv(
                &ww("w1"),
                &["workweave", "create", seat, "--new-branch", seat],
            )
            .expect(Exit::Succeeds),
        );
    }
    steps.extend(work("w2", "w2-app"));
    steps.extend(work("w3", "w3-app"));
    steps.extend([
        Step::rwv(&ww("w1"), &["sync", "--target", "proj--w0"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .claim(Claim::OutputContains("'w2' is left where it stands"))
            .claim(Claim::OutputContains("'w3' is left where it stands")),
        Step::git(&ww("w1"), Repo::App, &["log", "--format=%s"])
            .claim(Claim::OutputContains("w1-app\nw0-app\n")),
        Step::git(&ww("w3"), Repo::App, &["log", "--format=%s"])
            .claim(Claim::OutputContains("w3-app\nw1-app\n"))
            .claim(Claim::OutputLacks("w0-app")),
        Step::rwv(&ww("w2"), &["sync"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::git(&ww("w2"), Repo::App, &["log", "--format=%s"])
            .claim(Claim::OutputContains("w2-app\nw1-app\nw0-app\n")),
    ]);
    runner::run(scenario(
        "a one-run sync of a sibling with two seated dependents",
        steps,
    ))
    .assert_fully_decided_green();
}

/// `w2`, cut in `w1` and checked out nowhere, holding work of its own and
/// lacking `w1`'s tip; `main` moves. A sync from the recorded target refuses
/// `w2` and offers no merge; a one-run `sync --target proj--w0` refuses it
/// too and offers merging `proj--w0` in instead, which runs and leaves `w2`
/// as it stands.
#[test]
fn a_one_run_sync_refusing_a_dependent_offers_merging_the_branch_in() {
    let mut steps = vec![linear(), create("w0")];
    steps.extend(work("w0", "w0-app"));
    steps.push(create("w1"));
    steps.extend(work("w1", "w1-app-1"));
    steps.push(dependent_of(&ww("w1"), "w2", "proj--w1"));
    steps.extend(work("w1", "w2-app"));
    steps.push(Step::rwv(&ww("w1"), &["switch", "proj--w1"]).expect(Exit::Succeeds));
    steps.extend(work("w1", "w1-app-2"));
    steps.extend(main_moves_app("main-app"));
    steps.extend([
        Step::rwv(&ww("w1"), &["sync"])
            .expect(Exit::refuses(Repo::Proj, State::TargetDependentLacksTip))
            .claim(Claim::OutputLacks("--from"))
            .claim(Claim::LocalStateUnchanged(ww("w1"))),
        Step::rwv(&ww("w1"), &["sync", "--target", "proj--w0"])
            .expect(Exit::refuses(Repo::Proj, State::TargetDependentLacksTip))
            .claim(Claim::OutputContains("rwv sync --from proj--w0"))
            .claim(Claim::LocalStateUnchanged(ww("w1"))),
        Step::rwv_printed_exactly(&ww("w1"), "rwv sync --from proj--w0")
            .expect(Exit::Succeeds)
            .claim(Claim::Contains {
                at: ww("w1"),
                repo: Repo::App,
                rev: "HEAD",
                mark: "w0-app",
            }),
        Step::git(&ww("w1"), Repo::App, &["log", "--format=%s", "w2"])
            .claim(Claim::OutputContains("w2-app\nw1-app-1\n"))
            .claim(Claim::OutputLacks("w0-app")),
    ]);
    runner::run(scenario(
        "a one-run sync refusing a dependent offers a merge",
        steps,
    ))
    .assert_fully_decided_green();
}

/// The delete refusal of the scenario below also offers opening `w2`; the
/// line runs as printed and opens it, where a branch of its own sits.
#[test]
fn the_open_it_line_a_delete_refusal_prints_opens_the_dependent() {
    let mut steps = vec![linear(), create("w1")];
    steps.extend(work("w1", "w1-app"));
    steps.extend([
        dependent_of(&ww("w1"), "w2", "proj--w1"),
        Step::rwv(&ww("w1"), &["switch", "proj--w1"]).expect(Exit::Succeeds),
        Step::rwv(&ww("w1"), &["land"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::rwv(&a(), &["workweave", "delete", "w1"])
            .expect(Exit::refuses(Repo::Proj, State::TargetDependents))
            .claim(Claim::OutputContains("rwv workweave create w2 --branch w2")),
        Step::rwv_printed_exactly(&a(), "rwv workweave create w2 --branch w2")
            .expect(Exit::Succeeds),
        Step::git(&ww("w2"), Repo::App, &["symbolic-ref", "--short", "HEAD"])
            .claim(Claim::OutputLine("w2")),
    ]);
    runner::run(scenario(
        "the open-it line a delete refusal prints opens the dependent",
        steps,
    ))
    .assert_fully_decided_green();
}

/// `w2`, cut in `w1` and checked out nowhere; `w1` lands. Deleting `w1`'s
/// workweave refuses `w2`, which lands into it, and prints choices that run
/// with no workspace of `w2`'s: opening it and recording it as landing into
/// `main`. The retarget runs, and the delete then runs.
#[test]
fn deleting_a_branch_whose_dependent_is_checked_out_nowhere_prints_choices() {
    let mut steps = vec![linear(), create("w1")];
    steps.extend(work("w1", "w1-app"));
    steps.extend([
        dependent_of(&ww("w1"), "w2", "proj--w1"),
        Step::rwv(&ww("w1"), &["switch", "proj--w1"]).expect(Exit::Succeeds),
        Step::rwv(&ww("w1"), &["land"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::rwv(&a(), &["workweave", "delete", "w1"])
            .expect(Exit::refuses(Repo::Proj, State::TargetDependents))
            .claim(Claim::OutputContains("choices:"))
            .claim(Claim::OutputContains("rwv workweave create w2 --branch w2"))
            .claim(Claim::OutputContains(
                "rwv branch set-mode w2 feature --target main",
            ))
            .claim(Claim::LocalStateUnchanged(ww("w1"))),
        Step::rwv_printed_exactly(&a(), "rwv branch set-mode w2 feature --target main")
            .expect(Exit::Succeeds),
        Step::rwv(&a(), &["workweave", "delete", "w1"])
            .expect(Exit::Succeeds)
            .claim(Claim::WorkweaveGone(ww("w1"))),
    ]);
    runner::run(scenario(
        "deleting a branch with a dependent checked out nowhere",
        steps,
    ))
    .assert_fully_decided_green();
}

/// `w1` lands while `w2`, made inside it, holds a commit in `app` and the
/// lock commit that records it: the landing says so, in each repo, and its
/// exit status is as before.
#[test]
fn a_landing_names_a_dependent_holding_commits_it_lacks() {
    let mut steps = vec![linear(), create("w1")];
    steps.extend(work("w1", "w1-app"));
    steps.push(
        Step::rwv(
            &ww("w1"),
            &["workweave", "create", "w2", "--new-branch", "w2"],
        )
        .expect(Exit::Succeeds),
    );
    steps.extend(work("w2", "w2-app"));
    steps.push(
        Step::rwv(&ww("w1"), &["land"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .claim(Claim::OutputContains(
                "'w2' lands into 'proj--w1' and holds 2 commit(s) of its own",
            ))
            .claim(Claim::OutputContains("they are not in what was landed")),
    );
    runner::run(scenario(
        "a landing names a dependent holding commits",
        steps,
    ))
    .assert_fully_decided_green();
}

/// `w1` lands with nothing landing into it: no such line.
#[test]
fn a_landing_with_no_dependent_names_none() {
    let mut steps = vec![linear(), create("w1")];
    steps.extend(work("w1", "w1-app"));
    steps.push(
        Step::rwv(&ww("w1"), &["land"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .claim(Claim::OutputLacks("they are not in what was landed")),
    );
    runner::run(scenario("a landing with no dependent", steps)).assert_fully_decided_green();
}

/// `--retire` records the dependents onto the target and keeps them; the note
/// is said first, while they still land into the retired branch.
#[test]
fn a_retiring_landing_names_a_dependent_holding_commits_it_lacks() {
    let mut steps = vec![linear(), create("w1")];
    steps.extend(work("w1", "w1-app"));
    steps.push(
        Step::rwv(
            &ww("w1"),
            &["workweave", "create", "w2", "--new-branch", "w2"],
        )
        .expect(Exit::Succeeds),
    );
    steps.extend(work("w2", "w2-app"));
    steps.push(
        Step::rwv(&ww("w1"), &["land", "--retire"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .claim(Claim::OutputContains(
                "'w2' lands into 'proj--w1' and holds 2 commit(s) of its own",
            ))
            .claim(Claim::OutputContains("'w2' now lands into 'main'"))
            .claim(Claim::WorkweaveGone(ww("w1"))),
    );
    runner::run(scenario("a retiring landing names a dependent", steps))
        .assert_fully_decided_green();
}
