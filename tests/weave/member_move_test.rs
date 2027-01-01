//! `rwv member move`: members change projects, both projects committing their
//! part or neither.

use std::path::{Path, PathBuf};

use crate::common::{self, cli};

struct Weave {
    _tmp: tempfile::TempDir,
    ws: PathBuf,
    member: String,
}

fn project_dir(ws: &Path, name: &str) -> PathBuf {
    ws.join("projects").join(name)
}

fn head_subject(dir: &Path) -> String {
    common::git_in(dir, &["log", "-1", "--format=%s"])
}

fn commits(dir: &Path) -> String {
    common::git_in(dir, &["rev-list", "--count", "HEAD"])
}

/// Projects `app` (presented) and `tools`, and `app` listing one member of
/// role `reference`.
fn weave() -> Weave {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    cli::succeed(&["init", "app", "--history", "linear"], &ws);
    cli::succeed(&["init", "tools", "--history", "linear"], &ws);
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
    let manifest = std::fs::read_to_string(project_dir(&ws, "app").join("rwv.toml")).unwrap();
    let member = manifest
        .lines()
        .find_map(|l| l.strip_prefix("[repositories.\"")?.strip_suffix("\"]"))
        .expect("the member add listed one repo")
        .to_owned();
    Weave {
        _tmp: tmp,
        ws,
        member,
    }
}

fn manifest(ws: &Path, project: &str) -> String {
    std::fs::read_to_string(project_dir(ws, project).join("rwv.toml")).unwrap()
}

fn lock(ws: &Path, project: &str) -> String {
    std::fs::read_to_string(project_dir(ws, project).join("rwv.lock")).unwrap_or_default()
}

#[test]
fn a_member_moves_with_its_role_and_pin_as_a_commit_in_each_project() {
    let w = weave();
    let (app_before, tools_before) = (
        commits(&project_dir(&w.ws, "app")),
        commits(&project_dir(&w.ws, "tools")),
    );
    let pin_in_app = lock(&w.ws, "app");
    assert!(pin_in_app.contains(&w.member), "fixture: {pin_in_app}");

    let out = cli::succeed(&["member", "move", &w.member, "--to", "tools"], &w.ws);

    assert!(
        String::from_utf8_lossy(&out.stderr).contains("Moved"),
        "{}",
        cli::describe(&out)
    );
    assert!(!manifest(&w.ws, "app").contains(&w.member));
    assert!(!lock(&w.ws, "app").contains(&w.member));
    let moved = manifest(&w.ws, "tools");
    assert!(
        moved.contains(&w.member) && moved.contains("role = \"reference\""),
        "{moved}"
    );
    assert!(lock(&w.ws, "tools").contains(&w.member));
    for (project, before) in [("app", app_before), ("tools", tools_before)] {
        let dir = project_dir(&w.ws, project);
        assert_eq!(
            commits(&dir).parse::<u32>().unwrap(),
            before.parse::<u32>().unwrap() + 1,
            "{project} commits once"
        );
        assert!(head_subject(&dir).starts_with("member move"), "{project}");
        assert_eq!(common::git_in(&dir, &["status", "--porcelain"]), "");
    }
    assert!(
        w.ws.join(&w.member).join(".git").exists(),
        "the clone stays"
    );
}

#[test]
fn a_member_move_json_names_both_projects_and_each_member_with_its_pin() {
    let w = weave();

    let out = cli::succeed(
        &["member", "move", &w.member, "--to", "tools", "--json"],
        &w.ws,
    );

    let printed = String::from_utf8_lossy(&out.stdout);
    let doc: serde_json::Value = serde_json::from_str(&printed).expect("one JSON document");
    let (errors, _) =
        common::json_schema::conform(&doc, &common::json_schema::committed_schema("member-move"));
    assert!(errors.is_empty(), "{errors:?}\n{printed}");
    assert_eq!(doc["from"], "app");
    assert_eq!(doc["to"], "tools");
    assert_eq!(doc["moved"][0]["path"], w.member.as_str());
    assert!(doc["moved"][0]["pin"].as_str().is_some(), "{doc}");
    assert!(lock(&w.ws, "tools").contains(&w.member));
}

fn refused(w: &Weave, args: &[&str]) -> String {
    let out = cli::run(args, &w.ws);
    assert_eq!(out.status.code(), Some(1), "{}", cli::describe(&out));
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn nothing_moved(w: &Weave) {
    assert!(manifest(&w.ws, "app").contains(&w.member));
    assert!(!manifest(&w.ws, "tools").contains(&w.member));
    assert_eq!(
        common::git_in(project_dir(&w.ws, "app"), &["status", "--porcelain"]),
        ""
    );
}

#[test]
fn each_refusal_is_made_before_anything_is_written() {
    let w = weave();

    let missing = refused(
        &w,
        &["member", "move", "github/acme/absent", "--to", "tools"],
    );
    assert!(
        missing.contains("is not listed by project `app`"),
        "{missing}"
    );
    assert!(
        missing.ends_with("rwv explain repo-not-in-manifest\n"),
        "{missing}"
    );

    let same = refused(&w, &["member", "move", &w.member, "--to", "app"]);
    assert!(same.contains("already in"), "{same}");

    let unknown = refused(&w, &["member", "move", &w.member, "--to", "nowhere"]);
    assert!(unknown.contains("nowhere"), "{unknown}");
    nothing_moved(&w);
}

#[test]
fn a_destination_that_already_lists_the_member_is_refused_naming_the_remove() {
    let w = weave();
    let bare = w._tmp.path().join("origin/acme/util.git");
    cli::succeed(
        &[
            "member",
            "add",
            &common::file_url(&bare),
            "--project",
            "tools",
        ],
        &w.ws,
    );

    let said = refused(&w, &["member", "move", &w.member, "--to", "tools"]);

    assert!(
        said.contains("project `tools` already lists") && said.contains("`rwv member remove"),
        "{said}"
    );
    assert!(
        said.ends_with("rwv explain repo-already-in-project\n"),
        "{said}"
    );
    assert!(manifest(&w.ws, "app").contains(&w.member));
}

#[test]
fn the_printed_remove_leaves_the_member_in_the_destination_alone() {
    let w = weave();
    let bare = w._tmp.path().join("origin/acme/util.git");
    cli::succeed(
        &[
            "member",
            "add",
            &common::file_url(&bare),
            "--project",
            "tools",
        ],
        &w.ws,
    );
    let said = refused(&w, &["member", "move", &w.member, "--to", "tools"]);
    let printed = cli::printed_rwv_command(&said, "member remove", &[]);
    let printed: Vec<&str> = printed.iter().map(String::as_str).collect();

    cli::succeed(&printed, &w.ws);

    assert!(!manifest(&w.ws, "app").contains(&w.member));
    assert!(!lock(&w.ws, "app").contains(&w.member));
    assert!(manifest(&w.ws, "tools").contains(&w.member));
    let again = refused(&w, &["member", "move", &w.member, "--to", "tools"]);
    assert!(
        again.ends_with("rwv explain repo-not-in-manifest\n"),
        "{again}"
    );
}

#[test]
fn a_member_moves_back_and_several_move_at_once() {
    let w = weave();
    let bare = w._tmp.path().join("origin/acme/second.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    common::init_bare_repo_with_commit(&bare);
    cli::succeed(&["member", "add", &common::file_url(&bare)], &w.ws);

    let tools_before = commits(&project_dir(&w.ws, "tools"));
    let app_manifest = manifest(&w.ws, "app");
    let both: Vec<String> = app_manifest
        .lines()
        .filter_map(|l| l.strip_prefix("[repositories.\"")?.strip_suffix("\"]"))
        .map(str::to_owned)
        .collect();
    assert_eq!(both.len(), 2, "{app_manifest}");
    let mut args = vec!["member", "move"];
    args.extend(both.iter().map(String::as_str));
    args.extend(["--to", "tools"]);
    cli::succeed(&args, &w.ws);

    assert_eq!(
        commits(&project_dir(&w.ws, "tools"))
            .parse::<u32>()
            .unwrap(),
        tools_before.parse::<u32>().unwrap() + 1,
        "one commit for every member moved"
    );
    for repo in &both {
        assert!(manifest(&w.ws, "tools").contains(repo.as_str()));
        assert!(!manifest(&w.ws, "app").contains(repo.as_str()));
    }
    cli::succeed(
        &[
            "member",
            "move",
            &both[0],
            "--to",
            "app",
            "--project",
            "tools",
        ],
        &w.ws,
    );
    assert!(manifest(&w.ws, "app").contains(both[0].as_str()));
    assert!(manifest(&w.ws, "tools").contains(both[1].as_str()));
}

const SIDES: [&str; 2] = ["app", "tools"];

/// What each project has of the move: its commits, its files, and what differs
/// from the commit.
fn stands(w: &Weave) -> [[String; 4]; 2] {
    SIDES.map(|project| {
        let dir = project_dir(&w.ws, project);
        let status = common::git_in(&dir, &["status", "--porcelain"]);
        [
            commits(&dir),
            manifest(&w.ws, project),
            lock(&w.ws, project),
            status,
        ]
    })
}

fn hook(w: &Weave, project: &str, name: &str, does: &str) -> PathBuf {
    let hook = project_dir(&w.ws, project).join(".git/hooks").join(name);
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    common::write_executable(&hook, format!("#!/bin/sh\n{does}\n"));
    hook
}

fn moved(w: &Weave) {
    let [app, tools] = SIDES.map(|project| project_dir(&w.ws, project));
    for file in ["rwv.toml", "rwv.lock"] {
        let shown = format!("HEAD:{file}");
        let committed = |dir: &Path| common::git_in(dir, &["show", &shown]);
        assert!(!committed(&app).contains(&w.member), "{file}");
        assert!(committed(&tools).contains(&w.member), "{file}");
    }
    for dir in [app, tools] {
        assert_eq!(common::git_in(dir, &["status", "--porcelain"]), "");
    }
}

#[test]
fn a_hook_that_refuses_in_either_project_leaves_both_as_they_were() {
    for refuses in SIDES {
        let w = weave();
        let refusing = hook(&w, refuses, "pre-commit", "echo not here; exit 1");
        let before = stands(&w);
        let args = ["member", "move", &w.member, "--to", "tools"];

        let out = cli::run(&args, &w.ws);

        let said = cli::describe(&out);
        assert!(!out.status.success(), "{refuses}: {said}");
        assert!(said.contains("not here"), "{refuses}: {said}");
        assert_eq!(stands(&w), before, "{refuses}: {said}");
        std::fs::remove_file(refusing).unwrap();
        cli::succeed(&args, &w.ws);
        moved(&w);
    }
}

#[cfg(unix)]
#[test]
fn a_move_killed_once_one_project_has_its_commit_gets_both_from_the_next_command() {
    use std::os::unix::process::ExitStatusExt;
    let gits_parent = "\"$(ps -o ppid= -p $PPID | tr -d ' ')\"";
    let kills = common::ends_its_own::ends_its_own(gits_parent, "rwv");
    let mut alone = Vec::new();
    for killed_in in SIDES {
        let w = weave();
        let before = stands(&w);
        let once = format!(
            "[ \"$1\" = committed ] || exit 0\ngrep -q refs/heads/ || exit 0\nrm -f \"$0\"\n{kills}"
        );
        hook(&w, killed_in, "reference-transaction", &once);

        let out = cli::run(&["member", "move", &w.member, "--to", "tools"], &w.ws);

        assert_eq!(out.status.signal(), Some(9), "{}", cli::describe(&out));
        let now = stands(&w);
        let differ = now
            .iter()
            .zip(&before)
            .filter(|(now, was)| now[0] != was[0]);
        alone.push(differ.count());
        let said = cli::describe(&cli::succeed(&["lock"], &w.ws));
        assert!(said.contains("was cut short and"), "{killed_in}: {said}");
        moved(&w);
    }
    assert!(alone.contains(&1), "{alone:?}");
}

/// `tools` lists a member of its own, which is given back.
fn with_a_second(w: &Weave) -> String {
    let bare = w._tmp.path().join("origin/acme/second.git");
    common::init_bare_repo_with_commit(&bare);
    let url = common::file_url(&bare);
    cli::succeed(&["member", "add", &url, "--project", "tools"], &w.ws);
    let manifest = manifest(&w.ws, "tools");
    let mut listed = manifest.lines();
    let second = listed.find_map(|l| l.strip_prefix("[repositories.\"")?.strip_suffix("\"]"));
    second.unwrap().to_owned()
}

#[test]
fn two_moves_in_opposite_directions_at_once_both_end() {
    let w = weave();
    let second = with_a_second(&w);
    let there = ["member", "move", &w.member, "--to", "tools"];
    let back = [
        "member",
        "move",
        &second,
        "--to",
        "app",
        "--project",
        "tools",
    ];

    let running = [&there[..], &back[..]].map(|args| {
        let mut command = common::rwv_std();
        command.args(args).current_dir(&w.ws);
        command.stdout(std::process::Stdio::piped());
        command.stderr(std::process::Stdio::piped());
        command.spawn().unwrap()
    });

    for ran in running {
        let out = ran.wait_with_output().unwrap();
        assert!(out.status.success(), "{}", cli::describe(&out));
    }
    moved(&w);
    assert!(manifest(&w.ws, "app").contains(&second));
    assert!(!manifest(&w.ws, "tools").contains(&second));
}

#[test]
fn a_hook_may_itself_change_the_other_project() {
    let w = weave();
    let second = with_a_second(&w);
    let rwv = common::rwv_std()
        .get_program()
        .to_string_lossy()
        .replace('\\', "/");
    let does = format!(
        "unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE\n\
         '{rwv}' member set-recurse-submodules {second} false --project tools >&2"
    );
    hook(&w, "app", "pre-commit", &does);

    cli::succeed(&["member", "move", &w.member, "--to", "tools"], &w.ws);

    moved(&w);
    let tools = manifest(&w.ws, "tools");
    assert!(tools.contains("recurse-submodules = false"), "{tools}");
}

#[test]
fn a_post_commit_hook_that_fails_in_either_project_is_named_once_both_are_written() {
    for fails in SIDES {
        let w = weave();
        let said = |project: &str| w.ws.join(format!("said-{project}"));
        for project in SIDES {
            let subjects: String = SIDES
                .map(|side| project_dir(&w.ws, side))
                .map(|dir| format!("git -C '{}' log -1 --format=%s\n", dir.display()))
                .concat();
            let status = if project == fails { 7 } else { 0 };
            let does = format!(
                "unset GIT_DIR GIT_INDEX_FILE GIT_WORK_TREE\n{{ {subjects}}} >> '{}'\nexit {status}",
                said(project).display()
            );
            hook(&w, project, "post-commit", &does);
        }

        let out = cli::run(&["member", "move", &w.member, "--to", "tools"], &w.ws);

        let told = cli::describe(&out);
        assert_eq!(out.status.code(), Some(0), "{fails}: {told}");
        moved(&w);
        for project in SIDES {
            let both = std::fs::read_to_string(said(project)).unwrap();
            let both: Vec<&str> = both.lines().collect();
            let of = |verb: &str, other: &str| format!("member move {} {verb} {other}", w.member);
            assert_eq!(
                both,
                [of("to", "tools"), of("from", "app")],
                "{fails}: {told}"
            );
        }
        let no = "its post-commit hook ended with exit status: 7; what the command did stands";
        let named: Vec<&str> = told.lines().filter(|line| line.contains(no)).collect();
        assert_eq!(named.len(), 1, "{fails}: {told}");
        let dir = project_dir(&w.ws, fails).display().to_string();
        assert!(named[0].contains(&dir), "{fails}: {told}");
        let again = format!("git -C {dir} hook run");
        assert!(told.contains(&again), "{fails}: {told}");
    }
}

const UNCOMMITTED: repoweave::refusal::RefusalKind =
    repoweave::refusal::RefusalKind::MemberEntryUncommitted;

#[test]
fn an_entry_with_a_change_that_is_not_committed_stays_and_another_edit_is_no_reason() {
    let w = weave();
    let app = project_dir(&w.ws, "app");
    let committed = manifest(&w.ws, "app");
    let owned = committed.replace("role = \"reference\"", "role = \"owned\"");
    let args = ["member", "move", &w.member, "--to", "tools"];
    let write = |text: &str| std::fs::write(app.join("rwv.toml"), text).unwrap();
    let mark = || common::git_in(&app, &["add", "rwv.toml"]);
    let edits: [(&str, &dyn Fn()); 3] = [
        ("in the file", &|| write(&owned)),
        ("marked too", &|| drop(mark())),
        ("marked alone", &|| write(&committed)),
    ];
    for (case, edit) in edits {
        edit();
        let before = stands(&w);
        let said = cli::refused(&cli::run(&args, &w.ws), UNCOMMITTED);
        assert!(said.contains(&w.member), "{case}: {said}");
        assert!(said.contains("commit it or undo it"), "{case}: {said}");
        assert_eq!(stands(&w), before, "{case}");
    }
    mark();
    write(&format!("# a person's\n{committed}"));

    cli::succeed(&args, &w.ws);

    assert!(manifest(&w.ws, "app").starts_with("# a person's\n"));
    let kept = common::git_in(&app, &["show", "HEAD:rwv.toml"]);
    assert!(!kept.contains("# a person's"), "{kept}");
    assert!(!kept.contains(&w.member), "{kept}");
    assert!(manifest(&w.ws, "tools").contains("role = \"reference\""));
}

#[test]
fn an_entry_that_no_commit_has_is_not_moved() {
    let w = weave();
    let app = project_dir(&w.ws, "app");
    let listed = manifest(&w.ws, "app");
    cli::succeed(&["member", "remove", &w.member], &w.ws);
    std::fs::write(app.join("rwv.toml"), &listed).unwrap();

    let args = ["member", "move", &w.member, "--to", "tools"];
    let said = cli::refused(&cli::run(&args, &w.ws), UNCOMMITTED);

    assert!(said.contains("commit it or undo it"), "{said}");
    assert_eq!(manifest(&w.ws, "app"), listed);
    assert!(!manifest(&w.ws, "tools").contains(&w.member));
}

/// The record of a stopped move as 0.28.4 writes it, and the starting states it
/// filed.
fn as_an_older_rwv_left_it(w: &Weave) {
    const ID: &str = "1798596384594986000";
    let root = w.ws.display().to_string();
    let record = serde_json::json!({
        "schema": 11,
        "release": "0.28.4",
        "id": ID,
        "verb": "member-move",
        "history": null,
        "project": "app",
        "source": root,
        "target": root,
        "retire": false,
        "phase": "replay",
        "backends": { "(project)": "git", w.member.as_str(): "git" },
        "started_at": "2026-12-30T02:06:24Z",
        "take_in": {
            "merge_upstream": false,
            "reset_to_upstream": [],
            "roles": [],
            "repos": [],
            "dirty": false,
            "commit": false,
            "message": null,
            "no_materialize": false,
            "upstream_tips": {},
            "sync_from": null,
            "reset_to_target": [],
            "source_tip": null,
            "allow_member_change": [],
            "receiving": {},
            "realigned": [],
            "left_behind": [],
            "planned_reports": [],
            "steps": [],
            "next_step": 0,
            "pick": null,
            "moving": { "to": "tools", "repos": [w.member] },
            "merged": [],
            "abort_begun": false,
            "retire_stopped": false,
            "take_as_finished_consent": false
        }
    });
    std::fs::write(w.ws.join(".rwv-op"), record.to_string()).unwrap();
    for project in SIDES {
        let state = format!("refs/rwv/pre-op/{ID}/checkout/main");
        common::git_in(project_dir(&w.ws, project), &["update-ref", &state, "HEAD"]);
    }
}

#[test]
fn a_move_that_an_older_rwv_left_is_refused_with_both_ways_and_the_one_here_tells_where_it_stands()
{
    let w = weave();
    as_an_older_rwv_left_it(&w);
    let before = stands(&w);

    let out = cli::run(&["abort"], &w.ws);

    let said = cli::refused(&out, repoweave::refusal::RefusalKind::Unmigrated);
    assert!(said.contains("can still end it whole"), "{said}");
    assert!(said.contains("moves nothing back"), "{said}");
    let ends = "abort --discard-unreadable-record";
    let said = cli::describe(&cli::run(&["doctor", "--migrate"], &w.ws));
    assert!(said.lines().any(|line| line.ends_with(ends)), "{said}");
    let ends: Vec<&str> = ends.split(' ').collect();
    let told = cli::describe(&cli::succeed(&ends, &w.ws));
    let lists = "project `app` lists it, project `tools` does not list it";
    assert!(told.contains(&format!("{}: {lists}", w.member)), "{told}");
    assert_eq!(stands(&w), before);
    assert!(!w.ws.join(".rwv-op").exists());
    cli::succeed(&["member", "move", &w.member, "--to", "tools"], &w.ws);
    moved(&w);
}

#[test]
fn a_member_that_neither_project_lists_after_an_older_move_is_adopted_again_by_the_line() {
    let w = weave();
    cli::succeed(&["member", "remove", &w.member], &w.ws);
    as_an_older_rwv_left_it(&w);

    let ends = ["abort", "--discard-unreadable-record"];
    let told = cli::describe(&cli::succeed(&ends, &w.ws));

    let adopts = cli::printed_rwv_command(&told, "member add", &[]);
    let adopts: Vec<&str> = adopts.iter().map(String::as_str).collect();
    cli::succeed(&adopts, &w.ws);
    assert!(manifest(&w.ws, "app").contains(&w.member));
}
