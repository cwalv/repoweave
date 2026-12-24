//! Took-in records and dependents, as a review of them probed: a one-run
//! target records no took-in record, land and sync judge a dependent alike, a dependent
//! takes nothing in from a branch an operation is rewriting, declaring a
//! parent is judged, and a reopened seat keeps what it took in.

use crate::common;
use crate::common::scenario_runner as runner;
use crate::common::scenario_sandbox as sandbox;
use common::scenario_steps::{a, create, dependent_of, main_moves_app, ww, APP};
use repoweave::diagnosis::State;
#[cfg(not(feature = "jj-engine"))]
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

fn linear() -> Step {
    Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds)
}

fn work(at: &str, mark: &'static str) -> [Step; 2] {
    [
        Step::commit(&ww(at), Repo::App, mark),
        Step::rwv(&ww(at), &["lock", "--commit"]).expect(Exit::Succeeds),
    ]
}

/// w1 lands for one run into a sibling feature w0; main moves; w1 syncs from
/// its recorded target main. git's `rebase main` keeps w1's own commit.
#[test]
fn a_one_run_land_target_records_nothing_and_the_next_sync_keeps_the_work() {
    let mut steps = vec![linear(), create("w0")];
    steps.extend(work("w0", "w0-app"));
    steps.push(create("w1"));
    steps.extend(work("w1", "w1-app"));
    steps.push(
        Step::rwv(&ww("w1"), &["land", "--target", "proj--w0"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
    );
    steps.extend(main_moves_app("main-app"));
    steps.push(
        Step::rwv(&ww("w1"), &["sync"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
    );
    steps.push(
        Step::git(&ww("w1"), Repo::App, &["log", "--format=%s"])
            .claim(Claim::OutputContains("w1-app")),
    );
    runner::run(scenario("a one-run land --target, then sync", steps)).assert_fully_decided_green();
}

/// The same with a later commit of w1's own: the sync keeps both.
#[test]
fn a_one_run_land_target_then_more_work_keeps_all_of_it() {
    let mut steps = vec![linear(), create("w0")];
    steps.extend(work("w0", "w0-app"));
    steps.push(create("w1"));
    steps.extend(work("w1", "w1-app"));
    steps.push(
        Step::rwv(&ww("w1"), &["land", "--target", "proj--w0"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
    );
    steps.extend(work("w1", "w1-later"));
    steps.extend(main_moves_app("main-app"));
    steps.push(
        Step::rwv(&ww("w1"), &["sync"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
    );
    steps.push(
        Step::git(&ww("w1"), Repo::App, &["log", "--format=%s"])
            .claim(Claim::OutputContains("w1-later\nw1-app\n")),
    );
    runner::run(scenario(
        "a one-run land --target, more work, then sync",
        steps,
    ))
    .assert_fully_decided_green();
}

/// w1 takes in a sibling w0 for one run with `sync --target`, w0 having
/// changed an entry of `rwv.toml`; main moves. The plain sync refuses while
/// w0 has not landed into main, having recorded nothing that would make w0's
/// project commit read as taken in from main; the merge of main it offers
/// keeps the entry w1 took from w0, and w1's own commit.
#[test]
fn a_one_run_sync_target_records_nothing_and_the_next_sync_waits_for_what_it_took() {
    let mut steps = vec![linear(), create("w0")];
    steps.push(
        Step::rwv(
            &ww("w0"),
            &["member", "set-recurse-submodules", APP, "false"],
        )
        .expect(Exit::Succeeds),
    );
    steps.push(create("w1"));
    steps.extend(work("w1", "w1-app"));
    steps.push(
        Step::rwv(&ww("w1"), &["sync", "--target", "proj--w0"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
    );
    steps.extend(main_moves_app("main-app"));
    steps.extend([
        Step::rwv(&ww("w1"), &["sync"])
            .expect(Exit::refuses(Repo::Proj, State::PinTakenForOneRun))
            .claim(Claim::OutputLacks("carrying its own commits beyond it"))
            .claim(Claim::LocalStateUnchanged(ww("w1"))),
        Step::rwv_printed_exactly(&ww("w1"), "rwv sync --from main")
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::Proj]),
        Step::git(&ww("w1"), Repo::Proj, &["show", "HEAD:rwv.toml"])
            .claim(Claim::OutputContains("recurse-submodules = false")),
        Step::git(&ww("w1"), Repo::App, &["log", "--format=%s"])
            .claim(Claim::OutputContains("w1-app"))
            .claim(Claim::OutputContains("main-app")),
    ]);
    runner::run(scenario(
        "a one-run sync --target, then sync, then the merge it offers",
        steps,
    ))
    .assert_fully_decided_green();
}

fn left_child() -> Vec<Step> {
    let mut steps = vec![linear(), create("w1")];
    steps.extend(work("w1", "w1-app-1"));
    steps.push(
        Step::rwv(
            &ww("w1"),
            &["workweave", "create", "w2", "--new-branch", "w2"],
        )
        .expect(Exit::Succeeds),
    );
    steps.extend(work("w1", "w1-app-2"));
    steps.extend(work("w2", "w2-app"));
    steps.extend(main_moves_app("main-app"));
    steps
}

/// A left child seat deleted and its branch reopened in a new workweave: the
/// took-in record the deleted seat held is kept in the primary and taken by
/// the reopened seat, so its landing still refuses until its sync.
#[test]
fn a_reopened_left_dependent_keeps_what_it_took_in() {
    let mut steps = left_child();
    steps.extend([
        Step::rwv(&ww("w1"), &["land"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .claim(Claim::OutputContains("'w2' is left where it stands")),
        Step::rwv(&ww("w2"), &["land"]).expect(Exit::refuses(Repo::App, State::PinOffLineage)),
        Step::rwv(&a(), &["workweave", "delete", "w2"])
            .expect(Exit::Code(3))
            .claim(Claim::WorkweaveGone(ww("w2")))
            .claim(Claim::OutputContains(
                "left: local/remotes/app w2: unlanded",
            )),
        Step::rwv(
            &a(),
            &[
                "workweave",
                "create",
                "--project",
                "proj",
                "w2s",
                "--branch",
                "w2",
            ],
        )
        .expect(Exit::Succeeds),
        Step::rwv(&ww("w2s"), &["land"])
            .expect(Exit::refuses(Repo::App, State::PinOffLineage))
            .claim(Claim::LocalStateUnchanged(ww("w2s"))),
        Step::rwv(&ww("w2s"), &["sync"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .claim(Claim::OutputContains("carrying its 1 own commit(s)")),
    ]);
    runner::run(scenario("a reopened left dependent", steps)).assert_fully_decided_green();
}

/// The parent's landing held after its first rebase: the left child's landing
/// into it refuses while the parent's operation stands, as before.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_child_lands_into_its_parent_only_once_the_parents_landing_ends() {
    let mut steps = left_child();
    steps.extend([
        Step::rwv_paused(&ww("w1"), &["land"], "integrate-ran", "parent")
            .may_rewrite(&[Repo::App, Repo::Proj])
            .may_rewind(&[Repo::App, Repo::Proj]),
        Step::rwv(&ww("w2"), &["land", "--retire"])
            .expect(Exit::refuses_kind(RefusalKind::OpInProgress))
            .claim(Claim::LocalStateUnchanged(ww("w2"))),
        Step::release("parent")
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .may_rewind(&[Repo::App, Repo::Proj]),
    ]);
    runner::run(scenario("a child lands into its parent mid-landing", steps)).assert_green();
}

/// The parent's landing held after its first rebase, its project branch moved
/// and its members not: the left child's sync refuses to take that in, naming
/// the parent's operation; once it ends, the child's sync carries its own
/// work onto the landed tip.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_child_takes_nothing_in_from_a_parent_mid_landing() {
    let mut steps = left_child();
    steps.extend([
        Step::rwv_paused(&ww("w1"), &["land"], "integrate-ran", "parent")
            .may_rewrite(&[Repo::App, Repo::Proj])
            .may_rewind(&[Repo::App, Repo::Proj]),
        Step::rwv(&ww("w2"), &["sync"])
            .expect(Exit::refuses_kind(RefusalKind::OpInProgress))
            .claim(Claim::OutputContains("is in the middle of `rwv land`"))
            .claim(Claim::LocalStateUnchanged(ww("w2"))),
        Step::release("parent")
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .may_rewind(&[Repo::App, Repo::Proj]),
        Step::rwv(&ww("w2"), &["sync"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .claim(Claim::OutputContains("carrying its 1 own commit(s)")),
        Step::git(&ww("w2"), Repo::App, &["log", "--format=%s"])
            .claim(Claim::OutputContains("w2-app"))
            .claim(Claim::OutputContains("main-app")),
    ]);
    runner::run(scenario("a child syncs mid parent landing", steps)).assert_green();
}

#[cfg(not(feature = "jj-engine"))]
fn left_child_landed() -> Vec<Step> {
    let mut steps = left_child();
    steps.push(
        Step::rwv(&ww("w1"), &["land"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .claim(Claim::OutputContains("'w2' is left where it stands")),
    );
    steps
}

/// The left child's own sync, killed after its member carry ran, aborted:
/// every tip as it was; the rerun carries its own work.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_left_childs_sync_killed_then_aborted_puts_every_tip_back() {
    let mut steps = left_child_landed();
    steps.extend([
        Step::capture("before"),
        Step::rwv_paused(&ww("w2"), &["sync"], "integrate-ran", "child"),
        Step::kill("child"),
        Step::rwv(&ww("w2"), &["abort"])
            .expect(Exit::Succeeds)
            .may_restore(&[Repo::App, Repo::Proj])
            .claim(Claim::BranchesAsCaptured("before")),
        Step::rwv(&ww("w2"), &["sync"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .claim(Claim::OutputContains("carrying its own commits beyond it")),
        Step::git(&ww("w2"), Repo::App, &["log", "--format=%s"])
            .claim(Claim::OutputContains("w2-app"))
            .claim(Claim::OutputContains("main-app")),
    ]);
    runner::run(scenario("a left child's sync killed then aborted", steps)).assert_green();
}

/// A left child holding nothing: its sync follows in app and in the project
/// repo; killed after the member follow and aborted, then killed again and
/// continued.
#[test]
fn a_left_childs_follow_killed_aborts_and_continues() {
    let mut steps = vec![linear(), create("w1")];
    steps.extend(work("w1", "w1-app-1"));
    steps.push(
        Step::rwv(
            &ww("w1"),
            &["workweave", "create", "w2", "--new-branch", "w2"],
        )
        .expect(Exit::Succeeds),
    );
    steps.extend(work("w1", "w1-app-2"));
    steps.extend(main_moves_app("main-app"));
    steps.extend([
        Step::rwv(&ww("w1"), &["land"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::capture("before"),
        Step::rwv_paused(&ww("w2"), &["sync"], "sync-member-followed", "child"),
        Step::kill("child"),
        Step::rwv(&ww("w2"), &["abort"])
            .expect(Exit::Succeeds)
            .may_restore(&[Repo::App, Repo::Proj])
            .claim(Claim::BranchesAsCaptured("before")),
        Step::rwv_paused(&ww("w2"), &["sync"], "sync-member-followed", "child2"),
        Step::kill("child2"),
        Step::rwv(&ww("w2"), &["sync", "--continue"]).expect(Exit::Succeeds),
        Step::git(&ww("w2"), Repo::App, &["log", "--format=%s"])
            .claim(Claim::OutputContains("main-app")),
        Step::rwv(&ww("w2"), &["land", "--retire"]).expect(Exit::Succeeds),
    ]);
    runner::run(scenario("a left child's follow killed", steps)).assert_green();
}

fn nowhere_dependent_lacking_the_tip() -> Vec<Step> {
    let mut steps = vec![linear(), create("w1")];
    steps.extend(work("w1", "w1-app-1"));
    steps.extend([
        dependent_of(&ww("w1"), "w2", "proj--w1"),
        Step::rwv(&ww("w1"), &["switch", "proj--w1"]).expect(Exit::Succeeds),
    ]);
    steps.extend(work("w1", "w1-app-2"));
    steps.extend(main_moves_app("main-app"));
    steps
}

/// A dependent checked out nowhere, holding nothing, lacking the tip: the
/// parent's landing carries it, as the parent's sync does, judging it against
/// the parent's branches as they stood before the landing rebased any.
#[test]
fn a_landing_carries_a_nowhere_dependent_holding_nothing_as_a_sync_does() {
    let mut steps = nowhere_dependent_lacking_the_tip();
    steps.extend([
        Step::rwv(&ww("w1"), &["land"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .claim(Claim::OutputContains("carried 'w2' along"))
            .claim(Claim::OutputLacks("dependent lacks the tip")),
        Step::git(&ww("w1"), Repo::App, &["log", "--format=%s", "w2"])
            .claim(Claim::OutputContains("main-app"))
            .claim(Claim::OutputContains("w1-app-2")),
    ]);
    runner::run(scenario("a landing carries a nowhere dependent", steps))
        .assert_fully_decided_green();
}

/// The same landing killed as it moves the carried dependent, then aborted:
/// every tip as it was.
#[test]
fn a_landing_carrying_a_nowhere_dependent_killed_then_aborted() {
    let mut steps = nowhere_dependent_lacking_the_tip();
    steps.extend([
        Step::capture("before"),
        Step::rwv_paused(&ww("w1"), &["land"], "carry-move", "parent"),
        Step::kill("parent"),
        Step::rwv(&ww("w1"), &["abort"])
            .expect(Exit::Succeeds)
            .may_restore(&[Repo::App, Repo::Proj])
            .may_rewind(&[Repo::App, Repo::Proj])
            .claim(Claim::BranchesAsCaptured("before")),
    ]);
    runner::run(scenario("a nowhere dependent's carry killed", steps)).assert_green();
}

/// Declaring the parent while the child holds its unlanded work refuses: a
/// declared parent is no target a retarget of the child is judged against,
/// so it would open the way past the retarget refusal.
#[test]
fn declaring_a_parent_its_child_holds_unlanded_work_of_refuses() {
    let mut steps = left_child();
    steps.extend([
        Step::rwv(&ww("w1"), &["branch", "set-mode", "proj--w1", "declared"])
            .expect(Exit::refuses(Repo::Proj, State::TargetDependents))
            .claim(Claim::OutputContains(
                "declaring 'proj--w1' would let its record move off them",
            ))
            .claim(Claim::LocalStateUnchanged(ww("w1"))),
        Step::rwv(
            &ww("w1"),
            &["branch", "set-mode", "w2", "feature", "--target", "main"],
        )
        .expect(Exit::refuses(Repo::Proj, State::TargetHoldsUnlandedWork)),
    ]);
    runner::run(scenario("declaring a parent with a child", steps)).assert_fully_decided_green();
}

/// `sync --target <X>` for one run takes `X` into every repo it moves, as
/// `land --target` lands into `X`'s receiving branches: w1's `app` takes in
/// w0's commit with the project repo, and its lock pins what `app` holds. A
/// later plain sync from the recorded target refuses until w0 lands there,
/// naming w0's commit, and then keeps w1's own commit on what w0 landed.
#[test]
fn a_one_run_sync_target_takes_its_members_in_too() {
    let mut steps = vec![linear(), create("w0")];
    steps.extend(work("w0", "w0-app"));
    steps.push(create("w1"));
    steps.extend(work("w1", "w1-app"));
    steps.extend([
        Step::rwv(&ww("w1"), &["sync", "--target", "proj--w0"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::git(&ww("w1"), Repo::App, &["log", "--format=%s"])
            .claim(Claim::OutputContains("w1-app\nw0-app\n")),
        Step::rwv(&ww("w1"), &["status"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputLacks("diverged"))
            .claim(Claim::OutputLacks("behind")),
    ]);
    steps.extend(main_moves_app("main-app"));
    steps.extend([
        Step::rwv(&ww("w1"), &["sync"])
            .expect(Exit::refuses(Repo::App, State::PinTakenForOneRun))
            .claim(Claim::OutputContains("w0-app"))
            .claim(Claim::LocalStateUnchanged(ww("w1"))),
        Step::rwv(&ww("w0"), &["land"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::rwv(&ww("w1"), &["sync"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::git(&ww("w1"), Repo::App, &["log", "--format=%s"])
            .claim(Claim::OutputContains("w1-app\nw0-app\nmain-app\n")),
    ]);
    runner::run(scenario(
        "a one-run sync --target takes its members in",
        steps,
    ))
    .assert_fully_decided_green();
}

/// `w1` with `w2` made inside it, holding nothing of its own; `main` moves;
/// `w1` lands with `--retire`. `w2`'s sync refuses the record the retire
/// wrote, and offers no restore of the old one, whose target is gone; its
/// one choice runs, saying the change once and that it is accepted, and
/// the sync after it follows `main`.
#[test]
fn a_retired_parents_dependent_is_offered_no_record_naming_it() {
    let mut steps = vec![linear(), create("w1")];
    steps.extend(work("w1", "w1-app"));
    steps.push(
        Step::rwv(
            &ww("w1"),
            &["workweave", "create", "w2", "--new-branch", "w2"],
        )
        .expect(Exit::Succeeds),
    );
    steps.extend(main_moves_app("main-app"));
    steps.extend([
        Step::rwv(&ww("w1"), &["land", "--retire"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .claim(Claim::WorkweaveGone(ww("w1"))),
        Step::rwv(&ww("w2"), &["sync"])
            .expect(Exit::refuses(Repo::Proj, State::TargetRecordChanged))
            .claim(Claim::OutputLacks("set-mode"))
            .claim(Claim::LocalStateUnchanged(ww("w2"))),
        Step::rwv_printed_exactly(&ww("w2"), "rwv update")
            .expect(Exit::Succeeds)
            .claim(Claim::OutputContains("record changed (w2)"))
            .claim(Claim::OutputContains("accepted the new record of 'w2'"))
            .claim(Claim::OutputLacks("next:")),
        Step::rwv(&ww("w2"), &["status"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputLacks("record changed")),
        Step::rwv(&ww("w2"), &["sync"])
            .expect(Exit::Succeeds)
            .claim(Claim::Contains {
                at: ww("w2"),
                repo: Repo::App,
                rev: "HEAD",
                mark: "main-app",
            }),
    ]);
    runner::run(scenario("a retired parent's dependent", steps)).assert_fully_decided_green();
}

/// Retargeting a child seat off its parent while it holds the parent's
/// unlanded work refuses, offering to land the child; that line runs and
/// lands it, and the retarget, which still refuses, then offers the retire
/// of the landed child, which runs.
#[test]
fn a_retarget_holding_unlanded_work_offers_land_then_retire() {
    let mut steps = left_child();
    let retarget = || {
        Step::rwv(
            &ww("w1"),
            &["branch", "set-mode", "w2", "feature", "--target", "main"],
        )
    };
    steps.extend([
        retarget()
            .expect(Exit::refuses(Repo::Proj, State::TargetHoldsUnlandedWork))
            .claim(Claim::OutputLacks("land --retire"))
            .claim(Claim::LocalStateUnchanged(ww("w1"))),
        Step::rwv_printed_holding(&ww("w1"), "rwv -C", " land")
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        retarget()
            .expect(Exit::refuses(Repo::Proj, State::TargetHoldsUnlandedWork))
            .claim(Claim::OutputContains("land --retire")),
        Step::rwv_printed_holding(&ww("w1"), "rwv -C", " land --retire")
            .expect(Exit::Succeeds)
            .claim(Claim::WorkweaveGone(ww("w2"))),
    ]);
    runner::run(scenario("a retarget holding unlanded work", steps)).assert_fully_decided_green();
}

/// `w2`, cut in `w1` at its tip and checked out nowhere; `main` moves.
/// `sync --recurse` in `w1` moves `w1`, after which `w2` lacks its tip: the
/// run judges `w2` against `w1` as it now stands, lists it with the line
/// that opens it, and exits 3. That line runs, and a sync there takes the
/// tip in.
#[test]
fn sync_recurse_reports_a_nowhere_dependent_its_parents_sync_left_behind() {
    let mut steps = vec![
        linear(),
        create("w1"),
        dependent_of(&ww("w1"), "w2", "proj--w1"),
        Step::rwv(&ww("w1"), &["switch", "proj--w1"]).expect(Exit::Succeeds),
    ];
    steps.extend(main_moves_app("main-app"));
    steps.extend([
        Step::rwv(&ww("w1"), &["sync", "--recurse"])
            .expect(Exit::Code(3))
            .claim(Claim::OutputContains(
                "'w2': checked out nowhere, and it lacks the tip of 'proj--w1'",
            )),
        Step::rwv_printed_quoted_filling(
            &ww("w1"),
            "rwv workweave create",
            "--branch w2",
            &[("<name>", "w2s")],
        )
        .expect(Exit::Succeeds),
        Step::rwv(&ww("w2s"), &["sync"]).expect(Exit::Succeeds),
        Step::git(&ww("w2s"), Repo::App, &["log", "--format=%s"])
            .claim(Claim::OutputContains("main-app")),
    ]);
    runner::run(scenario("sync --recurse past a nowhere dependent", steps))
        .assert_fully_decided_green();
}

/// A cherry-pick stopped in the child seat `w2`: `sync --recurse` in `w1`
/// refuses `w2` before anything moves, naming the cherry-pick's own
/// `--continue`, which runs.
#[test]
fn sync_recurse_names_the_continue_of_the_operation_standing_in_a_dependent() {
    let mut steps = left_child();
    steps.extend([
        Step::rwv_paused(
            &ww("w2"),
            &["cherry-pick", "main"],
            "cherry-pick-member-copied",
            "child",
        )
        .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::kill("child"),
        Step::rwv(&ww("w1"), &["sync", "--recurse"])
            .expect(Exit::Code(3))
            .claim(Claim::OutputContains("an operation stands there"))
            .claim(Claim::OutputContains(" cherry-pick --continue`"))
            .claim(Claim::OutputLacks("sync --continue")),
        Step::rwv_printed_quoted(&ww("w1"), "rwv -C", " cherry-pick --continue")
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::git(&ww("w2"), Repo::App, &["log", "--format=%s"])
            .claim(Claim::OutputContains("main-app")),
    ]);
    runner::run(scenario("sync --recurse past a stopped cherry-pick", steps)).assert_green();
}

/// `w1` at `main`'s tip; `w2`, cut in `w1` and checked out nowhere, with a
/// commit `w3` lacks; `w3` made from `w2` in a workweave of its own. `sync
/// --recurse` in `w1` changes nothing there and goes on beneath it, walks
/// through `w2`, which holds `w1`'s tip, and takes `w2`'s commit into `w3`.
#[test]
fn sync_recurse_walks_past_a_branch_at_its_tip_and_through_one_checked_out_nowhere() {
    let mut steps = vec![
        linear(),
        create("w1"),
        dependent_of(&ww("w1"), "w2", "proj--w1"),
        Step::rwv(
            &ww("w1"),
            &["workweave", "create", "w3", "--new-branch", "w3"],
        )
        .expect(Exit::Succeeds),
    ];
    steps.extend(work("w1", "w2-app"));
    steps.extend([
        Step::rwv(&ww("w1"), &["switch", "proj--w1"]).expect(Exit::Succeeds),
        Step::rwv(&ww("w1"), &["sync", "--recurse"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputContains("already contains main"))
            .claim(Claim::OutputContains("syncing 'w3'"))
            .claim(Claim::OutputLacks("checked out nowhere"))
            .claim(Claim::Contains {
                at: ww("w3"),
                repo: Repo::App,
                rev: "HEAD",
                mark: "w2-app",
            }),
    ]);
    runner::run(scenario("sync --recurse through a nowhere branch", steps))
        .assert_fully_decided_green();
}

/// `w1`, `w2` inside it and `w3` inside `w2`, `w2` holding a commit that
/// conflicts with `main`'s new one: `sync --recurse` in `w1` takes `main`
/// in, `w2`'s sync stops on the conflict, `w3` beneath it is skipped, and
/// the run lists `w2` and exits 3.
#[test]
fn sync_recurse_skips_beneath_a_sync_that_stops() {
    let steps = vec![
        linear(),
        create("w1"),
        Step::rwv(
            &ww("w1"),
            &["workweave", "create", "w2", "--new-branch", "w2"],
        )
        .expect(Exit::Succeeds),
        Step::rwv(
            &ww("w2"),
            &["workweave", "create", "w3", "--new-branch", "w3"],
        )
        .expect(Exit::Succeeds),
        Step::hand_edit(&ww("w2"), Repo::App, "README", "app", "beta"),
        Step::git(&ww("w2"), Repo::App, &["commit", "-qam", "w2-app"]),
        Step::rwv(&ww("w2"), &["lock", "--commit"]).expect(Exit::Succeeds),
        Step::hand_edit(&a(), Repo::App, "README", "app", "alpha"),
        Step::git(&a(), Repo::App, &["commit", "-qam", "main-app"]),
        Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
        Step::rwv(&ww("w1"), &["sync", "--recurse"])
            .expect(Exit::Code(3))
            .may_rewrite(&[Repo::App, Repo::Proj])
            .claim(Claim::OutputContains("syncing 'w2'"))
            .claim(Claim::OutputContains(
                "did not complete; skipped beneath it: w3",
            ))
            .claim(Claim::OutputLacks("syncing 'w3'"))
            .claim(Claim::Contains {
                at: ww("w1"),
                repo: Repo::App,
                rev: "HEAD",
                mark: "main-app",
            })
            .claim(Claim::Lacks {
                at: ww("w3"),
                repo: Repo::App,
                rev: "HEAD",
                mark: "main-app",
            }),
    ];
    runner::run(scenario("sync --recurse past a stopped sync", steps)).assert_green();
}

/// The left child holding work of its own: `sync --recurse` in `w1`
/// rebases `w1`, leaves `w2`, then syncs `w2`, carrying exactly its own
/// commit onto `w1`'s new tip.
#[test]
fn sync_recurse_brings_up_a_left_dependent_holding_work() {
    let mut steps = left_child();
    steps.extend([
        Step::rwv(&ww("w1"), &["sync", "--recurse"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .claim(Claim::OutputContains("'w2' is left where it stands"))
            .claim(Claim::OutputContains("syncing 'w2'"))
            .claim(Claim::OutputContains("carrying its 1 own commit(s)")),
        Step::git(&ww("w2"), Repo::App, &["log", "--format=%s"]).claim(Claim::OutputContains(
            "w2-app\nw1-app-2\nw1-app-1\nmain-app\n",
        )),
    ]);
    runner::run(scenario("sync --recurse brings a left dependent up", steps))
        .assert_fully_decided_green();
}

/// `w2`, cut in `w1` at its tip and holding no commit of its own, opened in
/// a workweave of its own: `w1`'s rebase refuses for it, and the stake line
/// says it holds nothing of its own.
#[test]
fn a_dependent_holding_nothing_is_not_said_to_hold_work() {
    let mut steps = vec![linear(), create("w1")];
    steps.extend(work("w1", "w1-app"));
    steps.extend([
        dependent_of(&ww("w1"), "w2", "proj--w1"),
        Step::rwv(&ww("w1"), &["switch", "proj--w1"]).expect(Exit::Succeeds),
        Step::rwv(
            &a(),
            &[
                "workweave",
                "create",
                "--project",
                "proj",
                "w2s",
                "--branch",
                "w2",
            ],
        )
        .expect(Exit::Succeeds),
    ]);
    steps.extend(main_moves_app("main-app"));
    steps.push(
        Step::rwv(&ww("w1"), &["sync"])
            .expect(Exit::refuses(Repo::Proj, State::TargetDependentCheckedOut))
            .claim(Claim::OutputContains(
                "'w2' holds nothing of its own, and stands on the old ones",
            ))
            .claim(Claim::OutputLacks("holds work of its own"))
            .claim(Claim::LocalStateUnchanged(ww("w2s"))),
    );
    runner::run(scenario("a dependent holding nothing, refused", steps))
        .assert_fully_decided_green();
}
