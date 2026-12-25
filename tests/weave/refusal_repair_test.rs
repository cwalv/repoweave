//! Each refusal here is reached through the shipped binary and repaired with
//! the command its own output names, then the refused verb is run again.

use std::path::{Path, PathBuf};

use repoweave::diagnosis::State;
use repoweave::refusal::RefusalKind;
use std::process::Output;

use crate::common::{self, cli};

fn init_repo_with_commit(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "--initial-branch=main"]);
    common::git_in(path, &["config", "user.email", "test@test.com"]);
    common::git_in(path, &["config", "user.name", "Test"]);
    std::fs::write(path.join("README"), "init").unwrap();
    common::git_in(path, &["add", "."]);
    common::git_in(path, &["commit", "-m", "initial"]);
}

/// A workspace `<tmp>/ws` whose project `project` is a committed repo holding
/// a manifest for the one member `github/org/repo`.
fn make_workspace(tmp: &Path, project: &str) -> PathBuf {
    let ws = tmp.join("ws");
    let repo = ws.join("github/org/repo");
    init_repo_with_commit(&repo);
    let project_dir = ws.join("projects").join(project);
    std::fs::create_dir_all(&project_dir).unwrap();
    let manifest = format!(
        "history = \"linear\"\n[repositories.\"github/org/repo\"]\ntype = \"git\"\nurl = \"file://{}\"\nbranch = \"main\"\nrole = \"owned\"\n",
        common::url_path(&repo)
    );
    std::fs::write(project_dir.join("rwv.toml"), manifest).unwrap();
    common::make_project_repo(&project_dir);
    ws
}

/// `rwv activate` run inside a workweave refuses naming the primary; cd-ing
/// there and re-running the same verb activates. Catches a refusal that names
/// a path other than the primary, or a primary that then fails to activate.
#[test]
fn activate_in_a_workweave_is_repaired_by_running_it_in_the_primary_it_names() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    let weave = tmp.path().join(".workweaves");
    std::fs::create_dir_all(&weave).unwrap();
    common::cli::succeed(
        &["workweave", "create", "--project", "web-app", "hotfix"],
        &ws,
    );
    let ww = weave.join("web-app--hotfix");

    let out = cli::run(&["activate", "web-app", "--no-materialize"], &ww);
    let stderr = cli::refused(&out, RefusalKind::WrongCheckoutKind);
    let named = stderr
        .split_once("cd to primary (")
        .and_then(|(_, rest)| rest.split_once(')'))
        .map(|(path, _)| PathBuf::from(path))
        .unwrap_or_else(|| panic!("the refusal names no primary:\n{stderr}"));
    common::assert_names_operator_path(&stderr, &named);
    assert!(!ws.join(".rwv-active").exists());

    cli::succeed(&["activate", "web-app", "--no-materialize"], &named);
    assert_eq!(
        std::fs::read_to_string(ws.join(".rwv-active"))
            .unwrap()
            .trim(),
        "web-app"
    );
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// The first indented choice line of `stderr` that starts `prefix`: the
/// command a choice block prints under its heading.
fn choice_command(stderr: &str, prefix: &str) -> String {
    stderr
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with(prefix))
        .unwrap_or_else(|| panic!("no choice `{prefix}...` in:\n{stderr}"))
        .to_owned()
}

/// An empty workspace at `<tmp>/ws` with each of `projects` made by `rwv init`
/// so the last is the one presented.
fn init_weave(tmp: &Path, projects: &[&str]) -> PathBuf {
    let ws = tmp.join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    for project in projects.iter().rev() {
        cli::succeed(&["init", project, "--history", "linear"], &ws);
    }
    ws
}

/// A bare remote `<tmp>/<name>.git` whose `main` holds one commit, and its URL.
fn remote(tmp: &Path, name: &str) -> String {
    let bare = tmp.join(format!("{name}.git"));
    common::init_bare_repo_with_commit(&bare);
    common::file_url(&bare)
}

/// The path `rwv member add <url>` gave the one member of `project`.
fn sole_member(ws: &Path, project: &str) -> String {
    let manifest = repoweave::manifest::Manifest::from_path(
        &ws.join("projects").join(project).join("rwv.toml"),
    )
    .unwrap();
    let paths: Vec<String> = manifest
        .iter_entries()
        .map(|(path, _)| path.as_str().to_owned())
        .collect();
    assert_eq!(paths.len(), 1, "{paths:?}");
    paths.into_iter().next().unwrap()
}

/// A workspace whose presented project `a` is the one workweave `a--w1`'s
/// project, beside a second project `b`. Returns the weave and the workweave.
fn two_projects_and_a_workweave(tmp: &Path) -> (PathBuf, PathBuf) {
    let ws = init_weave(tmp, &["b", "a"]);
    cli::succeed(&["workweave", "create", "--project", "a", "w1"], &ws);
    let ww = tmp.join(".workweaves").join("a--w1");
    assert!(ww.is_dir(), "{}", ww.display());
    (ws, ww)
}

/// `rwv workweave create --project b` run from inside project a's workweave
/// asks that workweave, whose marker says `a`, to act for `b`. Running it
/// against a workspace of `b` (the primary) and, separately, naming the
/// marker's own project both create a workweave. Catches a resolution that
/// lets the flag silently outrank the marker, or a refusal whose advice leaves
/// the verb refusing.
#[test]
fn a_project_the_marker_does_not_name_is_repaired_by_running_against_a_workspace_of_it() {
    let tmp = common::tempdir().unwrap();
    let (ws, ww) = two_projects_and_a_workweave(tmp.path());

    let out = cli::run(&["workweave", "create", "--project", "b", "x"], &ww);
    let stderr = cli::refused(&out, RefusalKind::MarkerBindingDisagreement);
    assert!(
        stderr.contains("Run the operation against a workspace of `b`"),
        "{stderr}"
    );
    assert!(!tmp.path().join(".workweaves/b--x").exists());

    cli::succeed(&["workweave", "create", "--project", "b", "x"], &ws);
    assert!(tmp.path().join(".workweaves/b--x").is_dir());

    let out = cli::run(&["workweave", "create", "--project", "b", "y"], &ww);
    cli::refused(&out, RefusalKind::MarkerBindingDisagreement);
    cli::succeed(&["workweave", "create", "--project", "a", "y"], &ww);
    assert!(tmp.path().join(".workweaves/a--y").is_dir());
}

/// `--project <typo>` names no project directory. The refusal is
/// `project-dir-missing` listing the projects there, not a complaint about
/// `.rwv-active`, which the flag did not read; the spelling `rwv status`
/// shows is accepted. Catches a flag typo blamed on the pointer file.
#[test]
fn a_mistyped_project_is_repaired_by_the_spelling_status_lists() {
    let tmp = common::tempdir().unwrap();
    let ws = init_weave(tmp.path(), &["web"]);

    let out = cli::run(&["status", "--project", "wbe"], &ws);
    let stderr = cli::refused(&out, RefusalKind::ProjectDirMissing);
    assert!(
        stderr.contains("`projects/wbe/` does not exist"),
        "{stderr}"
    );
    assert!(stderr.contains("Existing projects: web"), "{stderr}");

    let status = text(&cli::succeed(&["status"], &ws));
    let listed = status
        .split_once("project ")
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("status lists no project:\n{status}"))
        .to_owned();
    assert_eq!(listed, "web");

    cli::succeed(&["status", "--project", &listed], &ws);
}

/// `rwv activate` of a project the weave does not hold lists each project it
/// does as the command that activates it; the printed command, run, selects
/// it. Catches an activate that fails on the missing manifest with no route,
/// or lists names that are not commands.
#[test]
fn an_unknown_project_to_activate_is_repaired_by_the_activate_it_prints() {
    let tmp = common::tempdir().unwrap();
    let ws = init_weave(tmp.path(), &["web"]);

    let out = cli::run(&["activate", "wbe"], &ws);
    let stderr = cli::refused(&out, RefusalKind::ProjectDirMissing);
    let advised = common::advised_command(&stderr, "rwv activate");
    assert_eq!(advised, "rwv activate web");
    let ran = common::run_advised(&advised, &ws);
    assert!(ran.status.success(), "{}", cli::describe(&ran));
    assert_eq!(
        std::fs::read_to_string(ws.join(".rwv-active"))
            .unwrap()
            .trim(),
        "web"
    );
}

/// A project directory that is not a repository cannot keep the workweave
/// index, so `rwv workweave create` refuses `project-dir-missing` and prints
/// the commands that make it one. Run as printed, they lead to the lock merge
/// driver's refusal and then the unrecorded branch's, each repaired by the
/// verb it prints, and the create then succeeds. Catches advice that leaves no runnable route from a
/// directory that exists.
#[test]
fn a_project_directory_that_is_not_a_repository_is_repaired_by_making_it_one() {
    let tmp = common::tempdir().unwrap();
    let ws = init_weave(tmp.path(), &["a"]);
    let bare_dir = ws.join("projects/c");
    std::fs::create_dir_all(&bare_dir).unwrap();
    std::fs::write(
        bare_dir.join("rwv.toml"),
        "history = \"linear\"\n[repositories]\n",
    )
    .unwrap();
    let create = ["workweave", "create", "--project", "c", "q"];

    let out = cli::run(&create, &ws);
    let stderr = cli::refused(&out, RefusalKind::ProjectDirMissing);
    assert!(!tmp.path().join(".workweaves/c--q").exists());
    for step in stderr.split('`').skip(1).step_by(2) {
        if step.starts_with("git -C") {
            let ran = common::run_advised(step, &ws);
            assert!(ran.status.success(), "`{step}`: {}", cli::describe(&ran));
        }
    }

    let out = cli::run(&create, &ws);
    let stderr = cli::refused(&out, State::MissingLockMergeDriverAttributeAbsent);
    let fixed = common::run_advised(&choice_command(&stderr, "rwv doctor --fix"), &ws);
    assert!(
        String::from_utf8_lossy(&fixed.stdout).contains("[fixed] core: set up the lock merge"),
        "{}",
        cli::describe(&fixed)
    );

    let out = cli::run(&create, &ws);
    let stderr = cli::refused(&out, repoweave::refusal::RefusalKind::Unmigrated);
    let declared = choice_command(&stderr, "rwv doctor --migrate");
    let recorded = common::run_advised(&declared, &ws);
    assert!(recorded.status.success(), "{}", cli::describe(&recorded));

    cli::succeed(&create, &ws);
    assert!(tmp.path().join(".workweaves/c--q").is_dir());
}

/// `rwv init` in a directory that is neither a workspace nor empty refuses
/// and names an empty directory as the way out; running it there succeeds.
/// Catches a refusal on an empty directory, or advice whose command still
/// refuses.
#[test]
fn init_over_unrelated_files_is_repaired_by_an_empty_directory() {
    let tmp = common::tempdir().unwrap();
    let occupied = tmp.path().join("occupied");
    std::fs::create_dir_all(&occupied).unwrap();
    std::fs::write(occupied.join("notes.txt"), "mine\n").unwrap();

    let out = cli::run(&["init", "app", "--history", "linear"], &occupied);
    let stderr = cli::refused(&out, RefusalKind::OccupiedBootstrapDir);
    assert!(stderr.contains("in an empty directory"), "{stderr}");
    assert!(!occupied.join("projects").exists());

    let advised = common::advised_command(&stderr, "rwv init ");
    assert_eq!(advised, "rwv init app --history linear");
    let empty = tmp.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let out = common::run_advised(&advised, &empty);
    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(empty.join("projects/app/rwv.toml").is_file());
}

/// `rwv clone` into a directory that is neither a workspace nor empty refuses
/// and names `--allow-non-empty-dir`; rerunning with it bootstraps and leaves
/// the unrelated file. Catches a refusal that does not name the flag the
/// verb takes, or a flag that does not waive it.
#[test]
fn clone_over_unrelated_files_is_repaired_by_allow_non_empty_dir() {
    let tmp = common::tempdir().unwrap();
    let bare = tmp.path().join("proj.git");
    common::init_bare_repo_with_commit(&bare);
    let work = tmp.path().join("proj-work");
    common::git_in(
        tmp.path(),
        &["clone", bare.to_str().unwrap(), work.to_str().unwrap()],
    );
    std::fs::write(
        work.join("rwv.toml"),
        "history = \"linear\"\n[repositories]\n",
    )
    .unwrap();
    common::git_in(&work, &["add", "."]);
    common::git_in(&work, &["config", "user.email", "test@test.com"]);
    common::git_in(&work, &["config", "user.name", "Test"]);
    common::git_in(&work, &["commit", "-m", "project"]);
    common::git_in(&work, &["push", "origin", "main"]);
    let url = common::file_url(&bare);

    let occupied = tmp.path().join("occupied");
    std::fs::create_dir_all(&occupied).unwrap();
    std::fs::write(occupied.join("notes.txt"), "mine\n").unwrap();

    let out = cli::run(&["clone", &url], &occupied);
    let stderr = cli::refused(&out, RefusalKind::OccupiedBootstrapDir);
    assert!(stderr.contains("--allow-non-empty-dir"), "{stderr}");
    assert!(!occupied.join("projects").exists());

    cli::succeed(&["clone", &url, "--allow-non-empty-dir"], &occupied);
    assert!(occupied.join("projects/proj/rwv.toml").is_file());
    assert_eq!(
        std::fs::read_to_string(occupied.join("notes.txt")).unwrap(),
        "mine\n"
    );
}

/// A member made by `rwv member add --new` has no commit, so `rwv workweave
/// create` refuses and prints the `git -C <path> commit ...` that gives it
/// one. Running that command exactly as printed, then the create again,
/// succeeds. Catches advice that git itself refuses (a bare `commit` over an
/// empty repository has nothing to commit) or that leaves the create refusing.
#[test]
fn a_member_without_commits_is_repaired_by_the_commit_the_refusal_prints() {
    let tmp = common::tempdir().unwrap();
    let ws = init_weave(tmp.path(), &["p"]);
    cli::succeed(&["member", "add", "--new", "github/acme/fresh"], &ws);

    let out = cli::run(&["workweave", "create", "q"], &ws);
    let stderr = cli::refused(&out, RefusalKind::RepoWithoutCommits);
    let advised = common::advised_command(&stderr, "git -C ");
    assert!(advised.contains("github/acme/fresh commit"), "{advised}");

    let out = common::run_advised(&advised, tmp.path());
    assert!(out.status.success(), "{}", cli::describe(&out));

    cli::succeed(&["workweave", "create", "q"], &ws);
    assert!(tmp.path().join(".workweaves/p--q").is_dir());
}

/// A branch of the workweave's own name that the project repo and a member
/// both already have, at other revisions, refuses `rwv workweave create`
/// offering `rwv workweave create <ww> --branch <W>`. Running it with a name
/// for `<ww>` makes a workweave on the existing branch in both repos.
#[test]
fn a_workweave_name_that_exists_as_a_branch_is_repaired_by_opening_the_branch() {
    let tmp = common::tempdir().unwrap();
    let url = remote(tmp.path(), "lib");
    let ws = init_weave(tmp.path(), &["p"]);
    cli::succeed(&["member", "add", &url], &ws);
    let member = ws.join(sole_member(&ws, "p"));

    cli::succeed(&["branch", "create", "p--hotfix"], &ws);
    std::fs::write(member.join("extra.txt"), "ahead").unwrap();
    common::git_in(&member, &["add", "."]);
    common::commit_staged(&member, "ahead");
    cli::succeed(&["switch", "main"], &ws);

    let out = cli::run(&["workweave", "create", "hotfix"], &ws);
    let stderr = cli::refused(&out, State::NameExists);
    let advised =
        choice_command(&stderr, "rwv workweave create <ww> --branch").replace("<ww>", "reopened");

    let out = common::run_advised(&advised, &ws);
    assert!(out.status.success(), "{}", cli::describe(&out));
    let seat = tmp.path().join(".workweaves/p--reopened");
    common::assert_on_branch(&seat.join("projects/p"), "p--hotfix");
    common::assert_on_branch(&seat.join(sole_member(&ws, "p")), "p--hotfix");
}

/// A name only a member's repo has refuses `rwv workweave create` as `name
/// exists`. The open-it choice, which needs the project repo to hold the
/// branch, is not offered; the printed `use another name` is followed by
/// creating the workweave under another name, which succeeds. Catches an open-it
/// route offered where it refuses `name no-such-branch`.
#[test]
fn a_name_only_a_member_has_is_repaired_by_another_name() {
    let tmp = common::tempdir().unwrap();
    let url = remote(tmp.path(), "lib");
    let ws = init_weave(tmp.path(), &["p"]);
    cli::succeed(&["member", "add", &url], &ws);
    let member = ws.join(sole_member(&ws, "p"));
    common::git_in(&member, &["checkout", "-b", "p--hotfix"]);
    std::fs::write(member.join("extra.txt"), "ahead").unwrap();
    common::git_in(&member, &["add", "."]);
    common::commit_staged(&member, "ahead");
    common::git_in(&member, &["checkout", "main"]);

    let out = cli::run(&["workweave", "create", "hotfix"], &ws);
    let stderr = cli::refused(&out, State::NameExists);
    assert!(stderr.contains("use another name"), "{stderr}");
    assert!(!stderr.contains("--branch"), "{stderr}");

    cli::succeed(&["workweave", "create", "hotfix-2"], &ws);
    assert!(tmp.path().join(".workweaves/p--hotfix-2").is_dir());
}

/// `rwv branch create <name>` over a branch that exists refuses offering `rwv
/// switch <name>`. Running it puts the project repo and its member on that
/// branch. Catches advice that names a branch other than the one in the way,
/// or a switch that leaves either repo where it was.
#[test]
fn a_branch_name_that_exists_is_repaired_by_switching_to_it() {
    let tmp = common::tempdir().unwrap();
    let url = remote(tmp.path(), "lib");
    let ws = init_weave(tmp.path(), &["p"]);
    cli::succeed(&["member", "add", &url], &ws);
    let member = ws.join(sole_member(&ws, "p"));
    cli::succeed(&["branch", "create", "feat"], &ws);
    cli::succeed(&["switch", "main"], &ws);
    common::assert_on_branch(&ws.join("projects/p"), "main");

    let out = cli::run(&["branch", "create", "feat"], &ws);
    let stderr = cli::refused(&out, State::NameExists);
    let advised = choice_command(&stderr, "rwv switch");
    assert_eq!(advised, "rwv switch feat");

    let out = common::run_advised(&advised, &ws);
    assert!(out.status.success(), "{}", cli::describe(&out));
    common::assert_on_branch(&ws.join("projects/p"), "feat");
    common::assert_on_branch(&member, "feat");
}

/// Two projects list one member. `a` has a feature `feat` for it; `b` has a
/// feature of the same name, made while it listed no member, and then adds the
/// member. Returns the weave with `b` presented and on `feat`.
fn two_projects_with_one_feature_name(tmp: &Path) -> PathBuf {
    let url = remote(tmp, "lib");
    let ws = init_weave(tmp, &["a", "b"]);
    cli::succeed(&["activate", "a", "--no-materialize"], &ws);
    cli::succeed(&["member", "add", &url], &ws);
    cli::succeed(&["branch", "create", "feat"], &ws);
    cli::succeed(&["switch", "main"], &ws);
    cli::succeed(&["activate", "b", "--no-materialize"], &ws);
    cli::succeed(&["branch", "create", "feat"], &ws);
    cli::succeed(&["member", "add", &url], &ws);
    ws
}

/// A feature of `b` that takes the name `a`'s feature uses for the member both
/// list refuses `rwv update` as `name feature`. The rename choice, `rwv branch
/// rename <new>` with a name for `<new>`, moves `b`'s feature, and the update
/// then succeeds.
#[test]
fn a_feature_name_another_project_uses_is_repaired_by_renaming() {
    let tmp = common::tempdir().unwrap();
    let ws = two_projects_with_one_feature_name(tmp.path());

    let out = cli::run(&["update"], &ws);
    let stderr = cli::refused(&out, State::NameFeature);
    assert!(stderr.contains("projects/a"), "{stderr}");
    let advised = choice_command(&stderr, "rwv branch rename").replace("<new>", "feat-b");

    let out = common::run_advised(&advised, &ws);
    assert!(out.status.success(), "{}", cli::describe(&out));
    common::assert_on_branch(&ws.join("projects/b"), "feat-b");
    cli::succeed(&["update"], &ws);
}

/// The same refusal's other choice, `rwv branch set-mode <W> declared`, run as
/// printed, records `b`'s `feat` as a declared branch and the update then
/// succeeds.
#[test]
fn a_feature_name_another_project_uses_is_repaired_by_declaring_it() {
    let tmp = common::tempdir().unwrap();
    let ws = two_projects_with_one_feature_name(tmp.path());

    let out = cli::run(&["update"], &ws);
    let stderr = cli::refused(&out, State::NameFeature);
    let advised = choice_command(&stderr, "rwv branch set-mode");
    assert_eq!(advised, "rwv branch set-mode feat declared");

    let out = common::run_advised(&advised, &ws);
    assert!(out.status.success(), "{}", cli::describe(&out));
    cli::succeed(&["update"], &ws);
}

/// Renaming `b`'s feature away, as the refusal advises, renames the member's
/// shared `feat` branch, which `a`'s feature still names: `a` is left with a
/// feature whose member branch is gone.
#[test]
fn the_advised_rename_leaves_the_other_projects_member_branch_in_place() {
    let tmp = common::tempdir().unwrap();
    let ws = two_projects_with_one_feature_name(tmp.path());
    let member = ws.join(sole_member(&ws, "b"));

    let out = cli::run(&["update"], &ws);
    let stderr = cli::refused(&out, State::NameFeature);
    let advised = choice_command(&stderr, "rwv branch rename").replace("<new>", "feat-b");
    let out = common::run_advised(&advised, &ws);
    assert!(out.status.success(), "{}", cli::describe(&out));

    let kept = common::git()
        .args(["rev-parse", "--verify", "-q", "refs/heads/feat"])
        .current_dir(&member)
        .output()
        .unwrap();
    assert!(
        kept.status.success(),
        "project a's feature `feat` lost its member branch"
    );
}

/// Project `a` presents the weave root and surfaces a file named for project
/// `b` (`b.code-workspace`), the one name `b`'s own vscode-workspace
/// integration surfaces. `b`'s link at the root then points into `a`.
fn weave_where_a_surfaces_bs_name(tmp: &Path) -> PathBuf {
    let ws = init_weave(tmp, &["b", "a"]);
    std::fs::write(ws.join("projects/a/b.code-workspace"), "{}\n").unwrap();
    cli::succeed(&["integration", "set-enabled", "static-files", "true"], &ws);
    cli::succeed(
        &[
            "integration",
            "set",
            "static-files",
            "files",
            r#"["b.code-workspace"]"#,
        ],
        &ws,
    );
    ws
}

fn link_target(ws: &Path, name: &str) -> PathBuf {
    std::fs::read_link(ws.join(name)).unwrap_or_else(|e| panic!("{name} is no link: {e}"))
}

/// `rwv doctor --fix --project b` re-surfaces `b`'s name at a root `a`
/// presents. Where `a` already surfaces that name, the fix is refused; the
/// way out the refusal names, `a` no longer surfacing it (here through `rwv
/// integration set`), lets the same fix succeed and link into `b`. Catches a
/// refusal that fires after the claim is gone, or a fix that still cannot
/// surface the name.
#[test]
fn a_name_two_projects_claim_is_repaired_by_one_ceasing_to_surface_it() {
    let tmp = common::tempdir().unwrap();
    let ws = weave_where_a_surfaces_bs_name(tmp.path());
    assert_eq!(
        link_target(&ws, "b.code-workspace"),
        Path::new("projects/a/b.code-workspace")
    );

    let out = cli::run(&["doctor", "--fix", "--project", "b"], &ws);
    cli::refused(&out, RefusalKind::SharedNameContested);
    let shown = text(&out);
    assert!(
        shown.contains("a per-project name cannot be a shared name"),
        "{shown}"
    );
    assert_eq!(
        link_target(&ws, "b.code-workspace"),
        Path::new("projects/a/b.code-workspace")
    );

    cli::succeed(&["integration", "set", "static-files", "files", "[]"], &ws);
    cli::succeed(&["doctor", "--fix", "--project", "b"], &ws);
    assert_eq!(
        link_target(&ws, "b.code-workspace"),
        Path::new("projects/b/b.code-workspace")
    );
}

/// A weave whose project `app` has a Rust member and a generated `Cargo.lock`
/// rwv has attested, with its resolver version edited to one cargo keeps when
/// it regenerates (so an adopted edit survives and a regenerated one does not).
fn weave_with_a_hand_edited_lock(tmp: &Path) -> (PathBuf, PathBuf) {
    let src = tmp.join("src-lib");
    std::fs::create_dir_all(src.join("src")).unwrap();
    std::fs::write(
        src.join("Cargo.toml"),
        "[package]\nname = \"lib\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(src.join("src/lib.rs"), "").unwrap();
    common::git_in(&src, &["init", "--initial-branch=main"]);
    common::git_in(&src, &["config", "user.email", "test@test.com"]);
    common::git_in(&src, &["config", "user.name", "Test"]);
    common::git_in(&src, &["add", "."]);
    common::git_in(&src, &["commit", "-m", "lib"]);
    let bare = tmp.join("lib.git");
    common::git_in(
        tmp,
        &[
            "clone",
            "--bare",
            src.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );

    let ws = init_weave(tmp, &["app"]);
    cli::succeed(&["member", "add", &common::file_url(&bare)], &ws);
    let lock = ws.join("projects/app/Cargo.lock");
    let generated = std::fs::read_to_string(&lock).expect("member add generates the lock");
    let edited = generated.replacen("\nversion = 4\n", "\nversion = 3\n", 1);
    assert_ne!(
        edited, generated,
        "fixture: the lock must change:\n{generated}"
    );
    std::fs::write(&lock, edited).unwrap();
    (ws, lock)
}

fn lock_version(lock: &Path) -> String {
    std::fs::read_to_string(lock)
        .unwrap()
        .lines()
        .find(|line| line.starts_with("version = "))
        .unwrap()
        .to_owned()
}

/// `rwv materialize` over a generated file edited by hand refuses and names
/// both consents. `--adopt-drifted` keeps the edited bytes and records them;
/// `--regenerate-drifted` discards them. Each leaves nothing new for doctor.
/// Catches a consent that does the other's work (adopting that regenerates, or
/// regenerating that keeps the edit) or one that leaves the refusal standing.
#[test]
fn drifted_generated_content_is_settled_by_either_consent() {
    if common::skip_without_tool("cargo") {
        return;
    }
    for (consent, version) in [
        ("--adopt-drifted", "version = 3"),
        ("--regenerate-drifted", "version = 4"),
    ] {
        let tmp = common::tempdir().unwrap();
        let (ws, lock) = weave_with_a_hand_edited_lock(tmp.path());

        let out = cli::run(&["materialize"], &ws);
        let stderr = cli::refused(&out, RefusalKind::UnacceptedGeneratedContent);
        assert!(
            stderr.contains("--adopt-drifted") && stderr.contains("--regenerate-drifted"),
            "{stderr}"
        );
        assert_eq!(
            lock_version(&lock),
            "version = 3",
            "the refusal leaves the edit"
        );

        let advised = format!("rwv materialize {consent}");
        assert!(stderr.contains(&format!("`{consent}`")), "{stderr}");
        let out = common::run_advised(&advised, &ws);
        assert!(out.status.success(), "{consent}: {}", cli::describe(&out));
        assert_eq!(lock_version(&lock), version, "{consent}");

        cli::succeed(&["materialize"], &ws);
    }
}

fn add_new_args(extra: &[&str]) -> Vec<String> {
    [
        "member",
        "add",
        "local",
        "--new",
        "--param",
        "owner=acme",
        "--param",
        "repo=fresh",
    ]
    .iter()
    .chain(extra)
    .map(|arg| (*arg).to_owned())
    .collect()
}

fn run_args(ws: &Path, args: &[String]) -> Output {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    cli::run(&args, ws)
}

#[test]
fn a_missing_creation_param_is_repaired_by_the_flag_the_refusal_prints() {
    let tmp = common::tempdir().unwrap();
    let ws = init_weave(tmp.path(), &["demo"]);
    let root = tmp.path().join("roots");
    std::fs::create_dir_all(&root).unwrap();

    let refused = run_args(&ws, &add_new_args(&[]));
    let flag = text(&refused);
    assert!(!refused.status.success(), "{flag}");
    let start = flag
        .find("--param root=<value>")
        .expect("the flag is printed");
    let printed = &flag[start..start + "--param root=<value>".len()];
    let root = root.to_string_lossy().into_owned();
    let repaired = printed.replace("<value>", &root);
    let mut args = add_new_args(&[]);
    args.extend(repaired.split(' ').map(str::to_owned));

    let again = run_args(&ws, &args);

    assert!(again.status.success(), "{}", cli::describe(&again));
    assert_eq!(sole_member(&ws, "demo"), "local/acme/fresh");
}

#[test]
fn a_creation_root_that_does_not_exist_is_repaired_by_creating_it() {
    let tmp = common::tempdir().unwrap();
    let ws = init_weave(tmp.path(), &["demo"]);
    let root = tmp.path().join("roots");
    let root_param = format!("root={}", root.display());
    let args = add_new_args(&["--param", &root_param]);

    let refused = run_args(&ws, &args);
    assert!(!refused.status.success(), "{}", text(&refused));
    assert!(
        text(&refused).contains("create it first"),
        "{}",
        text(&refused)
    );
    std::fs::create_dir_all(&root).unwrap();
    let again = run_args(&ws, &args);

    assert!(again.status.success(), "{}", cli::describe(&again));
    assert_eq!(sole_member(&ws, "demo"), "local/acme/fresh");
}

#[test]
fn a_creation_root_inside_the_weave_is_repaired_by_a_root_outside_it() {
    let tmp = common::tempdir().unwrap();
    let ws = init_weave(tmp.path(), &["demo"]);
    let inside = ws.join("roots");
    std::fs::create_dir_all(&inside).unwrap();
    let outside = tmp.path().join("roots");
    std::fs::create_dir_all(&outside).unwrap();

    let refused = run_args(
        &ws,
        &add_new_args(&["--param", &format!("root={}", inside.display())]),
    );
    assert!(!refused.status.success(), "{}", text(&refused));
    assert!(text(&refused).contains("choose a root outside the weave"));
    let again = run_args(
        &ws,
        &add_new_args(&["--param", &format!("root={}", outside.display())]),
    );

    assert!(again.status.success(), "{}", cli::describe(&again));
    assert_eq!(sole_member(&ws, "demo"), "local/acme/fresh");
}

#[test]
fn an_add_whose_role_flag_disagrees_is_repaired_by_the_set_role_the_refusal_prints() {
    let tmp = common::tempdir().unwrap();
    let ws = init_weave(tmp.path(), &["demo"]);
    let url = remote(tmp.path(), "lib");
    cli::succeed(&["member", "add", &url], &ws);

    let refused = cli::run(&["member", "add", &url, "--role", "reference"], &ws);
    let advised = common::advised_command(&text(&refused), "rwv member set-role");
    assert!(!refused.status.success(), "{}", text(&refused));
    let ran = common::run_advised(&advised, &ws);
    assert!(ran.status.success(), "{}", cli::describe(&ran));

    let again = cli::run(&["member", "add", &url, "--role", "reference"], &ws);
    assert!(again.status.success(), "{}", cli::describe(&again));
}

#[test]
fn an_init_manifest_over_a_repository_that_has_one_is_repaired_by_the_clone_the_refusal_prints() {
    let tmp = common::tempdir().unwrap();
    let ws = init_weave(tmp.path(), &["demo"]);
    let bare = tmp.path().join("demo.git");
    common::git_in(
        tmp.path(),
        &[
            "clone",
            "--bare",
            &ws.join("projects/demo").to_string_lossy(),
            &bare.to_string_lossy(),
        ],
    );
    let source = common::file_url(&bare);
    let target = tmp.path().join("fresh");
    std::fs::create_dir_all(&target).unwrap();

    let refused = cli::run(
        &["clone", &source, "--init-manifest", "--history", "linear"],
        &target,
    );
    assert!(!refused.status.success(), "{}", text(&refused));
    let advised = common::advised_command(&text(&refused), "rwv clone");
    let ran = common::run_advised(&advised, &target);

    assert!(ran.status.success(), "{}", cli::describe(&ran));
    assert!(target.join("projects/demo/rwv.toml").is_file());
}

#[test]
fn an_unknown_registry_to_add_new_is_repaired_by_the_url_add_the_refusal_prints() {
    let tmp = common::tempdir().unwrap();
    let ws = init_weave(tmp.path(), &["demo"]);
    let url = remote(tmp.path(), "lib");

    let refused = cli::run(&["member", "add", "nosuchregistry/acme/lib", "--new"], &ws);
    assert!(!refused.status.success(), "{}", text(&refused));
    let advised =
        common::advised_command(&text(&refused), "rwv member add <url>").replace("<url>", &url);
    let ran = common::run_advised(&advised, &ws);

    assert!(ran.status.success(), "{}", cli::describe(&ran));
    sole_member(&ws, "demo");
}

/// A directory in `workweave` this process owns but is told, through the
/// test-only `RWV_TEST_EUID`, belongs to another user, and that denies this one
/// every access: what a container's root-owned cache is to a removal. No
/// unprivileged test can make a directory another user owns.
#[cfg(unix)]
fn another_users_directory(workweave: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let dir = workweave.join("cache");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("kept"), "x").unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
    dir
}

/// One in a checkout of the workweave, in a directory its repo ignores.
#[cfg(unix)]
#[test]
fn a_checkout_with_another_users_directory_names_it_and_offers_no_flag() {
    if !cfg!(feature = "test-pause") {
        common::report_skip("a stand-in for another user's directory needs a test-pause build");
        return;
    }
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    let delete = ["workweave", "delete", "hotfix", "--project", "web-app"];
    let create = ["workweave", "create", "--project", "web-app", "hotfix"];
    let exclude = ws.join("github/org/repo/.git/info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(exclude, "cache/\n").unwrap();
    cli::succeed(&create, &ws);
    let ww = tmp.path().join(".workweaves/web-app--hotfix");
    let cache = another_users_directory(&ww.join("github/org/repo"));

    let out = as_another_user(&delete, &ws);

    let stderr = cli::refused(&out, RefusalKind::UnremovableEntries);
    assert!(stderr.contains(&cache.display().to_string()), "{stderr}");
    assert!(!stderr.contains("--discard-"), "{stderr}");
    handed_back(&cache);
    let rerun = printed_rerun(&stderr);
    let words: Vec<&str> = rerun[1..].iter().map(String::as_str).collect();
    cli::succeed(&words, &ws);
    assert!(!ww.exists());
}

#[cfg(unix)]
fn handed_back(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[cfg(unix)]
fn as_another_user(args: &[&str], dir: &Path) -> Output {
    let not_me = nix::unistd::geteuid().as_raw() + 1;
    common::rwv()
        .env("RWV_TEST_EUID", not_me.to_string())
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

/// The command a refusal prints between backticks after "then run".
#[cfg(unix)]
fn printed_rerun(stderr: &str) -> Vec<String> {
    let at = stderr
        .split_once("then run `")
        .map(|(_, rest)| rest)
        .unwrap_or_else(|| panic!("the refusal prints no command to run:\n{stderr}"));
    at.split_once('`')
        .unwrap()
        .0
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

#[cfg(unix)]
#[test]
fn a_workweave_with_another_users_directory_is_deleted_by_the_rerun_the_refusal_prints() {
    if !cfg!(feature = "test-pause") {
        common::report_skip("a stand-in for another user's directory needs a test-pause build");
        return;
    }
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    cli::succeed(
        &["workweave", "create", "--project", "web-app", "hotfix"],
        &ws,
    );
    let ww = tmp.path().join(".workweaves/web-app--hotfix");
    cli::succeed(
        &[
            "workweave",
            "set-disposable",
            "cache",
            "--project",
            "web-app",
        ],
        &ws,
    );
    let cache = another_users_directory(&ww);

    let out = as_another_user(
        &["workweave", "delete", "hotfix", "--project", "web-app"],
        &ws,
    );

    let stderr = cli::refused(&out, RefusalKind::UnremovableEntries);
    assert!(stderr.contains(&cache.display().to_string()), "{stderr}");
    assert!(
        ww.join(".rwv-workweave").exists(),
        "nothing was removed:\n{stderr}"
    );
    let rerun = printed_rerun(&stderr);
    assert_eq!(rerun[..2], ["rwv", "workweave"], "{rerun:?}");

    handed_back(&cache);
    let words: Vec<&str> = rerun[1..].iter().map(String::as_str).collect();
    let out = cli::run(&words, &ws);
    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(!ww.exists(), "the rerun removed the workweave");
}

#[cfg(unix)]
#[test]
fn a_retire_stopped_by_another_users_directory_is_finished_by_continue_and_ended_by_abort() {
    if !cfg!(feature = "test-pause") {
        common::report_skip("a stand-in for another user's directory needs a test-pause build");
        return;
    }
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    cli::succeed(
        &[
            "member",
            "pin",
            "github/org/repo",
            "HEAD",
            "--commit",
            "--project",
            "web-app",
        ],
        &ws,
    );
    for name in ["finish", "keep"] {
        cli::succeed(&["workweave", "create", "--project", "web-app", name], &ws);
    }
    cli::succeed(
        &[
            "workweave",
            "set-disposable",
            "cache",
            "--project",
            "web-app",
        ],
        &ws,
    );
    let finish = tmp.path().join(".workweaves/web-app--finish");
    let keep = tmp.path().join(".workweaves/web-app--keep");
    let finish_cache = another_users_directory(&finish);
    let keep_cache = another_users_directory(&keep);

    let out = as_another_user(&["land", "--retire"], &finish);
    let stderr = cli::refused(&out, RefusalKind::UnremovableEntries);
    let rerun = printed_rerun(&stderr);
    assert_eq!(rerun, ["rwv", "land", "--continue"], "{stderr}");
    assert!(finish.exists(), "{stderr}");
    handed_back(&finish_cache);
    let out = cli::run(&["land", "--continue"], &finish);
    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(!finish.exists(), "continue finished the retire");

    let out = as_another_user(&["land", "--retire"], &keep);
    cli::refused(&out, RefusalKind::UnremovableEntries);
    let out = cli::run(&["abort"], &keep);
    assert!(out.status.success(), "{}", cli::describe(&out));
    assert!(keep.exists(), "abort keeps the workweave");
    handed_back(&keep_cache);
    let out = cli::run(
        &["workweave", "delete", "keep", "--project", "web-app"],
        &ws,
    );
    assert!(out.status.success(), "{}", cli::describe(&out));
}
