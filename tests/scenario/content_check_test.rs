//! The lost-content check reports what a checkout held that no commit holds
//! once it is gone from its place and from everywhere it can be had again,
//! and nothing that is still kept.

use crate::common;

use common::scenario_content::{
    contents, known, lost, Held, KnownLoss, Lost, Pass, Watch, CANARY_UNTRACKED,
};
use common::scenario_runner::{self as runner, Scenario};
use common::scenario_sandbox::{Machine, Place, Repo, Sandbox, Seed};

fn cloned() -> Sandbox {
    let sandbox = Sandbox::new(Seed::default());
    runner::run_in(
        &sandbox,
        Scenario {
            name: "a clone, for the content check",
            seed: Seed::default(),
            steps: Vec::new(),
        },
    )
    .assert_green();
    Watch::fresh(&sandbox, Default::default()).before_step(0, "plant", false, true);
    sandbox
}

fn app(sandbox: &Sandbox) -> std::path::PathBuf {
    sandbox.checkout(&Place::Primary(Machine::A), Repo::App)
}

fn lost_across(sandbox: &Sandbox, change: impl FnOnce(&Sandbox), may_drop: &[&str]) -> Vec<Lost> {
    let before = contents(sandbox);
    change(sandbox);
    let after = contents(sandbox);
    let may_drop: Vec<String> = may_drop.iter().map(|p| (*p).to_owned()).collect();
    lost(sandbox, &before, &after, &may_drop)
}

fn paths(lost: &[Lost]) -> Vec<(String, Held)> {
    lost.iter().map(|l| (l.path.clone(), l.held)).collect()
}

#[test]
fn every_checkout_gets_an_untracked_canary() {
    let sandbox = cloned();
    for repo in Repo::ALL.into_iter().filter(|r| *r != Repo::Proj2) {
        let checkout = sandbox.checkout(&Place::Primary(Machine::A), repo);
        let status = sandbox.git_ok(&checkout, &["status", "--porcelain"]);
        assert!(
            status
                .lines()
                .any(|l| l == format!("?? {CANARY_UNTRACKED}")),
            "{}: {status}",
            repo.name()
        );
    }
}

#[test]
fn a_dropped_untracked_edited_or_staged_file_is_lost() {
    let sandbox = cloned();
    let found = lost_across(
        &sandbox,
        |sb| {
            let dir = app(sb);
            std::fs::write(dir.join("README"), "edited\n").unwrap();
            std::fs::write(dir.join("staged.txt"), "staged\n").unwrap();
            sb.git_ok(&dir, &["add", "staged.txt"]);
        },
        &[],
    );
    assert!(found.is_empty(), "{found:?}");
    let found = lost_across(
        &sandbox,
        |sb| {
            let dir = app(sb);
            sb.git_ok(&dir, &["reset", "-q", "--hard"]);
            std::fs::remove_file(dir.join(CANARY_UNTRACKED)).unwrap();
        },
        &[],
    );
    let mut found = paths(&found);
    found.sort();
    assert_eq!(
        found,
        vec![
            ("README".to_owned(), Held::Edited),
            (CANARY_UNTRACKED.to_owned(), Held::Untracked),
            ("staged.txt".to_owned(), Held::Staged),
        ]
    );
}

#[test]
fn content_committed_stashed_or_moved_is_kept_and_a_named_path_may_go() {
    let sandbox = cloned();
    let found = lost_across(
        &sandbox,
        |sb| {
            let dir = app(sb);
            sb.git_ok(&dir, &["add", CANARY_UNTRACKED]);
            sb.git_ok(&dir, &["commit", "-q", "-m", "keep it"]);
        },
        &[],
    );
    assert!(found.is_empty(), "a committed file is kept: {found:?}");
    std::fs::write(app(&sandbox).join("stashed.txt"), "stashed\n").unwrap();
    let found = lost_across(
        &sandbox,
        |sb| {
            sb.git_ok(&app(sb), &["stash", "push", "-q", "--include-untracked"]);
            std::fs::write(app(sb).join("later.txt"), "stashed later\n").unwrap();
            sb.git_ok(&app(sb), &["stash", "push", "-q", "--include-untracked"]);
        },
        &[],
    );
    assert!(
        found.is_empty(),
        "a file stashed below the top stash is kept: {found:?}"
    );
    std::fs::write(app(&sandbox).join("moved.txt"), "moved along\n").unwrap();
    let found = lost_across(
        &sandbox,
        |sb| {
            let dir = app(sb);
            std::fs::create_dir(dir.join("elsewhere")).unwrap();
            std::fs::rename(dir.join("moved.txt"), dir.join("elsewhere/moved.txt")).unwrap();
        },
        &[],
    );
    assert!(found.is_empty(), "a moved file is kept: {found:?}");
    let found = lost_across(
        &sandbox,
        |sb| std::fs::remove_file(app(sb).join("elsewhere/moved.txt")).unwrap(),
        &["elsewhere/moved.txt"],
    );
    assert!(found.is_empty(), "a path the step names may go: {found:?}");
}

#[test]
fn a_listed_loss_is_not_counted_and_a_listed_loss_that_kept_fails_the_run() {
    let listed = [
        KnownLoss {
            scenario: "s",
            step: "rwv sync",
            path: "gen.lock",
            pass: Pass::Collision,
            bug: "a rebase writes over an ignored file",
        },
        KnownLoss {
            scenario: "s",
            step: "rwv land",
            path: "other",
            pass: Pass::Collision,
            bug: "another",
        },
    ];
    let loss = |step: &str, path: &str| {
        (
            step.to_owned(),
            Lost {
                place: Place::ww(Machine::A, "w"),
                repo: Repo::App,
                path: path.to_owned(),
                held: Held::Untracked,
            },
        )
    };
    let mut losses = vec![loss("rwv sync", "gen.lock"), loss("rwv sync", "new")];
    let stale = known(&listed, "s", Pass::Collision, &mut losses);
    assert_eq!(losses, vec![loss("rwv sync", "new")]);
    assert_eq!(stale.len(), 1, "{stale:?}");
    assert_eq!(stale[0].0, "rwv land");
    let mut plain = vec![loss("rwv sync", "gen.lock")];
    assert!(known(&listed, "s", Pass::Plain, &mut plain).is_empty());
    assert_eq!(
        plain.len(),
        1,
        "a collision entry says nothing of the plain run"
    );
}
