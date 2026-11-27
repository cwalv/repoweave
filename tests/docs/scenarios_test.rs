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
    commit(&mut t, &seat_member, "seat2.txt", "seat: unlocked");

    t.note("the parent amends its commit");
    t.git(
        &parent_member,
        &["commit", "-q", "--amend", "-m", "parent: first, reworded"],
    );
    let amended = common::git_in(&parent_member, &["rev-parse", "HEAD"]);
    t.rwv(&parent, &["member", "pin", MEMBER, &amended, "--commit"]);

    t.rwv(&seat, &["sync", "--history", "linear"]);
    t.git(&seat_member, &["log", "--format=%s"]);
    t.matches_today_of("docs/scenarios/parent-rewritten-under-a-seat.md");
}

#[test]
fn moving_a_weave_directory() {
    moving_a_weave_directory_on(&[]);
}

/// The same Today, on a filesystem that clones and links no file: a
/// transcript holds whatever the sandbox's filesystem supports.
#[test]
fn a_transcript_holds_on_a_filesystem_that_shares_no_files() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let out = common::rwv()
        .args(["workweave", "create", "--project", "app", "feat"])
        .current_dir(&ws.workspace)
        .env("RWV_TEST_WITHHOLD", "reflink,hard-link")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains("0 reflinked, 0 hardlinked, 1 written"),
        "the withheld filesystem shares no file: {said}"
    );
    moving_a_weave_directory_on(&[("RWV_TEST_WITHHOLD", "reflink,hard-link")]);
}

fn moving_a_weave_directory_on(env: &[(&'static str, &'static str)]) {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let sandbox = ws._tmp.path().to_path_buf();
    let mut t = Transcript::new(&sandbox);
    for (key, value) in env {
        t.with_env(key, value);
    }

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
    t.rwv(&moved, &["workweave", "list"]);
    t.rwv(&moved, &["doctor"]);

    t.note(
        "the directory holding the weave and its workweaves moves: mv <sandbox> <sandbox>-moved",
    );
    let whole = sandbox.join("whole");
    std::fs::create_dir(&whole).unwrap();
    let basedir = sandbox.join(".workweaves");
    std::fs::rename(&moved, whole.join("ws")).unwrap();
    std::fs::rename(&basedir, whole.join(".workweaves")).unwrap();
    t.rwv(&whole.join("ws"), &["doctor", "--fix"]);
    t.rwv(&whole.join(".workweaves/app--feat"), &["status"]);
    t.rwv(&whole.join("ws"), &["doctor"]);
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
            "swap",
            "npm-workspaces",
            "pnpm-workspaces",
            "--no-materialize",
        ],
    );
    t.matches_today_of("docs/scenarios/npm-and-pnpm-rivals.md");
}

#[cfg(unix)]
#[test]
fn install_false_on_a_host_missing_a_toolchain() {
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
    common::write_executable(
        &bin.join("npm"),
        "#!/bin/sh\necho 'gyp ERR! find Python: Python.h is missing' >&2\nexit 1\n",
    );
    let git = common::tool_only_bin_under(&sandbox, "git");
    t.note("this host has npm but cannot build a native dependency");
    t.with_path(std::env::join_paths([&bin, &git]).unwrap());

    let second = sandbox.join("second.git");
    common::init_bare_repo_with_commit(&second);
    let url = common::file_url(&second);
    t.rwv(&primary, &["member", "add", &url]);
    t.rwv(
        &primary,
        &["integration", "set", "npm-workspaces", "install", "false"],
    );
    t.rwv(&primary, &["materialize"]);
    t.rwv(&primary, &["status"]);
    t.note("the host can build it now");
    common::write_executable(&bin.join("npm"), "#!/bin/sh\nexit 0\n");
    t.rwv(
        &primary,
        &["integration", "set", "npm-workspaces", "install", "true"],
    );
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

#[test]
fn environment_branches_end_to_end() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let sandbox = ws._tmp.path().to_path_buf();
    let primary = ws.workspace.clone();
    let member = primary.join(MEMBER);
    let mut t = Transcript::new(&sandbox);

    t.note("a machine class gets a configuration of its own, kept as a standing branch");
    t.rwv(&primary, &["branch", "create", "env-x"]);
    t.rwv(&primary, &["branch", "set-mode", "env-x", "declared"]);
    t.note("work on the member for this class");
    commit(
        &mut t,
        &member,
        "env.txt",
        "env: a change for this machine class",
    );
    t.rwv(&primary, &["status"]);
    t.note("keep the change on this configuration");
    t.rwv(&primary, &["lock", "--mint"]);
    t.rwv(&primary, &["push"]);
    t.note("the default configuration does not carry it");
    t.rwv(&primary, &["switch", "main"]);
    t.rwv(&primary, &["status"]);
    t.rwv(&primary, &["doctor"]);
    t.rwv(&primary, &["switch", "env-x"]);
    t.rwv(&primary, &["status"]);
    t.matches_today_of("docs/scenarios/environment-branches-end-to-end.md");
}

#[test]
fn machine_bootstrap_with_a_seed_project() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let sandbox = ws._tmp.path().to_path_buf();
    common::git_in(
        ws.workspace.join("projects/app"),
        &["push", "-q", "origin", "HEAD:main"],
    );
    let url = common::file_url(&ws.project_bare);
    let mut t = Transcript::new(&sandbox);

    let machine = sandbox.join("new-machine");
    std::fs::create_dir_all(&machine).unwrap();
    t.note("a new machine: an empty directory and the project's address");
    t.rwv(&machine, &["clone", &url]);
    t.rwv(&machine, &["status"]);
    t.note("the project's own setup script, if it has one, is run by hand");
    t.rwv(&machine, &["run", "project", "install"]);
    t.matches_today_of("docs/scenarios/machine-bootstrap-with-a-seed-project.md");
}

#[test]
fn retiring_a_project_to_a_pointer() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let sandbox = ws._tmp.path().to_path_buf();
    let primary = ws.workspace.clone();
    let mut t = Transcript::new(&sandbox);

    t.rwv(
        &primary,
        &["workweave", "create", "--project", "app", "feat"],
    );
    t.note("the project's life ends: first its workweave");
    t.rwv(
        &primary,
        &["workweave", "delete", "--project", "app", "feat"],
    );
    t.note("then its members and what its integrations authored, one verb each");
    t.rwv(
        &primary,
        &["integration", "set-enabled", "vscode-workspace", "false"],
    );
    t.rwv(&primary, &["member", "remove", MEMBER]);
    std::fs::write(
        primary.join("projects/app/README.md"),
        "This project moved: its members now live in `successor`.\n",
    )
    .unwrap();
    let project = primary.join("projects/app");
    t.git(&project, &["add", "README.md"]);
    t.git(
        &project,
        &["commit", "-q", "-m", "a pointer to the successor"],
    );
    t.rwv(&primary, &["status"]);
    t.rwv(&primary, &["doctor"]);
    t.matches_today_of("docs/scenarios/retire-a-project-to-a-pointer.md");
}

#[test]
fn folding_an_existing_project_in() {
    let home = common::build_workspace("app", &[(MEMBER, "owned")]);
    let other = common::build_workspace("hoarding", &[("github/acme/hoard", "owned")]);
    let sandbox = home._tmp.path().to_path_buf();
    let elsewhere = other._tmp.path().to_path_buf();
    let mut t = Transcript::new(&sandbox).also(&elsewhere, "<other>");
    let primary = home.workspace.clone();

    t.note("another weave holds a project and its member clone; I move them in by hand");
    std::fs::rename(
        other.workspace.join("projects/hoarding"),
        primary.join("projects/hoarding"),
    )
    .unwrap();
    std::fs::create_dir_all(primary.join("github/acme")).unwrap();
    std::fs::rename(
        other.workspace.join("github/acme/hoard"),
        primary.join("github/acme/hoard"),
    )
    .unwrap();
    t.rwv(&primary, &["doctor", "--all"]);
    t.rwv(&primary, &["status", "--project", "hoarding"]);
    t.rwv(&primary, &["activate", "hoarding"]);
    t.rwv(&primary, &["doctor", "--all"]);
    t.matches_today_of("docs/scenarios/fold-an-existing-project-in.md");
}

#[test]
fn splitting_a_project() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned"), ("github/acme/util", "fork")]);
    let sandbox = ws._tmp.path().to_path_buf();
    let primary = ws.workspace.clone();
    let mut t = Transcript::new(&sandbox);

    t.note("a second project to take the fork");
    t.rwv(&primary, &["init", "tools", "--history", "linear"]);
    t.note("the move is one verb");
    t.rwv(
        &primary,
        &[
            "member",
            "move",
            "github/acme/util",
            "--to",
            "tools",
            "--project",
            "app",
        ],
    );
    t.rwv(&primary, &["status", "--project", "app"]);
    t.rwv(&primary, &["status", "--project", "tools"]);
    t.rwv(&primary, &["doctor", "--all"]);
    t.matches_today_of("docs/scenarios/split-a-project.md");
}

#[test]
fn a_transcript_does_not_depend_on_how_the_filesystem_places_files() {
    let reflinking =
        "rwv workweave create: files of 1 member(s): 1 reflinked, 0 hardlinked, 0 written";
    let copying =
        "rwv workweave create: files of 1 member(s): 0 reflinked, 0 hardlinked, 1 written";
    let hardlinking = "rwv switch: github/acme/lib: files 0 reflinked, 12 hardlinked, 0 written";
    let one = common::scenario_doc::placement_counts_hidden(reflinking);
    assert_eq!(one, common::scenario_doc::placement_counts_hidden(copying));
    assert_eq!(one, "rwv workweave create: files of 1 member(s): <placed>");
    assert_eq!(
        common::scenario_doc::placement_counts_hidden(hardlinking),
        "rwv switch: github/acme/lib: files <placed>"
    );
    assert_eq!(
        common::scenario_doc::placement_counts_hidden("3 written elsewhere, 1 reflinked"),
        "3 written elsewhere, 1 reflinked"
    );
    assert_eq!(
        common::scenario_doc::placement_fields_hidden(
            r#"{"reflinked": 3, "hardlinked": 0, "written": 12, "written_by": "x"}"#
        ),
        r#"{"reflinked": <n>, "hardlinked": <n>, "written": <n>, "written_by": "x"}"#
    );
}
