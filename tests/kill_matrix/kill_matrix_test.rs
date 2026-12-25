//! Every pause point the source declares, for every verb that reaches it:
//! the verb killed there for real, then `--continue` in one run and
//! `rwv abort` in another.
//!
//! [`POINTS`] is the input. Each row names a point, the cells that reach it
//! and the shapes that pass it covered by those cells; a source test holds the
//! rows equal to the points the source declares, and another holds them equal
//! to the points each shape passes.
//! A shape is a verb in one setup, and its cells are generated from the rows,
//! so a point added to a row gains its cells and a point added to the source
//! without a row fails.
//!
//! A cell passes when `--continue` ends the operation in the state an unkilled
//! run of the same setup ends in, and when `rwv abort`, typed in the seat and,
//! for a landing, in its target, leaves every place as it was before the
//! verb, its restore points included but for the slots the abort keeps. Both leave no
//! operation recorded and nothing `rwv doctor --all` reports.
//!
//! What a cell does not see: a verb killed twice (the two-kill scenarios of
//! `scenario_harness_test.rs` do that), a conflict resolved any other way than
//! the one the shape's fix does, and a remote that moved while the verb was
//! down.

use repoweave::diagnosis::State;
use repoweave::manifest::Role;
use repoweave::refusal::RefusalKind;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use crate::common;
use crate::common::scenario_runner::{self, Claim, Exit, Scenario, Step, Tamper};
use crate::common::scenario_sandbox::{
    declared_branch_text, Machine, Place, Remote, Repo, Sandbox, SecondProject, Seed,
};
use common::scenario_steps::{
    a, b, create, feature_onto_stable, main_checked_out_nowhere, main_moves_app, port_me_on_main,
    publish_app_and_project, recurse_moved_back, stable_lines, stack_on_a_seat_under, ww, APP,
    DOCS, LIB,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    /// Killed in the run that starts the verb.
    Start,
    /// Killed in the `--continue` that follows the shape's stop.
    Resumed,
    /// Killed at the shape's `abort_after`, or stopped at its stop where that
    /// is [`STOPPED`], then `rwv abort` killed at the point, then abort again.
    DuringAbort,
    /// Killed at the shape's `interrupted_at`, then killed again in the
    /// `--continue` that recovers it: the points that pass reaches and the
    /// start does not.
    Recovered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    Continue,
    Abort,
    AbortInTarget,
    /// `rwv doctor --fix` in the primary and in a seat the operation does not
    /// touch, then `rwv abort`: a repair run elsewhere in the weave leaves the
    /// operation what its abort restores from.
    AbortAfterDoctorElsewhere,
    /// The same doctor runs, then the shape's `--continue`: held to an
    /// unkilled run's end state.
    ContinueAfterDoctorElsewhere,
    /// The killed verb run again, as a verb that records no operation is:
    /// held to an unkilled run's end state, with the weave clean.
    Rerun,
}

impl Ending {
    fn word(self) -> &'static str {
        match self {
            Ending::Continue => "continue",
            Ending::Abort => "abort",
            Ending::AbortInTarget => "abort-in-target",
            Ending::AbortAfterDoctorElsewhere => "abort after doctor elsewhere",
            Ending::ContinueAfterDoctorElsewhere => "continue after doctor elsewhere",
            Ending::Rerun => "rerun",
        }
    }
}

/// Another landing into the same target, held at `claimed` in `w1` while the
/// shape's own landing, in `w2`, waits on its claim.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Contention {
    Live,
}

struct Stop {
    exit: fn() -> Exit,
    fix: fn() -> Vec<Step>,
}

/// What a shape's verb is, which decides how a kill in it is ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Records an operation: `--continue` and `rwv abort` end a kill.
    Operation,
    /// Records none, as `rwv doctor --fix` does: the same verb run again
    /// ends a kill, and its `start` is what it runs both times.
    Repair,
}

pub(super) struct Shape {
    pub id: &'static str,
    setup: fn() -> Vec<Step>,
    seed: fn() -> Seed,
    start: &'static [&'static str],
    resume: &'static [&'static str],
    at: fn() -> Place,
    target: Option<fn() -> Place>,
    stop: Option<Stop>,
    abort_after: &'static str,
    /// What is done by hand between the verb held for its abort and the
    /// abort.
    abort_meets: fn() -> Vec<Step>,
    contender: Option<Contention>,
    refreshes_drift: bool,
    kind: Kind,
    /// The point `start` is killed at before `resume` recovers it, for a
    /// shape that has [`Phase::Recovered`] cells.
    interrupted_at: Option<&'static str>,
    /// The project of the weave the operation runs in, which its bystander
    /// seat is a workweave of.
    bystander_of: Repo,
}

/// The seed of a shape that ends on a clean `rwv doctor`: its project gives
/// the top-level `history` that `rwv init` writes.
fn default_seed() -> Seed {
    Seed::default().history("linear")
}

fn dependency_docs() -> Seed {
    Seed::default().role(Repo::Docs, Role::Dependency)
}

fn seat_w1() -> Place {
    ww("w1")
}

fn seat_w2() -> Place {
    ww("w2")
}

fn two_seats() -> Vec<Step> {
    vec![
        create("w1"),
        create("w2"),
        Step::commit(&ww("w1"), Repo::App, "w1-app"),
        Step::commit(&ww("w2"), Repo::Lib, "w2-lib"),
    ]
}

fn seat_w() -> Place {
    ww("w")
}

fn plain_seat() -> Vec<Step> {
    vec![create("w")]
}

fn seat_p() -> Place {
    ww("p")
}

fn primary_a() -> Place {
    a()
}

fn machine_b() -> Place {
    b()
}

fn parks() -> Exit {
    Exit::refuses_kind(RefusalKind::OpParked)
}

fn parks_on_the_replayed_manifest() -> Exit {
    Exit::refuses(Repo::Proj, State::EditsReplayDiffers)
}

fn seat_ahead_of_a_moved_main(history: &'static str) -> Vec<Step> {
    vec![
        Step::rwv(&a(), &["branch", "set-history", history]).expect(Exit::Succeeds),
        create("w1"),
        Step::commit(&ww("w1"), Repo::App, "w1-app"),
        Step::commit(&ww("w1"), Repo::Proj, "w1-proj"),
        Step::commit(&a(), Repo::App, "main-app"),
        hand_moves_app(
            Step::rwv(&a(), &["member", "pin", APP, "HEAD", "--commit"]).expect(Exit::Succeeds),
        ),
    ]
}

/// `w1`'s `app` commit landed on `main`, whose `app` was then rewritten by
/// hand and pinned there: everything `w1` holds sits under a pin of `main`'s
/// lock history, which its branch no longer contains, so the sync follows.
fn following_seat() -> Vec<Step> {
    vec![
        Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
        create("w1"),
        Step::commit(&ww("w1"), Repo::App, "w1-app"),
        Step::rwv(&ww("w1"), &["lock", "--commit"]).expect(Exit::Succeeds),
        Step::rwv(&ww("w1"), LAND).expect(Exit::Succeeds),
        hand_moves_app(Step::git(
            &a(),
            Repo::App,
            &["reset", "-q", "--hard", "HEAD~1"],
        )),
        Step::commit(&a(), Repo::App, "main-app"),
        hand_moves_app(
            Step::rwv(&a(), &["member", "pin", APP, "HEAD", "--commit"]).expect(Exit::Succeeds),
        ),
    ]
}

/// `w1` declares `app` on `next`, a branch `main`'s weave has moved past
/// `w1`'s tip and `w1` holds no work of its own on: landing, `app` follows
/// `next`'s tip, keeping the tip it leaves.
fn seat_declaring_a_branch_ahead() -> Vec<Step> {
    vec![
        create("w1"),
        Step::git(&a(), Repo::App, &["switch", "-q", "-c", "next"]),
        Step::commit(&a(), Repo::App, "next-app"),
        Step::git(&a(), Repo::App, &["switch", "-q", "main"]),
        Step::rwv(&ww("w1"), &["member", "set-branch", APP, "next"]).expect(Exit::Succeeds),
        Step::rwv(&ww("w1"), &["lock", "--commit"]).expect(Exit::Succeeds),
    ]
}

/// The primary's `app` is on a branch with no commit yet: aligning it
/// switches it from there onto the branch its entry declares.
fn unborn_member() -> Vec<Step> {
    vec![Step::git(
        &a(),
        Repo::App,
        &["switch", "-q", "--orphan", "scratch"],
    )]
}

fn integration_seed() -> Seed {
    Seed::default().integration()
}

/// `main` stops tracking the generated `proj.code-workspace`, `w1` is made
/// holding it untracked, and `main` then commits it again with those bytes.
fn seat_holding_what_main_tracks() -> Vec<Step> {
    vec![
        Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
        Step::git(
            &a(),
            Repo::Proj,
            &["rm", "-q", "--cached", "proj.code-workspace"],
        ),
        Step::git(
            &a(),
            Repo::Proj,
            &["commit", "-qm", "the generated file, untracked"],
        ),
        Step::rwv(&a(), &["doctor", "--fix"]).expect(Exit::Succeeds),
        create("w1"),
        Step::commit(&ww("w1"), Repo::App, "w1-app"),
        Step::rwv(&ww("w1"), &["lock", "--commit"]).expect(Exit::Succeeds),
        Step::git(&a(), Repo::Proj, &["add", "-f", "proj.code-workspace"]),
        Step::git(
            &a(),
            Repo::Proj,
            &["commit", "-qm", "the generated file, committed"],
        ),
    ]
}

/// `w1` took `w0` in for one run and committed on it; `w0` was then
/// abandoned, and `main` moved on.
fn seat_holding_an_abandoned_branch() -> Vec<Step> {
    vec![
        Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
        create("w0"),
        Step::commit(&ww("w0"), Repo::App, "w0-app"),
        create("w1"),
        Step::rwv(&ww("w1"), &["sync", "--target", "proj--w0"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::commit(&ww("w1"), Repo::App, "w1-app"),
        Step::rwv(
            &a(),
            &[
                "workweave",
                "delete",
                "w0",
                "--project",
                "proj",
                "--discard-unlanded",
            ],
        )
        .expect(Exit::Succeeds),
        Step::commit(&a(), Repo::App, "main-app"),
        hand_moves_app(
            Step::rwv(&a(), &["member", "pin", APP, "HEAD", "--commit"]).expect(Exit::Succeeds),
        ),
    ]
}

fn seat_w0() -> Place {
    ww("w0")
}

/// `w1` landed into `w2` for one run and committed since; `w0`, which it lands
/// into next, holds work of its own.
fn seat_landed_into_a_sibling() -> Vec<Step> {
    vec![
        Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
        create("w0"),
        Step::commit(&ww("w0"), Repo::App, "w0-app"),
        Step::rwv(&ww("w0"), &["lock", "--commit"]).expect(Exit::Succeeds),
        create("w2"),
        create("w1"),
        Step::commit(&ww("w1"), Repo::App, "w1-app"),
        Step::rwv(&ww("w1"), &["land", "--target", "proj--w2"])
            .expect(Exit::Succeeds)
            .may_rewrite(&[Repo::App, Repo::Proj]),
        Step::commit(&ww("w1"), Repo::App, "w1-later"),
    ]
}

fn linear_seat() -> Vec<Step> {
    seat_ahead_of_a_moved_main("linear")
}

/// `w1` made from `w0`, each with an `app` commit locked; `w0`'s commit is
/// then rewritten and pinned there, so the sync carries `w1`'s own commit
/// across the rewrite.
fn seat_on_a_rewritten_parent() -> Vec<Step> {
    vec![
        Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
        create("w0"),
        Step::commit(&ww("w0"), Repo::App, "w0-app"),
        Step::rwv(&ww("w0"), &["lock", "--commit"]).expect(Exit::Succeeds),
        Step::rwv(
            &ww("w0"),
            &["workweave", "create", "--project", "proj", "w1"],
        )
        .expect(Exit::Succeeds),
        Step::commit(&ww("w1"), Repo::App, "w1-app"),
        Step::rwv(&ww("w1"), &["lock", "--commit"]).expect(Exit::Succeeds),
        hand_moves_app(Step::git(
            &ww("w0"),
            Repo::App,
            &["commit", "-q", "--amend", "-m", "w0-app rewritten"],
        )),
        hand_moves_app(
            Step::rwv(&ww("w0"), &["member", "pin", APP, "HEAD", "--commit"])
                .expect(Exit::Succeeds),
        ),
    ]
}

/// `w2` made in `w1`'s seat, cut before `w1`'s second `app` commit, holding
/// `w2-app` of its own where `own`; `main` moves on.
fn child_of_a_seat(own: bool) -> Vec<Step> {
    let mut steps = vec![
        Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
        create("w1"),
        Step::commit(&ww("w1"), Repo::App, "w1-app-1"),
        Step::rwv(&ww("w1"), &["lock", "--commit"]).expect(Exit::Succeeds),
        Step::rwv(
            &ww("w1"),
            &["workweave", "create", "w2", "--new-branch", "w2"],
        )
        .expect(Exit::Succeeds),
        Step::commit(&ww("w1"), Repo::App, "w1-app-2"),
        Step::rwv(&ww("w1"), &["lock", "--commit"]).expect(Exit::Succeeds),
    ];
    if own {
        steps.extend([
            Step::commit(&ww("w2"), Repo::App, "w2-app"),
            Step::rwv(&ww("w2"), &["lock", "--commit"]).expect(Exit::Succeeds),
        ]);
    }
    steps.extend([
        Step::commit(&a(), Repo::App, "main-app"),
        Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
    ]);
    steps
}

/// `child_of_a_seat`, then `w1` lands, leaving `w2` where it stands on the
/// commits the landing rewrote.
fn left_child(own: bool) -> Vec<Step> {
    let mut steps = child_of_a_seat(own);
    steps.push(Step::rwv(&ww("w1"), LAND).expect(Exit::Succeeds));
    steps
}

/// A left child holding nothing of its own: its sync follows the landed tip
/// in `app` and in the project repo.
fn left_child_holding_nothing() -> Vec<Step> {
    left_child(false)
}

/// A left child holding `w2-app`: its sync carries that commit, in `app` and
/// in the project repo, from what it took in.
fn left_child_holding_work() -> Vec<Step> {
    left_child(true)
}

/// `w1` with `w2-app`'s child seat `w2`, before `w1` lands.
fn seat_with_a_child_holding_work() -> Vec<Step> {
    child_of_a_seat(true)
}

/// A seat with `app` work whose target drops `docs`: the sync drops it too.
fn seat_whose_target_drops_a_member() -> Vec<Step> {
    vec![
        Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds),
        create("w1"),
        Step::commit(&ww("w1"), Repo::App, "w1-app"),
        Step::rwv(&ww("w1"), &["lock", "--commit"]).expect(Exit::Succeeds),
        Step::rwv(&a(), &["member", "remove", DOCS]).expect(Exit::Succeeds),
    ]
}

fn merge_seat() -> Vec<Step> {
    seat_ahead_of_a_moved_main("merge")
}

fn in_place_seat() -> Vec<Step> {
    vec![
        create("w"),
        Step::git(&a(), Repo::Proj, &["switch", "-q", "--detach"]),
        Step::commit(&ww("w"), Repo::App, "w-app"),
    ]
}

fn refs_seat() -> Vec<Step> {
    let mut steps = vec![create("w")];
    steps.extend(main_checked_out_nowhere());
    steps.push(Step::commit(&ww("w"), Repo::App, "w-app"));
    steps
}

fn carrying_seat(history: &'static str) -> Vec<Step> {
    let mut steps = stack_on_a_seat_under(history);
    steps.extend(main_moves_app("main-app"));
    steps
}

fn carrying_linear_seat() -> Vec<Step> {
    carrying_seat("linear")
}

fn carrying_merge_seat() -> Vec<Step> {
    carrying_seat("merge")
}

fn conflicting_seat(history: &'static str) -> Vec<Step> {
    vec![
        Step::rwv(&a(), &["branch", "set-history", history]).expect(Exit::Succeeds),
        create("w1"),
        Step::hand_edit(&ww("w1"), Repo::App, "README", "app\n", "app in w1\n"),
        Step::git(&ww("w1"), Repo::App, &["commit", "-qam", "readme-w1"]),
        Step::rwv(&ww("w1"), &["lock", "--commit"]).expect(Exit::Succeeds),
        Step::hand_edit(&a(), Repo::App, "README", "app\n", "app on main\n"),
        Step::git(&a(), Repo::App, &["commit", "-qam", "readme-main"]),
        Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
    ]
}

fn conflicting_linear_seat() -> Vec<Step> {
    conflicting_seat("linear")
}

fn conflicting_merge_seat() -> Vec<Step> {
    conflicting_seat("merge")
}

/// The conflict's markers carry the id of the commit replayed, which differs
/// between sandboxes, so the resolution starts from one side's clean file.
fn resolve_readme(ours: &str) -> Vec<Step> {
    vec![
        Step::git(&ww("w1"), Repo::App, &["checkout", "--ours", "README"]).expect(Exit::Succeeds),
        Step::hand_edit(&ww("w1"), Repo::App, "README", ours, "resolved by hand\n"),
        Step::git(&ww("w1"), Repo::App, &["add", "README"]).expect(Exit::Succeeds),
    ]
}

fn resolve_readme_replayed() -> Vec<Step> {
    resolve_readme("app on main\n")
}

fn resolve_readme_merged() -> Vec<Step> {
    resolve_readme("app in w1\n")
}

fn manifest_stop_seat() -> Vec<Step> {
    vec![
        Step::rwv(&a(), &["member", "remove", DOCS]).expect(Exit::Succeeds),
        create("w"),
        Step::rwv(&a(), &["member", "set-role", APP, "fork"]).expect(Exit::Succeeds),
        Step::rwv(&a(), &["member", "add", "url:origin:docs"]).expect(Exit::Succeeds),
        Step::rwv(
            &ww("w"),
            &["member", "set-recurse-submodules", APP, "false"],
        )
        .expect(Exit::Succeeds),
    ]
}

/// `w1` is ahead of a `main` that added `docs` after `w1` was made: a merge
/// sync's project merge names a member `w1` has no checkout of.
fn merge_seat_behind_an_added_member() -> Vec<Step> {
    let mut steps = vec![Step::rwv(&a(), &["member", "remove", DOCS]).expect(Exit::Succeeds)];
    steps.extend(merge_seat());
    steps.push(Step::rwv(&a(), &["member", "add", "url:origin:docs"]).expect(Exit::Succeeds));
    steps
}

/// `main` lists no `docs`; `w1` adds it and commits on it, so the landing
/// fast-forwards `docs`'s `main`, which `main`'s workspace has checked out.
fn seat_adding_a_member() -> Vec<Step> {
    vec![
        Step::rwv(&a(), &["member", "remove", DOCS]).expect(Exit::Succeeds),
        create("w1"),
        Step::rwv(&ww("w1"), &["member", "add", "url:origin:docs"]).expect(Exit::Succeeds),
        Step::commit(&ww("w1"), Repo::Docs, "w1-docs"),
    ]
}

/// `w1` adds `docs`, locks two commits there and puts the pin back on the
/// first: the landing fast-forwards `docs`'s `main` to the pin, composing
/// nothing of the checkout beyond it.
fn seat_putting_a_pin_back() -> Vec<Step> {
    let mut steps = seat_adding_a_member();
    steps.extend([
        Step::commit(&ww("w1"), Repo::Docs, "w1-docs-out"),
        Step::rwv(&ww("w1"), &["lock", "--commit"]).expect(Exit::Succeeds),
        Step::rwv(&ww("w1"), &["member", "pin", DOCS, "HEAD~1", "--commit"])
            .may_rewind(&[Repo::Docs])
            .expect(Exit::Succeeds),
    ]);
    steps
}

/// Machine B's project is behind an upstream that added `docs` after B
/// cloned it, and holds a commit of its own: `pull --merge-upstream` merges a
/// `rwv.toml` naming a member B has no clone of.
fn published_upstream_adding_a_member() -> Vec<Step> {
    let mut steps = vec![Step::rwv(&a(), &["member", "remove", DOCS]).expect(Exit::Succeeds)];
    steps.extend(publish_app_and_project("app-one"));
    steps.extend([
        Step::new_machine(Machine::B),
        Step::rwv(&a(), &["member", "add", "url:origin:docs"]).expect(Exit::Succeeds),
        Step::git(&a(), Repo::Proj, &["push", "origin", "main"])
            .pushes(Remote::origin(Repo::Proj), "main"),
        Step::commit(&b(), Repo::Proj, "b-notes"),
    ]);
    steps
}

fn settle_manifest() -> Vec<Step> {
    recurse_moved_back(&ww("w")).into()
}

fn published_and_moved_upstream() -> Vec<Step> {
    let mut steps = publish_app_and_project("app-one");
    steps.extend([
        Step::new_machine(Machine::B),
        Step::commit(&a(), Repo::App, "a-two"),
        Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
        Step::git(&a(), Repo::App, &["push", "origin", "main"])
            .pushes(Remote::origin(Repo::App), "main"),
        Step::git(&a(), Repo::Proj, &["push", "origin", "main"])
            .pushes(Remote::origin(Repo::Proj), "main"),
        Step::commit(&b(), Repo::Proj, "b-notes"),
    ]);
    steps
}

fn drifted_in_place_seat() -> Vec<Step> {
    let mut steps = in_place_seat();
    steps.push(Step::hand_commit(
        &ww("w"),
        Repo::App,
        "main",
        &[("moved.txt", "moved\n")],
    ));
    steps
}

fn moved_and_edited_seat() -> Vec<Step> {
    let at = ww("w");
    vec![
        create("w"),
        Step::hand_commit(
            &a(),
            Repo::Lib,
            "proj--w",
            &[("edited.txt", "one\ntwo\nthree\n"), ("stale.txt", "s\n")],
        ),
        Step::git(&at, Repo::Lib, &["reset", "-q", "--hard"]),
        Step::hand_commit(
            &a(),
            Repo::Lib,
            "proj--w",
            &[("edited.txt", "one\ntwo\nTHREE\n"), ("stale.txt", "s2\n")],
        ),
        Step::rwv(&at, &["lock", "--dirty", "--commit"]).expect(Exit::Succeeds),
        Step::hand_edit(&at, Repo::Lib, "edited.txt", "one", "ONE"),
    ]
}

fn unrecorded_edited_seat() -> Vec<Step> {
    let at = ww("w");
    vec![
        create("w"),
        Step::hand_commit(&a(), Repo::Lib, "proj--w", &[("edited.txt", "one\ntwo\n")]),
        Step::git(&at, Repo::Lib, &["reset", "-q", "--hard"]),
        Step::hand_edit(&at, Repo::Lib, "edited.txt", "one", "ONE"),
        Step::git(
            &at,
            Repo::Lib,
            &["reflog", "expire", "--expire=now", "--all"],
        ),
    ]
}

fn earlier_release_seat() -> Vec<Step> {
    vec![
        create("w"),
        Step::tamper("a marker with no name", Tamper::NamelessMarker(ww("w"))),
        Step::tamper(
            "the index at the old path",
            Tamper::MoveIndexToOldPath(Machine::A),
        ),
        Step::tamper("a flat ledger", Tamper::FlatLedger(a())),
        Step::git(
            &a(),
            Repo::Proj,
            &["update-ref", "refs/rwv/pre-op/1779769917405921588", "HEAD"],
        ),
        Step::hand_edit(
            &a(),
            Repo::Proj,
            ".gitattributes",
            "merge=rwv-lock",
            "merge=rwv-ours",
        ),
        Step::git(
            &a(),
            Repo::Proj,
            &["config", "merge.rwv-ours.driver", "true"],
        ),
        Step::hand_edit(
            &a(),
            Repo::Proj,
            "rwv.toml",
            &declared_branch_text(Repo::Lib, "main"),
            &declared_branch_text(Repo::Lib, "main").replace("branch =", "version ="),
        ),
        Step::git(
            &a(),
            Repo::Proj,
            &["commit", "-qam", "the old driver and keys"],
        ),
        Step::git(
            &a(),
            Repo::Proj,
            &["update-ref", "-d", "refs/heads/rwv-records"],
        )
        .may_strand(&[Repo::Proj]),
    ]
}

fn lib_moved_upstream() -> Vec<Step> {
    vec![
        Step::new_machine(Machine::B),
        Step::commit(&b(), Repo::Lib, "beta-lib"),
        Step::git(&b(), Repo::Lib, &["push", "origin", "main"])
            .pushes(Remote::origin(Repo::Lib), "main"),
        Step::commit(&a(), Repo::Lib, "alpha-lib"),
        Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
    ]
}

fn lib_moved_upstream_checked_out_nowhere() -> Vec<Step> {
    let mut steps = lib_moved_upstream();
    steps.push(Step::git(&a(), Repo::Lib, &["switch", "-q", "--detach"]));
    steps
}

fn lib_and_app_moved_upstream() -> Vec<Step> {
    let mut steps = lib_moved_upstream();
    steps.extend([
        Step::commit(&b(), Repo::App, "beta-app"),
        Step::git(&b(), Repo::App, &["push", "origin", "main"])
            .pushes(Remote::origin(Repo::App), "main"),
        Step::commit(&a(), Repo::App, "alpha-app"),
        Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
    ]);
    steps
}

fn second_on_main() -> Seed {
    Seed::default().second_project(SecondProject {
        branch: "main",
        also: &[],
    })
}

/// Machine B holds `proj2` alone: adopting `proj` into B moves `app` and
/// `docs`; B's `lib` serves the project there, and A's stays where it is.
fn adopt_into_b() -> Vec<Step> {
    vec![
        Step::empty_machine(Machine::B),
        Step::clone_project(Machine::B, Repo::Proj2),
    ]
}

/// [`adopt_into_b`], every clone moving by copy as across filesystems.
fn adopt_into_b_by_copy() -> Vec<Step> {
    let mut steps = adopt_into_b();
    steps.push(Step::withhold(Some("cross-filesystem-rename")));
    steps
}

fn port_seat() -> Vec<Step> {
    let mut steps = stable_lines();
    steps.extend(port_me_on_main());
    steps.extend(feature_onto_stable());
    steps.push(Step::rwv(&a(), &["branch", "set-history", "linear"]).expect(Exit::Succeeds));
    steps
}

const MERGE_EDITED_DRIFT: &[&str] = &["doctor", "--fix", "--merge-edited-drift", LIB];
const SET_ASIDE_EDITED_DRIFT: &[&str] = &["doctor", "--fix", "--set-aside-edited-drift", LIB];
const TAKE_FILES_AS_EDITS: &[&str] = &["doctor", "--fix", "--take-files-as-edits", LIB];
const MIGRATE: &[&str] = &["doctor", "--migrate"];
const SWITCH_TO_STABLE: &[&str] = &["switch", "stable"];
const REMOVE_DOCS_DELETING: &[&str] = &["member", "remove", DOCS, "--delete"];
const DELETE_SEAT: &[&str] = &["workweave", "delete", "w"];
const SYNC: &[&str] = &["sync"];
const SYNC_CONTINUE: &[&str] = &["sync", "--continue"];
const SYNC_RESET_APP: &[&str] = &["sync", "--reset-to-target", APP];
const SYNC_RESET_PROJECT: &[&str] = &["sync", "--reset-to-target", "projects/proj"];
const UPDATE: &[&str] = &["update"];
const LAND: &[&str] = &["land"];
const LAND_RETIRE: &[&str] = &["land", "--retire"];
const LAND_CONTINUE: &[&str] = &["land", "--continue"];
const LAND_BRANCH_CHANGE: &[&str] = &["land", "--allow-member-change", APP];
const LAND_LINEAR_MANIFEST: &[&str] =
    &["land", "--history", "linear", "--allow-member-change", APP];
const SYNC_LINEAR_MANIFEST: &[&str] = &["sync", "--history", "linear"];
const PULL_MERGE: &[&str] = &["pull", "--merge-upstream"];
const PULL_RESET: &[&str] = &["pull", "--reset-to-upstream"];
const PULL_CONTINUE: &[&str] = &["pull", "--continue"];
const UPDATE_MERGE: &[&str] = &["update", "--remote", "--merge-upstream"];
const UPDATE_RESET: &[&str] = &["update", "--remote", "--reset-to-upstream", LIB];
const UPDATE_BOTH: &[&str] = &[
    "update",
    "--remote",
    "--merge-upstream",
    "--reset-to-upstream",
    LIB,
];
const UPDATE_CONTINUE: &[&str] = &["update", "--remote", "--continue"];
const ADOPT: &[&str] = &["adopt", "machine:a:projects/proj"];
const ADOPT_CONTINUE: &[&str] = &["adopt", "--continue"];
const PICK: &[&str] = &["cherry-pick", "main"];
const PICK_CONTINUE: &[&str] = &["cherry-pick", "--continue"];

pub(super) const SHAPES: &[Shape] = &[
    Shape {
        id: "sync_linear",
        setup: linear_seat,
        seed: default_seed,
        start: SYNC,
        resume: SYNC_CONTINUE,
        at: seat_w1,
        target: None,
        stop: None,
        abort_after: "sync-relock-committed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "sync_linear_following",
        setup: following_seat,
        seed: default_seed,
        start: SYNC,
        resume: SYNC_CONTINUE,
        at: seat_w1,
        target: None,
        stop: None,
        abort_after: "sync-member-followed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "sync_left_child_following",
        setup: left_child_holding_nothing,
        seed: default_seed,
        start: SYNC,
        resume: SYNC_CONTINUE,
        at: seat_w2,
        target: None,
        stop: None,
        abort_after: "sync-member-followed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "sync_left_child_carrying",
        setup: left_child_holding_work,
        seed: default_seed,
        start: SYNC,
        resume: SYNC_CONTINUE,
        at: seat_w2,
        target: None,
        stop: None,
        abort_after: "remap-recorded",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_linear_leaving_a_child",
        setup: seat_with_a_child_holding_work,
        seed: default_seed,
        start: LAND,
        resume: LAND_CONTINUE,
        at: seat_w1,
        target: Some(primary_a),
        stop: None,
        abort_after: "landed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "sync_linear_dropping",
        setup: seat_whose_target_drops_a_member,
        seed: default_seed,
        start: SYNC,
        resume: SYNC_CONTINUE,
        at: seat_w1,
        target: None,
        stop: None,
        abort_after: "remove-deleted",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "sync_taken_landed",
        setup: seat_holding_an_abandoned_branch,
        seed: default_seed,
        start: &["sync", "--taken-landed", "proj--w0"],
        resume: SYNC_CONTINUE,
        at: seat_w1,
        target: None,
        stop: None,
        abort_after: "takes-settled",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_taken_own",
        setup: seat_holding_an_abandoned_branch,
        seed: default_seed,
        start: &["land", "--taken-own", "proj--w0"],
        resume: LAND_CONTINUE,
        at: seat_w1,
        target: Some(primary_a),
        stop: None,
        abort_after: "takes-settled",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_for_one_run",
        setup: seat_landed_into_a_sibling,
        seed: default_seed,
        start: &["land", "--target", "proj--w0"],
        resume: LAND_CONTINUE,
        at: seat_w1,
        target: Some(seat_w0),
        stop: None,
        abort_after: "takes-settled",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "sync_linear_carrying_its_own",
        setup: seat_on_a_rewritten_parent,
        seed: default_seed,
        start: SYNC_LINEAR_MANIFEST,
        resume: SYNC_CONTINUE,
        at: seat_w1,
        target: None,
        stop: None,
        abort_after: "remap-recorded",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "sync_merge",
        setup: merge_seat,
        seed: default_seed,
        start: SYNC,
        resume: SYNC_CONTINUE,
        at: seat_w1,
        target: None,
        stop: None,
        abort_after: "carry-moved",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "sync_linear_carrying",
        setup: carrying_linear_seat,
        seed: default_seed,
        start: SYNC,
        resume: SYNC_CONTINUE,
        at: seat_w1,
        target: None,
        stop: None,
        abort_after: "carry-moved",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "sync_linear_own_stop",
        setup: conflicting_linear_seat,
        seed: default_seed,
        start: SYNC,
        resume: SYNC_CONTINUE,
        at: seat_w1,
        target: None,
        stop: Some(Stop {
            exit: parks,
            fix: resolve_readme_replayed,
        }),
        abort_after: STOPPED,
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "sync_linear_manifest_stop",
        setup: manifest_stop_seat,
        seed: default_seed,
        start: SYNC_LINEAR_MANIFEST,
        resume: SYNC_CONTINUE,
        at: seat_w,
        target: None,
        stop: Some(Stop {
            exit: parks_on_the_replayed_manifest,
            fix: settle_manifest,
        }),
        abort_after: "op-savepoint-taken",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_linear_clearing",
        setup: seat_holding_what_main_tracks,
        seed: integration_seed,
        start: LAND,
        resume: LAND_CONTINUE,
        at: seat_w1,
        target: Some(primary_a),
        stop: None,
        abort_after: "landed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "sync_linear_clearing",
        setup: seat_holding_what_main_tracks,
        seed: integration_seed,
        start: SYNC,
        resume: SYNC_CONTINUE,
        at: seat_w1,
        target: None,
        stop: None,
        abort_after: "cleared",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_linear",
        setup: linear_seat,
        seed: default_seed,
        start: LAND,
        resume: LAND_CONTINUE,
        at: seat_w1,
        target: Some(primary_a),
        stop: None,
        abort_after: "landed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_adding_a_member",
        setup: seat_adding_a_member,
        seed: default_seed,
        start: LAND,
        resume: LAND_CONTINUE,
        at: seat_w1,
        target: Some(primary_a),
        stop: None,
        abort_after: "landed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_putting_a_pin_back",
        setup: seat_putting_a_pin_back,
        seed: default_seed,
        start: LAND,
        resume: LAND_CONTINUE,
        at: seat_w1,
        target: Some(primary_a),
        stop: None,
        abort_after: "landed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_merge",
        setup: merge_seat,
        seed: default_seed,
        start: LAND,
        resume: LAND_CONTINUE,
        at: seat_w1,
        target: Some(primary_a),
        stop: None,
        abort_after: "landed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_linear_retiring",
        setup: linear_seat,
        seed: default_seed,
        start: LAND_RETIRE,
        resume: LAND_CONTINUE,
        at: seat_w1,
        target: None,
        stop: None,
        abort_after: "landed",
        abort_meets: target_app_switched_off,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_linear_in_place",
        setup: in_place_seat,
        seed: default_seed,
        start: &["land", "--history", "linear"],
        resume: LAND_CONTINUE,
        at: seat_w,
        target: Some(primary_a),
        stop: None,
        abort_after: "landed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_linear_as_refs",
        setup: refs_seat,
        seed: default_seed,
        start: &["land", "--history", "linear"],
        resume: LAND_CONTINUE,
        at: seat_w,
        target: Some(primary_a),
        stop: None,
        abort_after: "landed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_linear_carrying",
        setup: carrying_linear_seat,
        seed: default_seed,
        start: LAND,
        resume: LAND_CONTINUE,
        at: seat_w1,
        target: Some(primary_a),
        stop: None,
        abort_after: "landed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_linear_own_stop",
        setup: conflicting_linear_seat,
        seed: default_seed,
        start: LAND,
        resume: LAND_CONTINUE,
        at: seat_w1,
        target: None,
        stop: Some(Stop {
            exit: parks,
            fix: resolve_readme_replayed,
        }),
        abort_after: "claimed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_linear_manifest_stop",
        setup: manifest_stop_seat,
        seed: default_seed,
        start: LAND_LINEAR_MANIFEST,
        resume: LAND_CONTINUE,
        at: seat_w,
        target: None,
        stop: Some(Stop {
            exit: parks_on_the_replayed_manifest,
            fix: settle_manifest,
        }),
        abort_after: "claimed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "sync_merge_carrying",
        setup: carrying_merge_seat,
        seed: default_seed,
        start: SYNC,
        resume: SYNC_CONTINUE,
        at: seat_w1,
        target: None,
        stop: None,
        abort_after: "carry-moved",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "sync_merge_own_stop",
        setup: conflicting_merge_seat,
        seed: default_seed,
        start: SYNC,
        resume: SYNC_CONTINUE,
        at: seat_w1,
        target: None,
        stop: Some(Stop {
            exit: parks,
            fix: resolve_readme_merged,
        }),
        abort_after: "op-savepoint-taken",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_merge_carrying",
        setup: carrying_merge_seat,
        seed: default_seed,
        start: LAND,
        resume: LAND_CONTINUE,
        at: seat_w1,
        target: Some(primary_a),
        stop: None,
        abort_after: "landed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_merge_own_stop",
        setup: conflicting_merge_seat,
        seed: default_seed,
        start: LAND,
        resume: LAND_CONTINUE,
        at: seat_w1,
        target: None,
        stop: Some(Stop {
            exit: parks,
            fix: resolve_readme_merged,
        }),
        abort_after: STOPPED,
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_linear_in_place_drifted",
        setup: drifted_in_place_seat,
        seed: default_seed,
        start: &["land", "--history", "linear"],
        resume: LAND_CONTINUE,
        at: seat_w,
        target: None,
        stop: None,
        abort_after: "landed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: true,
        kind: Kind::Operation,
        interrupted_at: Some("bringup-files"),
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "land_linear_waiting",
        setup: two_seats,
        seed: default_seed,
        start: &["land", "--history", "linear"],
        resume: LAND_CONTINUE,
        at: seat_w2,
        target: None,
        stop: None,
        abort_after: "landing-claim-held",
        abort_meets: nothing,
        contender: Some(Contention::Live),
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "pull_merge_upstream",
        setup: published_and_moved_upstream,
        seed: default_seed,
        start: PULL_MERGE,
        resume: PULL_CONTINUE,
        at: machine_b,
        target: None,
        stop: None,
        abort_after: "op-savepoint-taken",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "sync_merge_adding",
        setup: merge_seat_behind_an_added_member,
        seed: default_seed,
        start: SYNC,
        resume: SYNC_CONTINUE,
        at: seat_w1,
        target: None,
        stop: None,
        abort_after: "carry-moved",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "pull_merge_upstream_adding",
        setup: published_upstream_adding_a_member,
        seed: default_seed,
        start: PULL_MERGE,
        resume: PULL_CONTINUE,
        at: machine_b,
        target: None,
        stop: None,
        abort_after: "op-savepoint-taken",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "pull_reset_to_upstream",
        setup: published_and_moved_upstream,
        seed: default_seed,
        start: PULL_RESET,
        resume: PULL_CONTINUE,
        at: machine_b,
        target: None,
        stop: None,
        abort_after: "reset-to-upstream",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "update_remote_merge_upstream",
        setup: lib_and_app_moved_upstream,
        seed: default_seed,
        start: UPDATE_MERGE,
        resume: UPDATE_CONTINUE,
        at: primary_a,
        target: None,
        stop: None,
        abort_after: "op-savepoint-taken",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "update_remote_reset_to_upstream",
        setup: lib_moved_upstream,
        seed: default_seed,
        start: UPDATE_RESET,
        resume: UPDATE_CONTINUE,
        at: primary_a,
        target: None,
        stop: None,
        abort_after: "reset-to-upstream",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "update_remote_merge_and_reset_to_upstream",
        setup: lib_and_app_moved_upstream,
        seed: default_seed,
        start: UPDATE_BOTH,
        resume: UPDATE_CONTINUE,
        at: primary_a,
        target: None,
        stop: None,
        abort_after: "reset-to-upstream",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "update_remote_reset_to_upstream_as_refs",
        setup: lib_moved_upstream_checked_out_nowhere,
        seed: default_seed,
        start: UPDATE_RESET,
        resume: UPDATE_CONTINUE,
        at: primary_a,
        target: None,
        stop: None,
        abort_after: "ref-moved",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "update_remote_merge_upstream_as_refs",
        setup: lib_moved_upstream_checked_out_nowhere,
        seed: default_seed,
        start: UPDATE_MERGE,
        resume: UPDATE_CONTINUE,
        at: primary_a,
        target: None,
        stop: None,
        abort_after: "ref-moved",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "cherry_pick",
        setup: port_seat,
        seed: dependency_docs,
        start: PICK,
        resume: PICK_CONTINUE,
        at: seat_p,
        target: None,
        stop: None,
        abort_after: "cherry-pick-member-copied",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "doctor_merge_edited_drift",
        setup: moved_and_edited_seat,
        seed: default_seed,
        start: MERGE_EDITED_DRIFT,
        resume: MERGE_EDITED_DRIFT,
        at: seat_w,
        target: None,
        stop: None,
        abort_after: "",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Repair,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "doctor_set_aside_edited_drift",
        setup: moved_and_edited_seat,
        seed: default_seed,
        start: SET_ASIDE_EDITED_DRIFT,
        resume: SET_ASIDE_EDITED_DRIFT,
        at: seat_w,
        target: None,
        stop: None,
        abort_after: "",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Repair,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "member_remove_deleting",
        setup: nothing,
        seed: default_seed,
        start: REMOVE_DOCS_DELETING,
        resume: REMOVE_DOCS_DELETING,
        at: primary_a,
        target: None,
        stop: None,
        abort_after: "",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Repair,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "workweave_delete",
        setup: plain_seat,
        seed: default_seed,
        start: DELETE_SEAT,
        resume: DELETE_SEAT,
        at: primary_a,
        target: None,
        stop: None,
        abort_after: "",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Repair,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "adopt",
        setup: adopt_into_b,
        seed: second_on_main,
        start: ADOPT,
        resume: ADOPT_CONTINUE,
        at: machine_b,
        target: None,
        stop: None,
        abort_after: "adopt-relinked",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj2,
    },
    Shape {
        id: "adopt_copying",
        setup: adopt_into_b_by_copy,
        seed: second_on_main,
        start: ADOPT,
        resume: ADOPT_CONTINUE,
        at: machine_b,
        target: None,
        stop: None,
        abort_after: "adopt-relinked",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj2,
    },
    Shape {
        id: "land_following_a_declared_branch",
        setup: seat_declaring_a_branch_ahead,
        seed: default_seed,
        start: LAND_BRANCH_CHANGE,
        resume: LAND_CONTINUE,
        at: seat_w1,
        target: Some(primary_a),
        stop: None,
        abort_after: "landed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "sync_resetting_a_member",
        setup: linear_seat,
        seed: default_seed,
        start: SYNC_RESET_APP,
        resume: SYNC_CONTINUE,
        at: seat_w1,
        target: None,
        stop: None,
        abort_after: "carry-moved",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "sync_resetting_the_project",
        setup: linear_seat,
        seed: default_seed,
        start: SYNC_RESET_PROJECT,
        resume: SYNC_CONTINUE,
        at: seat_w1,
        target: None,
        stop: None,
        abort_after: "sync-relock-committed",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Operation,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "update_from_an_unborn_branch",
        setup: unborn_member,
        seed: default_seed,
        start: UPDATE,
        resume: UPDATE,
        at: primary_a,
        target: None,
        stop: None,
        abort_after: "",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Repair,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "doctor_take_files_as_edits",
        setup: unrecorded_edited_seat,
        seed: default_seed,
        start: TAKE_FILES_AS_EDITS,
        resume: TAKE_FILES_AS_EDITS,
        at: seat_w,
        target: None,
        stop: None,
        abort_after: "",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Repair,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "doctor_migrate",
        setup: earlier_release_seat,
        seed: default_seed,
        start: MIGRATE,
        resume: MIGRATE,
        at: seat_w,
        target: None,
        stop: None,
        abort_after: "",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Repair,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
    Shape {
        id: "switch_to_stable",
        setup: stable_lines,
        seed: default_seed,
        start: SWITCH_TO_STABLE,
        resume: SWITCH_TO_STABLE,
        at: primary_a,
        target: None,
        stop: None,
        abort_after: "",
        abort_meets: nothing,
        contender: None,
        refreshes_drift: false,
        kind: Kind::Repair,
        interrupted_at: None,
        bystander_of: Repo::Proj,
    },
];

fn operations() -> impl Iterator<Item = &'static Shape> {
    SHAPES.iter().filter(|shape| shape.kind == Kind::Operation)
}

fn phases_of(shape: &Shape) -> Vec<Phase> {
    let mut phases = vec![Start];
    if shape.stop.is_some() {
        phases.push(Resumed);
    }
    if shape.kind == Kind::Operation {
        phases.push(DuringAbort);
    }
    if shape.interrupted_at.is_some() {
        phases.push(Recovered);
    }
    phases
}

fn shape(id: &str) -> &'static Shape {
    SHAPES
        .iter()
        .find(|shape| shape.id == id)
        .unwrap_or_else(|| panic!("no shape is named {id}"))
}

/// What the abort of a shape keeps beyond the restore points it started with: the
/// commits and edits it discards go to `aborted` and `aborted-working-copy`,
/// and a verb that resets or follows a branch keeps the tip it superseded,
/// named by its abbreviated id.
fn abort_keeps(shape: &Shape) -> &'static [&'static str] {
    match shape.id {
        "cherry_pick"
        | "land_linear"
        | "land_merge"
        | "land_linear_manifest_stop"
        | "sync_linear"
        | "sync_linear_manifest_stop" => &["aborted", "aborted-working-copy"],
        "pull_reset_to_upstream"
        | "update_remote_reset_to_upstream"
        | "update_remote_reset_to_upstream_as_refs"
        | "sync_linear_following"
        | "sync_left_child_following" => &["<tip>"],
        "update_remote_merge_and_reset_to_upstream"
        | "sync_resetting_a_member"
        | "land_following_a_declared_branch" => &["<tip>", "aborted"],
        "sync_resetting_the_project" | "sync_taken_landed" => {
            &["<tip>", "aborted", "aborted-working-copy"]
        }
        _ => &["aborted"],
    }
}

/// What the abort of a shape held at its stop keeps beyond the restore points it
/// started with: the commits it discards go to `aborted`, and the conflicted
/// files of the stopped member to `aborted-working-copy`.
fn stopped_abort_keeps(shape: &Shape) -> &'static [&'static str] {
    match shape.id {
        "sync_linear_manifest_stop" | "land_linear_manifest_stop" => &["aborted"],
        "sync_linear_own_stop" | "sync_merge_own_stop" | "land_merge_own_stop" => {
            &["aborted-working-copy"]
        }
        "land_linear_own_stop" => &["aborted", "aborted-working-copy"],
        other => panic!("{other} does not stop"),
    }
}

/// What a shape's verb, its continue and its abort move backwards, as
/// `(pins rewound, declared branches restored, declared branches rewritten)`:
/// an abort puts back what the verb moved, and a reset moves a declared
/// branch off the commits it held.
fn moved_back(shape: &Shape) -> (&'static [Repo], &'static [Repo], &'static [Repo]) {
    const APP: &[Repo] = &[Repo::App];
    const NONE: &[Repo] = &[];
    match shape.id {
        "cherry_pick" => (&[Repo::App, Repo::Lib, Repo::Docs], NONE, NONE),
        "land_linear"
        | "land_linear_clearing"
        | "land_linear_as_refs"
        | "land_linear_carrying"
        | "land_linear_in_place"
        | "land_linear_in_place_drifted"
        | "land_linear_own_stop"
        | "land_linear_retiring"
        | "land_merge"
        | "land_merge_carrying"
        | "land_merge_own_stop"
        | "land_following_a_declared_branch"
        | "land_linear_leaving_a_child"
        | "land_taken_own"
        | "land_for_one_run" => (APP, &[Repo::Proj, Repo::App], NONE),
        "land_adding_a_member" | "land_putting_a_pin_back" => {
            (&[Repo::Docs], &[Repo::Proj, Repo::Docs], NONE)
        }
        "land_linear_manifest_stop" => (NONE, &[Repo::Proj], NONE),
        "pull_reset_to_upstream" => (APP, &[Repo::Proj], &[Repo::Proj]),
        "pull_merge_upstream" | "pull_merge_upstream_adding" => (APP, &[Repo::Proj], NONE),
        "update_remote_merge_upstream" => (NONE, APP, NONE),
        "update_remote_merge_upstream_as_refs" => (&[Repo::Lib], &[Repo::Lib], NONE),
        "sync_linear"
        | "sync_linear_clearing"
        | "sync_linear_carrying"
        | "sync_linear_carrying_its_own"
        | "sync_taken_landed"
        | "sync_linear_following"
        | "sync_left_child_following"
        | "sync_left_child_carrying"
        | "sync_linear_dropping"
        | "sync_linear_own_stop"
        | "sync_merge"
        | "sync_merge_adding"
        | "sync_merge_carrying"
        | "sync_merge_own_stop"
        | "sync_resetting_a_member"
        | "sync_resetting_the_project" => (APP, NONE, NONE),
        "update_remote_reset_to_upstream" | "update_remote_reset_to_upstream_as_refs" => {
            (&[Repo::Lib], &[Repo::Lib], &[Repo::Lib])
        }
        "update_remote_merge_and_reset_to_upstream" => {
            (&[Repo::Lib], &[Repo::Lib, Repo::App], &[Repo::Lib])
        }
        _ => (NONE, NONE, NONE),
    }
}

/// The repo a hand resolution replaces a commit of: the file the shape's
/// conflict is in, or the manifest.
fn strands_on_resolving(shape: &Shape) -> &'static [Repo] {
    match shape.id {
        "land_linear_manifest_stop" | "sync_linear_manifest_stop" => &[Repo::Proj],
        _ => &[Repo::App],
    }
}

/// The point where a continue killed after its hand resolution has written
/// the resolved tip but not yet moved the branch onto it: abort's recover
/// finishes that move first, so the abort supersedes the replayed tip as
/// the continue would have.
const FINISHED_BY_ABORT: &str = "rewritten-marked";

fn settled(shape: &Shape, step: Step) -> Step {
    let (rewound, restored, rewritten) = moved_back(shape);
    step.may_rewind(rewound)
        .may_restore(restored)
        .may_rewrite(rewritten)
}

fn hand_moves_app(step: Step) -> Step {
    step.may_strand(&[Repo::App])
        .may_rewind(&[Repo::App])
        .may_restore(&[Repo::App])
        .may_rewrite(&[Repo::App])
}

fn run_of(shape: &Shape, expect: Exit, args: &'static [&'static str]) -> Step {
    settled(shape, Step::rwv(&(shape.at)(), args).expect(expect))
}

fn retires_its_seat(shape: &Shape) -> bool {
    shape.start.contains(&"--retire")
}

fn ends_clean(shape: &Shape, seat_gone: bool) -> Vec<Step> {
    let mut steps = vec![Step::rwv(&a(), &["status"])
        .expect(Exit::Succeeds)
        .claim(Claim::OutputLacks("in progress"))];
    let at = (shape.at)();
    if seat_gone {
        steps.push(
            Step::rwv(&a(), &["doctor", "--all"])
                .expect(Exit::Succeeds)
                .claim(Claim::OutputLacks("rwv doctor --fix")),
        );
        return steps;
    }
    if at != a() {
        steps.push(
            Step::rwv(&at, &["status"])
                .expect(Exit::Succeeds)
                .claim(Claim::OutputLacks("in progress")),
        );
    }
    steps.extend([
        Step::rwv(&at, &["abort"]).expect(Exit::refuses_kind(RefusalKind::NoOpRecorded)),
        Step::rwv(&at, shape.resume).expect(Exit::refuses_kind(RefusalKind::NoOpRecorded)),
    ]);
    steps.push(
        Step::rwv(&a(), &["doctor", "--all"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputLacks("rwv doctor --fix")),
    );
    steps
}

/// A retiring landing killed once its seat's entries, its operation record
/// among them, went into the trash beside it: the landing is over, its seat
/// holds only its marker and the delete's journal, doctor names it, and
/// `rwv workweave delete` ends the deletion from the journal, emptying the
/// trash too.
fn seat_delete_finished(point: &str) -> Vec<Step> {
    let mut doctor = Step::rwv(&a(), &["doctor", "--all"])
        .claim(Claim::OutputContains("unfinished-delete"))
        .claim(Claim::OutputContains(
            "rwv workweave delete w1 --project proj",
        ));
    if point == "tree-trashed" {
        doctor = doctor.claim(Claim::OutputContains("abandoned-trash"));
    }
    vec![
        doctor,
        Step::rwv(&a(), &["workweave", "delete", "w1", "--project", "proj"]).expect(Exit::Succeeds),
    ]
}

fn savepoints_outlive(shape: &Shape, point: &str) -> Vec<Step> {
    let mut status = Step::rwv(&a(), &["status"])
        .expect(Exit::Succeeds)
        .claim(Claim::OutputContains("restore point projects/proj  HEAD/"));
    let mut list = Step::rwv(&a(), &["restore-point", "list"])
        .expect(Exit::Succeeds)
        .claim(Claim::OutputContains(" w1-proj\n"));
    if point != FIRST_MEMBER_LET_GO {
        status = status.claim(Claim::OutputContains(
            "restore point local/remotes/app  HEAD/",
        ));
        list = list.claim(Claim::OutputContains(" w1-app\n"));
    }
    let mut steps = vec![
        Step::rwv(&a(), &["doctor", "--all"])
            .claim(Claim::FindingsOnly("orphaned-starting-state"))
            .claim(Claim::OutputContains("`rwv doctor --all --fix`")),
        Step::rwv(&a(), &["doctor", "--fix"]).expect(Exit::Succeeds),
        status,
        list,
    ];
    steps.extend(ends_clean(shape, true));
    steps
}

const HOLDER: &[&str] = &["land", "--history", "linear"];

fn holding(shape: &Shape) -> Vec<Step> {
    match shape.contender {
        None => Vec::new(),
        Some(Contention::Live) => vec![Step::rwv_paused(&ww("w1"), HOLDER, "claimed", "first")],
    }
}

/// What ends the contender once the shape's own run is over or about to be.
fn contender_ends(shape: &Shape) -> Vec<Step> {
    match shape.contender {
        None => Vec::new(),
        Some(Contention::Live) => vec![Step::release("first").expect(Exit::Succeeds)],
    }
}

fn until_stopped(shape: &Shape, phase: Phase, point: &'static str) -> Vec<Step> {
    let at = (shape.at)();
    let mut steps = (shape.setup)();
    steps.extend(holding(shape));
    steps.push(Step::capture("before"));
    match phase {
        Phase::Start => {
            let held = settled(shape, Step::rwv_paused(&at, shape.start, point, "held"));
            steps.push(match aligns_by_update(shape) {
                true => held.may_leave_unresolved(&[Repo::Docs]),
                false => held,
            });
        }
        Phase::DuringAbort => {
            steps.extend(held_for_abort(shape));
            steps.push(settled(
                shape,
                Step::rwv_paused(&at, &["abort"], point, "aborting"),
            ));
            steps.push(Step::kill("aborting"));
            return steps;
        }
        Phase::Recovered => {
            let first = shape
                .interrupted_at
                .expect("a recovered cell has a shape that is interrupted");
            steps.push(settled(
                shape,
                Step::rwv_paused(&at, shape.start, first, "interrupted"),
            ));
            steps.push(Step::kill("interrupted"));
            steps.push(settled(
                shape,
                Step::rwv_paused(&at, shape.resume, point, "held"),
            ));
        }
        Phase::Resumed => {
            let stop = shape
                .stop
                .as_ref()
                .expect("a resumed cell has a shape that stops");
            steps.push(run_of(shape, (stop.exit)(), shape.start));
            steps.extend((stop.fix)());
            let resumed = settled(shape, Step::rwv_paused(&at, shape.resume, point, "held"));
            steps.push(resumed.resolved_by_hand(strands_on_resolving(shape)));
        }
    }
    steps.push(Step::kill("held"));
    steps
}

/// The operation the shape's `rwv abort` meets: the verb stopped at its own
/// stop where `abort_after` is [`STOPPED`], else killed at `abort_after`;
/// then what the shape's `abort_meets` does by hand.
fn held_for_abort(shape: &Shape) -> Vec<Step> {
    let mut steps = if shape.abort_after == STOPPED {
        let stop = shape
            .stop
            .as_ref()
            .expect("a shape aborted from its stop stops");
        vec![run_of(shape, (stop.exit)(), shape.start)]
    } else {
        vec![
            settled(
                shape,
                Step::rwv_paused(&(shape.at)(), shape.start, shape.abort_after, "held"),
            ),
            Step::kill("held"),
        ]
    };
    steps.extend((shape.abort_meets)());
    steps
}

fn nothing() -> Vec<Step> {
    Vec::new()
}

/// The target's `app` switched off `main` onto a new branch and committed
/// on: an attachment the operation did not make, so its abort leaves the
/// checkout on that branch, reporting it, and puts `main` back as a ref,
/// keeping the tip it moves it off; the operator then switches back.
fn target_app_switched_off() -> Vec<Step> {
    vec![
        Step::git(&a(), Repo::App, &["switch", "-q", "-c", "hotfix"]),
        Step::commit(&a(), Repo::App, "hotfix-app"),
    ]
}

/// Shapes whose abort meets [`target_app_switched_off`].
const SWITCHED_OFF_AT_ABORT: &[&str] = &["land_linear_retiring"];

/// Whether a point is passed by `rwv abort` rather than by the verb.
fn passed_by_abort(point: &str) -> bool {
    point.starts_with("abort-") || point.starts_with("restore-")
}

/// Points a verb passes before it has written its operation record: a kill
/// there leaves nothing to continue or abort, and the verb run again ends as
/// an unkilled run does.
const BEFORE_THE_RECORD: &[&str] = &[
    "durable-file-created",
    "durable-file-staged",
    "fetch-under-claim",
];

fn recorded(shape: &Shape, point: &str) -> bool {
    !BEFORE_THE_RECORD.contains(&point) && !after_the_record(shape, point)
}

/// Shapes whose verb passes these points first once its record is gone:
/// `rwv pull` aligns the members after it ends, as `rwv update` does, a move
/// outside any operation that the verb run again finishes, and clones a
/// member it adds with no branch, then brings it onto its own. A pull that
/// resets its branch to the upstream advances the checkout inside its record
/// first.
const AFTER_THE_RECORD_IN: &[(&str, &str)] = &[
    ("pull_merge_upstream", "advance-marked"),
    ("pull_merge_upstream", "advance-moved"),
    ("pull_merge_upstream_adding", "switch-marked"),
    ("pull_merge_upstream_adding", "switch-moved"),
];

fn after_the_record(shape: &Shape, point: &str) -> bool {
    AFTER_THE_RECORD.contains(&point) || AFTER_THE_RECORD_IN.contains(&(shape.id, point))
}

/// Points a verb passes once its operation record is gone: a kill there
/// leaves nothing to continue or abort, `rwv status` shows a member the verb
/// left without a checkout as missing, `rwv doctor --all` names `rwv doctor
/// --fix` as what makes it, and a verb run again ends as an unkilled run does.
/// A kill inside the create of that member's checkout leaves its marker, with
/// no operation's key: `rwv status` and `rwv doctor --all` report it as
/// `interrupted-checkout-write` `create`, and `rwv doctor --fix` finishes it.
const AFTER_THE_RECORD: &[&str] = &[
    "aligning-source",
    "create-marked",
    "create-added",
    "create-placing",
    "create-filled",
    "create-verified",
];

const IN_A_CREATE: &[&str] = &[
    "create-marked",
    "create-added",
    "create-placing",
    "create-filled",
    "create-verified",
];

/// Shapes whose verb, at [`AFTER_THE_RECORD`], has yet to make the checkout
/// of a member the composed manifest added.
const ALIGNS_A_MEMBER_IT_ADDS: &[&str] = &[
    "land_linear_manifest_stop",
    "sync_linear_manifest_stop",
    "sync_merge_adding",
];

/// Shapes whose verb is `rwv pull`, which takes in the project branch first
/// and aligns the members of the workspace it runs in after, as `rwv update`
/// does: a kill once it has taken in a pin at a commit no clone here holds
/// leaves that member to its continue, or to `rwv update` once its record is
/// gone.
fn aligns_by_update(shape: &Shape) -> bool {
    shape.start.first() == Some(&"pull")
}

/// The remedy `rwv doctor --all` prints for a finding in the workweave `at`,
/// which it addresses to that workweave.
fn remedy_addressed_to(at: &Place) -> &'static str {
    let Place::Workweave(machine, _, name) = at else {
        panic!("a create is interrupted in a workweave, not {at:?}");
    };
    Box::leak(
        format!(
            "`rwv -C ⟨sandbox⟩/{}/.workweaves/proj--{name} doctor --fix`",
            machine.dir_name()
        )
        .into_boxed_str(),
    )
}

fn converged(shape: &Shape, point: &str) -> Vec<Step> {
    let at = (shape.at)();
    let pending = |step: Step| match aligns_by_update(shape) {
        true => step.may_leave_unresolved(&[Repo::Docs]),
        false => step,
    };
    let mut steps = vec![
        pending(Step::rwv(&at, &["abort"]).expect(Exit::refuses_kind(RefusalKind::NoOpRecorded))),
        pending(Step::rwv(&at, shape.resume).expect(Exit::refuses_kind(RefusalKind::NoOpRecorded))),
    ];
    let mut status = Step::rwv(&at, &["status"]).claim(Claim::OutputLacks("in progress"));
    if IN_A_CREATE.contains(&point) {
        status = status.claim(Claim::OutputContains("interrupted-checkout-write create"));
    } else if ALIGNS_A_MEMBER_IT_ADDS.contains(&shape.id) {
        status = status.claim(Claim::OutputContains("[missing]"));
    }
    steps.push(pending(status.expect(Exit::Succeeds)));
    if aligns_by_update(shape) {
        steps.push(settled(
            shape,
            Step::rwv(&at, &["update"]).expect(Exit::Succeeds),
        ));
    }
    if IN_A_CREATE.contains(&point) {
        steps.push(
            Step::rwv(&a(), &["doctor", "--all"])
                .claim(Claim::OutputContains("interrupted-checkout-write create"))
                .claim(Claim::OutputContains("local/remotes/docs"))
                .claim(Claim::OutputContains(remedy_addressed_to(&at))),
        );
        steps.push(Step::rwv(&at, &["doctor", "--fix"]).expect(Exit::Succeeds));
    } else if ALIGNS_A_MEMBER_IT_ADDS.contains(&shape.id) {
        steps.push(
            Step::rwv(&a(), &["doctor", "--all"])
                .claim(Claim::OutputContains(
                    "[error: workweave-drift/missing] core: workweave drift in proj--",
                ))
                .claim(Claim::OutputContains("missing checkout local/remotes/docs"))
                .claim(Claim::OutputContains("`rwv doctor --all --fix`")),
        );
        steps.push(Step::rwv(&at, &["doctor", "--fix"]).expect(Exit::Succeeds));
    }
    steps.extend(left_clone_cleared(shape));
    steps.extend(ends_clean(shape, false));
    steps
}

/// A reset keeps the commits it leaves in a restore point, so a run that ends has
/// one holding them, killed or not.
fn kept_by_a_reset(shape: &Shape) -> Vec<Step> {
    let subject = match shape.id {
        "pull_reset_to_upstream" => "b-notes",
        "update_remote_reset_to_upstream" | "update_remote_merge_and_reset_to_upstream" => {
            "alpha-lib"
        }
        _ => return Vec::new(),
    };
    vec![Step::rwv(&(shape.at)(), &["restore-point", "list"])
        .expect(Exit::Succeeds)
        .claim(Claim::OutputContains(subject))]
}

/// A sync whose target dropped a member leaves the primary's clone of it,
/// which `rwv member remove` kept, listed by no project once the seat no
/// longer lists it: `rwv doctor --all` names it orphaned, and the removal
/// with `--delete` its finding prints ends it. Run once the operation has
/// ended forward.
///
/// An adoption leaves A's clone of a member B has one of, listed by no
/// project either: the run that ends it prints the command that removes it.
fn left_clone_cleared(shape: &Shape) -> Vec<Step> {
    match shape.id {
        "sync_linear_dropping" => vec![
            Step::rwv(&a(), &["doctor", "--all"])
                .expect(Exit::Findings)
                .claim(Claim::OutputContains("orphaned-clone"))
                .claim(Claim::OutputContains(
                    "member remove local/remotes/docs --delete",
                )),
            Step::rwv(&a(), &["member", "remove", DOCS, "--delete"]).expect(Exit::Succeeds),
        ],
        "adopt" | "adopt_copying" => vec![Step::rwv_printed_quoted(
            &a(),
            "rm -rf ⟨sandbox⟩/machine-a/weave/local/remotes/lib",
            "",
        )
        .expect(Exit::Succeeds)
        .claim(Claim::DirGone(Machine::A, "weave/local/remotes/lib"))
        .claim(Claim::DirStands(Machine::B, "weave/local/remotes/lib"))],
        _ => Vec::new(),
    }
}

fn rerun(shape: &Shape) -> Vec<Step> {
    let mut steps = Vec::new();
    match &shape.stop {
        None => steps.push(run_of(shape, Exit::Succeeds, shape.start)),
        Some(stop) => {
            steps.push(run_of(shape, (stop.exit)(), shape.start));
            steps.extend((stop.fix)());
            steps.push(finishing(shape));
        }
    }
    steps
}

fn continued(shape: &Shape, phase: Phase, point: &str) -> Vec<Step> {
    if after_the_record(shape, point) {
        return converged(shape, point);
    }
    let mut steps = Vec::new();
    if !recorded(shape, point) {
        steps.extend(rerun(shape));
        steps.extend(kept_by_a_reset(shape));
        steps.extend(left_clone_cleared(shape));
        steps.extend(ends_clean(shape, retires_its_seat(shape)));
        return steps;
    }
    if shape.contender == Some(Contention::Live) {
        steps.extend(contender_ends(shape));
    }
    match (&shape.stop, phase) {
        (Some(stop), Phase::Start) => {
            steps.push(run_of(shape, (stop.exit)(), shape.resume));
            steps.extend((stop.fix)());
            steps.push(finishing(shape));
        }
        _ => steps.push(finishing(shape)),
    }
    steps.extend(kept_by_a_reset(shape));
    steps.extend(left_clone_cleared(shape));
    steps.extend(ends_clean(shape, retires_its_seat(shape)));
    steps
}

/// The killed repair run again: it succeeds, and the weave reports no
/// operation and no error finding.
fn repaired(shape: &Shape) -> Vec<Step> {
    let mut steps = rerun(shape);
    steps.extend([
        Step::rwv(&a(), &["status"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputLacks("in progress")),
        Step::rwv(&a(), &["doctor", "--all"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputLacks("[error")),
    ]);
    steps
}

fn finishing(shape: &Shape) -> Step {
    let step = run_of(shape, Exit::Succeeds, shape.resume);
    if shape.stop.is_some() {
        step.resolved_by_hand(strands_on_resolving(shape))
    } else {
        step
    }
}

/// How `rwv abort` typed in the target of a landing meets a landing killed at
/// a point.
enum InTheTarget {
    Ends,
    /// The target holds no part of the record yet: abort there refuses, and
    /// the seat's abort ends it.
    NotYet,
    /// The landing released the target: abort there refuses and prints the
    /// abort to run from the seat.
    Released,
}

/// The landing is whole and has dropped the starting states of the first
/// member, `app`: abort puts back the rest and leaves `app` where it landed.
const FIRST_MEMBER_LET_GO: &str = "member-starting-states-dropped";

/// Whether an abort at [`FIRST_MEMBER_LET_GO`] finds `app` moved: the landing
/// of another repo is put back whole there.
fn moves_app(shape: &Shape) -> bool {
    moved_back(shape).0.contains(&Repo::App)
}

/// Landings that move `app` on the target's side alone: the seat's stands
/// where the lock abort puts back there pins it.
const APP_STAYS_IN_THE_TARGET_ALONE: &[&str] = &[
    "land_linear_as_refs",
    "land_linear_clearing",
    "land_linear_in_place",
];

fn status_shows_no_operation(at: &Place) -> Step {
    Step::rwv(at, &["status"])
        .expect(Exit::Succeeds)
        .claim(Claim::OutputLacks("in progress"))
}

/// What `ender`, an abort at [`FIRST_MEMBER_LET_GO`], leaves landed is
/// finished by the commands it prints, run as printed. A branch the landing
/// carried has its `app` left on the landed commits and its project put back
/// under them: the landing printed refuses over it, naming what opens it.
fn finished_as_printed(shape: &Shape, ender: Step) -> Vec<Step> {
    let at = (shape.at)();
    let Place::Workweave(machine, _, name) = &at else {
        panic!("a landing runs in a workweave, not {at:?}");
    };
    let printed = |verb: &str| -> &'static str {
        let machine = machine.dir_name();
        Box::leak(
            format!("rwv -C ⟨sandbox⟩/{machine}/.workweaves/proj--{name} {verb}").into_boxed_str(),
        )
    };
    let lines = match APP_STAYS_IN_THE_TARGET_ALONE.contains(&shape.id) {
        true => vec![printed("land")],
        false => vec![printed("member pin"), printed("land")],
    };
    let mut steps = contender_ends(shape);
    steps.push(
        settled(shape, ender.expect(Exit::Code(3)))
            .claim(Claim::OutputContains("so they stay where it put them"))
            .claim(Claim::OutputLacks("every repo the operation moved")),
    );
    let carries = shape.id == "land_linear_carrying";
    steps.push(settled(
        shape,
        Step::rwv_printed_choice(&at, Box::leak(lines.into_boxed_slice())).expect(match carries {
            true => Exit::refuses(Repo::Proj, State::TargetDependentLacksTip),
            false => Exit::Succeeds,
        }),
    ));
    if carries {
        steps.push(status_shows_no_operation(&at));
        return steps;
    }
    steps.extend(ends_clean(shape, false));
    steps
}

fn in_the_target(shape: &Shape, point: &str) -> InTheTarget {
    if shape.id == "land_linear_as_refs" || point.starts_with("drift-") {
        return InTheTarget::NotYet;
    }
    match point {
        "recorded" | "claimed" | "landing-claim-held" => InTheTarget::NotYet,
        "ending" | "retire" | FIRST_MEMBER_LET_GO => InTheTarget::Released,
        _ => InTheTarget::Ends,
    }
}

fn aborted(shape: &Shape, typed_at: Place, point: &str, in_target: bool) -> Vec<Step> {
    let kept = abort_keeps(shape);
    let kept = match CANCELED_AT.contains(&(shape.id, point)) {
        true => leaked_slots([kept, &["aborted-working-copy"]].concat()),
        false => kept,
    };
    aborted_keeping(shape, typed_at, point, in_target, kept)
}

/// Cells whose kill leaves the VCS's integration standing in a checkout,
/// stopped on its conflict or holding the merge it has yet to commit: abort
/// cancels it as its own, keeping the checkout's whole state first.
const CANCELED_AT: &[(&str, &str)] = &[
    ("sync_linear_own_stop", "integrate-ran"),
    ("sync_linear_own_stop", "integrate-recorded"),
    ("sync_linear_own_stop", "resume-marked"),
    ("sync_merge_own_stop", "integrate-ran"),
    ("sync_merge_own_stop", "integrate-recorded"),
    ("sync_merge_own_stop", "resume-marked"),
    ("land_linear_own_stop", "resume-marked"),
    ("land_merge_own_stop", "resume-marked"),
    ("sync_merge", "resume-marked"),
    ("sync_merge_adding", "resume-marked"),
    ("sync_merge_carrying", "resume-marked"),
    ("pull_merge_upstream", "integrate-ran"),
    ("pull_merge_upstream", "integrate-recorded"),
    ("pull_merge_upstream", "resume-marked"),
    ("pull_merge_upstream_adding", "integrate-ran"),
    ("pull_merge_upstream_adding", "integrate-recorded"),
    ("pull_merge_upstream_adding", "resume-marked"),
    ("update_remote_merge_upstream", "integrate-ran"),
    ("update_remote_merge_and_reset_to_upstream", "integrate-ran"),
];

fn leaked_slots(slots: Vec<&'static str>) -> &'static [&'static str] {
    Box::leak(slots.into_boxed_slice())
}

/// [`aborted`], its abort keeping as restore points the slots `kept` names.
fn aborted_keeping(
    shape: &Shape,
    typed_at: Place,
    point: &str,
    in_target: bool,
    kept: &'static [&'static str],
) -> Vec<Step> {
    let ends = if recorded(shape, point) {
        Exit::Succeeds
    } else {
        Exit::refuses_kind(RefusalKind::NoOpRecorded)
    };
    let mut steps = Vec::new();
    let mut ender = Step::rwv(&typed_at, &["abort"]);
    if in_target && recorded(shape, point) {
        match in_the_target(shape, point) {
            InTheTarget::Ends => {}
            InTheTarget::NotYet => {
                steps.push(
                    Step::rwv(&typed_at, &["abort"])
                        .expect(Exit::refuses_kind(RefusalKind::NoOpRecorded)),
                );
                ender = Step::rwv(&(shape.at)(), &["abort"]);
            }
            InTheTarget::Released => {
                steps.push(
                    Step::rwv(&typed_at, &["abort"])
                        .expect(Exit::refuses_kind(RefusalKind::AbortInItsWorkspace)),
                );
                ender = Step::rwv_printed(&typed_at, "rwv -C ");
            }
        }
    }
    if point == FIRST_MEMBER_LET_GO && moves_app(shape) {
        steps.extend(finished_as_printed(shape, ender));
        return steps;
    }
    let ender = settled(shape, ender.expect(ends));
    let ender = match shape.stop.is_some() && point == FINISHED_BY_ABORT {
        true => ender.resolved_by_hand(strands_on_resolving(shape)),
        false => ender,
    };
    let switched_off = passed_by_abort(point) && SWITCHED_OFF_AT_ABORT.contains(&shape.id);
    let kept = match switched_off {
        true => leaked_slots([kept, &["<tip>"]].concat()),
        false => kept,
    };
    let ender = ender.claim(Claim::BackupsAsCaptured {
        name: "before",
        kept,
    });
    steps.push(if switched_off {
        ender
            .claim(Claim::BranchesAsCaptured("before"))
            .claim(Claim::OnBranch {
                at: a(),
                repo: Repo::App,
                branch: "hotfix",
            })
            .claim(Claim::OutputContains("which this operation did not write"))
    } else if shape.refreshes_drift {
        ender.claim(Claim::BranchesAsCaptured("before"))
    } else {
        ender.claim(Claim::TipsAsCaptured("before"))
    });
    if switched_off {
        steps.push(
            Step::git(&a(), Repo::App, &["switch", "-q", "main"])
                .claim(Claim::TipsAsCaptured("before")),
        );
    }
    steps.extend(contender_ends(shape));
    if shape.refreshes_drift {
        steps.push(
            Step::rwv(&a(), &["status"])
                .expect(Exit::Succeeds)
                .claim(Claim::OutputLacks("in progress")),
        );
        return steps;
    }
    steps.extend(ends_clean(shape, false));
    if shape.contender.is_none() {
        steps.push(Step::rwv(&a(), &["status"]).claim(Claim::TipsAsCaptured("before")));
    }
    if shape.stop.is_none() {
        steps.push(run_of(shape, Exit::Succeeds, shape.start));
    }
    steps
}

/// An unkilled run of the shape, with the bystander created where its cells
/// create it when `with_bystander`.
fn unkilled_with(shape: &Shape, with_bystander: bool) -> Vec<Step> {
    let mut steps = (shape.setup)();
    if with_bystander {
        steps.push(bystander(shape));
    }
    if shape.contender == Some(Contention::Live) {
        steps.push(Step::rwv(&ww("w1"), HOLDER).expect(Exit::Succeeds));
    }
    steps.extend(rerun(shape));
    steps.extend(kept_by_a_reset(shape));
    steps.extend(left_clone_cleared(shape));
    steps
}

/// A landing that retires its seat has, at these points, removed the seat and
/// its record: there is nothing to continue or abort. Its starting states outlive
/// it, which `rwv doctor` reports and `rwv doctor --fix` clears, keeping the
/// seat's pre-rebase tips as restore points and leaving the unkilled run's state
/// otherwise: by decision, the single-repo parity of a kill in a verb's last
/// instant.
fn already_ended(shape: &Shape, point: &str) -> bool {
    retires_its_seat(shape)
        && matches!(
            point,
            "ending" | "records-write" | "tree-trashed" | FIRST_MEMBER_LET_GO
        )
}

/// How the end state of a cell killed at `point` differs from an unkilled
/// run's, as [`line_diff`] prints it. A retiring landing killed as it writes
/// the records has deleted the seat's branch and not yet dropped its record;
/// the next run of the deletion rule anywhere drops it
/// (`a_stale_record_is_dropped_by_the_next_deletion_rule`); a workweave delete
/// killed there, or as it takes the project checkout's scratch once the
/// members' branches are gone (a clean member takes none), leaves the same. Killed there, at its end, or with its seat
/// moved into the trash, the next `rwv doctor --fix` keeps the seat's two
/// pre-rebase tips as restore points.
fn left_by_the_kill(shape: &Shape, point: &str) -> &'static str {
    if retires_its_seat(shape) && point == "records-write" {
        "  only unkilled: refs/heads/rwv-records [records: drop proj--w1 #3]\n  \
         only continued: refs/heads/rwv-records [records: set proj--w1 feature #2]\n  \
         only continued: refs/rwv/backup/HEAD/<tip> [w1-proj #2]\n  \
         only continued: refs/rwv/backup/HEAD/<tip> [w1-app #2]\n"
    } else if shape.id == "workweave_delete" && matches!(point, "records-write" | "scratch-taken") {
        "  only unkilled: refs/heads/rwv-records [records: drop proj--w #3]\n  \
         only continued: refs/heads/rwv-records [records: set proj--w feature #2]\n"
    } else if retires_its_seat(shape) && point == FIRST_MEMBER_LET_GO {
        "  only continued: refs/rwv/backup/HEAD/<tip> [w1-proj #2]\n"
    } else if retires_its_seat(shape) && matches!(point, "ending" | "tree-trashed") {
        "  only continued: refs/rwv/backup/HEAD/<tip> [w1-proj #2]\n  \
         only continued: refs/rwv/backup/HEAD/<tip> [w1-app #2]\n"
    } else {
        ""
    }
}

/// `rwv doctor --fix` in the primary of the shape's weave and in the
/// bystander, twice over, each leaving every record, lease and landing claim
/// as the held operation left them.
fn doctors_elsewhere(shape: &Shape) -> Vec<Step> {
    let machine = weave_of(shape)
        .machine()
        .expect("a shape runs on a machine");
    let mut steps = Vec::new();
    for _ in 0..2 {
        for at in [
            weave_of(shape),
            Place::Workweave(machine, shape.bystander_of, BYSTANDER.to_owned()),
        ] {
            steps.push(settled(
                shape,
                Step::rwv(&at, &["doctor", "--fix"])
                    .expect(Exit::Succeeds)
                    .claim(Claim::HoldsAsCaptured("held")),
            ));
        }
    }
    steps
}

/// The bystander's creation, in the shape's weave.
fn bystander(shape: &Shape) -> Step {
    Step::rwv(
        &weave_of(shape),
        &[
            "workweave",
            "create",
            "--project",
            shape.bystander_of.name(),
            BYSTANDER,
            "--detach",
            "main",
        ],
    )
    .expect(Exit::Succeeds)
}

/// The primary of the weave the shape's operation runs in.
fn weave_of(shape: &Shape) -> Place {
    Place::Primary((shape.at)().machine().expect("a shape runs on a machine"))
}

/// The seat [`Ending::AbortAfterDoctorElsewhere`] runs `rwv doctor --fix` in,
/// which no shape's operation touches: detached, so it lands into nothing.
const BYSTANDER: &str = "bystander";

fn steps_of(shape: &Shape, phase: Phase, point: &'static str, ending: Ending) -> Vec<Step> {
    let mut steps = Vec::new();
    match ending {
        Ending::AbortAfterDoctorElsewhere | Ending::ContinueAfterDoctorElsewhere => {
            steps.extend((shape.setup)());
            steps.extend(holding(shape));
            steps.push(bystander(shape));
            steps.push(Step::capture("before"));
            match &shape.stop {
                Some(stop) => steps.push(run_of(shape, (stop.exit)(), shape.start)),
                None => {
                    let at = (shape.at)();
                    steps.push(settled(
                        shape,
                        Step::rwv_paused(&at, shape.start, point, "held"),
                    ));
                    steps.push(Step::kill("held"));
                }
            }
            steps.push(Step::capture_holds("held"));
            steps.extend(doctors_elsewhere(shape));
        }
        _ => steps.extend(until_stopped(shape, phase, point)),
    }
    if already_ended(shape, point) {
        if matches!(point, "tree-trashed" | "records-write") {
            steps.extend(seat_delete_finished(point));
        }
        steps.extend(savepoints_outlive(shape, point));
        return steps;
    }
    match ending {
        Ending::Continue => steps.extend(continued(shape, phase, point)),
        Ending::Rerun => steps.extend(repaired(shape)),
        Ending::Abort if phase == DuringAbort && shape.abort_after == STOPPED => {
            steps.extend(aborted_keeping(
                shape,
                (shape.at)(),
                point,
                false,
                stopped_abort_keeps(shape),
            ))
        }
        Ending::Abort => steps.extend(aborted(shape, (shape.at)(), point, false)),
        Ending::AbortInTarget => steps.extend(aborted(
            shape,
            shape.target.expect("only a landing aborts in its target")(),
            point,
            true,
        )),
        Ending::ContinueAfterDoctorElsewhere => match &shape.stop {
            Some(stop) => {
                steps.push(run_of(shape, (stop.exit)(), shape.resume));
                steps.extend((stop.fix)());
                steps.push(finishing(shape));
                steps.extend(kept_by_a_reset(shape));
                steps.extend(left_clone_cleared(shape));
                steps.extend(ends_clean(shape, retires_its_seat(shape)));
            }
            None => steps.extend(continued(shape, phase, point)),
        },
        Ending::AbortAfterDoctorElsewhere => {
            let kept = match shape.stop {
                Some(_) => stopped_abort_keeps(shape),
                None => abort_keeps(shape),
            };
            steps.extend(aborted_keeping(shape, (shape.at)(), point, false, kept));
        }
    }
    steps
}

fn named(shape: &Shape, phase: Phase, point: &str, ending: Ending) -> String {
    let phase = match phase {
        Phase::Start => "",
        Phase::Resumed => " resumed",
        Phase::DuringAbort => " during abort",
        Phase::Recovered => " recovering",
    };
    if point == STOPPED {
        return format!("{} stopped, {}", shape.id, ending.word());
    }
    format!("{} killed at {point}{phase}, {}", shape.id, ending.word())
}

fn scenario_of(shape: &Shape, name: &'static str, steps: Vec<Step>) -> Scenario {
    Scenario {
        name,
        seed: (shape.seed)(),
        steps,
    }
}

fn leaked(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn failures(report: &scenario_runner::Report) -> String {
    let mut out = String::new();
    for (label, why) in &report.unmet {
        out.push_str(&format!("  unmet at `{label}`: {why}\n"));
    }
    for (label, violation) in &report.violations {
        out.push_str(&format!("  invariant at `{label}`: {violation:?}\n"));
    }
    out
}

/// Runs one cell and returns what went wrong, if anything.
fn line_diff(unkilled: &str, continued: &str) -> String {
    let mut out = String::new();
    let mut remaining: Vec<&str> = continued.lines().collect();
    for line in unkilled.lines() {
        match remaining.iter().position(|l| *l == line) {
            Some(at) => {
                remaining.remove(at);
            }
            None => out.push_str(&format!("  only unkilled: {line}\n")),
        }
    }
    for line in remaining {
        out.push_str(&format!("  only continued: {line}\n"));
    }
    out
}

/// What an unkilled run of the shape ends in.
fn reference_end(shape: &Shape) -> String {
    reference_end_with(shape, false)
}

/// [`reference_end`] of [`unkilled_with`].
fn reference_end_with(shape: &Shape, with_bystander: bool) -> String {
    let clean = Sandbox::new((shape.seed)());
    let report = scenario_runner::run_in(
        &clean,
        scenario_of(shape, "unkilled", unkilled_with(shape, with_bystander)),
    );
    let failed = failures(&report);
    assert!(
        failed.is_empty(),
        "the unkilled run of {} failed:\n{failed}",
        shape.id
    );
    scenario_runner::end_state(&clean)
}

fn run_cell(
    shape: &Shape,
    phase: Phase,
    point: &'static str,
    ending: Ending,
    reference: &std::sync::OnceLock<String>,
    fixtures: &Fixtures,
) -> Option<String> {
    let name = named(shape, phase, point, ending);
    let steps = steps_of(shape, phase, point, ending);
    if let Some(fixture) = fixtures.of(shape, &steps) {
        return match fixture {
            Ok(root) => in_its_namespace(shape, &name, ending, root, reference, fixtures.binary()),
            Err(why) => Some(format!("{name}:\n{why}")),
        };
    }
    let sandbox = Sandbox::new((shape.seed)());
    let report = scenario_runner::run_in(&sandbox, scenario_of(shape, leaked(name.clone()), steps));
    judged(shape, point, ending, &name, &sandbox, &report, || {
        reference.get_or_init(|| reference_end(shape)).clone()
    })
}

/// What went wrong in a cell's run in `sandbox`, if anything: an unmet
/// claim or a broken invariant, or a continue that ends other than an
/// unkilled run does.
fn judged(
    shape: &Shape,
    point: &str,
    ending: Ending,
    name: &str,
    sandbox: &Sandbox,
    report: &scenario_runner::Report,
    reference: impl FnOnce() -> String,
) -> Option<String> {
    let mut why = failures(report);
    if matches!(
        ending,
        Ending::Continue | Ending::ContinueAfterDoctorElsewhere | Ending::Rerun
    ) && why.is_empty()
    {
        let continued = scenario_runner::end_state(sandbox);
        let reference = if ending == Ending::ContinueAfterDoctorElsewhere {
            reference_end_with(shape, true)
        } else {
            reference()
        };
        let differs = line_diff(&reference, &continued);
        let left = left_by_the_kill(shape, point);
        if differs != left {
            why = format!(
                "the end state differs from an unkilled run's:\n{differs}expected only:\n{left}"
            );
        }
    }
    (!why.is_empty()).then(|| format!("{name}:\n{why}"))
}

/// Each shape's setup, built once and kept, where a cell can run in a mount
/// namespace of its own with a copy of it bound at the path it was built
/// at: the paths the fixture spells stay true, and cells sharing a shape
/// stay apart. Where no namespace can be made, or
/// `RWV_KILL_MATRIX_FIXTURES=per-cell` asks, each cell builds its own.
struct Fixtures {
    shared: bool,
    built: Vec<std::sync::OnceLock<Result<PathBuf, String>>>,
    binary: Option<(tempfile::TempDir, PathBuf)>,
}

impl Fixtures {
    fn new() -> Fixtures {
        let shared = std::env::var("RWV_KILL_MATRIX_FIXTURES").as_deref() != Ok("per-cell")
            && namespaces_bind();
        Fixtures {
            shared,
            built: SHAPES.iter().map(|_| std::sync::OnceLock::new()).collect(),
            binary: shared.then(this_test_binary),
        }
    }

    /// The binary each cell's process runs: this one, linked or copied
    /// aside so a rebuild replacing the file meanwhile leaves it whole.
    fn binary(&self) -> &Path {
        &self
            .binary
            .as_ref()
            .expect("a shared fixture's run keeps its binary")
            .1
    }

    /// The shape's built setup, where its cell's steps begin with exactly
    /// that setup and cells share it.
    fn of(&self, shape: &Shape, steps: &[Step]) -> Option<&Result<PathBuf, String>> {
        if !self.shared {
            return None;
        }
        let setup = (shape.setup)();
        let begins = steps.len() > setup.len()
            && steps
                .iter()
                .zip(&setup)
                .all(|(step, set)| step.label == set.label);
        if !begins {
            return None;
        }
        let at = SHAPES.iter().position(|listed| listed.id == shape.id)?;
        Some(self.built[at].get_or_init(|| {
            let sandbox = Sandbox::new((shape.seed)());
            let report = scenario_runner::run_in(&sandbox, scenario_of(shape, "setup", setup));
            let failed = failures(&report);
            match failed.is_empty() {
                true => Ok(sandbox.keep()),
                false => Err(format!("the shape's setup failed:\n{failed}")),
            }
        }))
    }
}

impl Drop for Fixtures {
    fn drop(&mut self) {
        for built in &self.built {
            if let Some(Ok(root)) = built.get() {
                let _ = std::fs::remove_dir_all(root);
            }
        }
    }
}

/// Whether this host makes an unprivileged user and mount namespace whose
/// process can bind one directory over another.
fn namespaces_bind() -> bool {
    let probe = common::tempdir().expect("a probe root");
    let (from, onto) = (probe.path().join("from"), probe.path().join("onto"));
    std::fs::create_dir(&from).unwrap();
    std::fs::create_dir(&onto).unwrap();
    std::fs::write(from.join("bound"), "").unwrap();
    crate::common::cleared_env::command(namespace_tool())
        .args(["--map-current-user", "--mount", "--keep-caps", "sh", "-c"])
        .arg(r#"mount --bind "$1" "$2" && test -e "$2/bound""#)
        .arg("sh")
        .args([&from, &onto])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// The command that makes a cell's namespace; `RWV_KILL_MATRIX_UNSHARE`
/// names another, as a host without one is spelled in a test.
fn namespace_tool() -> std::ffi::OsString {
    std::env::var_os("RWV_KILL_MATRIX_UNSHARE").unwrap_or_else(|| "unshare".into())
}

/// The switches a run of this binary reads from its own environment, which a
/// process it starts again for a cell takes from this one's.
const SWITCHES: [&str; 3] = [
    "RWV_KILL_MATRIX",
    "RWV_KILL_MATRIX_FIXTURES",
    "RWV_KILL_MATRIX_UNSHARE",
];

/// `cmd` from the cleared environment, carrying this process's [`SWITCHES`].
fn carrying_switches(mut cmd: std::process::Command) -> std::process::Command {
    for name in SWITCHES {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    cmd
}

const CELL: &str = "RWV_KILL_MATRIX_CELL";
const CELL_ROOT: &str = "RWV_KILL_MATRIX_CELL_ROOT";
const CELL_REFERENCE: &str = "RWV_KILL_MATRIX_CELL_REFERENCE";
const CELL_VERDICT: &str = "RWV_KILL_MATRIX_CELL_VERDICT";

/// Run the cell `name` in a process of its own, in a mount namespace where a
/// copy of the shape's built setup stands at `root`, and read its verdict.
fn in_its_namespace(
    shape: &Shape,
    name: &str,
    ending: Ending,
    root: &Path,
    reference: &std::sync::OnceLock<String>,
    binary: &Path,
) -> Option<String> {
    let scratch = tempfile::TempDir::new_in(root.parent().expect("a fixture has a parent"))
        .expect("a cell's scratch");
    let copy = scratch.path().join("copy");
    let copied = crate::common::cleared_env::command("cp")
        .args(["-a", "--reflink=auto"])
        .arg(root)
        .arg(&copy)
        .status()
        .expect("cp runs");
    assert!(copied.success(), "{name}: the fixture copy failed");
    let reference_file = scratch.path().join("reference");
    if matches!(ending, Ending::Continue | Ending::Rerun) {
        std::fs::write(
            &reference_file,
            reference.get_or_init(|| reference_end(shape)),
        )
        .unwrap();
    }
    let verdict = scratch.path().join("verdict");
    let out = carrying_switches(crate::common::cleared_env::command(namespace_tool()))
        .args(["--map-current-user", "--mount", "--keep-caps", "sh", "-c"])
        .arg(
            r#"mount --bind "$1" "$2" && shift 2 && exec setpriv --inh-caps=-all --ambient-caps=-all "$@""#,
        )
        .arg("sh")
        .arg(&copy)
        .arg(root)
        .arg(binary)
        .args(["kill_matrix_test::every_cell_of_every_shape", "--exact", "--test-threads=1", "--nocapture"])
        .env(CELL, name)
        .env(CELL_ROOT, root)
        .env(CELL_REFERENCE, &reference_file)
        .env(CELL_VERDICT, &verdict)
        .output()
        .expect("unshare runs");
    match std::fs::read_to_string(&verdict) {
        Ok(text) if text.is_empty() => None,
        Ok(text) => Some(text),
        Err(_) => Some(format!(
            "{name}: its process left no verdict:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )),
    }
}

/// This test binary linked, or copied, into a directory of its own.
fn this_test_binary() -> (tempfile::TempDir, PathBuf) {
    let current = std::env::current_exe().expect("the test binary");
    let aside = common::tempdir().expect("a place for the binary");
    let kept = aside.path().join("kill_matrix");
    if std::fs::hard_link(&current, &kept).is_err() {
        std::fs::copy(&current, &kept).expect("the test binary is copied aside");
    }
    (aside, kept)
}

/// The cell this process was started for, run against the shape's built
/// setup bound at its path: its steps after that setup, then the verdict.
fn run_this_cell(name: &str) {
    let (shape, point, phase, ending) = SHAPES
        .iter()
        .flat_map(|shape| {
            cell_runs(shape)
                .into_iter()
                .map(move |(point, phase, ending)| (shape, point, phase, ending))
        })
        .find(|(shape, point, phase, ending)| named(shape, *phase, point, *ending) == name)
        .expect("the cell is one of the matrix's");
    let root = PathBuf::from(std::env::var_os(CELL_ROOT).expect("the cell's root"));
    let steps = steps_of(shape, phase, point, ending);
    let rest: Vec<Step> = steps.into_iter().skip((shape.setup)().len()).collect();
    let sandbox = Sandbox::attach(root);
    let report = scenario_runner::check_in(&sandbox, leaked(name.to_owned()), rest);
    assert!(!report.ran.is_empty(), "{name}: no step ran past the setup");
    let reference = || {
        std::fs::read_to_string(std::env::var_os(CELL_REFERENCE).expect("a reference file"))
            .expect("the unkilled run's end state")
    };
    let verdict = judged(shape, point, ending, name, &sandbox, &report, reference);
    let _ = sandbox.keep();
    std::fs::write(
        std::env::var_os(CELL_VERDICT).expect("the verdict's file"),
        verdict.unwrap_or_default(),
    )
    .unwrap();
}

/// The declared points the shape's verb passes in `phase`, read from the
/// trace of one run of it.
#[cfg(not(feature = "jj-engine"))]
fn traced(shape: &Shape, phase: Phase) -> std::collections::BTreeSet<String> {
    let at = (shape.at)();
    let mut steps = (shape.setup)();
    steps.extend(holding(shape));
    let run = |args: &'static [&'static str]| Step::rwv(&at, args).expect(Exit::Undecided);
    let mut contended = shape.contender;
    match phase {
        Phase::Start if contended.is_some() => {
            steps.push(Step::trace_points(true));
            steps.push(Step::rwv_paused(
                &at,
                shape.start,
                "landing-claim-held",
                "waiting",
            ));
            steps.extend(contender_ends(shape));
            steps.push(Step::release("waiting").expect(Exit::Undecided));
            contended = None;
        }
        Phase::Start => {
            steps.push(Step::trace_points(true));
            steps.push(run(shape.start));
        }
        Phase::DuringAbort => {
            steps.extend(held_for_abort(shape));
            steps.push(Step::trace_points(true));
            steps.push(run(&["abort"]));
        }
        Phase::Recovered => {
            let Some(first) = shape.interrupted_at else {
                return Default::default();
            };
            steps.push(settled(
                shape,
                Step::rwv_paused(&at, shape.start, first, "held"),
            ));
            steps.push(Step::kill("held"));
            steps.push(Step::trace_points(true));
            steps.push(run(shape.resume));
        }
        Phase::Resumed => {
            let Some(stop) = &shape.stop else {
                return Default::default();
            };
            steps.push(run(shape.start));
            steps.extend((stop.fix)());
            steps.push(Step::trace_points(true));
            steps.push(run(shape.resume));
        }
    }
    steps.push(Step::trace_points(false));
    if contended.is_some() {
        steps.extend(contender_ends(shape));
    }
    let sandbox = Sandbox::new((shape.seed)());
    scenario_runner::run_in(&sandbox, scenario_of(shape, "trace", steps));
    let passed = std::fs::read_to_string(sandbox.point_trace()).unwrap_or_default();
    let declared = common::src_scan::pause_points();
    passed
        .lines()
        .filter(|point| declared.contains(*point))
        .filter(|point| passed_by_abort(point) == (phase == DuringAbort))
        .map(str::to_owned)
        .collect()
}

/// How many jobs [`in_parallel`] runs at once: as many as libtest runs tests,
/// which the gate sets for every stage that runs the suite.
fn width() -> usize {
    std::env::var("RUST_TEST_THREADS")
        .ok()
        .and_then(|threads| threads.parse().ok())
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, usize::from))
}

/// Runs `jobs` on [`width`] threads, each taking the next job in order as it
/// finishes one, and returns their results in the order given.
fn in_parallel<T: Send>(jobs: Vec<Box<dyn FnOnce() -> T + Send + '_>>) -> Vec<T> {
    let queue = std::sync::Mutex::new(jobs.into_iter().enumerate().collect::<VecDeque<_>>());
    let done = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..width() {
            scope.spawn(|| loop {
                let next = queue.lock().unwrap().pop_front();
                let Some((at, job)) = next else { break };
                let out = job();
                done.lock().unwrap().push((at, out));
            });
        }
    });
    let mut done = done.into_inner().unwrap();
    done.sort_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, out)| out).collect()
}

/// A point and the cells that reach it.
pub(super) struct Row {
    pub point: &'static str,
    pub cells: &'static [(&'static str, Phase)],
    /// Why every shape not in `cells` does not pass this point.
    pub elsewhere: &'static str,
    /// Shapes outside `cells` that also pass the point, where what sets the
    /// shape apart is not yet live: the row's cells cover them. A point passed
    /// before the shape's own state exists (a record being written, a scratch
    /// taken, a claim not yet waited on) is the case; a point after the
    /// shape's drift, stop or abort plan has taken effect gets a cell.
    #[cfg_attr(
        feature = "jj-engine",
        expect(
            dead_code,
            reason = "the one test that reads it is of the git engine alone"
        )
    )]
    pub same_as: &'static [&'static str],
    /// The point is passed only when two processes, or two threads of one,
    /// meet at the same instant, or a sweep lands in the middle of a write:
    /// a run may or may not pass it, so passing it is no failure.
    pub timing_dependent: bool,
}

use Phase::{DuringAbort, Recovered, Resumed, Start};

pub(super) const POINTS: &[Row] = &[
    Row {
        point: "abort-adopt-copied",
        cells: &[("adopt_copying", DuringAbort)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only the abort of an adoption copies a clone back, and only where a rename cannot move it.",
    },
    Row {
        point: "adopt-copied",
        cells: &[("adopt_copying", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only adopt copies a clone, and only where a rename cannot move it.",
    },
    Row {
        point: "adopt-member-moved",
        cells: &[("adopt", Start), ("adopt_copying", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only adopt moves a project between weaves.",
    },
    Row {
        point: "adopt-project-moved",
        cells: &[("adopt", Start), ("adopt_copying", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only adopt moves a project between weaves.",
    },
    Row {
        point: "adopt-relinked",
        cells: &[("adopt", Start), ("adopt_copying", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only adopt moves a project between weaves.",
    },
    Row {
        point: "adopt-repointed",
        cells: &[("adopt", Start), ("adopt_copying", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only adopt moves a project between weaves.",
    },
    Row {
        point: "adopt-source-left",
        cells: &[("adopt", Start)],
        same_as: &["adopt_copying"],
        timing_dependent: false,
        elsewhere: "only adopt moves a project between weaves.",
    },
    Row {
        point: "advance-marked",
        cells: &[("land_linear_leaving_a_child", Start), ("sync_left_child_following", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("pull_merge_upstream", Start), ("pull_reset_to_upstream", Start), ("sync_linear_following", Start), ("sync_resetting_a_member", Start), ("sync_resetting_the_project", Start), ("update_remote_merge_and_reset_to_upstream", Start), ("update_remote_reset_to_upstream", Start), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "a checkout's branch moved with its files, by a landing's target fast-forward, a pull that takes its upstream in, a sync that follows its target, or an update that resets a branch to its upstream keeping its tip; no other shape advances a checkout.",
    },
    Row {
        point: "advance-moved",
        cells: &[("land_linear_leaving_a_child", Start), ("sync_left_child_following", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("pull_merge_upstream", Start), ("pull_reset_to_upstream", Start), ("sync_linear_following", Start), ("sync_resetting_a_member", Start), ("sync_resetting_the_project", Start), ("update_remote_merge_and_reset_to_upstream", Start), ("update_remote_reset_to_upstream", Start), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "as advance-marked.",
    },
    Row {
        point: "bringup-marked",
        cells: &[("land_linear_in_place_drifted", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only a landing that finds a checkout drifted brings it up to its branch's tip; no other shape leaves one behind.",
    },
    Row {
        point: "bringup-files",
        cells: &[("land_linear_in_place_drifted", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as bringup-marked.",
    },
    Row {
        point: "bringup-index",
        cells: &[("land_linear_in_place_drifted", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as bringup-marked.",
    },
    Row {
        point: "bringup-recorded",
        cells: &[("land_linear_in_place_drifted", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as bringup-marked.",
    },
    Row {
        point: "commit-marked",
        cells: &[("sync_taken_landed", Start), ("member_remove_deleting", Start), ("land_linear", Start), ("land_linear_as_refs", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_retiring", Start), ("sync_linear", Start), ("land_following_a_declared_branch", Start), ("sync_resetting_the_project", Start), ("doctor_migrate", Start), ("land_adding_a_member", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "the relock commit of a landing composed onto its target as a replay, and of a sync's replay; a merge history commits the merge itself, and the other shapes make no commit of their own.",
    },
    Row {
        point: "commit-made",
        cells: &[("sync_taken_landed", Start), ("member_remove_deleting", Start), ("land_linear", Start), ("land_linear_as_refs", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_retiring", Start), ("sync_linear", Start), ("land_following_a_declared_branch", Start), ("sync_resetting_the_project", Start), ("doctor_migrate", Start), ("land_adding_a_member", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "as commit-marked.",
    },
    Row {
        point: "detach-marked",
        cells: &[("cherry_pick", Start), ("land_linear_carrying", Start), ("sync_linear_carrying", Start), ("update_remote_reset_to_upstream_as_refs", Start), ("update_remote_merge_upstream_as_refs", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "a cherry-pick stands a member checkout on a commit off its branch, a carry detaches the checkout it replays in, and an update moves a detached checkout along with the ref it followed; the other shapes move checkouts along branches.",
    },
    Row {
        point: "detach-moved",
        cells: &[("cherry_pick", Start), ("land_linear_carrying", Start), ("sync_linear_carrying", Start), ("update_remote_reset_to_upstream_as_refs", Start), ("update_remote_merge_upstream_as_refs", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as detach-marked.",
    },
    Row {
        point: "switch-marked",
        cells: &[("land_linear_carrying", Start), ("pull_merge_upstream_adding", Start), ("switch_to_stable", Start), ("sync_linear_carrying", Start), ("land_following_a_declared_branch", Start), ("update_from_an_unborn_branch", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "reached by a checkout moved onto another branch: `rwv switch` and `rwv branch create` do it without recording an operation, which switch_to_stable reruns, a carry puts the checkout it replayed in back on its branch, and a member a pull adds is born by a clone with no branch brought onto its own.",
    },
    Row {
        point: "switch-moved",
        cells: &[("land_linear_carrying", Start), ("pull_merge_upstream_adding", Start), ("switch_to_stable", Start), ("sync_linear_carrying", Start), ("land_following_a_declared_branch", Start), ("update_from_an_unborn_branch", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as switch-marked.",
    },
    Row {
        point: "setaside-backup",
        cells: &[("doctor_set_aside_edited_drift", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only `rwv doctor --fix --set-aside-edited-drift` sets edits aside, and it records no operation: doctor_set_aside_edited_drift reruns the verb.",
    },
    Row {
        point: "setaside-marked",
        cells: &[("doctor_set_aside_edited_drift", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as setaside-backup.",
    },
    Row {
        point: "setaside-taken-out",
        cells: &[("doctor_set_aside_edited_drift", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as setaside-backup.",
    },
    Row {
        point: "setaside-moved",
        cells: &[("doctor_set_aside_edited_drift", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as setaside-backup.",
    },
    Row {
        point: "setaside-recorded",
        cells: &[("doctor_set_aside_edited_drift", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as setaside-backup.",
    },
    Row {
        point: "take-files-held",
        cells: &[("doctor_take_files_as_edits", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only `rwv doctor --fix --take-files-as-edits` records a checkout's files as standing on its tip, and it records no operation: doctor_take_files_as_edits reruns the verb.",
    },
    Row {
        point: "recover-marked",
        cells: &[("land_linear_in_place_drifted", Recovered)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "reached only by the run that finishes what a kill left interrupted in a keyless write: land_linear_in_place_drifted killed at bringup-files and continued.",
    },
    Row {
        point: "integrate-marked",
        cells: &[("sync_taken_landed", Start), ("sync_linear_dropping", Start), ("land_linear_leaving_a_child", Start), ("sync_left_child_carrying", Start), ("cherry_pick", Start), ("land_linear", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Start), ("land_linear_own_stop", Start), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Start), ("pull_merge_upstream", Start), ("pull_merge_upstream_adding", Start), ("sync_linear", Start), ("sync_linear_carrying", Start), ("sync_linear_carrying_its_own", Start), ("sync_linear_clearing", Start), ("sync_linear_manifest_stop", Start), ("sync_linear_own_stop", Resumed), ("sync_linear_own_stop", Start), ("sync_merge", Start), ("sync_merge_adding", Start), ("sync_merge_carrying", Start), ("sync_merge_own_stop", Resumed), ("sync_merge_own_stop", Start), ("sync_resetting_a_member", Start), ("sync_resetting_the_project", Start), ("update_remote_merge_and_reset_to_upstream", Start), ("update_remote_merge_upstream", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "every verb that takes work in, replays a carry or copies a pick does it through the seam's integrate; each shape that reaches it has a cell.",
    },
    Row {
        point: "integrate-ran",
        cells: &[("sync_taken_landed", Start), ("sync_linear_dropping", Start), ("land_linear_leaving_a_child", Start), ("sync_left_child_carrying", Start), ("cherry_pick", Start), ("land_linear", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Start), ("land_linear_own_stop", Start), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Start), ("pull_merge_upstream", Start), ("pull_merge_upstream_adding", Start), ("sync_linear", Start), ("sync_linear_carrying", Start), ("sync_linear_carrying_its_own", Start), ("sync_linear_clearing", Start), ("sync_linear_manifest_stop", Start), ("sync_linear_own_stop", Resumed), ("sync_linear_own_stop", Start), ("sync_merge", Start), ("sync_merge_adding", Start), ("sync_merge_carrying", Start), ("sync_merge_own_stop", Resumed), ("sync_merge_own_stop", Start), ("sync_resetting_a_member", Start), ("sync_resetting_the_project", Start), ("update_remote_merge_and_reset_to_upstream", Start), ("update_remote_merge_upstream", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "as integrate-marked.",
    },
    Row {
        point: "integrate-recorded",
        cells: &[("sync_taken_landed", Start), ("sync_linear_dropping", Start), ("land_linear_leaving_a_child", Start), ("sync_left_child_carrying", Start), ("cherry_pick", Start), ("land_linear", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Start), ("land_linear_own_stop", Resumed), ("land_linear_own_stop", Start), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("land_merge_own_stop", Start), ("pull_merge_upstream", Start), ("pull_merge_upstream_adding", Start), ("sync_linear", Start), ("sync_linear_carrying", Start), ("sync_linear_carrying_its_own", Start), ("sync_linear_clearing", Start), ("sync_linear_manifest_stop", Start), ("sync_linear_own_stop", Resumed), ("sync_linear_own_stop", Start), ("sync_merge", Start), ("sync_merge_adding", Start), ("sync_merge_carrying", Start), ("sync_merge_own_stop", Resumed), ("sync_merge_own_stop", Start), ("sync_resetting_a_member", Start), ("sync_resetting_the_project", Start), ("update_remote_merge_and_reset_to_upstream", Start), ("update_remote_merge_upstream", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "as integrate-marked.",
    },
    Row {
        point: "resume-marked",
        cells: &[("cherry_pick", Start), ("land_linear_own_stop", Resumed), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("pull_merge_upstream", Start), ("pull_merge_upstream_adding", Start), ("sync_linear_own_stop", Resumed), ("sync_merge", Start), ("sync_merge_adding", Start), ("sync_merge_carrying", Start), ("sync_merge_own_stop", Resumed)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "a continue drives a stop its own step left through the seam's resume; each shape that stops and continues has a cell.",
    },
    Row {
        point: "resume-ran",
        cells: &[("cherry_pick", Start), ("land_linear_own_stop", Resumed), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("pull_merge_upstream", Start), ("pull_merge_upstream_adding", Start), ("sync_linear_own_stop", Resumed), ("sync_merge", Start), ("sync_merge_adding", Start), ("sync_merge_carrying", Start), ("sync_merge_own_stop", Resumed)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as resume-marked.",
    },
    Row {
        point: "restore-backup",
        cells: &[("sync_taken_landed", DuringAbort), ("land_linear_clearing", DuringAbort), ("sync_linear_carrying_its_own", DuringAbort), ("land_adding_a_member", DuringAbort), ("land_putting_a_pin_back", DuringAbort)],
        same_as: &["land_taken_own", "land_for_one_run"],
        timing_dependent: false,
        elsewhere: "only `rwv abort` restores through the seam's restore, so no verb's own run passes it; the abort's passes are the DuringAbort cells of the row of the same point further down. src/git/integrate.rs's tests recover a restore killed after its marker, inside its switch back and before it.",
    },
    Row {
        point: "restore-marked",
        cells: &[("sync_taken_landed", DuringAbort), ("land_linear_clearing", DuringAbort), ("sync_linear_carrying_its_own", DuringAbort), ("land_adding_a_member", DuringAbort), ("land_putting_a_pin_back", DuringAbort)],
        same_as: &["land_taken_own", "land_for_one_run"],
        timing_dependent: false,
        elsewhere: "as restore-backup.",
    },
    Row {
        point: "restore-files",
        cells: &[("sync_taken_landed", DuringAbort), ("land_linear_clearing", DuringAbort), ("sync_linear_carrying_its_own", DuringAbort), ("land_adding_a_member", DuringAbort), ("land_putting_a_pin_back", DuringAbort)],
        same_as: &["land_taken_own", "land_for_one_run"],
        timing_dependent: false,
        elsewhere: "as restore-backup.",
    },
    Row {
        point: "restore-head",
        cells: &[("sync_taken_landed", DuringAbort), ("land_linear_clearing", DuringAbort), ("sync_linear_carrying_its_own", DuringAbort), ("land_adding_a_member", DuringAbort), ("land_putting_a_pin_back", DuringAbort)],
        same_as: &["land_taken_own", "land_for_one_run"],
        timing_dependent: false,
        elsewhere: "as restore-backup.",
    },
    Row {
        point: "rewritten-marked",
        cells: &[("sync_taken_landed", Start), ("sync_linear_dropping", Start), ("land_linear_leaving_a_child", Start), ("sync_left_child_carrying", Start), ("sync_linear_carrying_its_own", Start), ("land_linear_carrying", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("sync_linear_carrying", Start), ("sync_linear_manifest_stop", Resumed), ("sync_linear_own_stop", Resumed)],
        same_as: &["land_taken_own", "land_for_one_run"],
        timing_dependent: false,
        elsewhere: "a re-map of a replayed project brings its branch to the rewrite its record names; each shape that re-maps has a cell.",
    },
    Row {
        point: "rewritten-moved",
        cells: &[("sync_taken_landed", Start), ("sync_linear_dropping", Start), ("land_linear_leaving_a_child", Start), ("sync_left_child_carrying", Start), ("sync_linear_carrying_its_own", Start), ("land_linear_carrying", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("sync_linear_carrying", Start), ("sync_linear_manifest_stop", Resumed), ("sync_linear_own_stop", Resumed)],
        same_as: &["land_taken_own", "land_for_one_run"],
        timing_dependent: false,
        elsewhere: "as rewritten-marked.",
    },
    Row {
        point: "abort-begun",
        cells: &[("sync_taken_landed", DuringAbort), ("sync_linear_dropping", DuringAbort), ("land_linear_leaving_a_child", DuringAbort), ("sync_left_child_following", DuringAbort), ("sync_left_child_carrying", DuringAbort), ("cherry_pick", DuringAbort), ("land_following_a_declared_branch", DuringAbort), ("land_linear", DuringAbort), ("land_linear_as_refs", DuringAbort), ("land_linear_carrying", DuringAbort), ("land_linear_clearing", DuringAbort), ("land_linear_in_place", DuringAbort), ("land_linear_in_place_drifted", DuringAbort), ("land_linear_manifest_stop", DuringAbort), ("land_linear_own_stop", DuringAbort), ("land_linear_retiring", DuringAbort), ("land_merge", DuringAbort), ("land_merge_carrying", DuringAbort), ("land_merge_own_stop", DuringAbort), ("pull_merge_upstream", DuringAbort), ("pull_merge_upstream_adding", DuringAbort), ("pull_reset_to_upstream", DuringAbort), ("sync_linear", DuringAbort), ("sync_linear_carrying", DuringAbort), ("sync_linear_carrying_its_own", DuringAbort), ("sync_linear_clearing", DuringAbort), ("sync_linear_following", DuringAbort), ("sync_linear_manifest_stop", DuringAbort), ("sync_linear_own_stop", DuringAbort), ("sync_merge", DuringAbort), ("sync_merge_adding", DuringAbort), ("sync_merge_carrying", DuringAbort), ("sync_merge_own_stop", DuringAbort), ("sync_resetting_a_member", DuringAbort), ("sync_resetting_the_project", DuringAbort), ("update_remote_merge_and_reset_to_upstream", DuringAbort), ("update_remote_merge_upstream", DuringAbort), ("update_remote_merge_upstream_as_refs", DuringAbort), ("update_remote_reset_to_upstream", DuringAbort), ("update_remote_reset_to_upstream_as_refs", DuringAbort), ("land_linear_waiting", DuringAbort), ("land_adding_a_member", DuringAbort), ("land_putting_a_pin_back", DuringAbort)],
        same_as: &["land_taken_own", "land_for_one_run"],
        timing_dependent: false,
        elsewhere: "every verb that records an operation reaches it through `rwv abort`, and every shape that records one has a cell.",
    },
    Row {
        point: "abort-executed",
        cells: &[("sync_taken_landed", DuringAbort), ("sync_linear_dropping", DuringAbort), ("land_linear_leaving_a_child", DuringAbort), ("sync_left_child_following", DuringAbort), ("sync_left_child_carrying", DuringAbort), ("cherry_pick", DuringAbort), ("land_following_a_declared_branch", DuringAbort), ("land_linear", DuringAbort), ("land_linear_as_refs", DuringAbort), ("land_linear_carrying", DuringAbort), ("land_linear_clearing", DuringAbort), ("land_linear_in_place", DuringAbort), ("land_linear_in_place_drifted", DuringAbort), ("land_linear_manifest_stop", DuringAbort), ("land_linear_own_stop", DuringAbort), ("land_linear_retiring", DuringAbort), ("land_merge", DuringAbort), ("land_merge_carrying", DuringAbort), ("land_merge_own_stop", DuringAbort), ("pull_merge_upstream", DuringAbort), ("pull_merge_upstream_adding", DuringAbort), ("pull_reset_to_upstream", DuringAbort), ("sync_linear", DuringAbort), ("sync_linear_carrying", DuringAbort), ("sync_linear_carrying_its_own", DuringAbort), ("sync_linear_clearing", DuringAbort), ("sync_linear_following", DuringAbort), ("sync_linear_manifest_stop", DuringAbort), ("sync_linear_own_stop", DuringAbort), ("sync_merge", DuringAbort), ("sync_merge_adding", DuringAbort), ("sync_merge_carrying", DuringAbort), ("sync_merge_own_stop", DuringAbort), ("sync_resetting_a_member", DuringAbort), ("sync_resetting_the_project", DuringAbort), ("update_remote_merge_and_reset_to_upstream", DuringAbort), ("update_remote_merge_upstream", DuringAbort), ("update_remote_merge_upstream_as_refs", DuringAbort), ("update_remote_reset_to_upstream", DuringAbort), ("update_remote_reset_to_upstream_as_refs", DuringAbort), ("land_linear_waiting", DuringAbort), ("land_adding_a_member", DuringAbort), ("land_putting_a_pin_back", DuringAbort)],
        same_as: &["land_taken_own", "land_for_one_run"],
        timing_dependent: false,
        elsewhere: "same as abort-begun.",
    },
    Row {
        point: "abort-retaken",
        cells: &[("sync_taken_landed", DuringAbort), ("sync_linear_dropping", DuringAbort), ("land_linear_leaving_a_child", DuringAbort), ("sync_left_child_following", DuringAbort), ("sync_left_child_carrying", DuringAbort), ("cherry_pick", DuringAbort), ("land_following_a_declared_branch", DuringAbort), ("land_linear", DuringAbort), ("land_linear_as_refs", DuringAbort), ("land_linear_carrying", DuringAbort), ("land_linear_clearing", DuringAbort), ("land_linear_in_place", DuringAbort), ("land_linear_in_place_drifted", DuringAbort), ("land_linear_manifest_stop", DuringAbort), ("land_linear_own_stop", DuringAbort), ("land_linear_retiring", DuringAbort), ("land_merge", DuringAbort), ("land_merge_carrying", DuringAbort), ("land_merge_own_stop", DuringAbort), ("pull_merge_upstream", DuringAbort), ("pull_merge_upstream_adding", DuringAbort), ("pull_reset_to_upstream", DuringAbort), ("sync_linear", DuringAbort), ("sync_linear_carrying", DuringAbort), ("sync_linear_carrying_its_own", DuringAbort), ("sync_linear_clearing", DuringAbort), ("sync_linear_following", DuringAbort), ("sync_linear_manifest_stop", DuringAbort), ("sync_linear_own_stop", DuringAbort), ("sync_merge", DuringAbort), ("sync_merge_adding", DuringAbort), ("sync_merge_carrying", DuringAbort), ("sync_merge_own_stop", DuringAbort), ("sync_resetting_a_member", DuringAbort), ("sync_resetting_the_project", DuringAbort), ("update_remote_merge_and_reset_to_upstream", DuringAbort), ("update_remote_merge_upstream", DuringAbort), ("update_remote_merge_upstream_as_refs", DuringAbort), ("update_remote_reset_to_upstream", DuringAbort), ("update_remote_reset_to_upstream_as_refs", DuringAbort), ("land_linear_waiting", DuringAbort), ("land_adding_a_member", DuringAbort), ("land_putting_a_pin_back", DuringAbort)],
        same_as: &["land_taken_own", "land_for_one_run"],
        timing_dependent: false,
        elsewhere: "same as abort-begun; a landing's target is retaken there and other verbs pass it as a no-op.",
    },
    Row {
        point: "advance-target",
        cells: &[("land_linear_leaving_a_child", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_as_refs", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "only a landing advances a target; sync, pull, update --remote and cherry-pick have none.",
    },
    Row {
        point: "advance-target-move",
        cells: &[("land_linear_leaving_a_child", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "only a landing moves its target's checkout; a landing as refs moves refs instead and does not pass it.",
    },
    Row {
        point: "aligning-target",
        cells: &[("land_taken_own", Start), ("land_linear_leaving_a_child", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "only a landing into a checked-out target aligns it; a landing as refs leaves checkouts alone.",
    },
    Row {
        point: "carry-composed",
        cells: &[("land_linear_carrying", Start), ("sync_linear_carrying", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only a verb carrying a dependent branch composes a carry, and only on the linear history setting; the merge-history carry composes elsewhere.",
    },
    Row {
        point: "carry-journaled",
        cells: &[("land_linear_carrying", Start), ("sync_linear_carrying", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as carry-composed.",
    },
    Row {
        point: "aligning-source",
        cells: &[("sync_taken_landed", Start), ("sync_linear_dropping", Start), ("land_linear_leaving_a_child", Start), ("sync_left_child_following", Start), ("sync_left_child_carrying", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_as_refs", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("pull_merge_upstream", Start), ("pull_merge_upstream_adding", Start), ("pull_reset_to_upstream", Start), ("sync_linear", Start), ("sync_linear_carrying", Start), ("sync_linear_carrying_its_own", Start), ("sync_linear_clearing", Start), ("sync_linear_following", Start), ("sync_linear_manifest_stop", Resumed), ("sync_linear_own_stop", Resumed), ("sync_merge", Start), ("sync_merge_adding", Start), ("sync_merge_carrying", Start), ("sync_merge_own_stop", Resumed), ("sync_resetting_a_member", Start), ("sync_resetting_the_project", Start), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "a landing that retires its seat does not align it, and a landing waiting on its claim is killed while the contender holds it; update and cherry-pick align nothing once their record is gone.",
    },
    Row {
        point: "carry-attached",
        cells: &[("doctor_merge_edited_drift", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as carry-backup.",
    },
    Row {
        point: "carry-attaching",
        cells: &[("doctor_merge_edited_drift", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as carry-backup.",
    },
    Row {
        point: "carry-backup",
        cells: &[("doctor_merge_edited_drift", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "reached only by `rwv doctor --fix --merge-edited-drift`, which records no operation: there is nothing to continue or abort. tests/sync/land_drift_test.rs kills the carry at each of its points and finishes it by running the flag again (a_carry_killed_at_each_step_is_finished_by_the_flag), and walks away from it by restoring its restore point whole (a_carry_killed_at_each_step_is_walked_away_from_by_its_backup).",
    },
    Row {
        point: "carry-index-written",
        cells: &[("doctor_merge_edited_drift", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as carry-backup.",
    },
    Row {
        point: "carry-marked",
        cells: &[("doctor_merge_edited_drift", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as carry-backup.",
    },
    Row {
        point: "carry-result-recorded",
        cells: &[("doctor_merge_edited_drift", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as carry-backup.",
    },
    Row {
        point: "carry-set-back",
        cells: &[("doctor_merge_edited_drift", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as carry-backup.",
    },
    Row {
        point: "carry-unmarked",
        cells: &[("doctor_merge_edited_drift", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as carry-backup.",
    },
    Row {
        point: "carry-writing",
        cells: &[("doctor_merge_edited_drift", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as carry-backup.",
    },
    Row {
        point: "carry-written",
        cells: &[("doctor_merge_edited_drift", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as carry-backup.",
    },
    Row {
        point: "carry-move",
        cells: &[("sync_taken_landed", Start), ("sync_linear_dropping", Start), ("land_linear_leaving_a_child", Start), ("sync_left_child_following", Start), ("sync_left_child_carrying", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_as_refs", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("sync_linear", Start), ("sync_linear_carrying", Start), ("sync_linear_carrying_its_own", Start), ("sync_linear_clearing", Start), ("sync_linear_following", Start), ("sync_linear_manifest_stop", Resumed), ("sync_linear_own_stop", Resumed), ("sync_merge", Start), ("sync_merge_adding", Start), ("sync_merge_carrying", Start), ("sync_merge_own_stop", Resumed), ("sync_resetting_a_member", Start), ("sync_resetting_the_project", Start), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "every sync and landing moves a branch through a carry journal entry; pull, update --remote and cherry-pick journal their moves another way.",
    },
    Row {
        point: "carry-moved",
        cells: &[("sync_taken_landed", Start), ("sync_linear_dropping", Start), ("land_linear_leaving_a_child", Start), ("sync_left_child_following", Start), ("sync_left_child_carrying", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_as_refs", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("sync_linear", Start), ("sync_linear_carrying", Start), ("sync_linear_carrying_its_own", Start), ("sync_linear_clearing", Start), ("sync_linear_following", Start), ("sync_linear_manifest_stop", Resumed), ("sync_linear_own_stop", Resumed), ("sync_merge", Start), ("sync_merge_adding", Start), ("sync_merge_carrying", Start), ("sync_merge_own_stop", Resumed), ("sync_resetting_a_member", Start), ("sync_resetting_the_project", Start), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "as carry-move.",
    },
    Row {
        point: "carry-recorded",
        cells: &[("land_linear_carrying", Start), ("sync_linear_carrying", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only a verb carrying a dependent branch records a carry, and only on the linear history setting.",
    },
    Row {
        point: "cherry-pick-member-copied",
        cells: &[("cherry_pick", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only cherry-pick copies member ranges.",
    },
    Row {
        point: "cherry-pick-project-committed",
        cells: &[("cherry_pick", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only cherry-pick commits a ported project commit.",
    },
    Row {
        point: "cherry-pick-project-copy",
        cells: &[("cherry_pick", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only cherry-pick copies the project's files.",
    },
    Row {
        point: "claim-held",
        cells: &[],
        same_as: &[],
        timing_dependent: true,
        elsewhere: "reached only by a process waiting on a state-file, workweave-index, owned-digest or fetch claim another holds, before any operation is recorded; nothing is left to continue or abort. A pull's parallel fetches of members sharing one store meet at that store's fetch claim in one process, so a run may pass it.",
    },
    Row {
        point: "cleared",
        cells: &[("land_linear_clearing", Start), ("sync_linear_clearing", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only a sync or landing whose checkout holds a generated file untracked that the tip it moves onto tracks byte for byte takes one out of its way.",
    },
    Row {
        point: "claimed",
        cells: &[("land_linear_leaving_a_child", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_as_refs", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_manifest_stop", "land_linear_own_stop", "land_linear_waiting", "land_merge_own_stop"],
        timing_dependent: false,
        elsewhere: "only a landing claims its target.",
    },
    Row {
        point: "composed",
        cells: &[("land_linear_leaving_a_child", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_as_refs", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "only a landing composes its source before advancing the target.",
    },
    Row {
        point: "create-added",
        cells: &[("land_linear_manifest_stop", Resumed), ("sync_linear_manifest_stop", Resumed), ("sync_merge_adding", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "a member checkout is made only by the alignment of a sync or landing whose merged manifest adds the member; outside an operation a killed create is finished by `rwv doctor --fix`, held by tests/weave/linked_checkout_kill_test.rs and the model's checkouts explorer.",
    },
    Row {
        point: "create-filled",
        cells: &[("land_linear_manifest_stop", Resumed), ("sync_linear_manifest_stop", Resumed), ("sync_merge_adding", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "a member checkout is made only by the alignment of a sync or landing whose merged manifest adds the member; outside an operation a killed create is finished by `rwv doctor --fix`, held by tests/weave/linked_checkout_kill_test.rs and the model's checkouts explorer.",
    },
    Row {
        point: "create-marked",
        cells: &[("land_linear_manifest_stop", Resumed), ("sync_linear_manifest_stop", Resumed), ("sync_merge_adding", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "a member checkout is made only by the alignment of a sync or landing whose merged manifest adds the member; outside an operation a killed create is finished by `rwv doctor --fix`, held by tests/weave/linked_checkout_kill_test.rs and the model's checkouts explorer.",
    },
    Row {
        point: "create-placing",
        cells: &[],
        same_as: &[],
        timing_dependent: true,
        elsewhere: "passed only once a file is placed, which takes a filesystem that clones or a reference member whose files may be linked, so whether a shape passes it depends on the filesystem the run stands on; tests/weave/linked_checkout_kill_test.rs kills a create there by linking, and the model's checkouts explorer holds a kill between placed paths.",
    },
    Row {
        point: "create-verified",
        cells: &[("land_linear_manifest_stop", Resumed), ("sync_linear_manifest_stop", Resumed), ("sync_merge_adding", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "a member checkout is made only by the alignment of a sync or landing whose merged manifest adds the member; outside an operation a killed create is finished by `rwv doctor --fix`, held by tests/weave/linked_checkout_kill_test.rs and the model's checkouts explorer.",
    },
    Row {
        point: "doctor-repairs-begun",
        cells: &[("doctor_merge_edited_drift", Start), ("doctor_set_aside_edited_drift", Start), ("doctor_take_files_as_edits", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "reached only by `rwv doctor --fix`, which records no operation: doctor_merge_edited_drift, doctor_set_aside_edited_drift and doctor_take_files_as_edits rerun the verb. tests/doctor/repair_target_changed_test.rs holds it there while a workweave's marker vanishes.",
    },
    Row {
        point: "doctor-savepoints-listed",
        cells: &[("doctor_merge_edited_drift", Start), ("doctor_set_aside_edited_drift", Start), ("doctor_take_files_as_edits", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "reached only by `rwv doctor`, which records no operation: doctor_merge_edited_drift reruns the verb. tests/doctor/stopped_op_savepoints_test.rs holds it there while an operation starts.",
    },
    Row {
        point: "drift-read",
        cells: &[("land_linear_in_place_drifted", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only a landing in place that finds the primary's checkout drifted refreshes it there.",
    },
    Row {
        point: "drift-write-spawn",
        cells: &[("land_linear_in_place_drifted", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as drift-read.",
    },
    Row {
        point: "durable-file-created",
        cells: &[("sync_taken_landed", Start), ("sync_linear_dropping", Start), ("land_linear_leaving_a_child", Start), ("sync_left_child_following", Start), ("sync_left_child_carrying", Start), ("workweave_delete", Start), ("member_remove_deleting", Start), ("adopt", Start), ("cherry_pick", Start), ("land_linear", Start), ("land_merge", Start), ("pull_merge_upstream", Start), ("pull_merge_upstream_adding", Start), ("pull_reset_to_upstream", Start), ("sync_linear", Start), ("sync_merge", Start), ("sync_merge_adding", Start), ("update_remote_merge_and_reset_to_upstream", Start), ("update_remote_merge_upstream", Start), ("update_remote_reset_to_upstream", Start), ("doctor_set_aside_edited_drift", Start), ("switch_to_stable", Start), ("doctor_merge_edited_drift", Start), ("land_following_a_declared_branch", Start), ("sync_resetting_a_member", Start), ("sync_resetting_the_project", Start), ("update_from_an_unborn_branch", Start), ("update_remote_merge_upstream_as_refs", Start), ("sync_linear_carrying_its_own", Start), ("doctor_migrate", Start), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "adopt_copying", "doctor_take_files_as_edits", "land_linear_as_refs", "land_linear_carrying", "land_linear_clearing", "land_linear_in_place", "land_linear_in_place_drifted", "land_linear_manifest_stop", "land_linear_own_stop", "land_linear_retiring", "land_linear_waiting", "land_merge_carrying", "land_merge_own_stop", "sync_linear_carrying", "sync_linear_clearing", "sync_linear_following", "sync_linear_manifest_stop", "sync_linear_own_stop", "sync_merge_carrying", "sync_merge_own_stop", "update_remote_reset_to_upstream_as_refs"],
        timing_dependent: false,
        elsewhere: "every verb that records an operation writes it through the durable file; one shape of each verb and history stands for the rest, which differ only in what they go on to do.",
    },
    Row {
        point: "durable-file-restage",
        cells: &[],
        same_as: &[],
        timing_dependent: true,
        elsewhere: "reached only when a sweep removes a durable file's staged temp while the publish is still writing it, which no verb run does, and no operation is involved.",
    },
    Row {
        point: "durable-file-staged",
        cells: &[("sync_taken_landed", Start), ("sync_linear_dropping", Start), ("land_linear_leaving_a_child", Start), ("sync_left_child_following", Start), ("sync_left_child_carrying", Start), ("workweave_delete", Start), ("member_remove_deleting", Start), ("adopt", Start), ("cherry_pick", Start), ("land_linear", Start), ("land_merge", Start), ("pull_merge_upstream", Start), ("pull_merge_upstream_adding", Start), ("pull_reset_to_upstream", Start), ("sync_linear", Start), ("sync_merge", Start), ("sync_merge_adding", Start), ("update_remote_merge_and_reset_to_upstream", Start), ("update_remote_merge_upstream", Start), ("update_remote_reset_to_upstream", Start), ("doctor_set_aside_edited_drift", Start), ("switch_to_stable", Start), ("doctor_merge_edited_drift", Start), ("land_following_a_declared_branch", Start), ("sync_resetting_a_member", Start), ("sync_resetting_the_project", Start), ("update_from_an_unborn_branch", Start), ("update_remote_merge_upstream_as_refs", Start), ("sync_linear_carrying_its_own", Start), ("doctor_migrate", Start), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "adopt_copying", "doctor_take_files_as_edits", "land_linear_as_refs", "land_linear_carrying", "land_linear_clearing", "land_linear_in_place", "land_linear_in_place_drifted", "land_linear_manifest_stop", "land_linear_own_stop", "land_linear_retiring", "land_linear_waiting", "land_merge_carrying", "land_merge_own_stop", "sync_linear_carrying", "sync_linear_clearing", "sync_linear_following", "sync_linear_manifest_stop", "sync_linear_own_stop", "sync_merge_carrying", "sync_merge_own_stop", "update_remote_reset_to_upstream_as_refs"],
        timing_dependent: false,
        elsewhere: "as durable-file-created.",
    },
    Row {
        point: "ending",
        cells: &[("land_taken_own", Start), ("land_linear_leaving_a_child", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_as_refs", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "only a landing has an ending that releases its target.",
    },
    Row {
        point: "fetch-under-claim",
        cells: &[("member_remove_deleting", Start), ("pull_merge_upstream", Start), ("pull_merge_upstream_adding", Start), ("pull_reset_to_upstream", Start), ("update_remote_merge_and_reset_to_upstream", Start), ("update_remote_merge_upstream", Start), ("update_remote_reset_to_upstream", Start), ("update_remote_merge_upstream_as_refs", Start)],
        same_as: &["update_remote_reset_to_upstream_as_refs"],
        timing_dependent: false,
        elsewhere: "every verb that fetches passes it; one shape of each verb and history stands for the rest.",
    },
    Row {
        point: "landed",
        cells: &[("land_taken_own", Start), ("land_linear_leaving_a_child", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_as_refs", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "only a landing records that its target moved.",
    },
    Row {
        point: "log-let-go",
        cells: &[],
        same_as: &[],
        timing_dependent: true,
        elsewhere: "passed only where the jj engine runs a landing or its abort whose changes the log holds, between giving up the target's lease and its claim; tests/vcs/jj_landings_at_once_test.rs kills there.",
    },
    Row {
        point: "log-round-ended",
        cells: &[],
        same_as: &[],
        timing_dependent: true,
        elsewhere: "passed only where the jj engine runs a verb whose changes the log holds, once the verb is done and its entry ended; tests/vcs/jj_log_test.rs kills there.",
    },
    Row {
        point: "landing-claim-dead-seen",
        cells: &[],
        same_as: &[],
        timing_dependent: true,
        elsewhere: "reached only by a landing that finds the claim's holder dead and removes it, which needs a claim whose recorded operation is gone; tests/process/landing_claim_contention_test.rs kills there.",
    },
    Row {
        point: "landing-claim-held",
        cells: &[("land_linear_waiting", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only a landing waiting on another landing's claim passes it.",
    },
    Row {
        point: "landing-claim-takeover",
        cells: &[],
        same_as: &[],
        timing_dependent: true,
        elsewhere: "as landing-claim-dead-seen.",
    },
    Row {
        point: "leave-held",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "reached only by `rwv leave`, which records no operation: there is nothing to continue or abort, and run again it takes what is left.",
    },
    Row {
        point: "leave-jj-aside",
        cells: &[],
        same_as: &[],
        timing_dependent: true,
        elsewhere: "passed only where the jj engine takes its store out of a repository `rwv leave` leaves; as leave-held.",
    },
    Row {
        point: "leave-judged",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as leave-held.",
    },
    Row {
        point: "leave-released",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as leave-held.",
    },
    Row {
        point: "leave-store-gone",
        cells: &[],
        same_as: &[],
        timing_dependent: true,
        elsewhere: "as leave-jj-aside.",
    },
    Row {
        point: "leave-taken-in",
        cells: &[],
        same_as: &[],
        timing_dependent: true,
        elsewhere: "as leave-jj-aside.",
    },
    Row {
        point: "leased-in-place",
        cells: &[("land_linear_leaving_a_child", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_as_refs", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_manifest_stop", "land_linear_own_stop", "land_linear_waiting", "land_merge_own_stop"],
        timing_dependent: false,
        elsewhere: "only a landing takes the lease on a primary whose checkouts it fast-forwards in place.",
    },
    Row {
        point: "member-starting-states-dropped",
        cells: &[("land_taken_own", Start), ("land_linear_leaving_a_child", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_as_refs", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "only a landing drops its starting states member by member once it has landed.",
    },
    Row {
        point: "migrate:branch-records:record",
        cells: &[("doctor_migrate", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only `rwv doctor --migrate` records a weave branch that holds no record.",
    },
    Row {
        point: "migrate:digests-format:ledger",
        cells: &[("doctor_migrate", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only `rwv doctor --migrate` writes a flat ledger an earlier release wrote in the current shape.",
    },
    Row {
        point: "migrate:index-path:index",
        cells: &[("doctor_migrate", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only `rwv doctor --migrate` writes the index an earlier release kept at the old path afresh.",
    },
    Row {
        point: "migrate:index-path:old-file",
        cells: &[("doctor_migrate", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only `rwv doctor --migrate` removes the index an earlier release kept at the old path.",
    },
    Row {
        point: "migrate:lock-driver:declaration",
        cells: &[("doctor_migrate", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only `rwv doctor --migrate` rewrites the lock's superseded attribute line.",
    },
    Row {
        point: "migrate:lock-driver:definition",
        cells: &[("doctor_migrate", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only `rwv doctor --migrate` replaces the superseded lock merge driver definition.",
    },
    Row {
        point: "migrate:marker-name:marker",
        cells: &[("doctor_migrate", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only `rwv doctor --migrate` writes the name into a marker an earlier release wrote without one.",
    },
    Row {
        point: "migrate:member-keys:manifest",
        cells: &[("doctor_migrate", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only `rwv doctor --migrate` rewrites what an earlier release wrote in rwv.toml.",
    },
    Row {
        point: "migrate:starting-state-refs:ref",
        cells: &[("doctor_migrate", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only `rwv doctor --migrate` keeps and drops the starting-state refs an earlier release filed.",
    },
    Row {
        point: "move-clearing",
        cells: &[("land_linear_clearing", Start), ("sync_linear_clearing", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "passed only where a move of the project repo finds a generated file the checkout holds untracked and the destination tracks byte for byte; a switch, branch create or pull does so outside an operation, held by tests/weave/branch_create_switch_test.rs, which edits the file there and kills a switch just after it.",
    },
    Row {
        point: "op-savepoint-taken",
        cells: &[("sync_taken_landed", Start), ("sync_linear_dropping", Start), ("sync_left_child_following", Start), ("sync_left_child_carrying", Start), ("cherry_pick", Start), ("pull_merge_upstream", Start), ("pull_merge_upstream_adding", Start), ("pull_reset_to_upstream", Start), ("sync_linear", Start), ("sync_linear_carrying", Start), ("sync_linear_carrying_its_own", Start), ("sync_linear_clearing", Start), ("sync_linear_following", Start), ("sync_linear_manifest_stop", Start), ("sync_linear_own_stop", Start), ("sync_merge", Start), ("sync_merge_adding", Start), ("sync_merge_carrying", Start), ("sync_merge_own_stop", Start), ("sync_resetting_a_member", Start), ("sync_resetting_the_project", Start), ("update_remote_merge_and_reset_to_upstream", Start), ("update_remote_merge_upstream", Start), ("update_remote_merge_upstream_as_refs", Start), ("update_remote_reset_to_upstream", Start), ("update_remote_reset_to_upstream_as_refs", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "every verb that records an operation passes it once; a landing records its plan at recorded instead.",
    },
    Row {
        point: "member-move-entered",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "reached only by `rwv member move`, which writes two projects and whose shape needs two: its kills are `member_move_test.rs`'s, each ended by `--continue` and by `rwv abort`.",
    },
    Row {
        point: "member-move-left",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as member-move-entered.",
    },
    Row {
        point: "push-members",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "reached only by `rwv push`, which records no operation: there is nothing to continue or abort.",
    },
    Row {
        point: "recorded",
        cells: &[("land_linear_leaving_a_child", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_as_refs", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Start), ("land_linear_own_stop", Start), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Start), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "only a landing records its plan before claiming.",
    },
    Row {
        point: "records-publish",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "reached only by `rwv push` publishing the records branch, which records no operation: there is nothing to continue or abort.",
    },
    Row {
        point: "records-publish-settled",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as records-publish.",
    },
    Row {
        point: "records-write",
        cells: &[("workweave_delete", Start), ("land_linear_retiring", Start), ("doctor_migrate", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only a landing that retires its workweave deletes the workweave's record.",
    },
    Row {
        point: "ref-moved",
        cells: &[("land_linear_carrying", Start), ("sync_linear_carrying", Start), ("update_remote_reset_to_upstream_as_refs", Start), ("update_remote_merge_upstream_as_refs", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only a verb that moves a branch checked out nowhere passes it: update --remote's reset of such a branch, and a carry of a dependent, which moves one only where its parent was rewritten, so the merge-history carrying shapes do not; pull moves only a checked-out project branch, and a landing's receiving branch moves as a ref by its own write. update --remote's merge of such a branch passes it too.",
    },
    Row {
        point: "ref-savepoint-filed",
        cells: &[("land_linear_carrying", Start), ("sync_linear_carrying", Start), ("update_remote_reset_to_upstream_as_refs", Start), ("update_remote_merge_upstream_as_refs", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "same as ref-moved: it is passed just before that move.",
    },
    Row {
        point: "relock-committed",
        cells: &[("land_linear", Start), ("land_linear_as_refs", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_retiring", Start), ("land_following_a_declared_branch", Start), ("land_adding_a_member", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "only a landing, on the linear history setting, commits its relock under its own name; a sync's is sync-relock-committed and a merge landing's is relock-merge-committed.",
    },
    Row {
        point: "relock-merge-committed",
        cells: &[("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only a landing on the merge history setting commits a merge relock; pull and update --remote do not pass it in any shape tried.",
    },
    Row {
        point: "relocking",
        cells: &[("land_linear_leaving_a_child", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_as_refs", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "only a landing relocks at that step; sync's relock is sync-relock-committed.",
    },
    Row {
        point: "remap-moved",
        cells: &[("sync_taken_landed", Start), ("sync_linear_dropping", Start), ("land_linear_leaving_a_child", Start), ("sync_left_child_carrying", Start), ("sync_linear_carrying_its_own", Start), ("land_linear_carrying", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("sync_linear_carrying", Start), ("sync_linear_manifest_stop", Resumed), ("sync_linear_own_stop", Resumed)],
        same_as: &["land_taken_own", "land_for_one_run"],
        timing_dependent: false,
        elsewhere: "only a replay that stops and is continued remaps the branches it moved; a replay that finishes in one run remaps nothing.",
    },
    Row {
        point: "remap-recorded",
        cells: &[("sync_taken_landed", Start), ("sync_linear_dropping", Start), ("land_linear_leaving_a_child", Start), ("sync_left_child_carrying", Start), ("sync_linear_carrying_its_own", Start), ("land_linear_carrying", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("sync_linear_carrying", Start), ("sync_linear_manifest_stop", Resumed), ("sync_linear_own_stop", Resumed)],
        same_as: &["land_taken_own", "land_for_one_run"],
        timing_dependent: false,
        elsewhere: "as remap-moved.",
    },
    Row {
        point: "remove-deleted",
        cells: &[("sync_linear_dropping", Start), ("workweave_delete", Start), ("land_linear_retiring", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "a member checkout is removed inside an operation only by a landing's --retire; outside one a killed removal is finished by `rwv doctor --fix`, held by tests/weave/linked_checkout_kill_test.rs and the model's checkouts explorer.",
    },
    Row {
        point: "remove-kept",
        cells: &[("sync_linear_dropping", Start), ("workweave_delete", Start), ("land_linear_retiring", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "a member checkout is removed inside an operation only by a landing's --retire; outside one a killed removal is finished by `rwv doctor --fix`, held by tests/weave/linked_checkout_kill_test.rs and the model's checkouts explorer.",
    },
    Row {
        point: "remove-marked",
        cells: &[("sync_linear_dropping", Start), ("workweave_delete", Start), ("land_linear_retiring", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "a member checkout is removed inside an operation only by a landing's --retire; outside one a killed removal is finished by `rwv doctor --fix`, held by tests/weave/linked_checkout_kill_test.rs and the model's checkouts explorer.",
    },
    Row {
        point: "reparent",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "reached only by `rwv workweave remove` re-parenting its children and by doctor's repair of a workweave marker, neither of which records an operation.",
    },
    Row {
        point: "reset-to-upstream",
        cells: &[("pull_reset_to_upstream", Start), ("update_remote_merge_and_reset_to_upstream", Start), ("update_remote_reset_to_upstream", Start), ("update_remote_reset_to_upstream_as_refs", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only the --reset-to-upstream forms of pull and update --remote move a branch to its upstream.",
    },
    Row {
        point: "restore-backup",
        cells: &[("land_linear_retiring", DuringAbort), ("land_merge_own_stop", DuringAbort), ("sync_linear_own_stop", DuringAbort), ("sync_merge", DuringAbort), ("land_adding_a_member", DuringAbort), ("land_putting_a_pin_back", DuringAbort)],
        same_as: &["sync_linear_dropping", "sync_left_child_carrying", "sync_left_child_following", "land_linear_leaving_a_child", "cherry_pick", "land_following_a_declared_branch", "land_linear", "land_linear_as_refs", "land_linear_carrying", "land_linear_in_place", "land_linear_in_place_drifted", "land_merge", "land_merge_carrying", "pull_reset_to_upstream", "sync_linear", "sync_linear_carrying", "sync_linear_following", "sync_merge_adding", "sync_merge_carrying", "sync_resetting_a_member", "sync_resetting_the_project", "update_remote_merge_and_reset_to_upstream", "update_remote_reset_to_upstream"],
        timing_dependent: false,
        elsewhere: "`rwv abort` passes it for each checkout it writes, before the checkout's marker; its cells cover each line a checkout's restore takes: sync_merge moves its checkouts back, sync_linear_own_stop and land_merge_own_stop cancel their stop (a rebase, a merge), keeping its files first, land_linear_retiring switches the target's `app` back onto `main` after it was switched off by hand, and sync_resetting_a_member (at restore-files) puts back a reset whose starting state holds a file the tip it leaves lacks. Every other shape whose abort writes a checkout moves it back as sync_merge does. Shapes whose abort writes no checkout (killed before anything moved) do not pass it.",
    },
    Row {
        point: "restore-marked",
        cells: &[("land_linear_retiring", DuringAbort), ("land_merge_own_stop", DuringAbort), ("sync_linear_own_stop", DuringAbort), ("sync_merge", DuringAbort), ("land_adding_a_member", DuringAbort), ("land_putting_a_pin_back", DuringAbort)],
        same_as: &["sync_linear_dropping", "sync_left_child_carrying", "sync_left_child_following", "land_linear_leaving_a_child", "cherry_pick", "land_following_a_declared_branch", "land_linear", "land_linear_as_refs", "land_linear_carrying", "land_linear_in_place", "land_linear_in_place_drifted", "land_merge", "land_merge_carrying", "pull_reset_to_upstream", "sync_linear", "sync_linear_carrying", "sync_linear_following", "sync_merge_adding", "sync_merge_carrying", "sync_resetting_a_member", "sync_resetting_the_project", "update_remote_merge_and_reset_to_upstream", "update_remote_reset_to_upstream"],
        timing_dependent: false,
        elsewhere: "as restore-backup.",
    },
    Row {
        point: "restore-files",
        cells: &[("land_linear_retiring", DuringAbort), ("land_merge_own_stop", DuringAbort), ("sync_linear_own_stop", DuringAbort), ("sync_merge", DuringAbort), ("sync_resetting_a_member", DuringAbort), ("land_adding_a_member", DuringAbort), ("land_putting_a_pin_back", DuringAbort)],
        same_as: &["sync_linear_dropping", "sync_left_child_carrying", "sync_left_child_following", "land_linear_leaving_a_child", "cherry_pick", "land_following_a_declared_branch", "land_linear", "land_linear_as_refs", "land_linear_carrying", "land_linear_in_place", "land_linear_in_place_drifted", "land_merge", "land_merge_carrying", "pull_reset_to_upstream", "sync_linear", "sync_linear_carrying", "sync_linear_following", "sync_merge_adding", "sync_merge_carrying", "sync_resetting_the_project", "update_remote_merge_and_reset_to_upstream", "update_remote_reset_to_upstream"],
        timing_dependent: false,
        elsewhere: "as restore-backup.",
    },
    Row {
        point: "restore-head",
        cells: &[("land_linear_retiring", DuringAbort), ("land_merge_own_stop", DuringAbort), ("sync_linear_own_stop", DuringAbort), ("sync_merge", DuringAbort), ("land_adding_a_member", DuringAbort), ("land_putting_a_pin_back", DuringAbort)],
        same_as: &["sync_linear_dropping", "sync_left_child_carrying", "sync_left_child_following", "land_linear_leaving_a_child", "cherry_pick", "land_following_a_declared_branch", "land_linear", "land_linear_as_refs", "land_linear_carrying", "land_linear_in_place", "land_linear_in_place_drifted", "land_merge", "land_merge_carrying", "pull_reset_to_upstream", "sync_linear", "sync_linear_carrying", "sync_linear_following", "sync_merge_adding", "sync_merge_carrying", "sync_resetting_a_member", "sync_resetting_the_project", "update_remote_merge_and_reset_to_upstream", "update_remote_reset_to_upstream"],
        timing_dependent: false,
        elsewhere: "as restore-backup.",
    },
    Row {
        point: "restore-branch",
        cells: &[("land_linear_as_refs", DuringAbort), ("land_linear_carrying", DuringAbort), ("land_linear_in_place", DuringAbort), ("land_linear_in_place_drifted", DuringAbort), ("sync_linear_carrying", DuringAbort), ("update_remote_reset_to_upstream_as_refs", DuringAbort), ("update_remote_merge_upstream_as_refs", DuringAbort)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only an abort that puts back a branch an operation moved as a ref passes it: after update --remote moved one checked out nowhere, after a linear carry, or after a landing moved a receiving branch as a ref (the project branch of a detached target included); the other shapes move no branch as a ref, or are aborted before they do.",
    },
    Row {
        point: "retire",
        cells: &[("land_linear_retiring", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only a landing run with --retire retires its workweave.",
    },
    Row {
        point: "retiring",
        cells: &[("land_linear_retiring", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as retire.",
    },
    Row {
        point: "restorebackup-files",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "reached only by `rwv restore-point restore`, which records no operation: there is nothing to continue or abort. The same restore run again finishes it; tests/sync/backup_restore_test.rs kills it here and runs it again.",
    },
    Row {
        point: "restorebackup-head",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as restorebackup-files.",
    },
    Row {
        point: "restorebackup-index",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as restorebackup-files.",
    },
    Row {
        point: "restorebackup-kept",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as restorebackup-files.",
    },
    Row {
        point: "restorebackup-marked",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as restorebackup-files.",
    },
    Row {
        point: "restorebackup-renamed",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as restorebackup-files.",
    },
    Row {
        point: "restorebackup-recorded",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "as restorebackup-files.",
    },
    Row {
        point: "unclaimed-ref-kept",
        cells: &[("doctor_migrate", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only the drop of a starting-state ref nothing claims passes it: `rwv doctor --migrate`, and `rwv doctor --fix --drop-unrecognized-refs`, held by tests/doctor/state_hygiene_test.rs.",
    },
    Row {
        point: "tree-trashed",
        cells: &[
            ("member_remove_deleting", Start),
            ("workweave_delete", Start),
            ("land_linear_retiring", Start),
        ],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "reached only where a member clone or a workweave is removed: the other shapes remove neither.",
    },
    Row {
        point: "scratch-taken",
        cells: &[("sync_taken_landed", Start), ("sync_linear_dropping", Start), ("land_linear_leaving_a_child", Start), ("sync_left_child_carrying", Start), ("workweave_delete", Start), ("member_remove_deleting", Start), ("land_linear", Start), ("sync_linear", Start), ("doctor_merge_edited_drift", Start), ("doctor_set_aside_edited_drift", Start), ("land_following_a_declared_branch", Start), ("sync_resetting_the_project", Start), ("update_remote_merge_upstream_as_refs", Start), ("sync_linear_carrying_its_own", Start), ("doctor_migrate", Start), ("land_adding_a_member", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_as_refs", "land_linear_carrying", "land_linear_in_place", "land_linear_in_place_drifted", "land_linear_manifest_stop", "land_linear_own_stop", "land_linear_retiring", "land_linear_waiting", "sync_linear_carrying", "sync_linear_following", "sync_linear_manifest_stop", "sync_linear_own_stop"],
        timing_dependent: false,
        elsewhere: "every verb that rebases or merges takes a scratch checkout; one shape of each verb and history stands for the rest.",
    },
    Row {
        point: "store-looked-at",
        cells: &[],
        same_as: &[],
        timing_dependent: true,
        elsewhere: "passed only where the jj engine opens a repository in which a kill cut a write short, before it takes the store; tests/weave/leave_test.rs stops there.",
    },
    Row {
        point: "store-waited-for",
        cells: &[],
        same_as: &[],
        timing_dependent: true,
        elsewhere: "passed only by a verb of the jj engine that waits for a store another process holds; tests/weave/leave_test.rs stops there.",
    },
    Row {
        point: "sync-member-followed",
        cells: &[("sync_left_child_following", Start), ("sync_linear_following", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "a sync passes it only for a member whose commits all sit under pins of the target's lock history while the target's branch no longer contains them, which only a rewrite of the target outside rwv builds: rwv refuses one under a live feature.",
    },
    Row {
        point: "sync-relock-committed",
        cells: &[("sync_taken_landed", Start), ("sync_linear", Start), ("sync_resetting_the_project", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only a sync that relocks over a commit the lock did not pin commits it; a landing's is relock-committed.",
    },
    Row {
        point: "takes-settled",
        cells: &[("sync_taken_landed", Start), ("land_taken_own", Start), ("land_for_one_run", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only a run that changes the record of what its branch took in, or landed elsewhere, for one run: no other shape's branch did either.",
    },
    Row {
        point: "abort-takes-back",
        cells: &[("sync_taken_landed", DuringAbort), ("land_taken_own", DuringAbort), ("land_for_one_run", DuringAbort)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only the abort of a run whose record holds takes for one run that it changed: no other shape's branch holds any.",
    },
    Row {
        point: "target-fast-forwarded",
        cells: &[("land_linear_leaving_a_child", Start), ("land_following_a_declared_branch", Start), ("land_linear", Start), ("land_linear_carrying", Start), ("land_linear_clearing", Start), ("land_linear_in_place", Start), ("land_linear_in_place_drifted", Start), ("land_linear_manifest_stop", Resumed), ("land_linear_own_stop", Resumed), ("land_linear_retiring", Start), ("land_merge", Start), ("land_merge_carrying", Start), ("land_merge_own_stop", Resumed), ("land_adding_a_member", Start), ("land_putting_a_pin_back", Start)],
        same_as: &["land_taken_own", "land_for_one_run", "land_linear_waiting"],
        timing_dependent: false,
        elsewhere: "only a landing that fast-forwards a checked-out target; a landing as refs moves refs and does not pass it.",
    },
    Row {
        point: "undo-ended",
        cells: &[],
        same_as: &[],
        timing_dependent: true,
        elsewhere: "passed only by rwv undo, which the jj engine alone runs, once its entry ended; tests/vcs/jj_undo_test.rs kills there.",
    },
    Row {
        point: "undo-part-made",
        cells: &[],
        same_as: &[],
        timing_dependent: true,
        elsewhere: "passed only by rwv undo, which the jj engine alone runs, after each part it makes; tests/vcs/jj_undo_test.rs kills there.",
    },
    Row {
        point: "workweave-delete-operation-ended",
        cells: &[],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "only a delete that ends an operation whose project checkout is gone; tests/vcs/jj_undo_stops_test.rs kills there.",
    },
    Row {
        point: "workweave-delete-folder-removed",
        cells: &[("workweave_delete", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "reached only where a workweave is deleted by its operator: no other shape deletes one that way.",
    },
    Row {
        point: "workweave-delete-claim-released",
        cells: &[("workweave_delete", Start)],
        same_as: &[],
        timing_dependent: false,
        elsewhere: "reached only where a workweave is deleted by its operator: no other shape deletes one that way.",
    },
];

fn cells_of(shape: &Shape) -> Vec<(&'static str, Phase)> {
    POINTS
        .iter()
        .flat_map(|row| {
            row.cells
                .iter()
                .filter(|(id, _)| *id == shape.id)
                .map(|(_, phase)| (row.point, *phase))
        })
        .collect()
}

/// Shapes and points where the verb has made its relock and aligns members
/// off any starting state: an abort there finishes the alignment forward rather
/// than putting a member back off the committed lock, so the cell continues
/// only. `cherry_pick_killed_after_each_move_continues_with_what_it_made`
/// walks the continue.
const ALIGNED_AFTER_THE_RELOCK: &[(&str, &str)] = &[("cherry_pick", "detach-moved")];

fn endings(shape: &Shape, phase: Phase, point: &str) -> Vec<Ending> {
    if shape.kind == Kind::Repair {
        return vec![Ending::Rerun];
    }
    if already_ended(shape, point)
        || after_the_record(shape, point)
        || ALIGNED_AFTER_THE_RELOCK.contains(&(shape.id, point))
    {
        return vec![Ending::Continue];
    }
    let mut endings = if phase == DuringAbort {
        vec![Ending::Abort]
    } else {
        vec![Ending::Continue, Ending::Abort]
    };
    if shape.target.is_some() && phase != DuringAbort {
        endings.push(Ending::AbortInTarget);
    }
    endings
}

/// Every cell of the shape: each point it reaches with each ending there,
/// and once [`Ending::AbortAfterDoctorElsewhere`], holding its operation:
/// stopped where the shape stops, else killed at `abort_after`, or, for a
/// landing that waits on another's claim, where it waits.
fn cell_runs(shape: &Shape) -> Vec<(&'static str, Phase, Ending)> {
    let mut runs: Vec<_> = cells_of(shape)
        .into_iter()
        .flat_map(|(point, phase)| {
            endings(shape, phase, point)
                .into_iter()
                .map(move |ending| (point, phase, ending))
        })
        .collect();
    if shape.kind == Kind::Operation {
        for ending in [
            Ending::AbortAfterDoctorElsewhere,
            Ending::ContinueAfterDoctorElsewhere,
        ] {
            runs.push((doctor_elsewhere_point(shape), Start, ending));
        }
    }
    runs
}

/// Shapes whose [`Ending::AbortAfterDoctorElsewhere`] cell cannot tell a
/// doctor that drops the operation's starting states from one that keeps them, and
/// why: measured by dropping the live set and listing `refs/rwv/` before the
/// doctor runs and after.
const DOCTOR_ELSEWHERE_CANNOT_FAIL: &[(&str, &str)] = &[
    (
        "land_linear_waiting",
        "waiting on the other landing's claim it has filed no starting state: refs/rwv/ is empty \
         in every repo before the doctor runs",
    ),
    (
        "pull_merge_upstream",
        "its one recorded point is op-savepoint-taken, where only the project's \
         refs/rwv/pre-op/<id>/checkout/main stands and nothing has moved: the doctor drops it \
         and the abort, which has nothing to put back, ends the same",
    ),
    ("pull_merge_upstream_adding", "as pull_merge_upstream"),
    ("update_remote_merge_upstream", "as pull_merge_upstream"),
];

/// What [`Ending::AbortAfterDoctorElsewhere`] names the place the shape holds
/// its operation at: [`STOPPED`] for a shape that stops, else the point it is
/// killed at.
fn doctor_elsewhere_point(shape: &Shape) -> &'static str {
    match (&shape.stop, shape.contender) {
        (Some(_), _) => STOPPED,
        (None, Some(Contention::Live)) => "landing-claim-held",
        (None, None) => shape.abort_after,
    }
}

/// Where a shape that stops holds its operation, named as a point no source
/// declares.
const STOPPED: &str = "its stop";

const STAGE: &str = "scripts/ci-local.sh --stages=kill-matrix";

/// Every cell of every shape, as one pool of jobs: the unkilled runs a
/// continue is compared with first, then the cells by the number of steps
/// they run, most first, so the last to start are the shortest.
/// `KILL_MATRIX_ONLY` keeps the cells whose name holds it.
#[test]
fn every_cell_of_every_shape() {
    if std::env::var("RWV_KILL_MATRIX").as_deref() != Ok("run") {
        println!("kill matrix cells skipped: they run in `{STAGE}`");
        return;
    }
    if let Ok(name) = std::env::var(CELL) {
        return run_this_cell(&name);
    }
    let fixtures = Fixtures::new();
    println!(
        "kill matrix fixtures: {}",
        if fixtures.shared {
            "shared"
        } else {
            "per-cell"
        }
    );
    let fixtures = &fixtures;
    let only = std::env::var("KILL_MATRIX_ONLY").ok();
    let references: Vec<std::sync::OnceLock<String>> =
        SHAPES.iter().map(|_| std::sync::OnceLock::new()).collect();
    let mut cells: Vec<(&'static Shape, &'static str, Phase, Ending)> = SHAPES
        .iter()
        .flat_map(|shape| {
            cell_runs(shape)
                .into_iter()
                .map(move |(point, phase, ending)| (shape, point, phase, ending))
        })
        .filter(|(shape, point, phase, ending)| {
            only.as_ref()
                .is_none_or(|only| named(shape, *phase, point, *ending).contains(only))
        })
        .collect();
    cells.sort_by_cached_key(|(shape, point, phase, ending)| {
        std::cmp::Reverse(steps_of(shape, *phase, point, *ending).len())
    });
    let reference_of = |shape: &Shape| {
        &references[SHAPES
            .iter()
            .position(|listed| listed.id == shape.id)
            .expect("a cell's shape is listed")]
    };
    let compared: std::collections::BTreeSet<&str> = cells
        .iter()
        .filter(|(_, _, _, ending)| matches!(ending, Ending::Continue | Ending::Rerun))
        .map(|(shape, ..)| shape.id)
        .collect();
    let mut jobs: Vec<Box<dyn FnOnce() -> Option<String> + Send + '_>> = Vec::new();
    for id in compared {
        let shape = shape(id);
        let reference = reference_of(shape);
        jobs.push(Box::new(move || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                reference.get_or_init(|| reference_end(shape));
            }))
            .err()
            .map(|_| format!("{id}: the unkilled run could not run (see the panic above)"))
        }));
    }
    for (shape, point, phase, ending) in cells {
        let reference = reference_of(shape);
        jobs.push(Box::new(move || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_cell(shape, phase, point, ending, reference, fixtures)
            }))
            .unwrap_or_else(|_| {
                Some(format!(
                    "{}: a step could not run (see the panic above)",
                    named(shape, phase, point, ending)
                ))
            })
        }));
    }
    let failed: Vec<String> = in_parallel(jobs).into_iter().flatten().collect();
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn every_row_names_real_shapes_and_says_why_the_others_do_not_reach_it() {
    for row in POINTS {
        assert!(
            !row.elsewhere.trim().is_empty(),
            "{} gives no reason for the shapes it leaves out",
            row.point
        );
        assert!(
            !row.timing_dependent || row.cells.is_empty(),
            "{} is timing-dependent and has cells, which a run may not reach",
            row.point
        );
        for (id, phase) in row.cells {
            let shape = shape(id);
            assert!(
                phases_of(shape).contains(phase),
                "{} has a {phase:?} cell in {id}, which has no such phase",
                row.point
            );
            assert!(
                *phase != Recovered || shape.stop.is_none(),
                "{} is recovered in {id}, which stops",
                row.point
            );
        }
    }
}

#[test]
fn every_shape_has_a_cell() {
    for shape in SHAPES {
        assert!(!cells_of(shape).is_empty(), "{} has no cell", shape.id);
    }
}

/// A row's reason is a sentence about its own point or a pointer to another
/// row's: one that opens "as <point>" names a point that has a row, and no
/// reason is a bare word.
#[test]
fn a_reason_that_points_at_another_row_names_a_real_one() {
    let points: std::collections::BTreeSet<&str> = POINTS.iter().map(|row| row.point).collect();
    for row in POINTS {
        let reason = row.elsewhere.trim();
        assert!(
            reason.split_whitespace().count() >= 2,
            "{}: {reason:?}",
            row.point
        );
        if let Some(rest) = reason.strip_prefix("as ") {
            let target = rest.split([';', '.', ',', ':']).next().unwrap().trim();
            assert!(
                points.contains(target) && target != row.point,
                "{} says `as {target}`, which is not another row's point",
                row.point
            );
        }
    }
}

/// An operation's abort cell and its doctor-elsewhere cell start from a point
/// the shape is killed at, and that point has a row naming the shape.
#[test]
fn every_operation_shape_has_a_cell_where_its_abort_starts() {
    for shape in operations().filter(|shape| shape.contender.is_none()) {
        assert!(
            cells_of(shape)
                .iter()
                .any(|(point, phase)| *point == shape.abort_after && *phase == Start)
                || shape.stop.is_some(),
            "{} is aborted from {}, a point it has no Start cell at",
            shape.id,
            shape.abort_after
        );
    }
}

/// Every shape holds its operation once, and is aborted, and continued,
/// after `rwv doctor --fix` has run twice elsewhere in its weave; the shapes
/// whose abort cell cannot fail are named, each one real.
#[test]
fn every_shape_aborts_and_continues_once_after_a_doctor_fix_elsewhere() {
    for shape in operations() {
        let point = doctor_elsewhere_point(shape);
        assert!(recorded(shape, point), "{}", shape.id);
        let after_doctor: Vec<_> = cell_runs(shape)
            .into_iter()
            .filter(|(_, _, ending)| {
                matches!(
                    ending,
                    Ending::AbortAfterDoctorElsewhere | Ending::ContinueAfterDoctorElsewhere
                )
            })
            .collect();
        assert_eq!(
            after_doctor,
            [
                (point, Start, Ending::AbortAfterDoctorElsewhere),
                (point, Start, Ending::ContinueAfterDoctorElsewhere)
            ],
            "{}",
            shape.id
        );
    }
    for (id, why) in DOCTOR_ELSEWHERE_CANNOT_FAIL {
        assert!(!why.is_empty());
        shape(id);
    }
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_stale_record_is_dropped_by_the_next_deletion_rule() {
    let mut steps = linear_seat();
    steps.push(create("w2"));
    steps.push(Step::rwv_paused(
        &ww("w1"),
        LAND_RETIRE,
        "records-write",
        "held",
    ));
    steps.push(Step::kill("held"));
    steps.extend([
        Step::git(&a(), Repo::Proj, &["log", "--format=%s", "rwv-records"])
            .claim(Claim::OutputLine("records: set proj--w1 feature"))
            .claim(Claim::OutputLacks("drop proj--w1")),
        Step::rwv(&a(), &["status"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputContains("landed into by proj--w2"))
            .claim(Claim::OutputLacks("proj--w1")),
        Step::rwv(
            &a(),
            &["update", "--remote", "--reset-to-upstream", APP, "--commit"],
        )
        .expect(Exit::refuses(Repo::Proj, State::TargetDependents))
        .claim(Claim::OutputContains("proj--w2 lands into main"))
        .claim(Claim::OutputLacks("proj--w1")),
        Step::rwv(&a(), &["doctor", "--fix"]).expect(Exit::Succeeds),
        Step::rwv(&a(), &["workweave", "delete", "w2"])
            .expect(Exit::Succeeds)
            .claim(Claim::RecordIs {
                machine: Machine::A,
                branch: "proj--w1",
                record: None,
            }),
    ]);
    let report = scenario_runner::run(Scenario {
        name: "a stale record is dropped by the next deletion rule",
        seed: default_seed(),
        steps,
    });
    let failed = failures(&report);
    assert!(failed.is_empty(), "{failed}");
}

/// Every shape, phase and point the shape's verb passes.
#[cfg(not(feature = "jj-engine"))]
type Reached = (String, String, String);

#[cfg(not(feature = "jj-engine"))]
fn discovered(in_part: &std::collections::BTreeSet<&str>) -> std::collections::BTreeSet<Reached> {
    let jobs: Vec<Box<dyn FnOnce() -> Vec<Reached> + Send>> = SHAPES
        .iter()
        .filter(|shape| in_part.contains(shape.id))
        .flat_map(|shape| {
            phases_of(shape).into_iter().map(move |phase| {
                Box::new(move || {
                    let expected: std::collections::BTreeSet<String> = POINTS
                        .iter()
                        .filter(|row| {
                            row.cells
                                .iter()
                                .any(|(id, p)| *id == shape.id && *p == phase)
                        })
                        .map(|row| row.point.to_owned())
                        .collect();
                    let at_start = match phase {
                        Recovered => traced(shape, Start),
                        _ => Default::default(),
                    };
                    let recovery = |passed: std::collections::BTreeSet<String>| {
                        passed.difference(&at_start).cloned().collect::<Vec<_>>()
                    };
                    let mut passed: std::collections::BTreeSet<String> =
                        recovery(traced(shape, phase)).into_iter().collect();
                    for _ in 0..2 {
                        if passed.is_superset(&expected) {
                            break;
                        }
                        passed.extend(recovery(traced(shape, phase)));
                    }
                    passed
                        .into_iter()
                        .map(|point| (shape.id.to_owned(), point, format!("{phase:?}")))
                        .collect()
                }) as Box<dyn FnOnce() -> Vec<Reached> + Send>
            })
        })
        .collect();
    in_parallel(jobs).into_iter().flatten().collect()
}

/// A shape that starts reaching a point gains no cell on its own: this fails
/// until the row lists it, and until a row stops listing a shape that no
/// longer reaches the point. In parts, each in the time one test has.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn the_cells_are_exactly_where_the_shapes_reach_the_points_part_1() {
    assert_cells_are_where_reached(1);
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn the_cells_are_exactly_where_the_shapes_reach_the_points_part_2() {
    assert_cells_are_where_reached(2);
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn the_cells_are_exactly_where_the_shapes_reach_the_points_part_3() {
    assert_cells_are_where_reached(3);
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn the_cells_are_exactly_where_the_shapes_reach_the_points_part_4() {
    assert_cells_are_where_reached(4);
}

#[cfg(not(feature = "jj-engine"))]
const PARTS: usize = 4;

#[cfg(not(feature = "jj-engine"))]
#[test]
fn every_cell_is_of_a_shape_that_one_part_has() {
    let shapes: Vec<&str> = SHAPES.iter().map(|shape| shape.id).collect();
    let in_parts: Vec<&str> = (1..=PARTS).flat_map(shapes_of).collect();
    assert_eq!(in_parts.len(), shapes.len());
    for (id, _) in POINTS.iter().flat_map(|row| row.cells) {
        assert!(in_parts.contains(id), "{id}");
    }
}

#[cfg(not(feature = "jj-engine"))]
fn shapes_of(part: usize) -> std::collections::BTreeSet<&'static str> {
    let every = SHAPES.iter().skip(part - 1).step_by(PARTS);
    every.map(|shape| shape.id).collect()
}

#[cfg(not(feature = "jj-engine"))]
fn assert_cells_are_where_reached(part: usize) {
    let mut in_part = shapes_of(part);
    in_part.retain(|id| std::env::var("DISCOVER_SHAPE").map_or(true, |only| id.starts_with(&only)));
    let found = discovered(&in_part);
    let listed: std::collections::BTreeSet<Reached> = POINTS
        .iter()
        .flat_map(|row| {
            row.cells.iter().map(move |(id, phase)| {
                ((*id).to_owned(), row.point.to_owned(), format!("{phase:?}"))
            })
        })
        .filter(|(id, point, _)| {
            in_part.contains(id.as_str())
                && std::env::var("DISCOVER").map_or(true, |only| point.starts_with(&only))
        })
        .collect();
    let same_as: std::collections::BTreeSet<(&str, &str)> = POINTS
        .iter()
        .flat_map(|row| row.same_as.iter().map(move |id| (*id, row.point)))
        .collect();
    let timing: std::collections::BTreeSet<&str> = POINTS
        .iter()
        .filter(|row| row.timing_dependent)
        .map(|row| row.point)
        .collect();
    let without_a_cell: Vec<_> = found
        .difference(&listed)
        .filter(|(id, point, _)| !same_as.contains(&(id.as_str(), point.as_str())))
        .filter(|(_, point, _)| !timing.contains(point.as_str()))
        .collect();
    let never_reached: Vec<_> = listed.difference(&found).collect();
    assert!(
        without_a_cell.is_empty() && never_reached.is_empty(),
        "reached and not in POINTS: {without_a_cell:#?}\nin POINTS and not reached: {never_reached:#?}"
    );
}

/// A host that makes no namespace runs each cell on a fixture of its own,
/// and the cells pass as they do sharing one.
#[test]
fn a_host_that_makes_no_namespace_builds_each_cells_fixture() {
    if std::env::var("RWV_KILL_MATRIX").as_deref() != Ok("run") {
        println!("kill matrix cells skipped: they run in `{STAGE}`");
        return;
    }
    let out = carrying_switches(crate::common::cleared_env::command(
        std::env::current_exe().unwrap(),
    ))
    .args([
        "--exact",
        "kill_matrix_test::every_cell_of_every_shape",
        "--nocapture",
    ])
    .env(
        "KILL_MATRIX_ONLY",
        "pull_merge_upstream killed at advance-moved",
    )
    .env("RWV_KILL_MATRIX_UNSHARE", "/nonexistent/unshare")
    .env_remove("RWV_KILL_MATRIX_FIXTURES")
    .output()
    .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains("kill matrix fixtures: per-cell"),
        "{stdout}"
    );
    assert!(
        stdout.contains("test kill_matrix_test::every_cell_of_every_shape ... ok"),
        "{stdout}"
    );
}

/// Returning at once is building nothing: the run is given a temp root that
/// does not exist, where any sandbox it began would fail to be made.
#[test]
fn without_the_stage_the_cells_return_at_once_naming_it() {
    let temp = common::tempdir().unwrap();
    let absent = temp.path().join("absent");
    let out = crate::common::cleared_env::command(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "kill_matrix_test::every_cell_of_every_shape",
            "--nocapture",
        ])
        .env_remove("RWV_KILL_MATRIX")
        .env("TMPDIR", &absent)
        .env("TMP", &absent)
        .env("TEMP", &absent)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert!(stdout.contains(STAGE), "{stdout}");
    assert!(
        stdout.contains("test kill_matrix_test::every_cell_of_every_shape ... ok"),
        "{stdout}"
    );
}

/// A landing killed inside its advance, whose checkouts the operator then
/// switches by hand: the advance cannot be finished, so its `--continue`
/// refuses naming the two exits, the abort restores every other checkout and
/// names that one, and `--abandon-interrupted` on either ends the write where
/// it stands.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_write_the_operator_moved_after_a_kill_is_named_and_abandoned() {
    let shape = shape("land_linear");
    let mut steps = (shape.setup)();
    steps.push(settled(
        shape,
        Step::rwv_paused(&seat_w1(), LAND, "advance-marked", "held"),
    ));
    steps.push(Step::kill("held"));
    for repo in [Repo::App, Repo::Lib, Repo::Docs] {
        steps.push(Step::git(&a(), repo, &["switch", "-q", "-c", "hotfix"]));
    }
    steps.push(
        Step::rwv(&seat_w1(), &["land", "--continue"])
            .expect(Exit::refuses_kind(RefusalKind::InterruptedWriteMoved))
            .claim(Claim::OutputContains(
                "land --continue --abandon-interrupted",
            )),
    );
    steps.push(settled(
        shape,
        Step::rwv(&seat_w1(), &["abort"])
            .expect(Exit::refuses_kind(RefusalKind::InterruptedWriteMoved))
            .claim(Claim::OutputContains("rwv abort --abandon-interrupted")),
    ));
    steps.push(settled(
        shape,
        Step::rwv(&seat_w1(), &["abort", "--abandon-interrupted"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputContains("ended the interrupted write")),
    ));
    steps.push(
        Step::rwv(&a(), &["status"])
            .expect(Exit::Undecided)
            .claim(Claim::OutputLacks("cut short")),
    );
    let report = scenario_runner::run(Scenario {
        name: "a write the operator moved after a kill is named and abandoned",
        seed: default_seed(),
        steps,
    });
    let failed = failures(&report);
    assert!(failed.is_empty(), "{failed}");
}

/// The same kill with only `app` moved by the operator: the abort that
/// refuses over it has already restored every other checkout and keeps the
/// operation's record, and the abort with `--abandon-interrupted` keeps what
/// the write held as a restore point that `rwv restore-point list` shows.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_refused_abort_restores_the_rest_and_an_abandon_keeps_a_restore_point() {
    let shape = shape("land_linear");
    let mut steps = (shape.setup)();
    steps.push(Step::capture("before"));
    steps.push(settled(
        shape,
        Step::rwv_paused(&seat_w1(), LAND, "advance-marked", "held"),
    ));
    steps.push(Step::kill("held"));
    steps.push(Step::git(
        &a(),
        Repo::App,
        &["switch", "-q", "-c", "hotfix"],
    ));
    steps.push(settled(
        shape,
        Step::rwv(&seat_w1(), &["abort"])
            .expect(Exit::refuses_kind(RefusalKind::InterruptedWriteMoved))
            .claim(Claim::BranchesAsCaptured("before")),
    ));
    steps.push(
        Step::rwv(&a(), &["status"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputContains("land in progress"))
            .claim(Claim::OutputContains("write was cut short there")),
    );
    steps.push(
        Step::rwv(&seat_w1(), LAND_CONTINUE)
            .expect(Exit::refuses_kind(RefusalKind::InterruptedWriteMoved))
            .claim(Claim::OutputContains(
                "land --continue --abandon-interrupted",
            )),
    );
    steps.push(settled(
        shape,
        Step::rwv(&seat_w1(), &["abort", "--abandon-interrupted"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputContains(
                "ended the interrupted write of the checkout",
            ))
            .claim(Claim::OutputContains(
                "what that write held is kept as restore point",
            )),
    ));
    steps.push(
        Step::rwv(&a(), &["restore-point", "list"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputInOrder(&["local/remotes/app", "main/"]))
            .claim(Claim::OutputContains(
                "rwv restore-point of the working copy",
            )),
    );
    let report = scenario_runner::run(Scenario {
        name: "a refused abort restores the rest and an abandon keeps a restore point",
        seed: default_seed(),
        steps,
    });
    let failed = failures(&report);
    assert!(failed.is_empty(), "{failed}");
}

/// After an abort stopped at a write the operator moved, the operation's
/// `--continue` names that write first and `--abandon-interrupted` on it ends
/// the write; the abort's mark on the record then refuses the continue as
/// contradicting it, and `rwv abort` finishes rolling back.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_continue_after_an_abort_stopped_at_a_moved_write_meets_the_write_then_the_mark() {
    let shape = shape("land_linear");
    let mut steps = (shape.setup)();
    steps.push(settled(
        shape,
        Step::rwv_paused(&seat_w1(), LAND, "advance-marked", "held"),
    ));
    steps.push(Step::kill("held"));
    steps.push(Step::git(
        &a(),
        Repo::App,
        &["switch", "-q", "-c", "hotfix"],
    ));
    steps.push(settled(
        shape,
        Step::rwv(&seat_w1(), &["abort"])
            .expect(Exit::refuses_kind(RefusalKind::InterruptedWriteMoved)),
    ));
    steps.push(
        Step::rwv(&seat_w1(), LAND_CONTINUE)
            .expect(Exit::refuses_kind(RefusalKind::InterruptedWriteMoved))
            .claim(Claim::OutputContains(
                "land --continue --abandon-interrupted",
            )),
    );
    steps.push(settled(
        shape,
        Step::rwv(&seat_w1(), &["land", "--continue", "--abandon-interrupted"])
            .expect(Exit::refuses_kind(RefusalKind::ResumeContradictsRecord))
            .claim(Claim::OutputContains(
                "ended the interrupted write of the checkout",
            ))
            .claim(Claim::OutputContains("rwv abort")),
    ));
    steps.push(settled(
        shape,
        Step::rwv(&seat_w1(), &["abort"]).expect(Exit::Succeeds),
    ));
    steps.push(
        Step::rwv(&a(), &["status"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputLacks("in progress")),
    );
    let report = scenario_runner::run(Scenario {
        name: "a continue after an abort stopped at a moved write meets the write then the mark",
        seed: default_seed(),
        steps,
    });
    let failed = failures(&report);
    assert!(failed.is_empty(), "{failed}");
}

/// The shape's verb killed inside a bracketed write in `repo`'s checkout at
/// `at`, which the operator then switches to a branch of their own: the
/// write cannot be finished, so the `--continue` refuses naming
/// `--abandon-interrupted`, the abort refuses naming the same, and the abort
/// with it ends the write where it stands and restores everything else.
#[cfg(not(feature = "jj-engine"))]
fn the_operator_moves_a_checkout_killed_inside(
    id: &'static str,
    point: &'static str,
    at: Place,
    repo: Repo,
) {
    let shape = shape(id);
    let mut steps = (shape.setup)();
    steps.push(settled(
        shape,
        Step::rwv_paused(&(shape.at)(), shape.start, point, "held"),
    ));
    steps.push(Step::kill("held"));
    steps.push(Step::git(&at, repo, &["switch", "-q", "-c", "hotfix"]));
    let resume = leaked(format!("{} --abandon-interrupted", shape.resume.join(" ")));
    steps.push(
        Step::rwv(&(shape.at)(), shape.resume)
            .expect(Exit::refuses_kind(RefusalKind::InterruptedWriteMoved))
            .claim(Claim::OutputContains(resume)),
    );
    steps.push(settled(
        shape,
        Step::rwv(&(shape.at)(), &["abort"])
            .expect(Exit::refuses_kind(RefusalKind::InterruptedWriteMoved))
            .claim(Claim::OutputContains("rwv abort --abandon-interrupted")),
    ));
    steps.push(settled(
        shape,
        Step::rwv(&(shape.at)(), &["abort", "--abandon-interrupted"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputContains("ended the interrupted write")),
    ));
    steps.push(
        Step::rwv(&a(), &["status"])
            .expect(Exit::Undecided)
            .claim(Claim::OutputLacks("cut short")),
    );
    let report = scenario_runner::run(Scenario {
        name: leaked(format!("{id}: a write the operator moved at {point}")),
        seed: (shape.seed)(),
        steps,
    });
    let failed = failures(&report);
    assert!(failed.is_empty(), "{failed}");
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_member_reset_the_operator_moved_after_a_kill_is_named_and_abandoned() {
    the_operator_moves_a_checkout_killed_inside(
        "sync_resetting_a_member",
        "advance-marked",
        ww("w1"),
        Repo::App,
    );
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_project_reset_the_operator_moved_after_a_kill_is_named_and_abandoned() {
    the_operator_moves_a_checkout_killed_inside(
        "sync_resetting_the_project",
        "advance-marked",
        ww("w1"),
        Repo::Proj,
    );
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_follow_the_operator_moved_after_a_kill_is_named_and_abandoned() {
    the_operator_moves_a_checkout_killed_inside(
        "land_following_a_declared_branch",
        "advance-marked",
        ww("w1"),
        Repo::App,
    );
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_carrys_detach_the_operator_moved_after_a_kill_is_named_and_abandoned() {
    the_operator_moves_a_checkout_killed_inside(
        "sync_linear_carrying",
        "detach-marked",
        ww("w1"),
        Repo::App,
    );
}

/// A sync whose replay's VCS process is killed between its two picks, as
/// `RWV_TEST_KILL_VCS` kills it: the sync stops naming its continue and its
/// abort, the checkout reads as a replay cut short, and `ending` ends it.
#[cfg(not(feature = "jj-engine"))]
fn a_replay_killed_between_its_picks(ending: Step) {
    let shape = shape("sync_linear");
    let mut steps = (shape.setup)();
    steps.push(Step::commit(&ww("w1"), Repo::App, "w1-app-2"));
    steps.push(Step::capture("before"));
    steps.push(settled(
        shape,
        Step::rwv_killing_vcs(&ww("w1"), SYNC, "replay:between:1")
            .expect(Exit::refuses_kind(RefusalKind::OpParked)),
    ));
    steps.push(
        Step::rwv(&ww("w1"), &["status"])
            .expect(Exit::Undecided)
            .claim(Claim::OutputContains("a replay write was cut short")),
    );
    steps.push(settled(shape, ending));
    steps.push(
        Step::rwv(&ww("w1"), &["status"])
            .expect(Exit::Undecided)
            .claim(Claim::OutputLacks("in progress")),
    );
    let report = scenario_runner::run(Scenario {
        name: "a replay killed between its picks",
        seed: default_seed(),
        steps,
    });
    let failed = failures(&report);
    assert!(failed.is_empty(), "{failed}");
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_replay_killed_between_its_picks_is_finished_by_its_continue() {
    a_replay_killed_between_its_picks(
        Step::rwv(&ww("w1"), SYNC_CONTINUE)
            .expect(Exit::Succeeds)
            .claim(Claim::OutputContains("finished the interrupted write")),
    );
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_replay_killed_between_its_picks_is_put_back_by_abort() {
    a_replay_killed_between_its_picks(
        Step::rwv(&ww("w1"), &["abort"])
            .expect(Exit::Succeeds)
            .claim(Claim::TipsAsCaptured("before"))
            .claim(Claim::BackupsAsCaptured {
                name: "before",
                kept: &["aborted-working-copy"],
            }),
    );
}

/// A landing into a workspace while another process writes a checkout
/// there, `rwv lock --commit` held once its commit is marked: the landing
/// refuses naming that write and that process, and writes nothing, then
/// lands once the write ends. `withheld` runs every process as on a
/// filesystem with no advisory locks, where the holder's pid decides.
#[cfg(not(feature = "jj-engine"))]
fn a_landing_beside_a_held_checkout(withheld: bool) {
    let shape = shape("land_linear");
    let env = |step: Step| match withheld {
        true => step.with_env("RWV_TEST_WITHHOLD", "advisory-lock"),
        false => step,
    };
    let mut steps = (shape.setup)();
    steps.push(Step::commit(&a(), Repo::Lib, "main-lib"));
    steps.push(env(Step::rwv_paused(
        &a(),
        &["lock", "--commit"],
        "commit-marked",
        "lock",
    )));
    steps.push(Step::capture("held"));
    steps.push(settled(
        shape,
        env(Step::rwv(&seat_w1(), LAND))
            .expect(Exit::refuses_kind(RefusalKind::CheckoutBusy))
            .claim(Claim::OutputContains("is running in"))
            .claim(Claim::TipsAsCaptured("held")),
    ));
    steps.push(Step::release("lock").expect(Exit::Succeeds));
    steps.push(settled(
        shape,
        env(Step::rwv(&seat_w1(), LAND)).expect(Exit::Succeeds),
    ));
    let report = scenario_runner::run(Scenario {
        name: "a landing beside a held checkout",
        seed: default_seed(),
        steps,
    });
    let failed = failures(&report);
    assert!(failed.is_empty(), "{failed}");
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_landing_beside_a_checkout_another_process_writes_refuses_it_as_busy() {
    a_landing_beside_a_held_checkout(false);
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_landing_beside_a_held_checkout_on_a_filesystem_without_locks_refuses_it_as_busy() {
    a_landing_beside_a_held_checkout(true);
}

/// A landing into a workspace whose checkout the VCS marks in use, as a
/// `git` running there marks it: the landing refuses naming the mark before
/// it writes anything, where it once composed the source and stopped at the
/// target's advance.
#[test]
fn a_landing_into_a_checkout_the_vcs_marks_in_use_refuses_before_it_writes() {
    let shape = shape("land_linear");
    let sandbox = Sandbox::new(default_seed());
    let set_up = scenario_runner::run_in(&sandbox, scenario_of(shape, "setup", (shape.setup)()));
    assert!(failures(&set_up).is_empty(), "{}", failures(&set_up));
    let lock = sandbox
        .place_root(&a())
        .join(APP)
        .join(".git")
        .join("index.lock");
    std::fs::write(&lock, "").unwrap();
    let report = scenario_runner::check_in(
        &sandbox,
        "a landing into a checkout the VCS marks in use",
        vec![
            Step::capture("held"),
            settled(
                shape,
                Step::rwv(&seat_w1(), LAND)
                    .expect(Exit::refuses_kind(RefusalKind::CheckoutBusy))
                    .claim(Claim::OutputContains("the VCS's in-use mark stands"))
                    .claim(Claim::TipsAsCaptured("held")),
            ),
        ],
    );
    let failed = failures(&report);
    assert!(failed.is_empty(), "{failed}");
}

/// A landing killed inside its advance, then another verb's `--continue`:
/// the verb is refused, and the landing's cut-short write is left for its own
/// `--continue` or abort.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_wrong_verbs_continue_leaves_the_operations_writes() {
    let shape = shape("land_linear");
    let mut steps = (shape.setup)();
    steps.push(settled(
        shape,
        Step::rwv_paused(&seat_w1(), LAND, "advance-marked", "held"),
    ));
    steps.push(Step::kill("held"));
    steps.push(
        Step::rwv(&seat_w1(), &["pull", "--continue"])
            .expect(Exit::refuses_kind(RefusalKind::ResumeContradictsRecord))
            .claim(Claim::OutputLacks("finished the interrupted write")),
    );
    steps.push(
        Step::rwv(&a(), &["status"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputContains("a advance write was cut short there")),
    );
    steps.push(settled(
        shape,
        Step::rwv(&seat_w1(), &["land", "--continue"]).expect(Exit::Succeeds),
    ));
    let report = scenario_runner::run(Scenario {
        name: "a wrong verb's continue leaves the operation's writes",
        seed: default_seed(),
        steps,
    });
    let failed = failures(&report);
    assert!(failed.is_empty(), "{failed}");
}
