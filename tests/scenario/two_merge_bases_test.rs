//! A landing whose project histories have more than one merge base asks
//! about the target's entries it changes as it does with one.

use crate::common::scenario_runner as runner;
use crate::common::scenario_sandbox::{Place, Repo, Seed};
use crate::common::scenario_steps::{a, create, ww, APP};
use repoweave::diagnosis::State;
use repoweave::refusal::RefusalKind;
use runner::{Claim, Exit, Scenario, Step};

/// `main` and the workweave took each other's first commit in, so they have two
/// merge bases, and in the newer of them `app` is still `owned`. The workweave
/// takes the role `main` gave `app` back: a landing of that is refused as any
/// other change of the target's entry is.
#[test]
fn a_role_taken_back_beside_a_second_merge_base_is_asked_for() {
    runner::run(Scenario {
        name: "a role taken back beside a second merge base is asked for",
        seed: Seed::default(),
        steps: vec![
            create("w"),
            Step::rwv(&a(), &["member", "set-role", APP, "fork"]).expect(Exit::Succeeds),
            Step::next_second(),
            Step::commit(&ww("w"), Repo::Proj, "w-proj"),
            Step::git(&ww("w"), Repo::Proj, &["merge", "-q", "--no-edit", "main"])
                .expect(Exit::Succeeds),
            Step::git(&a(), Repo::Proj, &["merge", "-q", "--no-edit", "proj--w~1"])
                .expect(Exit::Succeeds),
            Step::rwv(&ww("w"), &["member", "set-role", APP, "owned"]).expect(Exit::Succeeds),
            Step::rwv(&ww("w"), &["land", "--history", "merge"])
                .expect(Exit::refuses(Repo::App, State::TargetMemberChanges))
                .claim(Claim::LocalStateUnchanged(a())),
            Step::git(&a(), Repo::Proj, &["show", "main:rwv.toml"])
                .expect(Exit::Succeeds)
                .claim(Claim::OutputContains("role = \"fork\"")),
        ],
    })
    .assert_fully_decided_green();
}

/// Take `rwv.toml` as the checkout at `at` had it, where a merge there stopped.
fn keeping_its_own(at: &Place) -> [Step; 2] {
    [
        Step::git(at, Repo::Proj, &["checkout", "--ours", "rwv.toml"]).expect(Exit::Succeeds),
        Step::git(at, Repo::Proj, &["add", "rwv.toml"]).expect(Exit::Succeeds),
    ]
}

/// `at` merges `other` with git and keeps its own `rwv.toml` over the conflict.
fn crossed(at: &Place, other: &'static str) -> Vec<Step> {
    let mut steps =
        vec![Step::git(at, Repo::Proj, &["merge", "-q", "--no-edit", other]).expect(Exit::Code(1))];
    steps.extend(keeping_its_own(at));
    steps.push(Step::git(at, Repo::Proj, &["commit", "-q", "--no-edit"]).expect(Exit::Succeeds));
    steps
}

/// `main` and the workweave set `app`'s role apart, each took the other's
/// commit in and kept its own value: the two merge bases disagree about the
/// entry. A landing asks about it, and with the consent stops at `rwv.toml`,
/// where the side resolved to is what lands.
#[test]
fn an_entry_two_merge_bases_set_apart_is_asked_for_and_then_stops_the_landing() {
    let mut steps = vec![
        create("w"),
        Step::rwv(&a(), &["member", "set-role", APP, "fork"]).expect(Exit::Succeeds),
        Step::rwv(&ww("w"), &["member", "set-role", APP, "reference"]).expect(Exit::Succeeds),
    ];
    steps.extend(crossed(&ww("w"), "main"));
    steps.extend(crossed(&a(), "proj--w~1"));
    steps.extend([
        Step::rwv(&ww("w"), &["update"]).expect(Exit::Succeeds),
        Step::rwv(&ww("w"), &["land", "--history", "merge"])
            .expect(Exit::refuses(Repo::App, State::TargetMemberChanges))
            .claim(Claim::LocalStateUnchanged(a())),
        Step::rwv(
            &ww("w"),
            &["land", "--history", "merge", "--allow-member-change", APP],
        )
        .expect(Exit::refuses_kind(RefusalKind::OpParked)),
    ]);
    steps.extend(keeping_its_own(&ww("w")));
    steps.extend([
        Step::rwv(&ww("w"), &["land", "--continue"]).expect(Exit::Succeeds),
        Step::git(&a(), Repo::Proj, &["show", "main:rwv.toml"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputContains("role = \"reference\"")),
    ]);
    runner::run(Scenario {
        name: "an entry two merge bases set apart is asked for and then stops the landing",
        seed: Seed::default(),
        steps,
    })
    .assert_fully_decided_green();
}
