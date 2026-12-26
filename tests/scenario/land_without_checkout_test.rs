//! A landing from a workweave where a member's checkout was deleted. Where
//! the feature holds a commit of that member its target lacks, the landing
//! refuses before it writes, and `rwv update` then `rwv land` lands it. Where
//! it holds none, the landing goes through with the checkout still gone.

use crate::common;
use common::scenario_runner::{self as runner, Exit, Scenario, Step};
use common::scenario_sandbox::{Repo, Sandbox, Seed};
use common::scenario_steps::{a, create, ww};
use repoweave::manifest::Role;
use repoweave::refusal::RefusalKind;
use std::path::PathBuf;

fn sandbox(steps: Vec<Step>) -> Sandbox {
    let seed = || {
        Seed::default()
            .history("linear")
            .role(Repo::Docs, Role::Dependency)
    };
    let sb = Sandbox::new(seed());
    runner::run_in(
        &sb,
        Scenario {
            name: "a seat whose member checkout is about to be deleted",
            seed: seed(),
            steps,
        },
    )
    .assert_green();
    sb
}

fn in_seat(args: &[&str]) -> Step {
    Step::rwv(&ww("w"), args).expect(Exit::Succeeds)
}

fn main_commits(repo: Repo, mark: &'static str) -> [Step; 2] {
    [
        Step::commit(&a(), repo, mark),
        Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
    ]
}

fn seat_dir(sb: &Sandbox, repo: Repo) -> PathBuf {
    sb.place_root(&ww("w")).join(repo.rel_path())
}

fn primary_dir(sb: &Sandbox, repo: Repo) -> PathBuf {
    sb.place_root(&a()).join(repo.rel_path())
}

/// Lands from the seat, which refuses over `gone` alone and writes nothing.
fn assert_refuses_naming(sb: &Sandbox, land: &[&str], gone: Repo) {
    let before = every_ref(sb);
    let out = sb.rwv(&sb.place_root(&ww("w")), land);
    let said = common::cli::refused(&out, RefusalKind::WorkweaveDrift);
    assert!(said.contains("`rwv update`"), "{said}");
    for repo in Repo::MEMBERS {
        assert_eq!(said.contains(&repo.rel_path()), repo == gone, "{said}");
    }
    assert_eq!(every_ref(sb), before, "the refused landing moved a ref");
    assert!(!seat_dir(sb, gone).exists());
}

fn rwv_in_seat(sb: &Sandbox, args: &[&str]) -> (Option<i32>, String) {
    let out = sb.rwv(&sb.place_root(&ww("w")), args);
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code(), said)
}

fn delete_checkout(sb: &Sandbox, repo: Repo) {
    std::fs::remove_dir_all(seat_dir(sb, repo)).unwrap();
}

fn every_ref(sb: &Sandbox) -> Vec<String> {
    [Repo::Proj, Repo::App, Repo::Lib, Repo::Docs]
        .map(|repo| sb.git_ok(&primary_dir(sb, repo), &["for-each-ref"]))
        .to_vec()
}

fn subjects(sb: &Sandbox, repo: Repo, rev: &str) -> String {
    sb.git_ok(&primary_dir(sb, repo), &["log", "--format=%s", rev])
}

fn main_pin(sb: &Sandbox, repo: Repo) -> String {
    let lock = sb.git_ok(&primary_dir(sb, Repo::Proj), &["show", "main:rwv.lock"]);
    let lock: serde_json::Value = serde_json::from_str(&lock).unwrap();
    lock["repositories"][repo.rel_path()]["version"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn assert_main_holds_its_pin(sb: &Sandbox, repo: Repo) {
    let pin = main_pin(sb, repo);
    sb.git_ok(
        &primary_dir(sb, repo),
        &["merge-base", "--is-ancestor", &pin, "main"],
    );
}

fn assert_refuses_then_lands_once_updated(steps: Vec<Step>, land: &[&str]) {
    let sb = sandbox(steps);
    delete_checkout(&sb, Repo::App);
    let before = every_ref(&sb);

    assert_refuses_naming(&sb, land, Repo::App);

    let (code, said) = rwv_in_seat(&sb, &["update"]);
    assert_eq!(code, Some(0), "{said}");
    assert_eq!(
        sb.git_ok(&seat_dir(&sb, Repo::App), &["branch", "--show-current"])
            .trim(),
        "proj--w"
    );
    assert_eq!(every_ref(&sb), before, "`rwv update` moved a ref");

    let (code, said) = rwv_in_seat(&sb, land);
    assert_eq!(code, Some(0), "{said}");
    assert!(subjects(&sb, Repo::App, "main").contains("w-app"), "{said}");
    assert_main_holds_its_pin(&sb, Repo::App);
}

fn synced_work() -> Vec<Step> {
    let mut steps = vec![
        create("w"),
        Step::commit(&ww("w"), Repo::App, "w-app"),
        in_seat(&["lock", "--commit"]),
    ];
    steps.extend(main_commits(Repo::App, "main-app"));
    steps.push(in_seat(&["sync"]).may_rewrite(&[Repo::App, Repo::Proj]));
    steps
}

#[test]
fn a_member_holding_locked_work_refuses_the_landing() {
    assert_refuses_then_lands_once_updated(synced_work(), &["land"]);
}

#[test]
fn a_member_holding_locked_work_refuses_a_retiring_landing() {
    assert_refuses_then_lands_once_updated(synced_work(), &["land", "--retire"]);
}

#[test]
fn a_member_holding_work_no_lock_pins_refuses_the_landing() {
    assert_refuses_then_lands_once_updated(
        vec![
            create("w"),
            Step::commit(&ww("w"), Repo::App, "w-app"),
            Step::commit(&ww("w"), Repo::Lib, "w-lib"),
        ],
        &["land"],
    );
}

#[test]
fn a_dependency_re_pinned_off_its_branch_refuses_the_landing() {
    let sb = sandbox(vec![create("w")]);
    let docs = seat_dir(&sb, Repo::Docs);
    sb.git_ok(&docs, &["commit", "-q", "--allow-empty", "-m", "w-docs"]);
    let own = sb.git_ok(&docs, &["rev-parse", "HEAD"]);
    let (code, said) = rwv_in_seat(
        &sb,
        &[
            "member",
            "pin",
            &Repo::Docs.rel_path(),
            own.trim(),
            "--commit",
        ],
    );
    assert_eq!(code, Some(0), "{said}");
    delete_checkout(&sb, Repo::Docs);
    assert_refuses_naming(
        &sb,
        &["land", "--allow-member-change", &Repo::Docs.rel_path()],
        Repo::Docs,
    );
}

fn assert_lands_without(steps: Vec<Step>, gone: Repo) {
    let sb = sandbox(steps);
    delete_checkout(&sb, gone);
    let (code, said) = rwv_in_seat(&sb, &["land"]);
    assert_eq!(code, Some(0), "{gone:?}: {said}");
    assert!(subjects(&sb, Repo::App, "main").contains("w-app"), "{said}");
    assert_main_holds_its_pin(&sb, gone);
}

fn app_work() -> Vec<Step> {
    vec![
        create("w"),
        Step::commit(&ww("w"), Repo::App, "w-app"),
        in_seat(&["lock", "--commit"]),
    ]
}

#[test]
fn a_member_the_feature_left_alone_does_not_stop_the_landing() {
    assert_lands_without(app_work(), Repo::Lib);
    assert_lands_without(app_work(), Repo::Docs);
}

#[test]
fn a_member_only_the_target_moved_does_not_stop_the_landing() {
    let mut steps = app_work();
    steps.extend(main_commits(Repo::Lib, "main-lib"));
    assert_lands_without(steps, Repo::Lib);
}

#[test]
fn a_member_whose_work_has_landed_does_not_stop_the_next_landing() {
    let mut steps = vec![create("w"), Step::commit(&ww("w"), Repo::Lib, "w-lib")];
    steps.extend([
        in_seat(&["lock", "--commit"]),
        in_seat(&["land"]),
        Step::commit(&ww("w"), Repo::App, "w-app"),
        in_seat(&["lock", "--commit"]),
    ]);
    assert_lands_without(steps, Repo::Lib);
}

/// What stood in the target's checkout before somebody deleted it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Held {
    Nothing,
    AStagedEdit,
    AStoppedMerge,
    ACommitOnNoBranch,
}

/// `w` and `x`, `x` holding a commit of `app` and of `lib` to land into `w`.
fn target_and_seat() -> Sandbox {
    sandbox(vec![
        create("w"),
        create("x"),
        Step::commit(&ww("x"), Repo::App, "x-app"),
        Step::commit(&ww("x"), Repo::Lib, "x-lib"),
        Step::rwv(&ww("x"), &["lock", "--commit"]).expect(Exit::Succeeds),
    ])
}

/// Leaves `held` in `w`'s checkout of `repo`, then deletes the checkout.
fn delete_holding(sb: &Sandbox, repo: Repo, held: Held) {
    let dir = seat_dir(sb, repo);
    let git = |args: &[&str]| sb.git_ok(&dir, args);
    match held {
        Held::Nothing => {}
        Held::AStagedEdit => {
            std::fs::write(dir.join("README"), "staged\n").unwrap();
            git(&["add", "README"]);
        }
        Held::AStoppedMerge => {
            git(&["branch", "side"]);
            git(&["switch", "-q", "side"]);
            git(&["commit", "-q", "--allow-empty", "-m", "side"]);
            git(&["switch", "-q", "proj--w"]);
            git(&["merge", "-q", "--no-ff", "--no-commit", "side"]);
        }
        Held::ACommitOnNoBranch => {
            git(&["switch", "-q", "--detach"]);
            git(&["commit", "-q", "--allow-empty", "-m", "only here"]);
        }
    }
    delete_checkout(sb, repo);
}

fn rwv_in_x(sb: &Sandbox, args: &[&str]) -> (Option<i32>, String) {
    let out = sb.rwv(&sb.place_root(&ww("x")), args);
    let said = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
    (out.status.code(), said)
}

const INTO_W: [&str; 3] = ["land", "--target", "proj--w"];

#[test]
fn a_deleted_checkout_of_the_target_is_made_again_and_moved() {
    let sb = target_and_seat();
    delete_holding(&sb, Repo::App, Held::Nothing);
    let (code, said) = rwv_in_x(&sb, &INTO_W);
    assert_eq!(code, Some(0), "{said}");
    assert!(
        subjects(&sb, Repo::App, "proj--w").contains("x-app"),
        "{said}"
    );
    let status = sb.git_ok(
        &seat_dir(&sb, Repo::App),
        &["status", "--short", "--branch"],
    );
    assert_eq!(status.trim(), "## proj--w", "{said}");
}

/// The landing says it moved the target only where it did: a checkout that
/// comes back with work in it stops the landing as one that stands would.
#[test]
fn a_deleted_checkout_of_the_target_that_held_work_stops_the_landing() {
    for held in [
        Held::AStagedEdit,
        Held::AStoppedMerge,
        Held::ACommitOnNoBranch,
    ] {
        let sb = target_and_seat();
        delete_holding(&sb, Repo::App, held);
        let before = every_ref(&sb)[0].clone();
        let (code, said) = rwv_in_x(&sb, &INTO_W);
        assert_eq!(code, Some(1), "{held:?}: {said}");
        assert!(said.contains("brought back from"), "{held:?}: {said}");
        assert!(!said.contains("land: done"), "{held:?}: {said}");
        assert!(
            !subjects(&sb, Repo::App, "proj--w").contains("x-app"),
            "{held:?}: {said}"
        );
        assert!(
            !subjects(&sb, Repo::Proj, "proj--w").contains("x-app"),
            "{held:?}: {before}"
        );
        let app = seat_dir(&sb, Repo::App);
        match held {
            Held::AStagedEdit => {
                assert_eq!(sb.git_ok(&app, &["status", "--short"]), "M  README");
                sb.git_ok(&app, &["stash", "push", "-q"]);
                let (code, said) = rwv_in_x(&sb, &["land", "--continue"]);
                assert_eq!(code, Some(0), "{said}");
                assert!(
                    subjects(&sb, Repo::App, "proj--w").contains("x-app"),
                    "{said}"
                );
                assert!(!sb.git_ok(&app, &["stash", "list"]).is_empty(), "{said}");
            }
            Held::AStoppedMerge => {
                sb.git_ok(&app, &["rev-parse", "--verify", "MERGE_HEAD"]);
            }
            _ => assert_eq!(
                sb.git_ok(&app, &["log", "-1", "--format=%s"]).trim(),
                "only here"
            ),
        }
    }
}

/// `app` was made again and moved before `lib` stopped the landing.
#[test]
fn an_abort_puts_back_the_branch_moved_in_a_checkout_the_landing_made_again() {
    let sb = target_and_seat();
    let tips = || {
        [Repo::Proj, Repo::App, Repo::Lib].map(|repo| {
            sb.git_ok(
                &primary_dir(&sb, repo),
                &["rev-parse", "proj--w", "proj--x"],
            )
        })
    };
    let before = tips();
    delete_holding(&sb, Repo::App, Held::Nothing);
    delete_holding(&sb, Repo::Lib, Held::AStagedEdit);
    let (code, said) = rwv_in_x(&sb, &INTO_W);
    assert_eq!(code, Some(1), "{said}");
    sb.git_ok(&seat_dir(&sb, Repo::Lib), &["stash", "push", "-q"]);
    let (code, aborted) = rwv_in_x(&sb, &["abort"]);
    assert_eq!(code, Some(0), "{said}\n{aborted}");
    assert_eq!(tips(), before, "{said}\n{aborted}");
}
