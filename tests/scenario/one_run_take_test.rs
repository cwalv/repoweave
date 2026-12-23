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
            .claim(Claim::OutputContains(
                "what it took in of 'proj--wx' for one run",
            ))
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
        Step::rwv(&ww("ws"), &["land"])
            .expect(Exit::refuses(Repo::App, State::PinTakenForOneRun))
            .claim(Claim::LocalStateUnchanged(ww("ws"))),
        Step::rwv(&ww("ws"), &["sync"])
            .expect(Exit::refuses(Repo::App, State::PinTakenForOneRun))
            .claim(Claim::OutputContains("took in for one run from 'proj--wx'"))
            .claim(Claim::OutputContains("rwv sync --target proj--wx"))
            .claim(Claim::OutputContains("rwv sync --from main"))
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

/// The sibling landed rewritten, and a second landing of it was aborted: the
/// first still stands on `main`, so the seat's plain sync still carries its
/// own commit alone.
#[test]
fn a_second_landing_of_the_taken_branch_aborted_leaves_the_first_one_standing() {
    let mut steps = ws_on_unlanded_wx("x.txt");
    steps.extend(wx_lands_rewritten(false));
    steps.extend([
        Step::commit(&ww("wx"), Repo::App, "wx-later"),
        Step::rwv_paused(&ww("wx"), &["land"], "landed", "landing"),
        Step::kill("landing"),
        Step::rwv(&ww("wx"), &["abort"])
            .expect(Exit::Succeeds)
            .may_rewind(&[Repo::App])
            .may_restore(&[Repo::App, Repo::Proj]),
    ]);
    steps.extend(ws_syncs_only_its_own_commit());
    runner::run(scenario(
        "a one-run take, the taken branch landed, then a landing of it aborted",
        steps,
    ))
    .assert_green();
}

/// The sibling landed, then committed more, which the seat took in for one
/// run: its earlier landing holds none of that, so the seat's plain sync
/// refuses.
#[test]
fn a_take_made_since_the_taken_branch_landed_is_unlanded() {
    let mut steps = ws_on_unlanded_wx("m.txt");
    steps.extend([
        carries(Step::rwv(&ww("wx"), &["land"])),
        Step::commit(&ww("wx"), Repo::App, "wx-later"),
        carries(Step::rwv(&ww("ws"), &["sync", "--target", "proj--wx"])),
    ]);
    steps.extend(main_adds("other.txt", "main\n"));
    steps.push(refused(&["sync"]));
    green("a one-run take made since the taken branch landed", steps);
}

const LAND_OWN: &str = "rwv land --taken-own proj--wx";
const SYNC_OWN: &str = "rwv sync --taken-own proj--wx";
const SYNC_LANDED: &str = "rwv sync --taken-landed proj--wx";

/// `wx` commits `wx-app` in app; `ws` takes it in for one run and commits
/// `m.txt`.
fn ws_on_wx() -> Vec<Step> {
    vec![
        Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
        create("wx"),
        Step::commit(&ww("wx"), Repo::App, "wx-app"),
        create("ws"),
        Step::rwv(&ww("ws"), &["sync", "--target", "proj--wx"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::commit(&ww("ws"), Repo::App, "ws-app"),
        Step::hand_commit(&ww("ws"), Repo::App, "proj--ws", &[("m.txt", "ws\n")]),
        Step::git(&ww("ws"), Repo::App, &["reset", "-q", "--hard"]),
    ]
}

/// `main` commits `text` to `file` in app, and its lock pins that.
fn main_adds(file: &'static str, text: &'static str) -> Vec<Step> {
    vec![
        Step::hand_commit(&a(), Repo::App, "main", &[(file, text)]),
        Step::git(&a(), Repo::App, &["reset", "-q", "--hard"]),
        Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
    ]
}

/// `wx` squashed onto `main` elsewhere, its text settled there: no copy of
/// the commit `ws` took in is on `main`.
fn wx_squashed_onto_main() -> Vec<Step> {
    main_adds("wx-app.txt", "wx-app, squashed\n")
}

fn wx_abandoned() -> Step {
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
    .expect(Exit::Succeeds)
    .claim(Claim::WorkweaveGone(ww("wx")))
}

fn refused(args: &[&str]) -> Step {
    Step::rwv(&ww("ws"), args)
        .expect(Exit::refuses(Repo::App, State::PinTakenForOneRun))
        .claim(Claim::LocalStateUnchanged(ww("ws")))
}

fn carries(step: Step) -> Step {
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

fn aborted() -> Step {
    Step::rwv(&ww("ws"), &["abort"])
        .expect(Exit::Succeeds)
        .may_rewind(&[Repo::App])
        .may_restore(&[Repo::App, Repo::Proj])
}

fn resolved_then(args: &[&str]) -> Vec<Step> {
    vec![
        Step::git(&ww("ws"), Repo::App, &["checkout", "--theirs", "m.txt"]),
        Step::git(&ww("ws"), Repo::App, &["add", "--", "m.txt"]),
        carries(Step::rwv(&ww("ws"), args)).resolved_by_hand(&[Repo::App]),
    ]
}

fn holds_no_take() -> Step {
    Step::rwv(&ww("ws"), &["sync", "--taken-own", "proj--wx"])
        .expect(Exit::refuses_kind(RefusalKind::InapplicableFlag))
        .claim(Claim::OutputContains("it holds none"))
        .claim(Claim::LocalStateUnchanged(ww("ws")))
}

fn lands(args: &[&str]) -> Step {
    Step::rwv(&ww("ws"), args)
        .expect(Exit::Succeeds)
        .may_rewrite(&[Repo::App, Repo::Proj])
}

/// The commits of `ws` in app `main` lacks are its own two.
fn ws_holds_its_own_two_beyond_main() -> Step {
    Step::git(&ww("ws"), Repo::App, &["rev-list", "--count", "main.."])
        .claim(Claim::OutputLine("2"))
}

/// A restore point of the seat's own app branch holds the sibling's commit;
/// one of the sibling's branch, which its deletion kept, does not count.
fn ws_keeps_the_wx_commit() -> Step {
    Step::git(
        &a(),
        Repo::App,
        &["log", "--format=%s", "--glob=refs/rwv/backup/proj--ws"],
    )
    .claim(Claim::OutputLine("wx-app"))
}

fn green(name: &'static str, steps: Vec<Step>) {
    runner::run(scenario(name, steps)).assert_fully_decided_green();
}

/// The sibling was abandoned: no choice printed names it as if it stood, and
/// the landing that states its commits this branch's own lands them.
#[test]
fn an_abandoned_branch_taken_in_lands_as_the_seats_own_once_stated() {
    let mut steps = ws_on_wx();
    steps.push(wx_abandoned());
    steps.extend([
        refused(&["land"])
            .claim(Claim::OutputContains(LAND_OWN))
            .claim(Claim::OutputContains(SYNC_LANDED))
            .claim(Claim::OutputLacks("first, then rerun"))
            .claim(Claim::OutputLacks("rwv sync --target"))
            .claim(Claim::OutputLacks("rwv sync --from")),
        Step::rwv_printed_exactly(&ww("ws"), LAND_OWN)
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .claim(Claim::OutputContains("is its own now, as stated")),
        Step::git(&a(), Repo::App, &["log", "--format=%s", "main"])
            .claim(Claim::OutputLine("wx-app"))
            .claim(Claim::OutputLine("ws-app")),
        holds_no_take(),
    ]);
    green("a one-run take of an abandoned branch, landed", steps);
}

/// The same stated to the sync, with `main` moved: the sibling's commits are
/// replayed as the seat's own, and a plain landing follows.
#[test]
fn an_abandoned_branch_taken_in_is_replayed_as_the_seats_own_once_stated() {
    let mut steps = ws_on_wx();
    steps.push(wx_abandoned());
    steps.extend(main_adds("other.txt", "main\n"));
    steps.extend([
        refused(&["sync"])
            .claim(Claim::OutputContains(SYNC_LANDED))
            .claim(Claim::OutputContains("rwv sync --from main"))
            .claim(Claim::OutputLacks("first, then rerun"))
            .claim(Claim::OutputLacks("rwv sync --target")),
        carries(Step::rwv_printed_exactly(&ww("ws"), SYNC_OWN)),
        Step::git(&ww("ws"), Repo::App, &["rev-list", "--count", "main.."])
            .claim(Claim::OutputLine("3")),
        holds_no_take(),
        lands(&["land"]),
    ]);
    green("a one-run take of an abandoned branch, synced", steps);
}

/// With nothing to take in, the sync still lets the take go.
#[test]
fn a_sync_that_moves_nothing_lets_go_of_the_take_stated() {
    let mut steps = ws_on_wx();
    steps.push(wx_abandoned());
    steps.extend([
        Step::rwv(&ww("ws"), &["sync", "--taken-own", "proj--wx"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputContains("already contains main"))
            .claim(Claim::LocalStateUnchanged(ww("ws"))),
        holds_no_take(),
        lands(&["land"]),
    ]);
    green("a one-run take let go by a sync with nothing to do", steps);
}

/// The sibling was squashed onto `main` elsewhere and its branch deleted: the
/// sync told so carries the seat's own two commits alone, keeps what it held
/// of the sibling and names it, and the restore point outlives the seat.
#[test]
fn a_squashed_branch_taken_in_is_left_behind_once_stated_landed() {
    let mut steps = ws_on_wx();
    steps.push(wx_abandoned());
    steps.extend(wx_squashed_onto_main());
    steps.extend([
        refused(&["land"]),
        carries(Step::rwv_printed_exactly(&ww("ws"), SYNC_LANDED))
            .claim(Claim::OutputContains("carrying its 2 own commit(s)"))
            .claim(Claim::OutputContains("is kept in restore point proj--ws/"))
            .claim(Claim::OutputLacks("which was rewritten under it")),
        ws_holds_its_own_two_beyond_main(),
        Step::git(&ww("ws"), Repo::App, &["show", "HEAD:wx-app.txt"])
            .claim(Claim::OutputLine("wx-app, squashed")),
        holds_no_take(),
        lands(&["land", "--retire"]).claim(Claim::WorkweaveGone(ww("ws"))),
        ws_keeps_the_wx_commit(),
    ]);
    green("a one-run take of a squashed branch, stated landed", steps);
}

/// The JSON of that sync names the restore point too.
#[test]
fn the_json_of_a_sync_stated_landed_names_what_it_kept() {
    let mut steps = ws_on_wx();
    steps.extend(wx_squashed_onto_main());
    steps.push(
        carries(Step::rwv(
            &ww("ws"),
            &["sync", "--json", "--taken-landed", "proj--wx"],
        ))
        .claim(Claim::OutputContains("\"kind\": \"taken-kept\""))
        .claim(Claim::OutputContains("\"taken\": \"proj--wx\"")),
    );
    green("a one-run take stated landed, in JSON", steps);
}

/// Said when it is false, with `main` holding nothing of the sibling and
/// nothing new: the sibling's commit leaves the seat and is kept.
#[test]
fn a_branch_stated_landed_that_is_not_loses_nothing() {
    let mut steps = ws_on_wx();
    steps.push(wx_abandoned());
    steps.extend([
        carries(Step::rwv(
            &ww("ws"),
            &["sync", "--taken-landed", "proj--wx"],
        )),
        ws_keeps_the_wx_commit(),
        ws_holds_its_own_two_beyond_main(),
        lands(&["land"]),
    ]);
    green("a one-run take falsely stated landed", steps);
}

/// The seat holding nothing of its own beyond what it took in moves to the
/// target, and what it left is kept.
#[test]
fn a_seat_holding_only_what_it_took_follows_once_stated_landed() {
    let mut steps = ws_on_wx();
    steps.truncate(5);
    steps.push(wx_abandoned());
    steps.extend(wx_squashed_onto_main());
    steps.extend([
        carries(Step::rwv(
            &ww("ws"),
            &["sync", "--taken-landed", "proj--wx"],
        ))
        .claim(Claim::OutputContains("has no new work, so it follows")),
        ws_keeps_the_wx_commit(),
        Step::git(&ww("ws"), Repo::App, &["rev-list", "--count", "main.."])
            .claim(Claim::OutputLine("0")),
        holds_no_take(),
    ]);
    green("a one-run take alone, stated landed", steps);
}

/// The sibling stands: both of its choices are printed to the sync; to the
/// landing, landing it first and neither sync that would leave the landing
/// refused.
#[test]
fn a_standing_branch_is_offered_only_where_the_choice_settles_the_run() {
    let mut steps = ws_on_wx();
    steps.extend(main_adds("other.txt", "main\n"));
    steps.extend([
        refused(&["sync"])
            .claim(Claim::OutputContains("land `proj--wx` into `main` first"))
            .claim(Claim::OutputContains("rwv sync --target proj--wx"))
            .claim(Claim::OutputContains("rwv sync --from main"))
            .claim(Claim::OutputContains(SYNC_OWN))
            .claim(Claim::OutputContains(SYNC_LANDED)),
        refused(&["land"])
            .claim(Claim::OutputContains("land `proj--wx` into `main` first"))
            .claim(Claim::OutputContains(LAND_OWN))
            .claim(Claim::OutputContains(SYNC_LANDED))
            .claim(Claim::OutputLacks("rwv sync --target"))
            .claim(Claim::OutputLacks("rwv sync --from")),
    ]);
    green("the choices over a standing branch taken in", steps);
}

/// Two takes stand in the way: each printed command states both, so running
/// it settles the landing.
#[test]
fn a_choice_over_two_takes_states_both() {
    let mut steps = ws_on_wx();
    steps.extend([
        create("wy"),
        Step::rwv(&ww("wy"), &["sync", "--target", "proj--wx"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::commit(&ww("wy"), Repo::App, "wy-app"),
        Step::rwv(&ww("ws"), &["sync", "--target", "proj--wy"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .may_rewind(&[Repo::App])
            .may_strand(&[Repo::App]),
        refused(&["land"])
            .claim(Claim::OutputContains(
                "rwv sync --taken-landed proj--wx --taken-landed proj--wy",
            ))
            .claim(Claim::OutputLacks("rwv sync --target")),
        Step::rwv_printed_exactly(
            &ww("ws"),
            "rwv land --taken-own proj--wx --taken-own proj--wy",
        )
        .expect(Exit::Succeeds)
        .may_rewrite(&[Repo::App, Repo::Proj]),
    ]);
    green("two one-run takes, landed as the seat's own", steps);
}

/// Each statement refuses a branch the seat holds no take of, the two of one
/// branch refuse together, and a `--from` has nothing for either to settle.
#[test]
fn a_statement_that_names_no_take_refuses() {
    let inapplicable = |args: &[&str], says: &'static str| {
        Step::rwv(&ww("ws"), args)
            .expect(Exit::refuses_kind(RefusalKind::InapplicableFlag))
            .claim(Claim::OutputContains(says))
            .claim(Claim::LocalStateUnchanged(ww("ws")))
    };
    let mut steps = ws_on_wx();
    steps.extend([
        inapplicable(&["sync", "--taken-own", "main"], "it holds 'proj--wx'"),
        inapplicable(&["sync", "--taken-landed", "main"], "it holds 'proj--wx'"),
        inapplicable(&["land", "--taken-own", "main"], "it holds 'proj--wx'"),
        inapplicable(
            &[
                "sync",
                "--taken-own",
                "proj--wx",
                "--taken-landed",
                "proj--wx",
            ],
            "two different facts",
        ),
        inapplicable(
            &["sync", "--from", "main", "--taken-landed", "proj--wx"],
            "replays nothing",
        ),
    ]);
    green("statements of no take", steps);
}

/// The seat's own `m.txt` stops the replay on `main`'s. An abort puts the
/// take back, so the plain run refuses as it did; a continue needs the flag
/// no more, says again what the stopped run said, and lets the take go.
fn stopped_aborted_then_continued(
    stated: &'static [&'static str],
    continue_says: &'static str,
) -> Vec<Step> {
    let verb = stated[0];
    let mut steps = ws_on_wx();
    steps.push(wx_abandoned());
    steps.extend(main_adds("m.txt", "main\n"));
    steps.extend([
        stops(Step::rwv(&ww("ws"), stated)),
        aborted(),
        refused(&[verb]),
        stops(Step::rwv(&ww("ws"), stated)),
    ]);
    let mut resolved = resolved_then(&[verb, "--continue"]);
    let continued = resolved.pop().expect("a resolution ends in the continue");
    steps.extend(resolved);
    steps.push(continued.claim(Claim::OutputContains(continue_says)));
    steps.push(holds_no_take());
    steps
}

#[test]
fn a_sync_stated_own_stops_aborts_and_continues() {
    let mut steps = stopped_aborted_then_continued(
        &["sync", "--taken-own", "proj--wx"],
        "is its own now, as stated",
    );
    steps.push(lands(&["land"]));
    green("a sync stated own, stopped", steps);
}

#[test]
fn a_sync_stated_landed_stops_aborts_and_continues() {
    let mut steps = stopped_aborted_then_continued(
        &["sync", "--taken-landed", "proj--wx"],
        "is kept in restore point proj--ws/",
    );
    steps.extend([
        ws_holds_its_own_two_beyond_main(),
        ws_keeps_the_wx_commit(),
        lands(&["land"]),
    ]);
    green("a sync stated landed, stopped", steps);
}

#[test]
fn a_landing_stated_own_stops_aborts_and_continues() {
    let mut steps = stopped_aborted_then_continued(
        &["land", "--taken-own", "proj--wx"],
        "is its own now, as stated",
    );
    steps.push(
        Step::git(&a(), Repo::App, &["log", "--format=%s", "main"])
            .claim(Claim::OutputLine("wx-app")),
    );
    green("a landing stated own, stopped", steps);
}

/// The landing killed once it landed and let the take go, then aborted: the
/// take is back, so the plain landing refuses as before.
#[test]
fn a_landing_stated_own_aborted_after_it_landed_puts_the_take_back() {
    let mut steps = ws_on_wx();
    steps.push(wx_abandoned());
    steps.extend([
        Step::rwv_paused(
            &ww("ws"),
            &["land", "--taken-own", "proj--wx"],
            "landed",
            "landing",
        ),
        Step::kill("landing"),
        aborted(),
        refused(&["land"]),
    ]);
    runner::run(scenario("a landing stated own, killed once landed", steps)).assert_green();
}

/// The merge of `main` a refused sync offers leaves the sibling's commit
/// where it was. Stated landed, the take is let go with nothing replayed
/// across that merge, and the landing goes through.
#[test]
fn a_take_stated_landed_after_a_merge_is_let_go() {
    let mut steps = ws_on_wx();
    steps.push(wx_abandoned());
    steps.extend(main_adds("other.txt", "main\n"));
    steps.extend([
        Step::rwv(&ww("ws"), &["sync", "--from", "main"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::Proj]),
        refused(&["land"]),
        Step::rwv(&ww("ws"), &["sync", "--taken-landed", "proj--wx"]).expect(Exit::Succeeds),
        holds_no_take(),
        lands(&["land"]),
    ]);
    green("a one-run take stated landed after a merge", steps);
}

/// The same with the sibling landed by rwv, rewritten: the plain sync merges
/// what landed and lets the take go, so the landing is not refused over it.
#[test]
fn a_take_of_a_landed_branch_after_a_merge_is_let_go_by_the_sync() {
    let mut steps = ws_on_wx();
    steps.extend(main_adds("other.txt", "main\n"));
    steps.extend([
        Step::rwv(&ww("ws"), &["sync", "--from", "main"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::Proj]),
        Step::rwv(&ww("wx"), &["land", "--retire"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj])
            .claim(Claim::WorkweaveGone(ww("wx"))),
        carries(Step::rwv(&ww("ws"), &["sync"])),
        lands(&["land"]),
    ]);
    green("a one-run take landed after a merge", steps);
}

/// The sibling's project commit is left behind and kept, and the seat's own is
/// carried.
#[test]
fn a_project_commit_taken_in_is_left_behind_once_stated_landed() {
    let mut steps = vec![
        Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
        create("wx"),
        Step::commit(&ww("wx"), Repo::Proj, "wx-proj"),
        create("ws"),
        Step::rwv(&ww("ws"), &["sync", "--target", "proj--wx"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::commit(&ww("ws"), Repo::Proj, "ws-proj"),
        wx_abandoned(),
    ];
    steps.extend(main_adds("other.txt", "main\n"));
    steps.extend([
        Step::rwv(&ww("ws"), &["sync"])
            .expect(Exit::refuses(Repo::Proj, State::PinTakenForOneRun))
            .claim(Claim::LocalStateUnchanged(ww("ws"))),
        carries(Step::rwv_printed_exactly(&ww("ws"), SYNC_LANDED))
            .may_strand(&[Repo::App, Repo::Proj])
            .claim(Claim::BackedUp {
                repo: Repo::Proj,
                mark: "wx-proj",
                marked: None,
            }),
        Step::git(&ww("ws"), Repo::Proj, &["log", "--format=%s", "main.."])
            .claim(Claim::OutputLine("ws-proj"))
            .claim(Claim::OutputLacks("wx-proj")),
        holds_no_take(),
        lands(&["land"]),
    ]);
    green("a project commit taken in, stated landed", steps);
}

/// The sibling was rewritten by hand: taking it in again refuses over what it
/// no longer holds, offering neither landing it into itself nor the run that
/// refused, and the statement carries the seat's own work onto it.
#[test]
fn a_rewritten_branch_taken_in_again_is_told_what_became_of_its_commits() {
    let mut steps = ws_on_wx();
    steps.extend([
        Step::git(
            &ww("wx"),
            Repo::App,
            &["commit", "-q", "--amend", "-m", "wx-app reworded"],
        )
        .may_rewrite(&[Repo::App])
        .may_strand(&[Repo::App]),
        refused(&["sync", "--target", "proj--wx"])
            .claim(Claim::OutputContains("which 'proj--wx' no longer holds"))
            .claim(Claim::OutputLacks("first, then rerun"))
            .claim(Claim::OutputLacks("take its new work in again")),
        carries(Step::rwv_printed_exactly(
            &ww("ws"),
            "rwv sync --target proj--wx --taken-landed proj--wx",
        )),
        Step::git(&ww("ws"), Repo::App, &["rev-list", "--count", "proj--wx.."])
            .claim(Claim::OutputLine("2")),
        Step::rwv(&ww("ws"), &["land"])
            .expect(Exit::refuses(Repo::App, State::PinTakenForOneRun))
            .claim(Claim::OutputContains("wx-app reworded")),
    ]);
    green("a rewritten branch taken in again", steps);
}

/// The sibling moved on and was taken in again, that sync killed once it
/// recorded the new take and then aborted: the seat is back on the first
/// take, and so is its record, so a plain sync refuses over it.
#[test]
fn a_take_made_again_and_aborted_is_back_at_the_first() {
    let mut steps = ws_on_wx();
    steps.extend(main_adds("other.txt", "main\n"));
    steps.extend([
        Step::commit(&ww("wx"), Repo::App, "wx-later"),
        Step::rwv_paused(
            &ww("ws"),
            &["sync", "--target", "proj--wx"],
            "takes-settled",
            "again",
        )
        .may_rewrite(&[Repo::App, Repo::Proj])
        .may_rewind(&[Repo::App])
        .may_strand(&[Repo::App]),
        Step::kill("again"),
        aborted(),
        refused(&["sync"]).claim(Claim::OutputLacks("wx-later")),
    ]);
    runner::run(scenario("a take made again, killed and aborted", steps)).assert_green();
}

/// The seat's app checkout is away while a plain sync settles its takes: its
/// head does not read, so the sync lets go of nothing it names there, and the
/// next one refuses over the sibling's commit as before.
#[test]
fn a_take_whose_checkout_does_not_read_is_kept() {
    let moved = |from: &str, to: &str| {
        let mv = format!("alias.away=!mv '{from}' '{to}'");
        Step::git(&ww("ws"), Repo::Proj, &["-c", &mv, "away"])
    };
    let mut steps = ws_on_wx();
    steps.extend([
        moved("../../local/remotes/app", "../../local/remotes/away"),
        Step::rwv(&ww("ws"), &["sync"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputContains("already contains main")),
        moved("../../local/remotes/away", "../../local/remotes/app"),
    ]);
    steps.extend(main_adds("other.txt", "main\n"));
    steps.push(refused(&["sync"]).claim(Claim::OutputContains("wx-app")));
    green("a one-run take whose checkout is away", steps);
}
