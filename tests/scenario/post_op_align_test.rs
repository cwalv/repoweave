//! The alignment `rwv sync` and `rwv land` run once their record is gone
//! visits only the members the operation moved or re-pinned: a member neither
//! changed is not aligned again, and one whose pin the target moved is.
//!
//! `docs` is a `dependency` member, so aligning its seat checkout, whose
//! declared branch the primary has checked out, prints that it stays at its
//! pin on no branch; nothing else these verbs run prints a line naming it.

use crate::common;
use common::scenario_runner::{self as runner, Exit, Scenario, Step};
use common::scenario_sandbox::{Repo, Sandbox, Seed};
use common::scenario_steps::{a, create, ww};
use repoweave::manifest::Role;

fn run(sb: &Sandbox, args: &[&str]) -> String {
    let out = sb.rwv(&sb.place_root(&ww("w")), args);
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "rwv {args:?} failed:\n{said}");
    said
}

fn subject(sb: &Sandbox, repo: Repo) -> String {
    let dir = sb.place_root(&ww("w")).join(repo.rel_path());
    sb.git_ok(&dir, &["log", "-1", "--format=%s"])
        .trim()
        .to_owned()
}

#[test]
fn sync_and_land_align_only_what_they_moved_or_re_pinned() {
    let seed = || {
        Seed::default()
            .history("linear")
            .role(Repo::Docs, Role::Dependency)
    };
    let sb = Sandbox::new(seed());
    runner::run_in(
        &sb,
        Scenario {
            name: "a seat behind a main that re-pinned lib",
            seed: seed(),
            steps: vec![
                create("w"),
                Step::commit(&ww("w"), Repo::App, "w-app"),
                Step::rwv(&ww("w"), &["lock", "--commit"]).expect(Exit::Succeeds),
                Step::commit(&a(), Repo::Lib, "main-lib"),
                Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
            ],
        },
    )
    .assert_green();
    let docs = Repo::Docs.rel_path();

    let synced = run(&sb, &["sync"]);
    assert!(
        !synced.contains(&docs),
        "sync aligned docs, which nothing changed:\n{synced}"
    );
    assert_eq!(
        subject(&sb, Repo::Lib),
        "main-lib",
        "sync left lib off its new pin"
    );

    let primary = sb.place_root(&a());
    sb.git_ok(
        &primary.join(Repo::Lib.rel_path()),
        &["commit", "-q", "--allow-empty", "-m", "main-lib-2"],
    );
    let relocked = sb.rwv(&primary, &["lock", "--commit"]);
    assert!(relocked.status.success(), "main's relock failed");

    let landed = run(&sb, &["land"]);
    assert!(
        !landed.contains(&docs),
        "land aligned the source's docs, which nothing changed:\n{landed}"
    );
    assert_eq!(
        subject(&sb, Repo::Lib),
        "main-lib-2",
        "land left the source's lib off its new pin"
    );
}
