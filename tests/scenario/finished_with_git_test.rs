//! A linear sync stopped on `app`'s conflict, resolved and continued with git
//! itself, goes on with `rwv sync --continue` when a dependent checked out
//! nowhere is carried along in the same checkout afterwards.

use crate::common::scenario_runner as runner;
use crate::common::scenario_sandbox::{Repo, Seed};
use crate::common::scenario_steps::{a, create, dependent_of, ww};
use repoweave::refusal::RefusalKind;
use runner::{Claim, Exit, Scenario, Step};

#[test]
fn a_stop_finished_with_git_goes_on_while_a_dependent_checked_out_nowhere_is_carried() {
    runner::run(Scenario {
        name: "a stop finished with git goes on while a dependent is carried",
        seed: Seed::default(),
        steps: vec![
            Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
            create("w1"),
            Step::commit_file(&ww("w1"), Repo::App, "readme-w1", "README", "app in w1\n"),
            Step::rwv(&ww("w1"), &["lock", "--commit"]).expect(Exit::Succeeds),
            dependent_of(&ww("w1"), "w2", "proj--w1"),
            Step::commit(&ww("w1"), Repo::Proj, "w2-proj"),
            Step::rwv(&ww("w1"), &["switch", "proj--w1"]).expect(Exit::Succeeds),
            Step::commit_file(&a(), Repo::App, "readme-main", "README", "app on main\n"),
            Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
            Step::rwv(&ww("w1"), &["sync"])
                .expect(Exit::refuses_kind(RefusalKind::OpParked))
                .claim(Claim::OutputContains("the rebase of local/remotes/app")),
            Step::git(&ww("w1"), Repo::App, &["checkout", "--theirs", "README"]),
            Step::git(&ww("w1"), Repo::App, &["add", "README"]),
            Step::git(
                &ww("w1"),
                Repo::App,
                &["-c", "core.editor=true", "rebase", "--continue"],
            ),
            Step::rwv(&ww("w1"), &["sync", "--continue"])
                .expect(Exit::Succeeds)
                .resolved_by_hand(&[Repo::App])
                .may_rewrite(&[Repo::App, Repo::Proj])
                .may_rewind(&[Repo::App])
                .claim(Claim::OutputContains("carried 'w2' along")),
            Step::git(&ww("w1"), Repo::App, &["log", "--format=%s", "w2"])
                .claim(Claim::OutputContains("readme-w1\nreadme-main\n")),
            Step::git(&ww("w1"), Repo::Proj, &["log", "--format=%s", "w2"])
                .claim(Claim::OutputContains("w2-proj")),
        ],
    })
    .assert_fully_decided_green();
}
