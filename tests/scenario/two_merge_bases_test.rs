//! A landing whose project histories have more than one merge base asks
//! about the target's entries it changes as it does with one.

use crate::common::scenario_runner as runner;
use crate::common::scenario_sandbox::{Repo, Seed};
use crate::common::scenario_steps::{a, create, ww, APP};
use repoweave::diagnosis::State;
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
