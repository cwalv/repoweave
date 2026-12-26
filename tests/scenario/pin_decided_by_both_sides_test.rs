//! A member's pin both sides of a merge decided about: one took it back, or
//! removed the member, and the other moved the pin on. For a member followed
//! at its pin each verb asks before it moves anything, and an answer is not
//! asked for again. A member that is its branch is said, and never asked about.

use crate::common::scenario_invariants::LockSite;
use crate::common::scenario_runner as runner;
use crate::common::scenario_sandbox::{Machine, Place, Remote, Repo, Seed};
use crate::common::scenario_steps::{a, b, create, ww, LIB};
use repoweave::diagnosis::State;
use repoweave::manifest::Role;
use runner::{Claim, Exit, Forge, MergeHow, Scenario, Step};

#[derive(Clone, Copy)]
enum TakenBack {
    InTheFeature,
    InTheTarget,
}

fn run(name: &'static str, steps: Vec<Step>) {
    run_as(Role::Dependency, name, steps);
}

fn run_as(role: Role, name: &'static str, steps: Vec<Step>) {
    runner::run(Scenario {
        name,
        seed: Seed::default().role(Repo::Lib, role),
        steps,
    })
    .assert_fully_decided_green();
}

fn lib_moves_to(mark: &'static str) -> Step {
    Step::forge(Forge::Commit {
        repo: Repo::Lib,
        branch: "main",
        mark,
    })
}

fn pin_lib(at: &Place, rev: &'static str) -> Step {
    Step::rwv(at, &["member", "pin", LIB, rev, "--commit"])
        .expect(Exit::Succeeds)
        .may_rewind(&[Repo::Lib])
}

fn in_main() -> LockSite {
    LockSite::Checkout(a(), Repo::Proj, "main".to_owned())
}

fn in_main_of_b() -> LockSite {
    LockSite::Checkout(b(), Repo::Proj, "main".to_owned())
}

fn in_the_workweave() -> LockSite {
    LockSite::Checkout(ww("w"), Repo::Proj, "proj--w".to_owned())
}

fn pins_lib_on(site: LockSite) -> Claim {
    Claim::PinContains {
        site,
        member: Repo::Lib,
        mark: "lib-on",
    }
}

fn pins_before_lib_on(site: LockSite) -> Claim {
    Claim::PinLacks {
        site,
        member: Repo::Lib,
        mark: "lib-on",
    }
}

fn taken_back_and_moved_on(by: TakenBack) -> Vec<Step> {
    let (back, on) = match by {
        TakenBack::InTheFeature => (ww("w"), a()),
        TakenBack::InTheTarget => (a(), ww("w")),
    };
    vec![
        create("w"),
        pin_lib(&back, "HEAD~1"),
        lib_moves_to("lib-on"),
        Step::rwv(&on, &["fetch"]).expect(Exit::Succeeds),
        pin_lib(&on, "origin/main"),
        Step::commit(&ww("w"), Repo::App, "w-app"),
    ]
}

/// `verb` asks, moving nothing; the target's pin, run as printed, answers it.
fn asks(by: TakenBack, verb: &'static [&'static str]) {
    let site = match verb[0] {
        "land" => in_main(),
        _ => in_the_workweave(),
    };
    let mut steps = taken_back_and_moved_on(by);
    steps.extend([
        Step::rwv(&ww("w"), verb)
            .expect(Exit::refuses(Repo::Lib, State::PinUnmerged))
            .claim(Claim::OutputContains("took this pin back"))
            .claim(Claim::LocalStateUnchanged(a()))
            .claim(Claim::LocalStateUnchanged(ww("w"))),
        Step::rwv_printed(&ww("w"), "rwv member pin local/remotes/lib ")
            .expect(Exit::Succeeds)
            .may_rewind(&[Repo::Lib]),
        Step::rwv(&ww("w"), verb)
            .expect(Exit::Succeeds)
            .claim(match by {
                TakenBack::InTheFeature => pins_lib_on(site),
                TakenBack::InTheTarget => pins_before_lib_on(site),
            }),
    ]);
    run("a pin taken back and moved on is asked about", steps);
}

/// Neither pin contains the other: the one line printed, typed as it stands,
/// leaves nothing for the next verb to refuse.
#[test]
fn the_line_printed_over_pins_apart_leads_through_sync_and_land() {
    for verb in ["sync", "land"] {
        let lib_side = |how| {
            Step::forge(match how {
                None => Forge::Commit {
                    repo: Repo::Lib,
                    branch: "side",
                    mark: "lib-side",
                },
                Some(how) => Forge::Merge {
                    repo: Repo::Lib,
                    branch: "side",
                    how,
                },
            })
        };
        run(
            "the line printed over pins apart leads through sync and land",
            vec![
                create("w"),
                lib_side(None),
                lib_moves_to("lib-on"),
                lib_side(Some(MergeHow::Merge)),
                Step::rwv(&a(), &["fetch"]).expect(Exit::Succeeds),
                pin_lib(&a(), "origin/main~1"),
                pin_lib(&ww("w"), "origin/main^2"),
                Step::commit(&ww("w"), Repo::App, "w-app"),
                Step::rwv(&ww("w"), &[verb, "--history", "linear"])
                    .expect(Exit::refuses(Repo::Lib, State::PinUnmerged))
                    .claim(Claim::OutputContains("neither containing the other"))
                    .claim(Claim::OutputLacks("merge --no-ff"))
                    .claim(Claim::LocalStateUnchanged(a()))
                    .claim(Claim::LocalStateUnchanged(ww("w"))),
                Step::rwv_printed(&ww("w"), "rwv member pin local/remotes/lib ")
                    .expect(Exit::Succeeds)
                    .may_rewind(&[Repo::Lib]),
                Step::rwv(&ww("w"), &["sync", "--history", "linear"]).expect(Exit::Succeeds),
                Step::rwv(&ww("w"), &["land", "--history", "linear"])
                    .expect(Exit::Succeeds)
                    .claim(pins_lib_on(in_main())),
            ],
        );
    }
}

#[test]
fn land_asks_about_a_pin_the_target_took_back() {
    asks(TakenBack::InTheTarget, &["land", "--history", "linear"]);
}

#[test]
fn land_asks_about_a_pin_the_feature_took_back() {
    asks(TakenBack::InTheFeature, &["land", "--history", "linear"]);
}

#[test]
fn sync_asks_about_a_pin_the_target_took_back() {
    asks(TakenBack::InTheTarget, &["sync", "--history", "linear"]);
}

#[test]
fn sync_asks_about_a_pin_the_feature_took_back() {
    asks(TakenBack::InTheFeature, &["sync", "--history", "linear"]);
}

#[test]
fn a_merging_sync_asks_about_a_pin_the_target_took_back() {
    asks(TakenBack::InTheTarget, &["sync", "--history", "merge"]);
}

/// Two project commits of the workweave each moved the pin, and `main` took
/// it back. Its pin taken in and the workweave's put on it again, the pin is
/// one side's change: no replay, sync or landing asks.
fn moved_on_twice_and_kept(history: &'static str) {
    let sync = || {
        Step::rwv(&ww("w"), &["sync"])
            .expect(Exit::Succeeds)
            .may_rewind(&[Repo::Lib])
    };
    run(
        "a pin moved on twice is kept once the one taken back is taken in",
        vec![
            Step::rwv(&a(), &["branch", "set-history", history]).expect(Exit::Succeeds),
            create("w"),
            pin_lib(&a(), "HEAD~1"),
            lib_moves_to("lib-mid"),
            Step::rwv(&ww("w"), &["fetch"]).expect(Exit::Succeeds),
            pin_lib(&ww("w"), "origin/main"),
            lib_moves_to("lib-on"),
            Step::rwv(&ww("w"), &["fetch"]).expect(Exit::Succeeds),
            pin_lib(&ww("w"), "origin/main"),
            Step::commit(&ww("w"), Repo::App, "w-app"),
            Step::rwv(&ww("w"), &["land"])
                .expect(Exit::refuses(Repo::Lib, State::PinUnmerged))
                .claim(Claim::OutputInOrder(&[
                    "keep this side's",
                    "rwv member pin local/remotes/lib ",
                    "rwv sync",
                    "rwv member pin local/remotes/lib ",
                ])),
            pin_lib(&ww("w"), "origin/main~3"),
            sync().claim(pins_before_lib_on(in_the_workweave())),
            pin_lib(&ww("w"), "origin/main"),
            sync().claim(pins_lib_on(in_the_workweave())),
            Step::rwv(&ww("w"), &["land"])
                .expect(Exit::Succeeds)
                .claim(pins_lib_on(in_main())),
        ],
    );
}

#[test]
fn a_pin_moved_on_twice_is_kept_once_the_one_taken_back_is_replayed_onto() {
    moved_on_twice_and_kept("linear");
}

#[test]
fn a_pin_moved_on_twice_is_kept_once_the_one_taken_back_is_merged() {
    moved_on_twice_and_kept("merge");
}

#[test]
fn pull_merge_upstream_asks_about_a_pin_taken_back_here() {
    let pull = || Step::rwv(&b(), &["pull", "--merge-upstream"]);
    run(
        "pull --merge-upstream asks about a pin taken back here",
        vec![
            Step::new_machine(Machine::B),
            pin_lib(&b(), "HEAD~1"),
            lib_moves_to("lib-on"),
            Step::rwv(&a(), &["fetch"]).expect(Exit::Succeeds),
            pin_lib(&a(), "origin/main"),
            Step::git(&a(), Repo::Proj, &["push", "origin", "main"])
                .pushes(Remote::origin(Repo::Proj), "main"),
            pull()
                .expect(Exit::refuses(Repo::Lib, State::PinUnmerged))
                .claim(Claim::OutputContains("took this pin back"))
                .claim(Claim::OutputInOrder(&[
                    "keep this side's",
                    "rwv member pin local/remotes/lib ",
                    "rwv pull --merge-upstream",
                    "rwv member pin local/remotes/lib ",
                ])),
            Step::rwv_printed(&b(), "rwv member pin local/remotes/lib ").expect(Exit::Succeeds),
            pull()
                .expect(Exit::Succeeds)
                .claim(pins_lib_on(in_main_of_b())),
            pin_lib(&b(), "origin/main~2"),
            pull()
                .expect(Exit::Succeeds)
                .may_rewind(&[Repo::Lib])
                .claim(pins_before_lib_on(in_main_of_b())),
        ],
    );
}

fn asks_about_a_removal(verb: &'static [&'static str]) {
    run(
        "a member the target removed and the feature moved is asked about",
        vec![
            create("w"),
            lib_moves_to("lib-on"),
            Step::rwv(&ww("w"), &["fetch"]).expect(Exit::Succeeds),
            pin_lib(&ww("w"), "origin/main"),
            Step::rwv(&a(), &["member", "remove", LIB]).expect(Exit::Succeeds),
            Step::commit(&ww("w"), Repo::App, "w-app"),
            Step::rwv(&ww("w"), verb)
                .expect(Exit::refuses(Repo::Lib, State::PinUnmerged))
                .claim(Claim::OutputContains("removed it"))
                .claim(Claim::LocalStateUnchanged(a()))
                .claim(Claim::LocalStateUnchanged(ww("w"))),
            Step::rwv_printed(&ww("w"), "rwv member remove local/remotes/lib")
                .expect(Exit::Succeeds),
            Step::rwv(&ww("w"), verb).expect(Exit::Succeeds),
        ],
    );
}

#[test]
fn land_asks_about_a_member_the_target_removed() {
    asks_about_a_removal(&["land", "--history", "linear"]);
}

#[test]
fn sync_asks_about_a_member_the_target_removed() {
    asks_about_a_removal(&["sync", "--history", "linear"]);
}

/// The pin of a checkout on no branch takes the checkout along, so no later
/// lock moves it on.
#[test]
fn a_pin_taken_back_in_a_workweave_takes_the_checkout_along() {
    run(
        "a pin taken back in a workweave takes the checkout along",
        vec![
            create("w"),
            pin_lib(&ww("w"), "HEAD~1").claim(Claim::AtPin {
                at: ww("w"),
                repo: Repo::Lib,
            }),
            lib_moves_to("lib-on"),
            Step::rwv(&ww("w"), &["fetch"]).expect(Exit::Succeeds),
            pin_lib(&ww("w"), "origin/main"),
            pin_lib(&ww("w"), "HEAD~1").claim(Claim::AtPin {
                at: ww("w"),
                repo: Repo::Lib,
            }),
            lock(&ww("w")).claim(pins_before_lib_on(in_the_workweave())),
        ],
    );
}

fn lock(at: &Place) -> Step {
    Step::rwv(at, &["lock", "--commit"]).expect(Exit::Succeeds)
}

/// `lib` gains `lib-1` and, by a merge commit, `lib-on`.
fn lib_gains_two_and_a_merge() -> Vec<Step> {
    let git = |args: &[&str]| Step::git(&a(), Repo::Lib, args);
    vec![
        Step::commit(&a(), Repo::Lib, "lib-1"),
        git(&["switch", "-q", "-c", "side"]),
        Step::commit(&a(), Repo::Lib, "lib-on"),
        git(&["switch", "-q", "main"]),
        git(&["merge", "-q", "--no-ff", "--no-edit", "side"]),
        git(&["branch", "-q", "-d", "side"]),
        lock(&a()),
    ]
}

/// The line `verb` printed at `at`, run as printed: what was taken back
/// leaves the content `site` pins.
fn take_the_change_back(at: &Place, site: impl Fn() -> LockSite) -> Vec<Step> {
    let holds = |path, has, present| Claim::PinFile {
        site: site(),
        member: Repo::Lib,
        path,
        has,
        present,
    };
    vec![
        Step::rwv_printed_quoted(at, "git ", "revert").expect(Exit::Succeeds),
        Step::rwv_printed_quoted(at, "rwv ", "lock --commit")
            .expect(Exit::Succeeds)
            .claim(holds("lib-1.txt", "lib-1", false))
            .claim(holds("lib-on.txt", "lib-on", false))
            .claim(holds("w-lib.txt", "w-lib", true)),
    ]
}

fn taken_back_under_own_work() -> Vec<Step> {
    let mut steps = lib_gains_two_and_a_merge();
    steps.extend([
        create("w"),
        Step::commit(&ww("w"), Repo::Lib, "w-lib"),
        lock(&ww("w")),
        pin_lib(&a(), "HEAD~2").claim(pins_before_lib_on(in_main())),
    ]);
    steps
}

fn says_what_comes_again(verb: &'static [&'static str]) {
    let site = || match verb[0] {
        "land" => in_main(),
        _ => in_the_workweave(),
    };
    let mut steps = taken_back_under_own_work();
    steps.extend([Step::rwv(&ww("w"), verb)
        .expect(Exit::Succeeds)
        .claim(Claim::OutputOnce("'main' took its pin back from "))
        .claim(pins_lib_on(site()))]);
    steps.extend(match verb[0] {
        "land" => take_the_change_back(&a(), in_main),
        _ => take_the_change_back(&ww("w"), in_the_workweave),
    });
    run_as(Role::Owned, "what main took back comes again", steps);
}

#[test]
fn land_says_what_the_target_took_back_comes_again() {
    says_what_comes_again(&["land", "--history", "linear"]);
}

/// The printed lines name the target's checkout, which outlives the workweave.
#[test]
fn a_landing_that_retires_its_workweave_says_what_comes_again() {
    says_what_comes_again(&["land", "--history", "linear", "--retire"]);
}

#[test]
fn a_landing_into_a_branch_checked_out_nowhere_names_the_branch() {
    let mut steps = taken_back_under_own_work();
    steps.extend([
        Step::rwv(&a(), &["branch", "create", "aside", "--target", "main"]).expect(Exit::Succeeds),
        Step::rwv(&ww("w"), &["land", "--history", "linear"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputContains(
                "To take the change itself back, in a checkout of main: `git revert ",
            )),
    ]);
    run_as(
        Role::Owned,
        "a landing into a branch checked out nowhere names the branch",
        steps,
    );
}

#[test]
fn sync_says_what_the_target_took_back_comes_again() {
    says_what_comes_again(&["sync", "--history", "linear"]);
}

#[test]
fn a_merging_sync_says_what_the_target_took_back_comes_again() {
    says_what_comes_again(&["sync", "--history", "merge"]);
}

#[test]
fn pull_merge_upstream_says_what_the_upstream_took_back_comes_again() {
    let push = |repo| {
        Step::git(&a(), repo, &["push", "origin", "main"]).pushes(Remote::origin(repo), "main")
    };
    let mut steps = lib_gains_two_and_a_merge();
    steps.extend([
        push(Repo::Lib),
        push(Repo::Proj),
        Step::new_machine(Machine::B),
        pin_lib(&a(), "HEAD~2"),
        push(Repo::Proj).may_rewind(&[Repo::Lib]),
        Step::commit(&b(), Repo::Lib, "w-lib"),
        lock(&b()),
        Step::rwv(&b(), &["pull", "--merge-upstream"])
            .expect(Exit::Succeeds)
            .claim(Claim::OutputOnce("took its pin back from "))
            .claim(pins_lib_on(in_main_of_b())),
    ]);
    steps.extend(take_the_change_back(&b(), in_main_of_b));
    run_as(
        Role::Owned,
        "what the upstream took back comes again",
        steps,
    );
}
