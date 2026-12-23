//! A seat that took in an unlanded sibling for one run, `rwv sync --target
//! <x>`: once the sibling lands into the seat's target rewritten, the seat's
//! plain sync carries only its own commits; until it lands, the plain sync
//! and the landing refuse, naming the sibling's commits.

use crate::common;
use crate::common::scenario_runner as runner;
use crate::common::scenario_sandbox as sandbox;
use common::scenario_steps::{a, create, ww};
use repoweave::diagnosis::State;
use repoweave::refusal::RefusalKind;
use runner::{Claim, Exit, Scenario, Step};
use sandbox::{Repo, Seed};

fn scenario(name: &'static str, steps: Vec<Step>) -> Scenario {
    Scenario {
        name,
        seed: Seed::default(),
        steps,
    }
}

/// `wx` adds `x.txt` in app; `ws` takes `wx` in for one run and commits
/// `ws-app` on it; `main` adds `main_adds`: its own `x.txt`, which a
/// landing of `wx` stops on, or another file.
fn ws_on_unlanded_wx(main_adds: &'static str) -> Vec<Step> {
    vec![
        Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
        create("wx"),
        Step::hand_commit(&ww("wx"), Repo::App, "proj--wx", &[("x.txt", "x\n")]),
        Step::git(&ww("wx"), Repo::App, &["reset", "-q", "--hard"]),
        create("ws"),
        Step::rwv(&ww("ws"), &["sync", "--target", "proj--wx"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::commit(&ww("ws"), Repo::App, "ws-app"),
        Step::hand_commit(&a(), Repo::App, "main", &[(main_adds, "main\n")]),
        Step::git(&a(), Repo::App, &["reset", "-q", "--hard"]),
        Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
    ]
}

/// `wx` lands into `main`, its rebase stopping on `x.txt`, resolved to a text
/// neither side wrote: what landed is not patch-equivalent to the copy `ws`
/// holds.
fn wx_lands_rewritten(retire: bool) -> Vec<Step> {
    let land: &[&str] = match retire {
        true => &["land", "--retire"],
        false => &["land"],
    };
    let mut continued = Step::rwv(&ww("wx"), &["land", "--continue"])
        .expect(Exit::Succeeds)
        .may_rewrite(&[Repo::App, Repo::Proj])
        .may_rewind(&[Repo::App])
        .resolved_by_hand(&[Repo::App]);
    if retire {
        continued = continued.claim(Claim::WorkweaveGone(ww("wx")));
    }
    vec![
        Step::rwv(&ww("wx"), land)
            .expect(Exit::refuses_kind(RefusalKind::OpParked))
            .may_strand(&[Repo::App])
            .may_rewrite(&[Repo::App])
            .may_rewind(&[Repo::App]),
        Step::git(&ww("wx"), Repo::App, &["checkout", "--theirs", "x.txt"]),
        Step::hand_edit(&ww("wx"), Repo::App, "x.txt", "x\n", "x and main\n"),
        Step::git(&ww("wx"), Repo::App, &["add", "--", "x.txt"]),
        continued,
    ]
}

fn ws_syncs_only_its_own_commit() -> Vec<Step> {
    vec![
        Step::rwv(&ww("ws"), &["sync"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .may_rewind(&[Repo::App])
            .may_strand(&[Repo::App])
            .claim(Claim::OutputContains("carrying its 1 own commit(s)")),
        Step::git(&ww("ws"), Repo::App, &["log", "--format=%s", "main.."])
            .claim(Claim::OutputLine("ws-app")),
        Step::git(&ww("ws"), Repo::App, &["show", "HEAD:x.txt"])
            .claim(Claim::OutputLine("x and main")),
    ]
}

/// The sibling landed and retired, its branch gone: the seat's plain sync
/// carries `ws-app` alone onto `main`, not `wx`'s old copy.
#[test]
fn after_the_taken_branch_lands_rewritten_and_retires_the_sync_carries_only_its_own() {
    let mut steps = ws_on_unlanded_wx("x.txt");
    steps.extend(wx_lands_rewritten(true));
    steps.extend(ws_syncs_only_its_own_commit());
    runner::run(scenario(
        "a one-run take, the taken branch landed rewritten and retired, then sync",
        steps,
    ))
    .assert_fully_decided_green();
}

/// The same with the sibling's branch kept.
#[test]
fn after_the_taken_branch_lands_rewritten_the_sync_carries_only_its_own() {
    let mut steps = ws_on_unlanded_wx("x.txt");
    steps.extend(wx_lands_rewritten(false));
    steps.extend(ws_syncs_only_its_own_commit());
    runner::run(scenario(
        "a one-run take, the taken branch landed rewritten, then sync",
        steps,
    ))
    .assert_fully_decided_green();
}

/// The sibling landed rewritten and kept its branch, which then moved on:
/// taking it in again for one run carries only `ws-app` onto what it landed.
#[test]
fn after_the_taken_branch_lands_rewritten_taking_it_in_again_carries_only_its_own() {
    let mut steps = ws_on_unlanded_wx("x.txt");
    steps.extend(wx_lands_rewritten(false));
    steps.extend([
        Step::commit(&ww("wx"), Repo::App, "wx-later"),
        Step::rwv(&ww("ws"), &["sync", "--target", "proj--wx"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .may_rewind(&[Repo::App])
            .may_strand(&[Repo::App])
            .claim(Claim::OutputContains("carrying its 1 own commit(s)")),
        Step::git(&ww("ws"), Repo::App, &["log", "--format=%s", "proj--wx.."])
            .claim(Claim::OutputLine("ws-app")),
        Step::git(&ww("ws"), Repo::App, &["show", "HEAD:x.txt"])
            .claim(Claim::OutputLine("x and main")),
    ]);
    runner::run(scenario(
        "a one-run take, the taken branch landed rewritten, then taken in again",
        steps,
    ))
    .assert_fully_decided_green();
}

/// The sibling landed rewritten: the seat's landing refuses where its sync
/// would carry, and lands once the sync has.
#[test]
fn after_the_taken_branch_lands_rewritten_the_landing_waits_for_the_sync() {
    let mut steps = ws_on_unlanded_wx("x.txt");
    steps.extend(wx_lands_rewritten(true));
    steps.extend([
        Step::rwv(&ww("ws"), &["land"])
            .expect(Exit::refuses(Repo::App, State::PinOffLineage))
            .claim(Claim::OutputContains("what it took in for one run"))
            .claim(Claim::LocalStateUnchanged(ww("ws"))),
        Step::rwv(&ww("ws"), &["sync"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .may_rewind(&[Repo::App])
            .may_strand(&[Repo::App]),
        Step::rwv(&ww("ws"), &["land"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::git(&a(), Repo::App, &["log", "--format=%s", "-1", "main"])
            .claim(Claim::OutputLine("ws-app")),
    ]);
    runner::run(scenario(
        "a one-run take, the taken branch landed rewritten, then land",
        steps,
    ))
    .assert_fully_decided_green();
}

/// The sibling has not landed: the plain sync and the landing refuse, moving
/// nothing and naming `wx`'s commit, and the choices printed run. Taking the
/// sibling in again keeps the record of it; merging `main` in rewrites
/// nothing.
#[test]
fn while_the_taken_branch_is_unlanded_the_sync_and_the_landing_refuse() {
    let mut steps = ws_on_unlanded_wx("m.txt");
    steps.extend([
        Step::rwv(&ww("ws"), &["sync"])
            .expect(Exit::refuses(Repo::App, State::PinTakenForOneRun))
            .claim(Claim::OutputContains("took in for one run from 'proj--wx'"))
            .claim(Claim::OutputContains("rwv sync --target proj--wx"))
            .claim(Claim::OutputContains("rwv sync --from main"))
            .claim(Claim::LocalStateUnchanged(ww("ws"))),
        Step::rwv(&ww("ws"), &["land"])
            .expect(Exit::refuses(Repo::App, State::PinTakenForOneRun))
            .claim(Claim::LocalStateUnchanged(ww("ws"))),
        Step::commit(&ww("wx"), Repo::App, "wx-later"),
        Step::rwv_printed_exactly(&ww("ws"), "rwv sync --target proj--wx")
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::rwv(&ww("ws"), &["sync"])
            .expect(Exit::refuses(Repo::App, State::PinTakenForOneRun))
            .claim(Claim::LocalStateUnchanged(ww("ws"))),
        Step::rwv_printed_exactly(&ww("ws"), "rwv sync --from main")
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::Proj]),
        Step::git(&ww("ws"), Repo::App, &["log", "--format=%s"])
            .claim(Claim::OutputContains("ws-app"))
            .claim(Claim::OutputContains("wx-later")),
    ]);
    runner::run(scenario(
        "a one-run take of an unlanded branch, then sync and land",
        steps,
    ))
    .assert_fully_decided_green();
}

/// The sibling's landing killed once it landed, then aborted: `main` is back
/// where it was, so the seat's plain sync judges the sibling unlanded and
/// refuses, whatever the landing recorded before the abort.
#[test]
fn a_landing_of_the_taken_branch_aborted_after_it_landed_leaves_it_unlanded() {
    let mut steps = ws_on_unlanded_wx("m.txt");
    steps.extend([
        Step::rwv_paused(&ww("wx"), &["land"], "landed", "landing"),
        Step::kill("landing"),
        Step::rwv(&ww("wx"), &["abort"])
            .expect(Exit::Succeeds)
            .may_rewind(&[Repo::App])
            .may_restore(&[Repo::App, Repo::Proj]),
        Step::rwv(&ww("ws"), &["sync"])
            .expect(Exit::refuses(Repo::App, State::PinTakenForOneRun))
            .claim(Claim::LocalStateUnchanged(ww("ws"))),
    ]);
    runner::run(scenario(
        "a one-run take, the taken branch's landing aborted, then sync",
        steps,
    ))
    .assert_green();
}
