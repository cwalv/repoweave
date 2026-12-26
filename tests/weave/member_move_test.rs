//! `rwv member move`: members change projects as one operation, each project
//! repo committing its half, the whole put back by `rwv abort` and finished by
//! `--continue`.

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

fn leaves_nothing_of_the_op(w: &Weave) {
    for project in ["app", "tools"] {
        let out = common::rwv()
            .args(["doctor", "--all", "--json", "--project", project])
            .current_dir(&w.ws)
            .output()
            .unwrap();
        let report = String::from_utf8_lossy(&out.stdout);
        assert!(
            !report.contains("orphaned-record") && !report.contains("starting state"),
            "{project}: {report}"
        );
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

fn refuse_commits_in(dir: &Path, hooks: &Path) {
    std::fs::create_dir_all(hooks).unwrap();
    common::write_executable(&hooks.join("commit-msg"), "#!/bin/sh\nexit 1\n");
    common::git_in(dir, &["config", "core.hooksPath", &hooks.to_string_lossy()]);
}

fn allow_commits_in(dir: &Path) {
    common::git_in(dir, &["config", "--unset", "core.hooksPath"]);
}

#[test]
fn a_refused_source_commit_parks_the_move_and_continue_finishes_it() {
    let w = weave();
    let app = project_dir(&w.ws, "app");
    let tools = project_dir(&w.ws, "tools");
    let app_before = common::git_in(&app, &["rev-parse", "HEAD"]);
    refuse_commits_in(&app, &w.ws.parent().unwrap().join("hooks"));

    let parked = cli::run(&["member", "move", &w.member, "--to", "tools"], &w.ws);
    let said = cli::describe(&parked);

    assert!(!parked.status.success(), "{said}");
    assert!(said.contains("rwv member move --continue"), "{said}");
    assert!(
        manifest(&w.ws, "tools").contains(&w.member),
        "the add stands"
    );
    assert_eq!(common::git_in(&app, &["rev-parse", "HEAD"]), app_before);
    assert!(w.ws.join(".rwv-op").exists(), "the op is recorded");

    allow_commits_in(&app);
    let resumed = cli::succeed(&["member", "move", "--continue"], &w.ws);

    assert!(
        cli::describe(&resumed).contains("Moved"),
        "{}",
        cli::describe(&resumed)
    );
    assert!(!manifest(&w.ws, "app").contains(&w.member));
    assert!(!w.ws.join(".rwv-op").exists());
    assert_eq!(commits(&tools).parse::<u32>().unwrap(), 2);
    leaves_nothing_of_the_op(&w);
}

#[test]
fn abort_puts_both_projects_back_where_they_were() {
    let w = weave();
    let app = project_dir(&w.ws, "app");
    let tools = project_dir(&w.ws, "tools");
    let before = (
        common::git_in(&app, &["rev-parse", "HEAD"]),
        common::git_in(&tools, &["rev-parse", "HEAD"]),
    );
    refuse_commits_in(&app, &w.ws.parent().unwrap().join("hooks"));
    let parked = cli::run(&["member", "move", &w.member, "--to", "tools"], &w.ws);
    assert!(!parked.status.success(), "{}", cli::describe(&parked));
    assert_ne!(common::git_in(&tools, &["rev-parse", "HEAD"]), before.1);

    let aborted = cli::succeed(&["abort"], &w.ws);

    assert_eq!(
        (
            common::git_in(&app, &["rev-parse", "HEAD"]),
            common::git_in(&tools, &["rev-parse", "HEAD"]),
        ),
        before,
        "{}",
        cli::describe(&aborted)
    );
    assert!(manifest(&w.ws, "app").contains(&w.member));
    assert!(!manifest(&w.ws, "tools").contains(&w.member));
    assert!(!w.ws.join(".rwv-op").exists());
    assert_eq!(common::git_in(&tools, &["status", "--porcelain"]), "");
    assert_eq!(common::git_in(&app, &["status", "--porcelain"]), "");
    leaves_nothing_of_the_op(&w);
}

fn refused(w: &Weave, args: &[&str]) -> String {
    let out = cli::run(args, &w.ws);
    assert_eq!(out.status.code(), Some(1), "{}", cli::describe(&out));
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn nothing_moved(w: &Weave) {
    assert!(manifest(&w.ws, "app").contains(&w.member));
    assert!(!manifest(&w.ws, "tools").contains(&w.member));
    assert!(!w.ws.join(".rwv-op").exists());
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

fn move_killed_at(w: &Weave, point: &str) {
    let mut cmd = common::rwv_std();
    cmd.args(["member", "move", &w.member, "--to", "tools"])
        .current_dir(&w.ws);
    let held = common::pause::Paused::spawn(cmd, point, &w.ws.parent().unwrap().join("pause"))
        .expect("the move is held at its point");
    held.kill();
    assert!(
        w.ws.join(".rwv-op").exists(),
        "the kill leaves the op recorded"
    );
}

/// What a move leaves that is killed as it commits in the source: the
/// destination's commit made, and in the source, staged and not committed,
/// what `finished` holds there, a like weave whose move goes through.
fn move_killed_as_it_commits_in_the_source(w: &Weave, finished: &Weave) {
    move_killed_at(w, "member-move-entered");
    let args = ["member", "move", &finished.member, "--to", "tools"];
    cli::succeed(&args, &finished.ws);
    let app = project_dir(&w.ws, "app");
    std::fs::write(app.join("rwv.toml"), manifest(&finished.ws, "app")).unwrap();
    // raw lock bytes: the lock another weave's move wrote, byte for byte
    std::fs::write(app.join("rwv.lock"), lock(&finished.ws, "app")).unwrap();
    common::git_in(&app, &["add", "rwv.toml", "rwv.lock"]);
}

fn edit_by_hand(w: &Weave, project: &str) {
    let path = project_dir(&w.ws, project).join("rwv.toml");
    std::fs::write(path, by_hand(&manifest(&w.ws, project))).unwrap();
}

fn by_hand(text: &str) -> String {
    let ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
    format!("# a person's{ending}{text}")
}

#[test]
fn abort_takes_back_what_a_killed_move_had_staged_and_no_edit_of_a_persons() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Edited {
        Never,
        BeforeTheMove,
        AfterTheKill,
        AndStagedAfterTheKill,
    }
    use Edited::*;
    let endings = [
        common::LineEndings::Verbatim,
        common::LineEndings::Converted,
    ];
    for (killed_in, on_disk) in ["tools", "app"]
        .iter()
        .flat_map(|p| endings.map(|on_disk| (*p, on_disk)))
    {
        for edited in [Never, BeforeTheMove, AfterTheKill, AndStagedAfterTheKill] {
            let case = format!("killed in {killed_in}, edited {edited:?}, {on_disk:?}");
            let (w, finished) = (weave(), weave());
            for w in [&w, &finished] {
                if edited == Never {
                    let app = project_dir(&w.ws, "app");
                    let text = manifest(&w.ws, "app");
                    let noted = text.replace("[repositories", "# noted\n[repositories");
                    std::fs::write(app.join("rwv.toml"), noted).unwrap();
                    common::git_in(&app, &["commit", "-qam", "a note"]);
                }
                for project in ["app", "tools"] {
                    let dir = project_dir(&w.ws, project);
                    on_disk.pin(&dir);
                    std::fs::remove_file(dir.join("rwv.toml")).unwrap();
                    common::git_in(&dir, &["checkout", "--", "rwv.toml"]);
                }
                if edited == BeforeTheMove {
                    edit_by_hand(w, killed_in);
                }
            }
            // The manifest byte for byte; the lock is rwv's own, written with LF.
            let texts = || {
                let lock = |p| lock(&w.ws, p).replace("\r\n", "\n");
                ["app", "tools"].map(|p| (manifest(&w.ws, p), lock(p)))
            };
            let mut before = texts();
            match killed_in {
                "tools" => move_killed_at(&w, "commit-marked"),
                _ => move_killed_as_it_commits_in_the_source(&w, &finished),
            }
            assert_ne!(texts(), before, "{case}: the kill came too early");
            if matches!(edited, AfterTheKill | AndStagedAfterTheKill) {
                edit_by_hand(&w, killed_in);
                let (manifest, _) = &mut before[usize::from(killed_in == "tools")];
                *manifest = by_hand(manifest);
            }
            if edited == AndStagedAfterTheKill {
                common::git_in(project_dir(&w.ws, killed_in), &["add", "rwv.toml"]);
            }

            let aborted = cli::run(&["abort"], &w.ws);

            let said = cli::describe(&aborted);
            assert!(aborted.status.success(), "{case}: {said}");
            assert_eq!(texts(), before, "{case}: {said}");
            for p in ["app", "tools"] {
                let status = common::git_in(project_dir(&w.ws, p), &["status", "--porcelain"]);
                let stays = edited != Never && p == killed_in;
                let left = if stays { "M rwv.toml" } else { "" };
                let status: Vec<&str> = status.split_whitespace().collect();
                assert_eq!(status.join(" "), left, "{case}, {p}: {said}");
            }
            leaves_nothing_of_the_op(&w);
        }
    }
}

const KILLED_AFTER: [&str; 2] = ["member-move-entered", "member-move-left"];

#[test]
fn a_move_killed_after_a_commit_is_ended_by_abort_with_both_projects_back() {
    for point in KILLED_AFTER {
        let w = weave();
        let heads = |w: &Weave| {
            (
                common::git_in(project_dir(&w.ws, "app"), &["rev-parse", "HEAD"]),
                common::git_in(project_dir(&w.ws, "tools"), &["rev-parse", "HEAD"]),
            )
        };
        let before = heads(&w);
        move_killed_at(&w, point);

        let aborted = cli::succeed(&["abort"], &w.ws);

        assert_eq!(heads(&w), before, "{point}: {}", cli::describe(&aborted));
        assert!(manifest(&w.ws, "app").contains(&w.member), "{point}");
        assert!(!manifest(&w.ws, "tools").contains(&w.member), "{point}");
        assert!(!w.ws.join(".rwv-op").exists(), "{point}");
        leaves_nothing_of_the_op(&w);
    }
}

#[test]
fn a_move_killed_after_a_commit_is_finished_by_continue() {
    for point in KILLED_AFTER {
        let w = weave();
        move_killed_at(&w, point);

        let resumed = cli::succeed(&["member", "move", "--continue"], &w.ws);

        assert!(cli::describe(&resumed).contains("Moved"), "{point}");
        assert!(!manifest(&w.ws, "app").contains(&w.member), "{point}");
        assert!(manifest(&w.ws, "tools").contains(&w.member), "{point}");
        assert_eq!(commits(&project_dir(&w.ws, "tools")), "2", "{point}");
        assert!(!w.ws.join(".rwv-op").exists(), "{point}");
        leaves_nothing_of_the_op(&w);
    }
}

#[test]
fn a_refused_destination_commit_parks_the_move_with_nothing_written_and_both_ways_on_work() {
    let w = weave();
    let app = project_dir(&w.ws, "app");
    let tools = project_dir(&w.ws, "tools");
    let heads = || {
        (
            common::git_in(&app, &["rev-parse", "HEAD"]),
            common::git_in(&tools, &["rev-parse", "HEAD"]),
        )
    };
    let before = heads();
    refuse_commits_in(&tools, &w.ws.parent().unwrap().join("hooks"));

    let parked = cli::run(&["member", "move", &w.member, "--to", "tools"], &w.ws);
    let said = cli::describe(&parked);

    assert!(!parked.status.success(), "{said}");
    assert!(
        said.contains("rwv member move --continue") && said.contains("rwv abort"),
        "{said}"
    );
    assert_eq!(heads(), before, "neither project committed");
    assert_eq!(
        common::git_in(&tools, &["status", "--porcelain"]),
        "",
        "the destination's files are put back"
    );
    assert!(manifest(&w.ws, "app").contains(&w.member));
    assert!(w.ws.join(".rwv-op").exists());

    cli::succeed(&["abort"], &w.ws);
    assert_eq!(heads(), before);
    assert!(!w.ws.join(".rwv-op").exists());
    leaves_nothing_of_the_op(&w);

    let parked_again = cli::run(&["member", "move", &w.member, "--to", "tools"], &w.ws);
    assert!(
        !parked_again.status.success(),
        "{}",
        cli::describe(&parked_again)
    );
    allow_commits_in(&tools);
    let resumed = cli::succeed(&["member", "move", "--continue"], &w.ws);

    assert!(
        cli::describe(&resumed).contains("Moved"),
        "{}",
        cli::describe(&resumed)
    );
    assert!(manifest(&w.ws, "tools").contains(&w.member));
    assert!(!manifest(&w.ws, "app").contains(&w.member));
    assert_eq!(commits(&tools), "2");
    leaves_nothing_of_the_op(&w);
}

/// A move killed inside a project commit, whose project checkouts the
/// operator then switches by hand: the commit cannot be finished, so the
/// move's `--continue` refuses naming `--abandon-interrupted` on itself, and
/// that line, run as printed, ends the write.
#[test]
fn a_moved_checkout_after_a_kill_is_abandoned_by_the_printed_continue() {
    let w = weave();
    move_killed_at(&w, "commit-marked");
    for project in ["app", "tools"] {
        common::git_in(
            project_dir(&w.ws, project),
            &["switch", "-q", "-c", "hotfix"],
        );
    }

    let refused = cli::run(&["member", "move", "--continue"], &w.ws);
    let said = cli::describe(&refused);
    let line = said
        .lines()
        .map(str::trim)
        .find(|l| l.ends_with("member move --continue --abandon-interrupted"))
        .unwrap_or_else(|| panic!("the refusal names the abandon:\n{said}"))
        .to_owned();

    let args: Vec<&str> = line.split_whitespace().skip(1).collect();
    let abandoned = cli::run(&args, &w.ws);
    let after = cli::describe(&abandoned);
    assert_ne!(
        abandoned.status.code(),
        Some(2),
        "`{line}` is a usage error:\n{after}"
    );
    assert!(
        after.contains("ended the interrupted write"),
        "`{line}`:\n{after}"
    );
}
