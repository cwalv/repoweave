//! What one `rwv doctor` run opens: a bare run in a seat reads that seat, the
//! git it starts counted from git's own trace so the count holds on any host.

#![cfg(unix)]

use std::path::{Path, PathBuf};

use crate::common;
use common::scenario_runner::{self as runner, Exit, Scenario, Step};
use common::scenario_sandbox::{Machine, Place, Repo, Sandbox, SecondProject, Seed};
use common::scenario_steps::{a, create, ww};
use repoweave::path_spelling::CanonicalPath;

struct Weave {
    sb: Sandbox,
    seat: PathBuf,
    sibling: PathBuf,
    other_project: PathBuf,
}

fn other(name: &str) -> Place {
    Place::Workweave(Machine::A, Repo::Proj2, name.to_owned())
}

fn weave() -> Weave {
    let seed = Seed::default()
        .history("linear")
        .second_project(SecondProject {
            branch: "main",
            also: &[],
        });
    let sb = Sandbox::new(seed.clone());
    runner::run_in(
        &sb,
        Scenario {
            name: "a seat, a sibling seat and another project's seat",
            seed,
            steps: vec![
                Step::clone_project(Machine::A, Repo::Proj2).expect(Exit::Succeeds),
                create("w1"),
                create("w2"),
                Step::rwv(&a(), &["workweave", "create", "--project", "proj2", "w1"])
                    .expect(Exit::Succeeds),
            ],
        },
    )
    .assert_green();
    Weave {
        seat: sb.place_root(&ww("w1")),
        sibling: sb.place_root(&ww("w2")),
        other_project: sb.place_root(&other("w1")),
        sb,
    }
}

/// The directories a git started by `rwv <args>` at `at` ran in.
fn git_ran_in(sb: &Sandbox, at: &Path, args: &[&str]) -> Vec<PathBuf> {
    let trace = sb.root.join("trace2");
    let _ = std::fs::remove_file(&trace);
    let out = sb
        .rwv_command(at, args)
        .env("GIT_TRACE2_EVENT", &trace)
        .output()
        .unwrap();
    assert!(
        out.status.code().is_some_and(|code| code <= 1),
        "{}",
        common::cli::describe(&out)
    );
    let mut dirs: Vec<PathBuf> = std::fs::read_to_string(&trace)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event["event"] == "def_repo")
        .filter_map(|event| event["worktree"].as_str().map(PathBuf::from))
        .map(|dir| CanonicalPath::of(&dir).as_path().to_path_buf())
        .collect();
    dirs.sort();
    dirs
}

fn started_under(dirs: &[PathBuf], root: &Path) -> usize {
    let root = CanonicalPath::of(root);
    dirs.iter()
        .filter(|dir| root.contains(&CanonicalPath::of(dir)))
        .count()
}

fn kinds(sb: &Sandbox, at: &Path, args: &[&str]) -> Vec<(String, String)> {
    let mut all = vec!["doctor", "--json"];
    all.extend_from_slice(args);
    let out = sb.rwv_command(at, &all).output().unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("doctor --json: {e}\n{}", common::cli::describe(&out)));
    doc["violations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            (
                v["kind"].as_str().unwrap().to_owned(),
                v["workweave"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

fn edit_member(root: &Path, repo: Repo) {
    let file = common::under(root, &repo.rel_path()).join("README");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{text}edited\n")).unwrap();
}

/// A bare `rwv doctor` in a seat starts no git in a sibling seat of its project
/// or in any workweave of another project, and does read the seat.
#[test]
fn a_bare_doctor_in_a_seat_runs_no_git_in_a_sibling_seat_or_another_projects_workweave() {
    let w = weave();
    let ran = git_ran_in(&w.sb, &w.seat, &["doctor"]);
    assert!(
        started_under(&ran, &w.seat) > 0,
        "doctor read nothing in its own seat: {ran:?}"
    );
    assert_eq!(started_under(&ran, &w.sibling), 0, "{ran:?}");
    assert_eq!(started_under(&ran, &w.other_project), 0, "{ran:?}");
}

/// The seat's own state still reports in a bare run, and a sibling seat's does
/// not.
#[test]
fn a_bare_doctor_in_a_seat_reports_the_seats_own_defect() {
    let w = weave();
    edit_member(&w.seat, Repo::App);
    edit_member(&w.sibling, Repo::Lib);
    let found = kinds(&w.sb, &w.seat, &[]);
    assert!(
        found.iter().any(|(kind, _)| kind == "working-tree-drift"),
        "{found:?}"
    );
    assert!(
        !found.iter().any(|(_, workweave)| workweave == "proj--w2"),
        "{found:?}"
    );
}

/// `--all` from the primary reads every workweave of every project, and
/// finds a defect planted in a sibling seat and one planted in another
/// project's workweave; a bare run there finds the first only.
#[test]
fn doctor_all_finds_a_defect_in_a_sibling_seat_and_in_another_project() {
    let w = weave();
    edit_member(&w.sibling, Repo::App);
    edit_member(&w.other_project, Repo::Lib);
    let primary = w.sb.place_root(&a());

    let ran = git_ran_in(&w.sb, &primary, &["doctor", "--all"]);
    assert!(started_under(&ran, &w.sibling) > 0, "{ran:?}");
    assert!(started_under(&ran, &w.other_project) > 0, "{ran:?}");
    let found = kinds(&w.sb, &primary, &["--all"]);
    let drift_in = |dir: &Path| {
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        found
            .iter()
            .any(|(kind, workweave)| kind == "working-tree-drift" && *workweave == name)
    };
    assert!(drift_in(&w.sibling), "{found:?}");
    assert!(drift_in(&w.other_project), "{found:?}");

    let bare = kinds(&w.sb, &primary, &[]);
    assert!(
        bare.iter()
            .any(|(kind, workweave)| kind == "working-tree-drift" && workweave == "proj--w2"),
        "{bare:?}"
    );
    assert!(
        !bare.iter().any(|(_, workweave)| workweave == "proj2--w1"),
        "{bare:?}"
    );
    let ran = git_ran_in(&w.sb, &primary, &["doctor"]);
    assert_eq!(started_under(&ran, &w.other_project), 0, "{ran:?}");
}

/// The history two projects record for a member they share is judged against
/// every project's live branches, so a bare run in a seat of one reports a
/// disagreement the other project makes.
#[test]
fn a_bare_doctor_in_a_seat_reports_a_history_disagreement_with_another_project() {
    let w = weave();
    let primary = w.sb.place_root(&a());
    let out =
        w.sb.rwv_command(
            &primary,
            &[
                "branch",
                "set-history",
                "--project",
                "proj2",
                "merge",
                "--repo",
                &Repo::Lib.rel_path(),
            ],
        )
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let found = kinds(&w.sb, &w.seat, &[]);
    assert!(
        found.iter().any(|(kind, _)| kind == "history-disagreement"),
        "{found:?}"
    );
}
