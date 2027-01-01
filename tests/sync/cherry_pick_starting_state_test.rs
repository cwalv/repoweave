//! A cherry-pick that cannot file the starting state of a repo does not start:
//! nothing is ported and no op is left.

use crate::common::{self, cli};

#[test]
fn a_cherry_pick_that_cannot_file_a_starting_state_does_not_start() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    cli::succeed(&["init", "app", "--history", "linear"], &ws);
    let project = ws.join("projects/app");
    cli::succeed(&["branch", "create", "stable", "--declared"], &ws);
    cli::succeed(&["switch", "main"], &ws);
    std::fs::write(project.join("notes.txt"), "port me\n").unwrap();
    common::git_in(&project, &["add", "notes.txt"]);
    common::commit_staged(&project, "port me");
    cli::succeed(&["switch", "stable"], &ws);
    cli::succeed(&["workweave", "create", "--project", "app", "p"], &ws);
    let seat = tmp.path().join(".workweaves/app--p");
    let project = seat.join("projects/app");
    let before = common::git_in(&project, &["rev-parse", "HEAD"]);
    common::git_in(&project, &["update-ref", "refs/rwv/pre-op", "HEAD"]);

    let out = cli::run(&["cherry-pick", "main"], &seat);
    let stderr = cli::refused(&out, repoweave::refusal::RefusalKind::StartingStateUnfiled);
    assert!(
        stderr.contains("so the operation did not start"),
        "{stderr}"
    );
    assert_eq!(common::git_in(&project, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        common::git_in(&project, &["for-each-ref", "refs/rwv/pre-op/"]),
        ""
    );
    assert!(!project.join("notes.txt").exists());
    for workspace in [&seat, &ws] {
        assert!(!workspace.join(".rwv-op").exists());
        assert!(!workspace.join(common::OP_LEASE).exists());
    }

    common::git_in(&project, &["update-ref", "-d", "refs/rwv/pre-op"]);
    cli::succeed(&["cherry-pick", "main"], &seat);
    assert!(project.join("notes.txt").exists());
}

/// A port stopped on a member's conflict whose project repo, not yet moved,
/// has lost its starting state: the continue files it again, and where it
/// cannot the port does not go on. Clearing what kept it, the continue the
/// refusal names completes the port.
#[test]
fn a_resumed_port_that_cannot_file_a_lost_starting_state_does_not_go_on() {
    const LIB: &str = "local/org/lib";
    let ws = common::build_workspace("app", &[(LIB, "owned")]);
    let root = ws.workspace.clone();
    cli::succeed(&["branch", "create", "stable", "--declared"], &root);
    cli::succeed(&["switch", "main"], &root);
    let lib = root.join(LIB);
    std::fs::write(lib.join("README"), "lib on main\n").unwrap();
    common::git_in(&lib, &["add", "README"]);
    common::commit_staged(&lib, "readme-main");
    cli::succeed(&["lock", "--commit"], &root);
    cli::succeed(&["switch", "stable"], &root);
    cli::succeed(&["workweave", "create", "--project", "app", "p"], &root);
    let seat = root.parent().unwrap().join(".workweaves/app--p");
    let seat_lib = seat.join(LIB);
    std::fs::write(seat_lib.join("README"), "lib in p\n").unwrap();
    common::git_in(&seat_lib, &["add", "README"]);
    common::commit_staged(&seat_lib, "readme-p");
    cli::succeed(&["lock", "--commit"], &seat);

    let stopped = cli::run(&["cherry-pick", "main"], &seat);
    cli::refused(&stopped, repoweave::refusal::RefusalKind::OpParked);
    common::git_in(&seat_lib, &["checkout", "--theirs", "README"]);
    common::git_in(&seat_lib, &["add", "README"]);
    let project = seat.join("projects/app");
    let project_tip = common::git_in(&project, &["rev-parse", "HEAD"]);
    let filed = common::git_in(
        &project,
        &["for-each-ref", "--format=%(refname)", "refs/rwv/pre-op/"],
    );
    assert!(
        !filed.trim().is_empty(),
        "the port filed the project's starting state"
    );
    for name in filed.lines() {
        common::git_in(&project, &["update-ref", "-d", name]);
    }
    common::git_in(&project, &["update-ref", "refs/rwv/pre-op", "HEAD"]);

    let out = cli::run(&["cherry-pick", "--continue"], &seat);
    let stderr = cli::refused(&out, repoweave::refusal::RefusalKind::StartingStateUnfiled);
    assert!(
        stderr.contains("its starting state could not be filed again, so the port does not go on"),
        "{stderr}"
    );
    assert!(stderr.contains("rwv abort"), "{stderr}");
    assert_eq!(
        common::git_in(&project, &["rev-parse", "HEAD"]),
        project_tip
    );
    assert!(seat.join(".rwv-op").exists(), "the port stays recorded");

    common::git_in(&project, &["update-ref", "-d", "refs/rwv/pre-op"]);
    let printed = stderr
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("rwv ") && line.ends_with("cherry-pick --continue"))
        .unwrap_or_else(|| panic!("no continue is printed:\n{stderr}"));
    let words: Vec<&str> = printed.split_whitespace().collect();
    cli::succeed(&words[1..], &seat);
    assert!(!seat.join(".rwv-op").exists());
    assert_eq!(
        common::git_in(&seat_lib, &["log", "-1", "--format=%s"]).trim(),
        "readme-main"
    );
}
