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
        assert!(!workspace.join(".rwv-op-lease").exists());
    }

    common::git_in(&project, &["update-ref", "-d", "refs/rwv/pre-op"]);
    cli::succeed(&["cherry-pick", "main"], &seat);
    assert!(project.join("notes.txt").exists());
}
