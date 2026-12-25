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

/// Every ref but those the jj engine adds as it works: what jj keeps, and
/// rwv's own log.
fn every_ref(sb: &Sandbox) -> Vec<String> {
    [Repo::Proj, Repo::App, Repo::Lib, Repo::Docs]
        .map(|repo| {
            sb.git_ok(&primary_dir(sb, repo), &["for-each-ref"])
                .lines()
                .filter(|line| !line.contains("\trefs/jj/") && !line.contains("\trefs/rwv/log/"))
                .collect::<Vec<_>>()
                .join("\n")
        })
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
