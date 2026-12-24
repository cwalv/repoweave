//! A seat that landed into an unlanded sibling for one run, `rwv land
//! --target <x>`: while the sibling is unlanded the commits are the seat's
//! own still; once the sibling lands into the seat's target rewritten, the
//! seat's plain sync carries only what it made since.

use crate::common;
use crate::common::scenario_runner as runner;
use crate::common::scenario_sandbox as sandbox;
use common::scenario_steps::{a, create, ww};
use repoweave::diagnosis::State;
use repoweave::refusal::RefusalKind;
use runner::{Claim, Exit, Scenario, Step};
use sandbox::{Repo, Seed};

fn green(name: &'static str, steps: Vec<Step>) {
    runner::run(Scenario {
        name,
        seed: Seed::default(),
        steps,
    })
    .assert_fully_decided_green();
}

/// `at` commits `text` to `file` in app on its own branch.
fn adds(at: &str, branch: &str, file: &'static str, text: &'static str) -> [Step; 2] {
    [
        Step::hand_commit(&ww(at), Repo::App, branch, &[(file, text)]),
        Step::git(&ww(at), Repo::App, &["reset", "-q", "--hard"]),
    ]
}

/// `ws`, in a weave of linear history beside the unlanded `wx`, adds `x.txt`
/// in app.
fn ws_adds_x() -> Vec<Step> {
    let mut steps = vec![
        Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
        create("wx"),
        create("ws"),
    ];
    steps.extend(adds("ws", "proj--ws", "x.txt", "x\n"));
    steps
}

fn ws_lands_into(target: &'static str) -> Step {
    moves(Step::rwv(&ww("ws"), &["land", "--target", target]))
}

/// `ws` lands `x.txt` into `wx` for one run, then commits `ws-later`.
fn ws_landed_into_wx() -> Vec<Step> {
    let mut steps = ws_adds_x();
    steps.push(ws_lands_into("proj--wx"));
    steps.push(Step::commit(&ww("ws"), Repo::App, "ws-later"));
    steps
}

/// `main` commits `text` to `file` in app, and its lock pins that.
fn main_adds(file: &'static str, text: &'static str) -> Vec<Step> {
    vec![
        Step::hand_commit(&a(), Repo::App, "main", &[(file, text)]),
        Step::git(&a(), Repo::App, &["reset", "-q", "--hard"]),
        Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
    ]
}

fn moves(step: Step) -> Step {
    step.expect(Exit::Succeeds)
        .may_rewrite(&[Repo::App, Repo::Proj])
        .may_rewind(&[Repo::App])
        .may_strand(&[Repo::App])
}

fn stops(step: Step) -> Step {
    step.expect(Exit::refuses_kind(RefusalKind::OpParked))
        .may_rewrite(&[Repo::App, Repo::Proj])
        .may_rewind(&[Repo::App])
        .may_strand(&[Repo::App])
}

fn aborted(at: &str) -> Step {
    Step::rwv(&ww(at), &["abort"])
        .expect(Exit::Succeeds)
        .may_rewind(&[Repo::App])
        .may_restore(&[Repo::App, Repo::Proj])
}

/// `wx` lands into `main`, its rebase stopping on `x.txt`, resolved to a text
/// neither side wrote.
fn wx_lands_rewritten(args: &[&str]) -> Vec<Step> {
    let mut steps = vec![stops(Step::rwv(&ww("wx"), args))];
    steps.extend(resolves_x(&["land", "--continue"]));
    steps
}

fn resolves_x(resuming: &[&str]) -> Vec<Step> {
    resolves_x_in("wx", resuming)
}

fn resolves_x_in(at: &str, resuming: &[&str]) -> Vec<Step> {
    vec![
        Step::git(&ww(at), Repo::App, &["checkout", "--theirs", "x.txt"]),
        Step::hand_edit(&ww(at), Repo::App, "x.txt", "x\n", "x and main\n"),
        Step::git(&ww(at), Repo::App, &["add", "--", "x.txt"]),
        moves(Step::rwv(&ww(at), resuming)).resolved_by_hand(&[Repo::App]),
    ]
}

fn ws_syncs() -> Step {
    moves(Step::rwv(&ww("ws"), &["sync"]))
}

/// `ws` holds `count` commits of its own in app beyond `main`.
fn ws_holds_beyond_main(count: &'static str) -> Step {
    Step::git(&ww("ws"), Repo::App, &["rev-list", "--count", "main.."])
        .claim(Claim::OutputLine(count))
}

fn ws_x_reads(text: &'static str) -> Step {
    Step::git(&ww("ws"), Repo::App, &["show", "HEAD:x.txt"]).claim(Claim::OutputLine(text))
}

/// `ws` holds nothing of `wx` for a statement to settle.
fn ws_shares_nothing_with_wx() -> Step {
    Step::rwv(&ww("ws"), &["sync", "--taken-own", "proj--wx"])
        .expect(Exit::refuses_kind(RefusalKind::InapplicableFlag))
        .claim(Claim::OutputContains("it holds none"))
        .claim(Claim::LocalStateUnchanged(ww("ws")))
}

const AS_OWN: &str = "what 'proj--ws' landed into 'proj--wx' for one run moves as its own";

fn after_wx_landed_rewritten_ws_syncs_only_the_work_since() -> Vec<Step> {
    vec![
        ws_syncs()
            .claim(Claim::OutputContains("carrying its 1 own commit(s)"))
            .claim(Claim::OutputLacks(AS_OWN)),
        ws_holds_beyond_main("1"),
        Step::git(&ww("ws"), Repo::App, &["log", "--format=%s", "-1"])
            .claim(Claim::OutputLine("ws-later")),
        ws_x_reads("x and main"),
        ws_shares_nothing_with_wx(),
        moves(Step::rwv(&ww("ws"), &["land"])),
    ]
}

/// The sibling landed and retired, its branch gone: the seat's plain sync
/// carries `ws-later` alone, not its old copy of what the sibling landed.
#[test]
fn after_the_branch_landed_into_lands_rewritten_the_sync_carries_only_the_work_since() {
    let mut steps = ws_landed_into_wx();
    steps.extend(main_adds("x.txt", "main\n"));
    steps.extend(wx_lands_rewritten(&["land", "--retire"]));
    steps.extend(after_wx_landed_rewritten_ws_syncs_only_the_work_since());
    green(
        "a one-run landing, the branch landed rewritten, then sync",
        steps,
    );
}

/// While the sibling is unlanded the plain sync replays the commit as the
/// seat's own, saying so, and what the replay made of it bounds the seat's
/// work once the sibling lands.
#[test]
fn a_sync_before_the_branch_lands_carries_the_bound_along() {
    let mut steps = ws_landed_into_wx();
    steps.extend(main_adds("other.txt", "main\n"));
    steps.extend([
        ws_syncs().claim(Claim::OutputContains(AS_OWN)),
        ws_holds_beyond_main("2"),
    ]);
    steps.extend(main_adds("x.txt", "main\n"));
    steps.extend(wx_lands_rewritten(&["land"]));
    steps.extend(after_wx_landed_rewritten_ws_syncs_only_the_work_since());
    green(
        "a one-run landing, a sync, the branch landed rewritten",
        steps,
    );
}

/// The same where a landing into another sibling for one run made the replay.
#[test]
fn a_landing_into_another_branch_carries_the_bound_along() {
    let mut steps = ws_adds_x();
    steps.extend([
        ws_lands_into("proj--wx"),
        create("wy"),
        Step::commit(&ww("wy"), Repo::App, "wy-app"),
        Step::rwv(&ww("wy"), &["lock", "--commit"]).expect(Exit::Succeeds),
        ws_lands_into("proj--wy"),
        Step::commit(&ww("ws"), Repo::App, "ws-later"),
    ]);
    steps.extend(main_adds("x.txt", "main\n"));
    steps.extend(wx_lands_rewritten(&["land"]));
    steps.extend([
        ws_syncs().claim(Claim::OutputContains("carrying its 1 own commit(s)")),
        ws_x_reads("x and main"),
    ]);
    green(
        "two one-run landings, the first branch landed rewritten",
        steps,
    );
}

/// The seat's landing refuses where its sync would carry, and lands once the
/// sync it prints has.
#[test]
fn after_the_branch_landed_into_lands_rewritten_the_landing_waits_for_the_sync() {
    let mut steps = ws_landed_into_wx();
    steps.extend(main_adds("x.txt", "main\n"));
    steps.extend(wx_lands_rewritten(&["land"]));
    steps.extend([
        Step::rwv(&ww("ws"), &["land"])
            .expect(Exit::refuses(Repo::App, State::PinOffLineage))
            .claim(Claim::OutputContains(
                "what it landed into 'proj--wx' for one run",
            ))
            .claim(Claim::LocalStateUnchanged(ww("ws"))),
        moves(Step::rwv_printed_exactly(&ww("ws"), "rwv sync")),
        moves(Step::rwv(&ww("ws"), &["land"])),
        Step::git(&a(), Repo::App, &["log", "--format=%s", "-1", "main"])
            .claim(Claim::OutputLine("ws-later")),
    ]);
    green(
        "a one-run landing, the branch landed rewritten, then land",
        steps,
    );
}

/// Landing into the sibling again refuses the same way, and names the sync
/// that takes the sibling in.
#[test]
fn landing_again_into_a_branch_that_landed_rewritten_waits_for_its_sync() {
    let mut steps = ws_landed_into_wx();
    steps.extend(main_adds("x.txt", "main\n"));
    steps.extend(wx_lands_rewritten(&["land"]));
    steps.extend([
        Step::rwv(&ww("ws"), &["land", "--target", "proj--wx"])
            .expect(Exit::refuses(Repo::App, State::PinOffLineage))
            .claim(Claim::LocalStateUnchanged(ww("ws"))),
        moves(Step::rwv_printed_exactly(
            &ww("ws"),
            "rwv sync --target proj--wx",
        )),
        ws_x_reads("x and main"),
        ws_lands_into("proj--wx"),
    ]);
    green("a one-run landing made again once the branch landed", steps);
}

/// The sibling landed and the seat landed into it again since: that landing of
/// the sibling's does not hold the second commit, which stays the seat's own.
#[test]
fn a_landing_made_since_the_branch_landed_is_the_seats_own_still() {
    let mut steps = ws_landed_into_wx();
    steps.extend([
        moves(Step::rwv(&ww("wx"), &["land"])),
        ws_lands_into("proj--wx"),
    ]);
    steps.extend(main_adds("other.txt", "main\n"));
    steps.extend([
        ws_syncs(),
        ws_holds_beyond_main("1"),
        Step::git(&ww("ws"), Repo::App, &["log", "--format=%s", "-1"])
            .claim(Claim::OutputLine("ws-later")),
    ]);
    green("a one-run landing after the branch landed", steps);
}

/// The sibling's landing killed once it landed and aborted: `main` holds none
/// of it, so the commit is the seat's own still.
#[test]
fn a_landing_of_the_branch_landed_into_aborted_leaves_the_work_the_seats_own() {
    let mut steps = ws_landed_into_wx();
    steps.extend(main_adds("other.txt", "main\n"));
    steps.extend([
        Step::rwv_paused(&ww("wx"), &["land"], "landed", "landing"),
        Step::kill("landing"),
        aborted("wx"),
        ws_syncs(),
        ws_holds_beyond_main("2"),
        ws_x_reads("x"),
    ]);
    runner::run(Scenario {
        name: "a one-run landing, the branch's own landing aborted",
        seed: Seed::default(),
        steps,
    })
    .assert_green();
}

/// The sibling landed rewritten, and a second landing of it was aborted: the
/// first still stands on `main`, so the sync carries only the work since.
#[test]
fn a_second_landing_aborted_leaves_the_first_ones_stamp() {
    let mut steps = ws_landed_into_wx();
    steps.extend(main_adds("x.txt", "main\n"));
    steps.extend(wx_lands_rewritten(&["land"]));
    steps.extend([
        Step::commit(&ww("wx"), Repo::App, "wx-later"),
        Step::rwv_paused(&ww("wx"), &["land"], "landed", "landing"),
        Step::kill("landing"),
        aborted("wx"),
    ]);
    steps.extend(after_wx_landed_rewritten_ws_syncs_only_the_work_since());
    runner::run(Scenario {
        name: "a one-run landing, the branch landed, then a landing of it aborted",
        seed: Seed::default(),
        steps,
    })
    .assert_green();
}

/// The seat's one-run landing killed once it landed and aborted: the sibling
/// holds none of the work, so the sibling's landing takes nothing from the
/// seat.
#[test]
fn a_one_run_landing_aborted_records_nothing() {
    let mut steps = ws_adds_x();
    steps.extend([
        Step::rwv_paused(
            &ww("ws"),
            &["land", "--target", "proj--wx"],
            "landed",
            "landing",
        ),
        Step::kill("landing"),
        aborted("ws"),
        ws_shares_nothing_with_wx(),
        Step::commit(&ww("wx"), Repo::App, "wx-app"),
        moves(Step::rwv(&ww("wx"), &["land"])),
        ws_syncs(),
        ws_holds_beyond_main("1"),
        ws_x_reads("x"),
    ]);
    runner::run(Scenario {
        name: "a one-run landing aborted, then the branch landed",
        seed: Seed::default(),
        steps,
    })
    .assert_green();
}

/// The sibling was squashed onto `main` elsewhere: the plain sync replays the
/// commit as the seat's own and stops, having printed the sync that says so.
/// Told, it carries `ws-later` alone and keeps what it left.
#[test]
fn a_branch_landed_into_that_landed_unseen_is_left_behind_once_stated() {
    let mut steps = ws_landed_into_wx();
    steps.push(Step::rwv(&ww("ws"), &["lock", "--commit"]).expect(Exit::Succeeds));
    steps.extend(main_adds("x.txt", "x, squashed\n"));
    steps.extend([
        stops(Step::rwv(&ww("ws"), &["sync"]))
            .claim(Claim::OutputContains(AS_OWN))
            .claim(Claim::OutputContains("rwv sync --taken-landed proj--wx")),
        aborted("ws"),
        moves(Step::rwv(
            &ww("ws"),
            &["sync", "--taken-landed", "proj--wx"],
        ))
        .claim(Claim::OutputContains("carrying its 1 own commit(s)"))
        .claim(Claim::OutputContains(
            "what 'proj--ws' landed into 'proj--wx' is let go",
        ))
        .claim(Claim::OutputContains("is kept in restore point proj--ws/")),
        ws_holds_beyond_main("1"),
        ws_x_reads("x, squashed"),
        Step::git(
            &a(),
            Repo::App,
            &["log", "--format=%s", "--glob=refs/rwv/backup/proj--ws"],
        )
        .claim(Claim::OutputContains("ws-later")),
        ws_shares_nothing_with_wx(),
        moves(Step::rwv(&ww("ws"), &["land"])),
    ]);
    green("a one-run landing, the branch squashed elsewhere", steps);
}

/// The landing says the same before it composes the commit as the seat's own.
#[test]
fn a_landing_says_what_it_landed_elsewhere_moves_as_its_own() {
    let mut steps = ws_landed_into_wx();
    steps.extend(main_adds("other.txt", "main\n"));
    steps.extend([
        moves(Step::rwv(&ww("ws"), &["land"])).claim(Claim::OutputContains(AS_OWN)),
        Step::git(&a(), Repo::App, &["show", "main:x.txt"]).claim(Claim::OutputLine("x")),
    ]);
    green("a one-run landing, then the seat's own", steps);
}

/// Stated the seat's own, the commit is replayed as its own, and the sibling's
/// landing bounds nothing of the seat's after that.
#[test]
fn a_commit_landed_elsewhere_and_stated_own_is_let_go() {
    let mut steps = ws_landed_into_wx();
    steps.extend(main_adds("other.txt", "main\n"));
    steps.extend([
        moves(Step::rwv(&ww("ws"), &["sync", "--taken-own", "proj--wx"]))
            .claim(Claim::OutputContains(
                "what 'proj--ws' landed into 'proj--wx' is its own now, as stated",
            ))
            .claim(Claim::OutputLacks(AS_OWN)),
        ws_holds_beyond_main("2"),
        ws_x_reads("x"),
        ws_shares_nothing_with_wx(),
    ]);
    green("a one-run landing stated the seat's own", steps);
}

/// The seat rewrote the commit by hand and no branch or reflog holds the old
/// one, which the clone then dropped: the sync reads it as reached by nothing.
#[test]
fn a_landed_commit_the_clone_no_longer_holds_bounds_nothing() {
    let mut steps = ws_adds_x();
    steps.push(ws_lands_into("proj--wx"));
    steps.extend([
        Step::git(
            &ww("ws"),
            Repo::App,
            &["commit", "-q", "--amend", "-m", "x anew"],
        )
        .may_rewrite(&[Repo::App])
        .may_strand(&[Repo::App]),
        Step::rwv(&ww("ws"), &["lock", "--commit"])
            .expect(Exit::refuses(Repo::App, State::PinBackwards)),
        moves(Step::rwv_printed(
            &ww("ws"),
            "rwv member pin local/remotes/app",
        )),
        Step::rwv(
            &a(),
            &[
                "workweave",
                "delete",
                "wx",
                "--project",
                "proj",
                "--discard-unlanded",
            ],
        )
        .expect(Exit::Succeeds),
        Step::rwv(
            &a(),
            &[
                "restore-point",
                "drop",
                "local/remotes/app",
                "--all",
                "--project",
                "proj",
            ],
        )
        .expect(Exit::Succeeds),
        Step::git(
            &a(),
            Repo::App,
            &[
                "reflog",
                "expire",
                "--expire=now",
                "--expire-unreachable=now",
                "--all",
            ],
        ),
        Step::git(&a(), Repo::App, &["gc", "-q", "--prune=now"]),
    ]);
    steps.extend(main_adds("other.txt", "main\n"));
    steps.extend([ws_syncs(), ws_holds_beyond_main("1")]);
    green("a one-run landing, its commit gone from the clone", steps);
}

/// `wx` puts `repo` back on `main`, then commits work of its own in app.
fn wx_gives_up(repo: &'static str) -> [Step; 2] {
    [
        moves(Step::rwv(&ww("wx"), &["sync", "--reset-to-target", repo])),
        Step::commit(&ww("wx"), Repo::App, "wx-app"),
    ]
}

fn wx_lands() -> Step {
    moves(Step::rwv(&ww("wx"), &["land"]))
}

fn main_reads(repo: Repo, file: &'static str, text: &'static str) -> Step {
    Step::git(&a(), repo, &["show", file]).claim(Claim::OutputLine(text))
}

/// The sibling gave the seat's commit up, then landed: `main` holds a lock
/// that pinned the commit and nothing made from it, so the seat's sync keeps
/// it, and says so.
#[test]
fn a_commit_the_branch_gave_up_before_it_landed_is_the_seats_own_still() {
    let mut steps = ws_landed_into_wx();
    steps.extend(main_adds("other.txt", "main\n"));
    steps.extend(wx_gives_up("local/remotes/app"));
    steps.extend([
        wx_lands(),
        ws_syncs().claim(Claim::OutputContains(AS_OWN)),
        ws_holds_beyond_main("2"),
        ws_x_reads("x"),
        moves(Step::rwv(&ww("ws"), &["land"])),
        main_reads(Repo::App, "main:x.txt", "x"),
    ]);
    green("a one-run landing given up, then sync", steps);
}

/// The same where the seat made nothing since: its branch does not follow
/// `main` off its only commit.
#[test]
fn a_commit_given_up_is_kept_where_the_seat_made_nothing_since() {
    let mut steps = ws_adds_x();
    steps.push(ws_lands_into("proj--wx"));
    steps.extend(main_adds("other.txt", "main\n"));
    steps.extend(wx_gives_up("local/remotes/app"));
    steps.extend([
        wx_lands(),
        ws_syncs(),
        ws_holds_beyond_main("1"),
        ws_x_reads("x"),
    ]);
    green("a one-run landing given up, nothing made since", steps);
}

/// The same for the landing, with no sync before it.
#[test]
fn a_commit_the_branch_gave_up_before_it_landed_lands_with_the_seat() {
    let mut steps = ws_landed_into_wx();
    steps.extend(wx_gives_up("local/remotes/app"));
    steps.extend([
        wx_lands(),
        moves(Step::rwv(&ww("ws"), &["land"])).claim(Claim::OutputContains(AS_OWN)),
        main_reads(Repo::App, "main:x.txt", "x"),
    ]);
    green("a one-run landing given up, then land", steps);
}

/// Stated the seat's own, it is kept the same way.
#[test]
fn a_commit_given_up_and_stated_own_is_kept() {
    let mut steps = ws_landed_into_wx();
    steps.extend(wx_gives_up("local/remotes/app"));
    steps.extend([
        wx_lands(),
        moves(Step::rwv(&ww("ws"), &["sync", "--taken-own", "proj--wx"]))
            .claim(Claim::OutputLacks(AS_OWN)),
        ws_holds_beyond_main("2"),
        ws_x_reads("x"),
        ws_shares_nothing_with_wx(),
        moves(Step::rwv(&ww("ws"), &["land"])),
    ]);
    green("a one-run landing given up, stated own", steps);
}

/// Stated own before the sibling lands: the lock its landing brings still
/// pins the commit, and still bounds nothing.
#[test]
fn a_commit_given_up_and_stated_own_before_the_landing_is_kept() {
    let mut steps = ws_landed_into_wx();
    steps.extend(wx_gives_up("local/remotes/app"));
    steps.extend([
        moves(Step::rwv(&ww("ws"), &["sync", "--taken-own", "proj--wx"])),
        ws_shares_nothing_with_wx(),
        wx_lands(),
        ws_syncs(),
        ws_holds_beyond_main("2"),
        ws_x_reads("x"),
    ]);
    green("a one-run landing given up, stated own first", steps);
}

/// Stated own and replayed, then taken in with the sibling again, whose copy
/// stands for the replayed one, and which then gives it up: it stays the
/// seat's.
#[test]
fn a_commit_stated_own_then_taken_back_in_is_the_seats_own() {
    let mut steps = ws_landed_into_wx();
    steps.extend(main_adds("other.txt", "main\n"));
    steps.push(moves(Step::rwv(
        &ww("ws"),
        &["sync", "--taken-own", "proj--wx"],
    )));
    steps.extend(main_adds("another.txt", "main\n"));
    steps.extend([
        ws_syncs(),
        moves(Step::rwv(&ww("ws"), &["sync", "--target", "proj--wx"])),
    ]);
    steps.extend(wx_gives_up("local/remotes/app"));
    steps.extend([wx_lands(), ws_syncs(), ws_x_reads("x")]);
    green("a one-run landing stated own, taken back in", steps);
}

/// Taken in, then landed into with more, and all of it given up: the
/// sibling's landing bounds nothing at what was taken in.
#[test]
fn a_landing_past_what_was_taken_in_is_the_seats_own() {
    let mut steps = ws_landed_into_wx();
    steps.extend([
        Step::commit(&ww("wx"), Repo::App, "wx-more"),
        moves(Step::rwv(&ww("ws"), &["sync", "--target", "proj--wx"])),
        ws_lands_into("proj--wx"),
    ]);
    steps.extend(wx_gives_up("local/remotes/app"));
    steps.extend([
        wx_lands(),
        ws_syncs(),
        ws_holds_beyond_main("3"),
        ws_x_reads("x"),
    ]);
    green("a take, then a one-run landing given up", steps);
}

/// Each repo is judged by what `main` holds of it: the sibling gave up the
/// project commit and landed app rewritten, so the seat keeps the first and
/// leaves its copy of the second behind.
#[test]
fn a_project_commit_given_up_is_kept_beside_a_member_that_landed() {
    let mut steps = ws_adds_x();
    steps.extend([
        Step::commit(&ww("ws"), Repo::Proj, "ws-notes"),
        ws_lands_into("proj--wx"),
        Step::commit(&ww("ws"), Repo::App, "ws-later"),
    ]);
    steps.extend(main_adds("x.txt", "main\n"));
    steps.push(stops(Step::rwv(
        &ww("wx"),
        &["sync", "--reset-to-target", "projects/proj"],
    )));
    steps.extend(resolves_x(&["sync", "--continue"]));
    steps.extend([
        wx_lands(),
        ws_syncs(),
        ws_holds_beyond_main("1"),
        ws_x_reads("x and main"),
        Step::git(&ww("ws"), Repo::Proj, &["log", "--format=%s", "main.."])
            .claim(Claim::OutputContains("ws-notes")),
    ]);
    green("a one-run landing, its project commit given up", steps);
}

/// The sibling rewrote the commit by its own sync, and its landing then only
/// fast-forwards: what the sync made of it is what `main` holds.
#[test]
fn a_branch_that_synced_before_it_landed_landed_the_commit() {
    let mut steps = ws_landed_into_wx();
    steps.extend(main_adds("x.txt", "main\n"));
    steps.push(stops(Step::rwv(&ww("wx"), &["sync"])));
    steps.extend(resolves_x(&["sync", "--continue"]));
    steps.push(wx_lands());
    steps.extend(after_wx_landed_rewritten_ws_syncs_only_the_work_since());
    green("a one-run landing, the branch synced then landed", steps);
}

/// The sibling landed into a third branch, whose own landing rewrote the
/// commit.
#[test]
fn a_branch_that_landed_by_way_of_another_landed_the_commit() {
    let mut steps = ws_landed_into_wx();
    steps.extend([
        create("wy"),
        moves(Step::rwv(&ww("wx"), &["land", "--target", "proj--wy"])),
    ]);
    steps.extend(main_adds("x.txt", "main\n"));
    steps.push(stops(Step::rwv(&ww("wy"), &["land"])));
    steps.extend(resolves_x_in("wy", &["land", "--continue"]));
    steps.extend(after_wx_landed_rewritten_ws_syncs_only_the_work_since());
    green("a one-run landing, landed by way of a third branch", steps);
}

/// The seat takes the sibling's rewrite back in, and the sibling then gives
/// it up: it is the seat's own commit still, not one taken in.
#[test]
fn a_commit_taken_back_in_and_given_up_since_is_the_seats_own() {
    let mut steps = ws_landed_into_wx();
    steps.extend([
        Step::commit(&ww("wx"), Repo::App, "wx-more"),
        moves(Step::rwv(&ww("ws"), &["sync", "--target", "proj--wx"])),
    ]);
    steps.extend(wx_gives_up("local/remotes/app"));
    steps.extend([wx_lands(), ws_syncs(), ws_x_reads("x")]);
    green("a one-run landing taken back in, then given up", steps);
}

/// Under a merging history nothing is replayed, so the commit stays where it
/// was, and the landing still takes it as the seat's own.
#[test]
fn a_commit_given_up_lands_after_a_merging_sync() {
    for sync in [&["sync"][..], &["sync", "--taken-own", "proj--wx"]] {
        let mut steps = ws_landed_into_wx();
        steps[0] = Step::rwv(&a(), &["branch", "set-history", "merge"]).expect(Exit::Succeeds);
        steps.extend(main_adds("other.txt", "main\n"));
        steps.extend(wx_gives_up("local/remotes/app"));
        steps.extend([
            wx_lands(),
            moves(Step::rwv(&ww("ws"), sync)),
            ws_x_reads("x"),
            moves(Step::rwv(&ww("ws"), &["land"])),
            main_reads(Repo::App, "main:x.txt", "x"),
        ]);
        green("a one-run landing given up, merging", steps);
    }
}

/// Refused for its `ff-only` target, a one-run landing names the sync that
/// takes that branch in, and lands once it has.
#[test]
fn a_one_run_landing_refused_as_no_fast_forward_names_its_sync() {
    let mut steps = vec![
        Step::rwv(&a(), &["branch", "set-history", "ff-only"]).expect(Exit::Succeeds),
        create("wx"),
        create("ws"),
        Step::commit(&ww("wx"), Repo::App, "wx-app"),
        Step::rwv(&ww("wx"), &["lock", "--commit"]).expect(Exit::Succeeds),
    ];
    steps.extend(adds("ws", "proj--ws", "x.txt", "x\n"));
    steps.extend([
        Step::rwv(&ww("ws"), &["land", "--target", "proj--wx"])
            .expect(Exit::refuses(Repo::App, State::HistoryNotFastForward))
            .claim(Claim::LocalStateUnchanged(ww("ws"))),
        moves(Step::rwv_printed_exactly(
            &ww("ws"),
            "rwv sync --target proj--wx",
        )),
        ws_lands_into("proj--wx"),
    ]);
    green("a one-run landing into an ff-only branch", steps);
}

/// `ws` lands into `w1`, not `main`; it landed `x.txt` into `wx` for one run,
/// and was checked out nowhere as a sync of `w1` carried it along, so another
/// run replayed the commit. It is reopened since.
fn ws_carried_along_by_w1() -> Vec<Step> {
    let mut steps = vec![
        Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
        create("wx"),
        create("w1"),
        Step::commit(&ww("w1"), Repo::App, "w1-app"),
        Step::rwv(&ww("w1"), &["lock", "--commit"]).expect(Exit::Succeeds),
        Step::rwv(
            &ww("w1"),
            &["workweave", "create", "ws", "--new-branch", "ws"],
        )
        .expect(Exit::Succeeds),
    ];
    steps.extend(adds("ws", "ws", "x.txt", "x\n"));
    steps.extend([
        ws_lands_into("proj--wx"),
        Step::commit(&ww("ws"), Repo::App, "ws-later"),
        Step::rwv(&ww("ws"), &["lock", "--commit"]).expect(Exit::Succeeds),
        Step::rwv(&a(), &["workweave", "delete", "ws"]).expect(Exit::Code(3)),
    ]);
    steps.extend(main_adds("other.txt", "main\n"));
    steps.extend([
        moves(Step::rwv(&ww("w1"), &["sync"])).claim(Claim::OutputContains("'ws'")),
        Step::rwv(
            &a(),
            &[
                "workweave",
                "create",
                "--project",
                "proj",
                "ws",
                "--branch",
                "ws",
            ],
        )
        .expect(Exit::Succeeds),
        ws_syncs().claim(Claim::OutputContains("already contains proj--w1")),
    ]);
    steps
}

/// What the carry made of the commit bounds the seat's work as what its own
/// sync makes of it does.
#[test]
fn a_seat_carried_along_keeps_its_bound() {
    let mut steps = ws_carried_along_by_w1();
    steps.extend(main_adds("x.txt", "main\n"));
    steps.extend(wx_lands_rewritten(&["land"]));
    steps.extend([
        moves(Step::rwv(&ww("w1"), &["sync"])),
        ws_syncs(),
        Step::git(&ww("ws"), Repo::App, &["log", "--format=%s", "-1"])
            .claim(Claim::OutputLine("ws-later")),
        ws_x_reads("x and main"),
        Step::git(&ww("ws"), Repo::App, &["rev-list", "--count", "proj--w1.."])
            .claim(Claim::OutputLine("1")),
    ]);
    green("a one-run landing, the seat carried along", steps);
}

/// Where the sibling was squashed elsewhere, the statement is still taken of
/// a seat another run carried.
#[test]
fn a_seat_carried_along_states_the_branch_landed() {
    let mut steps = ws_carried_along_by_w1();
    steps.extend(main_adds("x.txt", "x, squashed\n"));
    steps.extend([
        moves(Step::rwv(&ww("w1"), &["sync"])),
        moves(Step::rwv(
            &ww("ws"),
            &["sync", "--taken-landed", "proj--wx"],
        ))
        .claim(Claim::OutputContains("is kept in restore point ws/")),
        ws_x_reads("x, squashed"),
        ws_shares_nothing_with_wx(),
    ]);
    green(
        "a one-run landing, the seat carried along, stated landed",
        steps,
    );
}

/// The seat's sync stopped on the conflict, the sibling landed meanwhile, and
/// the abort puts back the take with what that landing made of the commit.
#[test]
fn an_abort_keeps_what_the_branch_landed_since() {
    let mut steps = ws_landed_into_wx();
    steps.extend(main_adds("x.txt", "main\n"));
    steps.push(stops(ws_syncs()));
    steps.extend(wx_lands_rewritten(&["land"]));
    steps.push(aborted("ws"));
    steps.extend(after_wx_landed_rewritten_ws_syncs_only_the_work_since());
    green("a one-run landing, a sync aborted once it landed", steps);
}

/// The sibling's sync resolved the commit to nothing, so what it made of it is
/// `main`'s own tip, which shows nothing of the commit landed.
#[test]
fn a_commit_the_branch_resolved_to_nothing_is_the_seats_own() {
    let mut steps = ws_landed_into_wx();
    steps.extend(main_adds("x.txt", "main\n"));
    steps.extend([
        stops(Step::rwv(&ww("wx"), &["sync"])),
        Step::git(&ww("wx"), Repo::App, &["checkout", "--ours", "x.txt"]),
        Step::git(&ww("wx"), Repo::App, &["add", "--", "x.txt"]),
        moves(Step::rwv(&ww("wx"), &["sync", "--continue"])).resolved_by_hand(&[Repo::App]),
        stops(ws_syncs()).claim(Claim::OutputContains(AS_OWN)),
    ]);
    runner::run(Scenario {
        name: "a one-run landing the branch resolved away",
        seed: Seed::default(),
        steps,
    })
    .assert_green();
}

/// `main` puts app's `b.txt` commit back and commits `c.txt` in its place, its
/// lock moved to that.
fn main_drops_b() -> Vec<Step> {
    vec![
        Step::git(&a(), Repo::App, &["reset", "-q", "--hard", "HEAD~1"]).may_rewrite(&[Repo::App]),
        Step::hand_commit(&a(), Repo::App, "main", &[("c.txt", "c\n")]),
        Step::git(&a(), Repo::App, &["reset", "-q", "--hard"]),
        Step::rwv(&a(), &["lock", "--commit"])
            .expect(Exit::refuses(Repo::App, State::PinBackwards)),
        moves(Step::rwv_printed(&a(), "rwv member pin local/remotes/app")),
    ]
}

fn ws_landing_refuses_off_lineage() -> Step {
    Step::rwv(&ww("ws"), &["land"])
        .expect(Exit::refuses(Repo::App, State::PinOffLineage))
        .claim(Claim::LocalStateUnchanged(ww("ws")))
}

/// Only `x` moves onto `main`, and `b.txt`, which `main` dropped, stays gone.
fn ws_carries_only_x() -> [Step; 3] {
    [
        ws_syncs().claim(Claim::OutputContains("carrying its 1 own commit(s)")),
        ws_holds_beyond_main("1"),
        ws_x_reads("x"),
    ]
}

/// `main` rewrote away a commit below what the seat landed into the unlanded
/// sibling, which its lock had pinned: that commit is no work of the seat's.
#[test]
fn a_base_main_rewrote_below_landed_work_is_left_behind() {
    let mut steps =
        vec![Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds)];
    steps.extend(main_adds("b.txt", "b\n"));
    steps.extend([create("wx"), create("ws")]);
    steps.extend(adds("ws", "proj--ws", "x.txt", "x\n"));
    steps.push(ws_lands_into("proj--wx"));
    steps.extend(main_drops_b());
    steps.push(ws_landing_refuses_off_lineage());
    steps.extend(ws_carries_only_x());
    green("a one-run landing, its base rewritten on main", steps);
}

/// The same, the seat having come by the commit in the landing itself: the
/// sibling had taken it in since, so what the seat took in of `main` is older.
#[test]
fn a_base_the_sibling_brought_below_landed_work_is_left_behind() {
    let mut steps = ws_adds_x();
    steps.extend(main_adds("b.txt", "b\n"));
    steps.extend([
        moves(Step::rwv(&ww("wx"), &["sync"])),
        ws_lands_into("proj--wx"),
    ]);
    steps.extend(main_drops_b());
    steps.push(ws_landing_refuses_off_lineage());
    steps.extend(ws_carries_only_x());
    green(
        "a one-run landing, a base of the sibling's rewritten on main",
        steps,
    );
}

/// The same of a sibling taken in for one run and stated the seat's own: its
/// work is, and what it held of `main` is not.
#[test]
fn a_base_main_rewrote_below_work_stated_own_is_left_behind() {
    let mut steps = ws_adds_x();
    steps.extend(main_adds("b.txt", "b\n"));
    steps.extend([
        Step::commit(&ww("wx"), Repo::App, "wx-app"),
        moves(Step::rwv(&ww("wx"), &["sync"])),
        moves(Step::rwv(&ww("ws"), &["sync", "--target", "proj--wx"])),
    ]);
    steps.extend(main_drops_b());
    steps.extend([
        moves(Step::rwv(&ww("ws"), &["sync", "--taken-own", "proj--wx"])),
        ws_holds_beyond_main("2"),
        ws_x_reads("x"),
        moves(Step::rwv(&ww("ws"), &["land"])),
    ]);
    green(
        "a one-run take stated own, its base rewritten on main",
        steps,
    );
}

/// The same, the work landed from there into a second sibling that held none
/// of `main`'s commit: what the first landing found is no work there either.
#[test]
fn a_base_landed_along_into_a_second_sibling_is_left_behind() {
    let mut steps = ws_adds_x();
    steps.push(create("wy"));
    steps.extend(main_adds("b.txt", "b\n"));
    steps.extend([
        moves(Step::rwv(&ww("wx"), &["sync"])),
        ws_lands_into("proj--wx"),
        ws_lands_into("proj--wy"),
    ]);
    steps.extend(main_drops_b());
    steps.push(ws_landing_refuses_off_lineage());
    steps.extend(ws_carries_only_x());
    green(
        "two one-run landings, a base of the first's rewritten on main",
        steps,
    );
}
