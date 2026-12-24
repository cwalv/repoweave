//! What one `rwv doctor` run opens: a bare run in a seat reads that seat and a
//! bare run in the primary reads the primary, the git it starts counted from
//! git's own trace so the count holds on any host.

#![cfg(unix)]

use std::path::{Path, PathBuf};

use crate::common;
use common::scenario_runner::{self as runner, Exit, Scenario, Step};
use common::scenario_sandbox::{Machine, Place, Repo, Sandbox, SecondProject, Seed};
use common::scenario_steps::{a, create, ww};
#[cfg(not(feature = "jj-engine"))]
use common::spawn_count::some_git_started;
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
    weave_of(Seed::default().history("linear"))
}

fn weave_of(seed: Seed) -> Weave {
    let seed = seed.second_project(SecondProject {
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

/// How many `git status` each directory had run in it by `rwv <args>` at `at`.
#[cfg(not(feature = "jj-engine"))]
fn statuses_per_dir(
    sb: &Sandbox,
    at: &Path,
    args: &[&str],
) -> std::collections::BTreeMap<PathBuf, usize> {
    started_per_dir(sb, at, args, "status")
}

/// How many git `command`s each directory had run in it by `rwv <args>` at
/// `at`.
fn started_per_dir(
    sb: &Sandbox,
    at: &Path,
    args: &[&str],
    command_name: &str,
) -> std::collections::BTreeMap<PathBuf, usize> {
    let trace = sb.root.join("trace2-commands");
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
    let mut command: std::collections::HashMap<String, String> = Default::default();
    let mut worktree: std::collections::HashMap<String, PathBuf> = Default::default();
    for event in std::fs::read_to_string(&trace)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
    {
        let Some(sid) = event["sid"].as_str() else {
            continue;
        };
        match event["event"].as_str() {
            Some("cmd_name") => {
                command.insert(
                    sid.to_owned(),
                    event["name"].as_str().unwrap_or("").to_owned(),
                );
            }
            Some("def_repo") => {
                if let Some(dir) = event["worktree"].as_str() {
                    worktree.insert(
                        sid.to_owned(),
                        CanonicalPath::of(Path::new(dir)).as_path().to_path_buf(),
                    );
                }
            }
            _ => {}
        }
    }
    let mut counted = std::collections::BTreeMap::new();
    for (sid, dir) in worktree {
        if command.get(&sid).is_some_and(|name| name == command_name) {
            *counted.entry(dir).or_insert(0) += 1;
        }
    }
    counted
}

#[cfg(not(feature = "jj-engine"))]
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
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_bare_doctor_in_a_seat_runs_no_git_in_a_sibling_seat_or_another_projects_workweave() {
    let w = weave();
    let ran = git_ran_in(&w.sb, &w.seat, &["doctor"]);
    some_git_started(started_under(&ran, &w.seat), "doctor in its own seat");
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
/// project's workweave; a bare run there finds neither and starts no git in
/// either.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn doctor_all_finds_a_defect_in_a_sibling_seat_and_in_another_project() {
    let w = weave();
    edit_member(&w.sibling, Repo::App);
    edit_member(&w.other_project, Repo::Lib);
    let primary = w.sb.place_root(&a());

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
        !bare
            .iter()
            .any(|(kind, workweave)| kind == "working-tree-drift" && !workweave.is_empty()),
        "{bare:?}"
    );
    let ran = git_ran_in(&w.sb, &primary, &["doctor", "--all"]);
    for there in [&w.sibling, &w.other_project] {
        some_git_started(started_under(&ran, there), there.display());
    }
    let ran = git_ran_in(&w.sb, &primary, &["doctor"]);
    assert_eq!(started_under(&ran, &w.other_project), 0, "{ran:?}");
}

/// `--all` reads each checkout's edits once, whichever of its scans asks.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn doctor_all_reads_each_checkouts_status_once() {
    let w = weave();
    edit_member(&w.sibling, Repo::App);
    let primary = w.sb.place_root(&a());
    let counted = statuses_per_dir(&w.sb, &primary, &["doctor", "--all"]);
    some_git_started(counted.len(), "a status by doctor --all");
    assert!(
        counted
            .keys()
            .any(|dir| CanonicalPath::of(&w.sibling).contains(&CanonicalPath::of(dir))),
        "{counted:?}"
    );
    let twice: Vec<_> = counted.iter().filter(|(_, n)| **n > 1).collect();
    assert!(twice.is_empty(), "{twice:?}");
}

/// `doctor` judges and `doctor --fix` settles a member's file permissions
/// from the record and each file's metadata: no git it starts in a member
/// checkout of any workspace reads a file's attributes or content.
#[test]
fn doctor_judges_and_settles_permissions_without_reading_attributes_or_content() {
    use std::os::unix::fs::PermissionsExt;

    let w = weave();
    let file = common::under(&w.sibling, &Repo::App.rel_path()).join("README");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
    let primary = w.sb.place_root(&a());
    let is_project_repo =
        |dir: &Path| dir.parent().and_then(Path::file_name) == Some("projects".as_ref());
    let scanned = |at: &Path, args: &[&str]| -> Vec<(&'static str, PathBuf)> {
        ["check-attr", "hash-object"]
            .into_iter()
            .flat_map(|command| {
                started_per_dir(&w.sb, at, args, command)
                    .into_keys()
                    .filter(|dir| !is_project_repo(dir))
                    .map(move |dir| (command, dir))
            })
            .collect()
    };

    assert_eq!(scanned(&primary, &["doctor", "--all"]), vec![]);
    assert!(
        kinds(&w.sb, &primary, &["--all"])
            .iter()
            .any(|(kind, ww)| kind == "member-permissions" && ww.ends_with("w2")),
        "fixture check: doctor --all did not judge the read-only file"
    );
    assert_eq!(scanned(&w.sibling, &["doctor", "--fix"]), vec![]);
    assert_ne!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o200,
        0,
        "fixture check: doctor --fix did not settle the read-only file"
    );
}

/// A bare `rwv doctor` in the primary starts no git in any checkout of a
/// workweave but its project repo, which it opens once to judge the
/// registry's entry for it.
#[test]
fn a_bare_doctor_in_the_primary_reads_no_member_of_a_workweave() {
    let w = weave();
    edit_member(&w.sibling, Repo::App);
    let primary = w.sb.place_root(&a());
    let ran = git_ran_in(&w.sb, &primary, &["doctor"]);
    for workweave in [&w.seat, &w.sibling] {
        let own: Vec<_> = ran
            .iter()
            .filter(|dir| CanonicalPath::of(workweave).contains(&CanonicalPath::of(dir)))
            .collect();
        let project_repo = CanonicalPath::of(&workweave.join("projects").join("proj"));
        let members = own
            .iter()
            .filter(|dir| !project_repo.contains(&CanonicalPath::of(dir)))
            .count();
        assert_eq!(members, 0, "{own:?}");
        assert!(own.len() <= 1, "{own:?}");
    }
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

fn issue_messages(sb: &Sandbox, at: &Path, args: &[&str]) -> Vec<String> {
    let mut all = vec!["doctor", "--json"];
    all.extend_from_slice(args);
    let out = sb.rwv_command(at, &all).output().unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("doctor --json: {e}\n{}", common::cli::describe(&out)));
    doc["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|issue| issue["message"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// `--all` reports the integration findings of every workweave (here a managed
/// file no workweave has yet), each led by the workweave it is in; a bare run
/// in the primary reports only its own.
#[test]
fn doctor_all_reports_the_integration_findings_of_every_workweave() {
    let w = weave_of(Seed::default().history("linear").integration());
    let primary = w.sb.place_root(&a());

    let all = issue_messages(&w.sb, &primary, &["--all"]);
    for name in ["proj--w2: ", "proj2--w1: "] {
        assert!(all.iter().any(|m| m.starts_with(name)), "{name}: {all:?}");
    }
    let bare = issue_messages(&w.sb, &primary, &[]);
    assert!(
        !bare
            .iter()
            .any(|m| m.starts_with("proj--w2: ") || m.starts_with("proj2--w1: ")),
        "{bare:?}"
    );
}

/// The repair line `--all` prints for a workweave's integration finding is
/// addressed to that workweave: run as printed from the primary, it clears
/// the finding — a missing managed file, a drifted one, and a generation whose
/// inputs are unknown.
#[test]
fn the_line_printed_for_a_workweaves_integration_finding_repairs_it_from_the_primary() {
    let w = weave_of(Seed::default().history("linear").integration());
    let primary = w.sb.place_root(&a());
    let sibling = CanonicalPath::of(&w.sibling);
    let addressed = |args: &str| {
        format!(
            "rwv -C {} {args}",
            repoweave::path_spelling::command_word(sibling.as_path())
        )
    };
    let repair_as_printed = |line: &str| {
        let before = issue_messages(&w.sb, &primary, &["--all"]);
        let labeled: Vec<&String> = before
            .iter()
            .filter(|m| m.starts_with("proj--w2: "))
            .collect();
        assert!(!labeled.is_empty(), "{before:?}");
        for message in &labeled {
            assert!(message.contains(line), "{line}: {message}");
        }
        let printed: Vec<&str> = line.split_whitespace().skip(1).collect();
        let out = w.sb.rwv_command(&primary, &printed).output().unwrap();
        assert!(out.status.success(), "{}", common::cli::describe(&out));
        let after = issue_messages(&w.sb, &primary, &["--all"]);
        assert!(
            !after.iter().any(|m| m.starts_with("proj--w2: ")),
            "{after:?}"
        );
    };

    repair_as_printed(&addressed("doctor --fix"));

    let project = w.sibling.join("projects/proj");
    let file = project.join("proj.code-workspace");
    let text = std::fs::read_to_string(&file).unwrap();
    let edited = text.replacen("\"name\": \"", "\"name\": \"tampered ", 1);
    assert_ne!(edited, text, "{text}");
    std::fs::write(&file, edited).unwrap();
    repair_as_printed(&addressed("doctor --fix"));

    repoweave::owned_state::stamp_owned_digest(
        &project,
        "proj.code-workspace",
        &std::fs::read(&file).unwrap(),
    )
    .unwrap();
    repair_as_printed(&addressed("materialize"));
}

/// `--all` run in a seat is the whole weave's, as from the primary: it finds a
/// defect in another project's workweave, reports the integration findings of
/// every workweave, and judges each workweave's stray clones against that
/// workweave's own project; a bare run in the seat reads none of it.
#[test]
fn doctor_all_in_a_seat_is_the_whole_weave() {
    let w = weave_of(Seed::default().history("linear").integration());
    edit_member(&w.other_project, Repo::Lib);
    let stray = common::under(&w.other_project, "local/acme/stray");
    std::fs::create_dir_all(&stray).unwrap();
    common::git_in(&stray, &["init", "-q"]);

    let found = kinds(&w.sb, &w.seat, &["--all"]);
    for (kind, workweave) in [
        ("working-tree-drift", "proj2--w1"),
        ("orphaned-clone", "proj2--w1"),
    ] {
        assert!(
            found.iter().any(|(k, ww)| k == kind && ww == workweave),
            "{kind} in {workweave}: {found:?}"
        );
    }
    let all = issue_messages(&w.sb, &w.seat, &["--all"]);
    for name in ["proj--w1: ", "proj--w2: ", "proj2--w1: "] {
        assert!(all.iter().any(|m| m.starts_with(name)), "{name}: {all:?}");
    }
    let bare = kinds(&w.sb, &w.seat, &[]);
    assert!(!bare.iter().any(|(_, ww)| ww == "proj2--w1"), "{bare:?}");
}

/// The clone that keeps a project's workweave index is opened once per run,
/// not once per workweave read: opening it for each read started 65 git in this
/// fixture, once started 23.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_run_opens_the_clone_that_keeps_the_index_once() {
    let w = weave();
    let primary = w.sb.place_root(&a());
    let project = primary.join("projects").join("proj");
    let ran = git_ran_in(&w.sb, &w.seat, &["doctor"]);
    let in_project = started_under(&ran, &project);
    some_git_started(in_project, project.display());
    assert!(
        (1..40).contains(&in_project),
        "{in_project} git started in the primary's project clone"
    );
}

/// `--fix` repairs only the workspace doctor runs in, and `--all` in a seat
/// reads the weave from the primary, so the two together in a seat refuse
/// before anything is written, naming the run for each. Each of the three lines
/// the refusal prints runs as printed from the seat, against a weave where the
/// primary, the seat and a sibling seat each lack a managed file: `doctor --all`
/// reports all three and writes none, `doctor --fix` writes the seat's alone,
/// and the `-C` line writes the primary's alone, so the sibling is left.
#[test]
fn doctor_fix_all_in_a_seat_refuses_and_each_line_it_prints_runs() {
    let w = weave_of(Seed::default().history("linear").integration());
    let managed = |root: &Path| root.join("projects/proj/proj.code-workspace");
    let primary = w.sb.place_root(&a());
    let before = issue_messages(&w.sb, &w.seat, &["--all"]);
    for root in [&primary, &w.sibling, &w.seat] {
        let path = managed(root).display().to_string();
        assert!(
            before.iter().any(|m| m.contains(&path)),
            "{path}: {before:?}"
        );
        assert!(!managed(root).exists());
    }

    let out =
        w.sb.rwv_command(&w.seat, &["doctor", "--fix", "--all"])
            .output()
            .unwrap();
    let stderr = common::cli::refused(&out, repoweave::refusal::RefusalKind::InapplicableFlag);
    for root in [&primary, &w.sibling, &w.seat] {
        assert!(!managed(root).exists(), "{}", common::cli::describe(&out));
    }

    let printed: Vec<&str> = stderr
        .split('`')
        .skip(1)
        .step_by(2)
        .filter(|span| span.starts_with("rwv "))
        .collect();
    let primary_line = format!(
        "rwv -C {} doctor --fix --all",
        repoweave::path_spelling::command_word(&primary)
    );
    assert_eq!(
        printed,
        [
            "rwv doctor --fix",
            "rwv doctor --all",
            primary_line.as_str()
        ],
        "{stderr}"
    );
    let run = |line: &str| {
        let words: Vec<&str> = line.split_whitespace().skip(1).collect();
        let out = w.sb.rwv_command(&w.seat, &words).output().unwrap();
        assert!(
            out.status.success(),
            "{line}: {}",
            common::cli::describe(&out)
        );
    };

    run(printed[1]);
    for root in [&primary, &w.sibling, &w.seat] {
        assert!(!managed(root).exists(), "`{}` wrote", printed[1]);
    }
    run(printed[0]);
    assert!(
        managed(&w.seat).exists(),
        "`{}` repaired nothing",
        printed[0]
    );
    assert!(!managed(&primary).exists() && !managed(&w.sibling).exists());
    run(printed[2]);
    assert!(
        managed(&primary).exists(),
        "`{}` repaired nothing",
        printed[2]
    );
    assert!(!managed(&w.sibling).exists());
    let after = issue_messages(&w.sb, &w.seat, &["--all"]);
    assert!(
        after
            .iter()
            .any(|m| m.contains(&managed(&w.sibling).display().to_string())),
        "{after:?}"
    );
    assert!(
        !after
            .iter()
            .any(|m| m.contains(&managed(&primary).display().to_string())
                || m.contains(&managed(&w.seat).display().to_string())),
        "{after:?}"
    );
}
