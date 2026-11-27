//! The Today section of each `docs/scenarios/*.md` is a transcript this suite
//! drives against the real binary: see `tests/common/scenario_doc.rs`.

use crate::common;
use common::scenario_doc::Transcript;

const MEMBER: &str = "github/acme/lib";

fn commit(t: &mut Transcript, dir: &std::path::Path, file: &str, message: &str) {
    std::fs::write(dir.join(file), format!("{message}\n")).unwrap();
    t.git(dir, &["add", file]);
    t.git(dir, &["commit", "-q", "-m", message]);
}

#[test]
fn a_parent_rewritten_under_a_seat() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let sandbox = ws._tmp.path().to_path_buf();
    let primary = ws.workspace.clone();
    let mut t = Transcript::new(&sandbox);

    t.rwv(
        &primary,
        &["workweave", "create", "--project", "app", "parent"],
    );
    let parent = sandbox.join(".workweaves/app--parent");
    let parent_member = parent.join(MEMBER);
    commit(&mut t, &parent_member, "parent.txt", "parent: first");
    t.rwv(&parent, &["lock", "--commit"]);

    t.rwv(
        &parent,
        &["workweave", "create", "--project", "app", "seat"],
    );
    let seat = sandbox.join(".workweaves/app--seat");
    let seat_member = seat.join(MEMBER);
    commit(&mut t, &seat_member, "seat.txt", "seat: mine");
    t.rwv(&seat, &["lock", "--commit"]);

    t.note("the parent amends its commit");
    t.git(
        &parent_member,
        &["commit", "-q", "--amend", "-m", "parent: first, reworded"],
    );
    let amended = common::git_in(&parent_member, &["rev-parse", "HEAD"]);
    t.rwv(&parent, &["member", "pin", MEMBER, &amended, "--commit"]);

    t.rwv(&seat, &["sync"]);
    t.matches_today_of("docs/scenarios/parent-rewritten-under-a-seat.md");
}

#[test]
fn moving_a_weave_directory() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let sandbox = ws._tmp.path().to_path_buf();
    let mut t = Transcript::new(&sandbox);

    t.rwv(
        &ws.workspace,
        &["workweave", "create", "--project", "app", "feat"],
    );
    let seat = sandbox.join(".workweaves/app--feat");

    t.note("the weave root moves: mv <sandbox>/ws <sandbox>/moved");
    let moved = sandbox.join("moved");
    std::fs::rename(&ws.workspace, &moved).unwrap();

    t.rwv(&moved, &["status"]);
    t.rwv(&moved, &["workweave", "list"]);
    t.rwv(&seat, &["status"]);
    t.rwv(&moved, &["doctor"]);
    t.rwv(&moved, &["doctor", "--fix"]);
    t.rwv(&seat, &["status"]);
    t.matches_today_of("docs/scenarios/move-a-weave-directory.md");
}

#[test]
fn npm_and_pnpm_rivals() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let sandbox = ws._tmp.path().to_path_buf();
    let primary = ws.workspace.clone();
    let mut t = Transcript::new(&sandbox);

    let member = primary.join(MEMBER);
    std::fs::write(
        member.join("package.json"),
        "{\"name\":\"lib\",\"version\":\"1.0.0\"}\n",
    )
    .unwrap();
    t.note("the member is a JavaScript package, and npm drives it");
    t.git(&member, &["add", "package.json"]);
    t.git(&member, &["commit", "-q", "-m", "a package"]);
    t.rwv(&primary, &["lock", "--commit"]);

    t.note("I want pnpm to drive it instead");
    t.rwv(
        &primary,
        &[
            "integration",
            "set-enabled",
            "pnpm-workspaces",
            "true",
            "--no-materialize",
        ],
    );
    t.rwv(
        &primary,
        &[
            "integration",
            "set-enabled",
            "npm-workspaces",
            "false",
            "--no-materialize",
        ],
    );
    t.rwv(
        &primary,
        &[
            "integration",
            "set-enabled",
            "pnpm-workspaces",
            "true",
            "--no-materialize",
        ],
    );
    t.matches_today_of("docs/scenarios/npm-and-pnpm-rivals.md");
}

#[cfg(unix)]
#[test]
fn install_false_on_a_host_missing_a_toolchain() {
    use std::os::unix::fs::PermissionsExt;
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let sandbox = ws._tmp.path().to_path_buf();
    let primary = ws.workspace.clone();
    let mut t = Transcript::new(&sandbox);

    let member = primary.join(MEMBER);
    std::fs::write(
        member.join("package.json"),
        "{\"name\":\"lib\",\"version\":\"1.0.0\"}\n",
    )
    .unwrap();
    t.git(&member, &["add", "package.json"]);
    t.git(&member, &["commit", "-q", "-m", "a package"]);
    t.rwv(&primary, &["lock", "--commit"]);

    let bin = sandbox.join("host-bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(which::which("git").unwrap(), bin.join("git")).unwrap();
    let npm = bin.join("npm");
    std::fs::write(
        &npm,
        "#!/bin/sh\necho 'gyp ERR! find Python: Python.h is missing' >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&npm, std::fs::Permissions::from_mode(0o755)).unwrap();
    t.note("this host has npm but cannot build a native dependency");
    t.with_path(std::env::join_paths([&bin]).unwrap());

    let second = sandbox.join("second.git");
    common::init_bare_repo_with_commit(&second);
    let url = common::file_url(&second);
    t.rwv(&primary, &["member", "add", &url]);
    t.rwv(
        &primary,
        &["integration", "set", "npm-workspaces", "install", "false"],
    );
    t.rwv(&primary, &["status"]);
    t.matches_today_of("docs/scenarios/install-false-without-a-toolchain.md");
}

#[test]
fn a_foreign_tool_moves_head_during_a_parked_land() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let sandbox = ws._tmp.path().to_path_buf();
    let primary = ws.workspace.clone();
    let mut t = Transcript::new(&sandbox);

    t.rwv(
        &primary,
        &["workweave", "create", "--project", "app", "feat"],
    );
    let seat = sandbox.join(".workweaves/app--feat");
    let seat_member = seat.join(MEMBER);
    let main_member = primary.join(MEMBER);

    std::fs::write(seat_member.join("s2.txt"), "seat\n").unwrap();
    t.git(&seat_member, &["add", "s2.txt"]);
    t.git(&seat_member, &["commit", "-q", "-m", "seat: s2"]);
    t.rwv(&seat, &["lock", "--commit"]);

    t.note("main moves the same file");
    std::fs::write(main_member.join("s2.txt"), "main\n").unwrap();
    t.git(&main_member, &["add", "s2.txt"]);
    t.git(&main_member, &["commit", "-q", "-m", "main: s2"]);
    t.rwv(&primary, &["lock", "--commit"]);

    t.rwv(&seat, &["land", "--history", "linear"]);
    t.note("another tool resolves it: it abandons git's rebase, edits, and commits");
    t.git(&seat_member, &["rebase", "--quit"]);
    std::fs::write(seat_member.join("s2.txt"), "resolved elsewhere\n").unwrap();
    t.git(&seat_member, &["add", "s2.txt"]);
    t.git(&seat_member, &["commit", "-q", "-m", "resolved elsewhere"]);

    t.rwv(&seat, &["status"]);
    t.rwv(&seat, &["land", "--continue"]);
    t.matches_today_of("docs/scenarios/foreign-tool-moves-head-in-a-parked-land.md");
}
