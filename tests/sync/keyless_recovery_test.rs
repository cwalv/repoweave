//! A write rwv makes outside any operation, killed between its steps, is
//! finished by the next verb that makes writes of its row: `rwv switch` and
//! alignment for an advance, a switch or a detach, `rwv lock --commit` for a
//! commit. Every other verb about to write that checkout refuses it as
//! interrupted, naming the verb that finishes it and `--abandon-interrupted`.
//!
//! The fixture is one weave: project `app` on `main`, pinning `lib` at
//! `two`, with `lib`'s branch `main` one commit ahead at `three`.

use std::path::{Path, PathBuf};

use crate::common;

const LIB: &str = "github/acme/lib";
const PROJECT: &str = "app";

struct Fixture {
    _tmp: tempfile::TempDir,
    weave: PathBuf,
    lib: PathBuf,
    project: PathBuf,
    two: String,
    scratch: PathBuf,
}

fn commit_file(repo: &Path, file: &str, content: &str, msg: &str) -> String {
    std::fs::write(repo.join(file), content).unwrap();
    common::git_in(repo, &["add", file]);
    common::git_in(repo, &["commit", "-q", "-m", msg]);
    common::git_in(repo, &["rev-parse", "HEAD"])
}

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "-q", "-b", "main"]);
    common::git_in(path, &["config", "user.email", "test@test.com"]);
    common::git_in(path, &["config", "user.name", "Test"]);
    common::git_in(path, &["config", "core.autocrlf", "false"]);
}

fn fixture() -> Fixture {
    let tmp = common::tempdir().unwrap();
    let weave = tmp.path().join("weave");
    let lib = common::under(&weave, LIB);
    init_repo(&lib);
    commit_file(&lib, "README.md", "init\n", "init");
    let two = commit_file(&lib, "notes.txt", "two\n", "two");

    let project = weave.join("projects").join(PROJECT);
    init_repo(&project);
    common::set_up_lock_driver(&project);
    let url = common::file_url(&lib);
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\n\
             role = \"owned\"\n"
        ),
    )
    .unwrap();
    common::fixture_lock(&project, &[(LIB, &url, &two)]);
    common::git_in(&project, &["add", ".gitattributes", "rwv.toml", "rwv.lock"]);
    common::git_in(&project, &["commit", "-q", "-m", "lock: initial"]);
    common::record_trunk(&project);
    std::fs::write(weave.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    commit_file(&lib, "notes.txt", "three\n", "three");

    let scratch = tmp.path().join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    Fixture {
        _tmp: tmp,
        weave,
        lib,
        project,
        two,
        scratch,
    }
}

impl Fixture {
    fn killed_at(&self, args: &[&str], point: &str) {
        let mut cmd = common::rwv_std();
        cmd.args(args).current_dir(&self.weave);
        common::pause::Paused::spawn(cmd, point, &self.scratch.join(format!("pause-{point}")))
            .unwrap_or_else(|e| panic!("rwv {args:?} reaches {point}: {e}"))
            .kill();
        assert!(
            marked(&self.project) || marked(&self.lib),
            "rwv {args:?} killed at {point} leaves its marker"
        );
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        common::cli::run(args, &self.weave)
    }

    fn lock_commits(&self) -> Vec<String> {
        common::git_in(&self.project, &["log", "--format=%s"])
            .lines()
            .filter(|l| *l != "lock: initial")
            .map(str::to_owned)
            .collect()
    }
}

fn head(repo: &Path) -> String {
    common::git_in(repo, &["rev-parse", "HEAD"])
}

fn branch(repo: &Path) -> Option<String> {
    let out = crate::common::cleared_env::command("git")
        .args(["symbolic-ref", "-q", "--short", "HEAD"])
        .current_dir(repo)
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn marker(repo: &Path) -> PathBuf {
    let args = [
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        "rwv-marker",
    ];
    common::git_in(repo, &args).into()
}

fn marked(repo: &Path) -> bool {
    marker(repo).exists()
}

fn ok(out: &std::process::Output) -> String {
    let said = common::cli::describe(out);
    assert!(out.status.success(), "{said}");
    said
}

fn refused(out: &std::process::Output) -> String {
    let said = common::cli::describe(out);
    assert!(!out.status.success(), "{said}");
    said
}

/// A commit of the lock that `rwv member set-url` makes, killed at `point`, is
/// finished by `rwv lock --commit`: the url in the commit, nothing left marked.
/// Before that `rwv switch`, a verb of another row, and a verb that commits a
/// setting refuse there, naming `rwv lock --commit`, and move nothing.
fn a_lock_commit_killed_at(point: &str) {
    let f = fixture();
    let url = common::file_url(f.scratch.join("elsewhere"));
    ok(&f.run(&["member", "pin", LIB, "HEAD", "--commit"]));
    f.killed_at(&["member", "set-url", LIB, &url], point);
    let before = head(&f.project);
    let manifest = std::fs::read_to_string(f.project.join("rwv.toml")).unwrap();

    for args in [
        &["switch", "--detach", "HEAD"][..],
        &["member", "set-role", LIB, "dependency"],
        &["member", "pin", LIB, "HEAD", "--commit"],
    ] {
        let said = refused(&f.run(args));
        assert!(said.contains("rwv lock --commit"), "{said}");
        assert_eq!(head(&f.project), before, "{said}");
        assert_eq!(branch(&f.project).as_deref(), Some("main"), "{said}");
        assert!(marked(&f.project), "{said}");
    }
    let stands = std::fs::read_to_string(f.project.join("rwv.toml")).unwrap();
    assert_eq!(stands, manifest);

    let said = ok(&f.run(&["lock", "--commit"]));
    assert!(!marked(&f.project), "{said}");
    assert_eq!(branch(&f.project).as_deref(), Some("main"), "{said}");
    for file in ["rwv.toml", "rwv.lock"] {
        let has = common::git_in(&f.project, &["show", &format!("HEAD:{file}")]);
        assert!(has.contains(&url), "{has}");
    }
    ok(&f.run(&["member", "set-role", LIB, "dependency"]));
    ok(&f.run(&["switch", "--detach", "HEAD"]));
}

#[test]
fn a_lock_commit_killed_once_committed_is_finished_by_lock_commit() {
    a_lock_commit_killed_at("commit-made");
}

#[test]
fn a_lock_commit_killed_before_committing_is_finished_by_lock_commit() {
    a_lock_commit_killed_at("commit-marked");
}

/// The project as an `rwv switch --detach` of an earlier release left it, which was
/// killed at `point`. An update still detaches a member so, and its marker is taken.
fn a_detach_of_the_project_left_at(f: &Fixture, point: &str) {
    let three = head(&f.lib);
    ok(&f.run(&["switch", "--detach", "HEAD"]));
    common::git_in(&f.lib, &["switch", "-q", "main"]);
    f.killed_at(&["update"], point);
    let left = std::fs::read_to_string(marker(&f.lib)).unwrap();
    std::fs::remove_file(marker(&f.lib)).unwrap();
    common::git_in(&f.lib, &["checkout", "-q", "--detach", &f.two]);
    if point == "detach-marked" {
        common::git_in(&f.project, &["switch", "-q", "main"]);
    }
    let of_project = head(&f.project);
    let left = left
        .replace(&three, &of_project)
        .replace(&f.two, &of_project);
    std::fs::write(marker(&f.project), left).unwrap();
}

/// A detach of the project killed at `point` is finished by `rwv switch`:
/// back onto `main` with the members aligned, nothing left marked. Before
/// that, `rwv lock --commit` refuses there naming `rwv switch`, and writes
/// nothing, `rwv.lock` included.
fn a_switch_detach_killed_at(point: &str, then: &[&str]) {
    let f = fixture();
    a_detach_of_the_project_left_at(&f, point);
    let before = head(&f.project);

    let said = refused(&f.run(&["lock", "--commit"]));
    assert!(said.contains("rwv switch"), "{said}");
    assert!(f.lock_commits().is_empty(), "{said}");
    assert_eq!(
        common::git_in(&f.project, &["status", "--porcelain", "-uno"]),
        "",
        "{said}"
    );
    assert_eq!(head(&f.project), before, "{said}");
    assert!(marked(&f.project), "{said}");

    let said = ok(&f.run(then));
    assert!(!marked(&f.project) && !marked(&f.lib), "{said}");
    match then {
        ["branch", "create", name, ..] => {
            assert_eq!(branch(&f.project).as_deref(), Some(*name), "{said}");
        }
        ["switch", "main"] => {
            assert_eq!(branch(&f.project).as_deref(), Some("main"), "{said}");
            assert_eq!(branch(&f.lib).as_deref(), Some("main"), "{said}");
        }
        _ => {
            assert_eq!(branch(&f.project), None, "{said}");
            assert_eq!(head(&f.lib), f.two, "{said}");
        }
    }
}

#[test]
fn a_detach_killed_once_moved_is_finished_by_switching_back() {
    a_switch_detach_killed_at("detach-moved", &["switch", "main"]);
}

#[test]
fn a_detach_killed_once_marked_is_finished_by_switching_back() {
    a_switch_detach_killed_at("detach-marked", &["switch", "main"]);
}

#[test]
fn a_detach_killed_once_moved_is_finished_by_creating_a_branch_there() {
    a_switch_detach_killed_at("detach-moved", &["branch", "create", "feat", "--declared"]);
}

#[test]
fn a_detach_killed_once_moved_is_finished_by_detaching_again() {
    a_switch_detach_killed_at("detach-moved", &["switch", "--detach", "HEAD"]);
}

/// Alignment outside any operation, killed while it switches or advances a
/// member, is finished by the next alignment: the member on its branch,
/// nothing left marked.
fn an_update_killed_at(point: &str) {
    let f = fixture();
    match point {
        "advance-marked" | "advance-moved" => {
            let url = common::file_url(&f.lib);
            common::git_in(&f.lib, &["remote", "add", "origin", &url]);
            common::git_in(&f.lib, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
            common::git_in(&f.lib, &["branch", "-q", "-u", "origin/main"]);
            common::git_in(&f.lib, &["reset", "-q", "--hard", "HEAD~2"]);
        }
        _ => {
            common::git_in(&f.lib, &["checkout", "-q", "--detach", &f.two]);
        }
    }
    f.killed_at(&["update"], point);
    assert!(marked(&f.lib));

    let said = ok(&f.run(&["update"]));
    assert!(!marked(&f.lib), "{said}");
    assert_eq!(branch(&f.lib).as_deref(), Some("main"), "{said}");
    if point.starts_with("advance-") {
        assert_eq!(head(&f.lib), f.two, "{said}");
    }
}

#[test]
fn an_alignment_killed_once_it_switched_a_member_is_finished_by_the_next() {
    an_update_killed_at("switch-moved");
}

#[test]
fn an_alignment_killed_once_it_marked_a_member_is_finished_by_the_next() {
    an_update_killed_at("switch-marked");
}

#[test]
fn an_alignment_killed_once_it_advanced_a_member_is_finished_by_the_next() {
    an_update_killed_at("advance-moved");
}

#[test]
fn an_alignment_killed_once_it_marked_an_advance_is_finished_by_the_next() {
    an_update_killed_at("advance-marked");
}

/// `rwv doctor` names a move killed outside any operation with `rwv switch`
/// or `rwv update`, and each of the two clears the finding.
#[test]
fn a_killed_move_is_named_by_doctor_and_cleared_by_each_verb_it_names() {
    for finish in [&["switch", "main"][..], &["update"][..]] {
        let f = fixture();
        common::git_in(&f.lib, &["checkout", "-q", "--detach", &f.two]);
        f.killed_at(&["update"], "switch-moved");

        let report = common::cli::describe(&f.run(&["doctor"]));
        assert!(report.contains("checkout-interrupted keyless"), "{report}");
        assert!(
            report.contains("`rwv switch`, or aligning outside an operation (`rwv update`)"),
            "{report}"
        );

        let said = ok(&f.run(finish));
        assert!(!marked(&f.lib), "{finish:?}: {said}");
        let after = common::cli::describe(&f.run(&["doctor"]));
        assert!(
            !after.contains("checkout-interrupted"),
            "{finish:?}: {after}"
        );
    }
}

/// The fixture again as a primary weave, with a workweave whose `lib` and
/// project checkouts are worktrees of the primary's on `ww/project`, and
/// `lib` committed there once: the primary and its workweave.
fn with_a_workweave() -> (Fixture, PathBuf) {
    let f = fixture();
    common::git_in(&f.lib, &["reset", "-q", "--hard", &f.two]);
    let ww = f.weave.parent().unwrap().join("ww");
    std::fs::create_dir_all(ww.join("projects")).unwrap();
    let ww_lib = common::under(&ww, LIB);
    std::fs::create_dir_all(ww_lib.parent().unwrap()).unwrap();
    common::git_in(
        &f.lib,
        &[
            "worktree",
            "add",
            "-q",
            ww_lib.to_str().unwrap(),
            "-b",
            "ww/project",
        ],
    );
    let ww_project = ww.join("projects").join(PROJECT);
    common::git_in(
        &f.project,
        &[
            "worktree",
            "add",
            "-q",
            ww_project.to_str().unwrap(),
            "-b",
            "ww/project",
        ],
    );
    common::record_feature(&f.project, "ww/project", "main");
    std::fs::write(ww.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    commit_file(&ww_lib, "feature.txt", "feature\n", "feature");
    (f, ww)
}

/// A landing meeting a switch an alignment outside any operation left cut
/// short in the checkout it lands into refuses there, naming the verb that
/// finishes it, and never finishes it: the marker stands and the branch
/// has not moved.
#[test]
fn a_landing_meeting_a_keyless_interrupted_switch_refuses_and_leaves_it() {
    let (f, ww) = with_a_workweave();
    common::git_in(&f.lib, &["checkout", "-q", "--detach", &f.two]);
    f.killed_at(&["update"], "switch-moved");
    let main_before = common::git_in(&f.lib, &["rev-parse", "main"]);

    let out = common::cli::run(&["land"], &ww);

    let said = refused(&out);
    assert!(said.contains("rwv switch"), "{said}");
    assert!(marked(&f.lib), "{said}");
    assert_eq!(
        common::git_in(&f.lib, &["rev-parse", "main"]),
        main_before,
        "{said}"
    );
}

/// An operation meeting a switch an alignment outside any operation left
/// cut short in a member it aligns never finishes it, though its own
/// alignment finds that member where it puts it: the marker stands, and the
/// member is where the kill left it.
#[test]
fn a_cherry_pick_aligning_a_keyless_interrupted_switch_never_finishes_it() {
    let (f, ww) = with_a_workweave();
    let ww_lib = common::under(&ww, LIB);
    let tip = head(&ww_lib);
    common::git_in(&ww_lib, &["checkout", "-q", "--detach", &tip]);
    let mut update = common::rwv_std();
    update.args(["update"]).current_dir(&ww);
    common::pause::Paused::spawn(update, "switch-moved", &f.scratch.join("pause-update"))
        .unwrap_or_else(|e| panic!("rwv update reaches switch-moved: {e}"))
        .kill();
    assert!(marked(&ww_lib));
    let notes = commit_file(&f.project, "NOTES.md", "notes\n", "notes");

    let out = common::cli::run(&["cherry-pick", &notes], &ww);

    let said = common::cli::describe(&out);
    assert!(marked(&ww_lib), "{said}");
    assert_eq!(branch(&ww_lib).as_deref(), Some("ww/project"), "{said}");
    assert_eq!(head(&ww_lib), tip, "{said}");
}

/// `rwv lock` takes no pin from a member a fast-forward was killed in, whether
/// or not its branch has moved, and takes it once the next update has ended it.
#[test]
fn no_pin_is_taken_from_a_member_a_killed_advance_left_marked() {
    for point in ["advance-marked", "advance-moved"] {
        let f = fixture();
        let three = head(&f.lib);
        let url = common::file_url(&f.lib);
        common::git_in(&f.lib, &["remote", "add", "origin", &url]);
        common::git_in(&f.lib, &["branch", "-q", "published"]);
        common::git_in(&f.lib, &["update-ref", "refs/remotes/origin/main", &three]);
        common::git_in(&f.lib, &["branch", "-q", "-u", "origin/main"]);
        let lock = f.project.join("rwv.lock");
        common::fixture_lock(&f.project, &[(LIB, &url, &three)]);
        common::git_in(&f.lib, &["reset", "-q", "--hard", "HEAD~2"]);
        let one = head(&f.lib);
        f.killed_at(&["update"], point);
        common::fixture_lock(&f.project, &[(LIB, &url, &one)]);
        common::git_in(&f.project, &["commit", "-qam", "the pin before"]);
        let before = std::fs::read(&lock).unwrap();
        if point == "advance-moved" {
            assert_eq!(head(&f.lib), three);
        } else {
            commit_file(&f.lib, "more.txt", "more", "more");
        }

        let out = f.run(&["lock"]);
        let said = common::cli::describe(&out);
        assert!(!out.status.success(), "{point}: {said}");
        assert!(
            said.contains("an operation is stopped in it"),
            "{point}: {said}"
        );
        assert_eq!(std::fs::read(&lock).unwrap(), before, "{point}");
        let doctor = common::cli::describe(&f.run(&["doctor"]));
        assert!(doctor.contains("checkout-interrupted"), "{doctor}");
    }
}
