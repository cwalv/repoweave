//! A member move that cannot file the starting state of each project repo does
//! not start: the one it filed is dropped, nothing is committed, no op is left.

use std::path::Path;

use crate::common::{self, cli};

fn project_dir(ws: &Path, name: &str) -> std::path::PathBuf {
    ws.join("projects").join(name)
}

#[test]
fn a_member_move_that_cannot_file_a_starting_state_does_not_start() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    cli::succeed(&["init", "tools", "--history", "linear"], &ws);
    cli::succeed(&["init", "app", "--history", "linear"], &ws);
    let bare = tmp.path().join("origin/acme/util.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    common::init_bare_repo_with_commit(&bare);
    cli::succeed(
        &[
            "member",
            "add",
            &common::file_url(&bare),
            "--role",
            "reference",
        ],
        &ws,
    );
    let app = project_dir(&ws, "app");
    let tools = project_dir(&ws, "tools");
    let member = std::fs::read_to_string(app.join("rwv.toml"))
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("[repositories.\"")?.strip_suffix("\"]"))
        .unwrap()
        .to_owned();
    let app_head = common::git_in(&app, &["rev-parse", "HEAD"]);
    let tools_head = common::git_in(&tools, &["rev-parse", "HEAD"]);
    common::git_in(&tools, &["update-ref", "refs/rwv/pre-op", "HEAD"]);

    let out = cli::run(&["member", "move", &member, "--to", "tools"], &ws);
    let stderr = cli::refused(&out, repoweave::refusal::RefusalKind::StartingStateUnfiled);
    assert!(
        stderr.contains("so the operation did not start"),
        "{stderr}"
    );
    assert_eq!(common::git_in(&app, &["rev-parse", "HEAD"]), app_head);
    assert_eq!(common::git_in(&tools, &["rev-parse", "HEAD"]), tools_head);
    for dir in [&app, &tools] {
        assert_eq!(
            common::git_in(dir, &["for-each-ref", "refs/rwv/pre-op/"]),
            "",
            "{}",
            dir.display()
        );
        assert_eq!(common::git_in(dir, &["status", "--porcelain"]), "");
    }
    assert!(!ws.join(".rwv-op").exists());
    assert!(!ws.join(".rwv-op-lease").exists());

    common::git_in(&tools, &["update-ref", "-d", "refs/rwv/pre-op"]);
    cli::succeed(&["member", "move", &member, "--to", "tools"], &ws);
    assert!(std::fs::read_to_string(tools.join("rwv.toml"))
        .unwrap()
        .contains(&member));
}
