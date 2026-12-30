//! The deletion rule, driven through the shipped binary against weaves with
//! bare remotes: `rwv branch delete`, `rwv workweave delete` and
//! `rwv land --retire`.
//!
//! What must hold, each pinned below by the test that names it:
//!
//! - a branch that landed is deleted, with its record;
//! - a branch that has not landed survives, the exit status is 3, and the
//!   `--json` outcome names it and why;
//! - `--discard-unlanded` keeps a restore point first, then deletes;
//! - `--delete-remote` deletes only push branches that landed, and
//!   `--delete-remote-unlanded <repo>` deletes only the named repo's;
//! - a branch a live weave branch declares never belongs;
//! - a commit a live lock pins, that only the branch reaches, keeps the
//!   branch whatever `--discard-unlanded` says;
//! - no receipts are minted, and a recreated feature branch draws no finding.

use repoweave::diagnosis::State;
use repoweave::refusal::RefusalKind;
use std::path::{Path, PathBuf};

use crate::common;

const PROJECT: &str = "p";
const LIB: &str = "github/o/lib";
const APP: &str = "github/o/app";

fn weave(members: &[&str]) -> common::PushWorkspace {
    let roles: Vec<(&str, &str)> = members.iter().map(|m| (*m, "owned")).collect();
    common::build_workspace(PROJECT, &roles)
}

fn project_dir(ws: &Path) -> PathBuf {
    ws.join("projects").join(PROJECT)
}

fn run(args: &[&str], dir: &Path) -> std::process::Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

fn describe(out: &std::process::Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn succeed(args: &[&str], dir: &Path) -> std::process::Output {
    let out = run(args, dir);
    assert!(
        out.status.success(),
        "`rwv {}` failed; {}",
        args.join(" "),
        describe(&out)
    );
    out
}

/// Status 1, ending in the route lines, `route` among them.
fn ends_in_route(out: &std::process::Output, route: &str) {
    assert_eq!(out.status.code(), Some(1), "{}", describe(out));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let routes: Vec<&str> = stderr
        .lines()
        .filter(|l| !l.trim().is_empty())
        .rev()
        .take_while(|l| l.starts_with("rwv explain "))
        .collect();
    assert!(
        routes.contains(&format!("rwv explain {route}").as_str()),
        "{}",
        describe(out)
    );
}

/// A refusal judging each repo in its state, each state's axis routed.
fn refused_judging(out: &std::process::Output, judged: &[(&str, State)]) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    for (repo, state) in judged {
        let line = format!("{repo}: {} {}", state.axis().token(), state.name());
        assert!(
            stderr.lines().any(|l| l.ends_with(&line)),
            "no line ends {line:?}: {}",
            describe(out)
        );
        ends_in_route(out, &state.axis().token());
    }
}

fn refused_as(out: &std::process::Output, kind: RefusalKind) {
    ends_in_route(out, &kind.token());
}

fn minted(name: &str) -> String {
    format!("{PROJECT}--{name}")
}

fn create_workweave(ws: &Path, name: &str) -> PathBuf {
    succeed(&["workweave", "create", "--project", PROJECT, name], ws);
    ws.parent().unwrap().join(".workweaves").join(minted(name))
}

fn commit_in(dir: &Path, file: &str) -> String {
    std::fs::write(dir.join(file), file).unwrap();
    common::git_in(dir, &["config", "user.email", "test@test.com"]);
    common::git_in(dir, &["config", "user.name", "Test"]);
    common::git_in(dir, &["add", "."]);
    common::git_in(dir, &["commit", "-qm", file]);
    common::git_in(dir, &["rev-parse", "HEAD"])
}

fn has_branch(repo: &Path, name: &str) -> bool {
    common::git()
        .args(["rev-parse", "--verify", "-q", &format!("refs/heads/{name}")])
        .current_dir(repo)
        .output()
        .unwrap()
        .status
        .success()
}

fn bare_has(bare: &Path, branch: &str) -> bool {
    has_branch(bare, branch)
}

fn bare_of<'a>(w: &'a common::PushWorkspace, member: &str) -> &'a Path {
    &w.manifest_bares
        .iter()
        .find(|(path, _)| path == member)
        .unwrap()
        .1
}

fn recorded(ws: &Path, branch: &str) -> bool {
    common::git()
        .args([
            "cat-file",
            "-e",
            &format!("rwv-records:{}", common::records::path(branch)),
        ])
        .current_dir(project_dir(ws))
        .output()
        .unwrap()
        .status
        .success()
}

fn json(out: &std::process::Output) -> serde_json::Value {
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("not JSON ({e}); {}", describe(out)))
}

fn survivor<'a>(doc: &'a serde_json::Value, repo: &str) -> &'a serde_json::Value {
    doc["survivors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["path"] == repo)
        .unwrap_or_else(|| panic!("no survivor for {repo} in {doc}"))
}

fn backups_of(ws: &Path, repo: &str) -> Vec<String> {
    let out = succeed(&["restore-point", "list", "--json"], ws);
    let doc = json(&out);
    doc["repos"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["path"] == repo)
        .flat_map(|r| r["restore_points"].as_array().unwrap().iter())
        .map(|b| b["tip"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_workweave_whose_branches_landed_is_deleted_whole_with_its_record() {
    let w = weave(&[LIB]);
    let ww = create_workweave(&w.workspace, "feat");
    let branch = minted("feat");
    assert!(recorded(&w.workspace, &branch));

    let out = succeed(&["workweave", "delete", "feat"], &w.workspace);

    assert!(!ww.exists());
    assert!(!has_branch(&w.workspace.join(LIB), &branch));
    assert!(!has_branch(&project_dir(&w.workspace), &branch));
    assert!(
        !recorded(&w.workspace, &branch),
        "the record goes by the drop rule; {}",
        describe(&out)
    );
}

/// A branch with no upstream has no settings to remove with it, and whether
/// it had any is read from the repository, so an operator whose git speaks
/// another language sees the same delete.
#[test]
fn a_landed_branch_is_deleted_cleanly_whatever_language_git_speaks() {
    let w = weave(&[LIB]);
    create_workweave(&w.workspace, "feat");
    let branch = minted("feat");

    let out = common::rwv()
        .args(["workweave", "delete", "feat"])
        .env("LANGUAGE", "de")
        .env("LC_MESSAGES", "en_US.UTF-8")
        .current_dir(&w.workspace)
        .output()
        .unwrap();

    assert!(out.status.success(), "{}", describe(&out));
    assert!(
        !String::from_utf8_lossy(&out.stderr).contains("could not delete"),
        "{}",
        describe(&out)
    );
    assert!(!has_branch(&w.workspace.join(LIB), &branch));
    assert!(!has_branch(&project_dir(&w.workspace), &branch));
}

#[test]
fn the_stop_for_an_unlanded_branch_prints_the_delete_that_gives_it_up_and_it_runs() {
    let w = weave(&[LIB]);
    let ww = create_workweave(&w.workspace, "feat");
    let branch = minted("feat");
    commit_in(&ww.join(LIB), "unlanded.txt");

    let out = run(&["workweave", "delete", "feat"], &w.workspace);

    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let line = stderr
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("rwv branch delete"))
        .unwrap_or_else(|| panic!("no runnable delete in:\n{stderr}"))
        .to_owned();
    assert_eq!(
        line,
        format!("rwv branch delete {branch} --target main --discard-unlanded")
    );
    assert!(has_branch(&w.workspace.join(LIB), &branch));

    let out = run_line(&line, &w.workspace);

    assert!(out.status.success(), "{line}: {}", describe(&out));
    assert!(!has_branch(&w.workspace.join(LIB), &branch));
}

#[test]
fn an_unlanded_branch_survives_with_status_3_and_a_json_outcome_naming_it() {
    let w = weave(&[LIB]);
    let ww = create_workweave(&w.workspace, "feat");
    let branch = minted("feat");
    let work = commit_in(&ww.join(LIB), "unlanded.txt");

    let out = run(&["workweave", "delete", "feat", "--json"], &w.workspace);

    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    assert!(!ww.exists(), "the workweave itself is removed");
    let doc = json(&out);
    let lib = survivor(&doc, LIB);
    assert_eq!(lib["branch"], branch);
    assert_eq!(lib["reason"], "unlanded");
    assert!(
        lib["detail"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l.as_str().unwrap().contains("unlanded.txt")),
        "the unlanded commits are listed: {lib}"
    );
    let project = survivor(&doc, "projects/p");
    assert_eq!(
        project["reason"], "members",
        "a project branch whose member branch survives survives with it"
    );
    assert_eq!(
        common::git_in(w.workspace.join(LIB), &["rev-parse", &branch]),
        work,
        "the unlanded commit is still on its branch"
    );
    assert!(
        recorded(&w.workspace, &branch),
        "the record goes only with the branch"
    );
}

#[test]
fn the_text_report_names_what_was_left_and_why() {
    let w = weave(&[LIB]);
    let ww = create_workweave(&w.workspace, "feat");
    commit_in(&ww.join(LIB), "unlanded.txt");

    let out = run(&["workweave", "delete", "feat"], &w.workspace);

    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("left: github/o/lib p--feat: unlanded"),
        "{}",
        describe(&out)
    );
}

#[test]
fn discard_unlanded_keeps_a_backup_first_and_deletes_the_branch() {
    let w = weave(&[LIB]);
    let ww = create_workweave(&w.workspace, "feat");
    let branch = minted("feat");
    let work = commit_in(&ww.join(LIB), "unlanded.txt");

    let out = run(
        &[
            "workweave",
            "delete",
            "feat",
            "--discard-unlanded",
            "--json",
        ],
        &w.workspace,
    );

    assert!(out.status.success(), "{}", describe(&out));
    assert!(!has_branch(&w.workspace.join(LIB), &branch));
    assert_eq!(
        backups_of(&w.workspace, LIB),
        vec![work.clone()],
        "the tip is kept as a restore point"
    );
    let doc = json(&out);
    let discarded = &doc["discarded"]["unlanded_branches"];
    assert_eq!(discarded[0]["path"], LIB);
    assert_eq!(discarded[0]["branch"], branch);
    assert!(doc["survivors"].as_array().unwrap().is_empty());
    assert!(!recorded(&w.workspace, &branch));
}

#[test]
fn a_report_by_kind_lists_edits_and_detached_commits_the_discard_flags_kept() {
    let w = weave(&[LIB, APP]);
    let ww = create_workweave(&w.workspace, "feat");
    std::fs::write(ww.join(LIB).join("edit.txt"), "uncommitted").unwrap();
    common::git_in(ww.join(APP), &["config", "user.email", "t@t"]);
    common::git_in(ww.join(APP), &["config", "user.name", "T"]);
    common::git_in(ww.join(APP), &["checkout", "-q", "--detach"]);
    commit_in(&ww.join(APP), "detached.txt");

    let refused = run(&["workweave", "delete", "feat"], &w.workspace);
    refused_judging(
        &refused,
        &[
            (LIB, State::EditsDirty),
            (APP, State::AlignmentDetachedUnpushed),
        ],
    );
    assert!(ww.exists(), "a refusal removes nothing");

    let out = run(
        &[
            "workweave",
            "delete",
            "feat",
            "--discard-uncommitted",
            "--discard-unlanded",
            "--json",
        ],
        &w.workspace,
    );
    assert!(out.status.success(), "{}", describe(&out));
    let doc = json(&out);
    assert_eq!(doc["discarded"]["edits"][0]["path"], LIB);
    assert_eq!(doc["discarded"]["detached_commits"][0]["path"], APP);
    assert!(!ww.exists());
}

#[test]
fn delete_remote_deletes_the_landed_push_branches_and_leaves_an_unlanded_one() {
    let w = weave(&[LIB, APP]);
    let ww = create_workweave(&w.workspace, "feat");
    let branch = minted("feat");
    commit_in(&ww.join(LIB), "unlanded.txt");
    common::git_in(ww.join(LIB), &["push", "-q", "origin", &branch]);
    common::git_in(ww.join(APP), &["push", "-q", "origin", &branch]);
    common::git_in(project_dir(&w.workspace), &["push", "-q", "origin", "main"]);
    common::git_in(
        project_dir(&w.workspace),
        &["push", "-q", "origin", &branch],
    );
    let lib_bare = bare_of(&w, LIB);
    let app_bare = bare_of(&w, APP);
    assert!(bare_has(lib_bare, &branch) && bare_has(app_bare, &branch));

    let out = run(
        &[
            "workweave",
            "delete",
            "feat",
            "--discard-unlanded",
            "--delete-remote",
            "--json",
        ],
        &w.workspace,
    );

    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    assert!(
        !bare_has(app_bare, &branch),
        "a push branch that landed is deleted"
    );
    assert!(
        bare_has(&w.project_bare, &branch),
        "the project's push branch says which members it has; {}",
        describe(&out)
    );
    assert!(
        bare_has(lib_bare, &branch),
        "an unlanded push branch is not deleted by --delete-remote, whatever \
         --discard-unlanded did to the local branch"
    );
    assert!(!has_branch(&w.workspace.join(LIB), &branch));
}

#[test]
fn delete_remote_unlanded_deletes_only_the_repo_it_names_after_a_backup() {
    let w = weave(&[LIB, APP]);
    let ww = create_workweave(&w.workspace, "feat");
    let branch = minted("feat");
    let lib_work = commit_in(&ww.join(LIB), "lib.txt");
    let app_work = commit_in(&ww.join(APP), "app.txt");
    common::git_in(ww.join(LIB), &["push", "-q", "origin", &branch]);
    common::git_in(ww.join(APP), &["push", "-q", "origin", &branch]);
    let lib_bare = bare_of(&w, LIB);
    let app_bare = bare_of(&w, APP);

    let out = run(
        &[
            "workweave",
            "delete",
            "feat",
            "--discard-unlanded",
            "--delete-remote-unlanded",
            LIB,
        ],
        &w.workspace,
    );

    assert!(out.status.success(), "{}", describe(&out));
    assert!(
        !bare_has(lib_bare, &branch),
        "the named repo's unlanded push branch is deleted"
    );
    assert!(
        bare_has(app_bare, &branch),
        "an unlanded push branch no flag names is kept"
    );
    assert!(backups_of(&w.workspace, LIB).contains(&lib_work));
    assert!(backups_of(&w.workspace, APP).contains(&app_work));
}

#[test]
fn delete_remote_unlanded_without_discard_unlanded_is_a_usage_error() {
    let w = weave(&[LIB]);
    create_workweave(&w.workspace, "feat");

    let out = run(
        &[
            "workweave",
            "delete",
            "feat",
            "--delete-remote-unlanded",
            LIB,
        ],
        &w.workspace,
    );

    assert_eq!(out.status.code(), Some(2), "{}", describe(&out));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("required arguments were not provided")
            && stderr.contains("--discard-unlanded"),
        "{}",
        describe(&out)
    );
}

#[test]
fn delete_remote_unlanded_naming_a_repo_the_branch_is_not_in_is_refused() {
    let w = weave(&[LIB]);
    let ww = create_workweave(&w.workspace, "feat");

    let out = run(
        &[
            "workweave",
            "delete",
            "feat",
            "--discard-unlanded",
            "--delete-remote-unlanded",
            "github/o/elsewhere",
        ],
        &w.workspace,
    );

    refused_as(&out, RefusalKind::InapplicableFlag);
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("names no repo that `p--feat` has a branch in"),
        "{}",
        describe(&out)
    );
    assert!(ww.exists(), "a refusal removes nothing");
}

fn feature_branch(w: &common::PushWorkspace, name: &str, members: &[&str]) {
    for member in members {
        common::git_in(w.workspace.join(member), &["branch", name, "main"]);
    }
    common::git_in(project_dir(&w.workspace), &["branch", name, "main"]);
    common::record_feature(&project_dir(&w.workspace), name, "main");
}

#[test]
fn branch_delete_deletes_what_landed_in_every_repo_and_drops_the_record() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);

    let out = run(&["branch", "delete", "feat", "--json"], &w.workspace);

    assert!(out.status.success(), "{}", describe(&out));
    let doc = json(&out);
    assert_eq!(doc["deleted"].as_array().unwrap().len(), 2);
    assert!(!has_branch(&w.workspace.join(LIB), "feat"));
    assert!(!has_branch(&project_dir(&w.workspace), "feat"));
    assert!(!recorded(&w.workspace, "feat"));
}

/// Opening the member's store and reading it once: its settings, its refs and its
/// checkouts.
#[cfg(feature = "test-pause")]
const TO_READ_A_STORE_ONCE: usize = 4;

#[test]
#[cfg(feature = "test-pause")]
fn branch_delete_reads_a_member_without_the_branch_once() {
    let w = weave(&[LIB]);
    for flags in [&[][..], &["--delete-remote"][..]] {
        feature_branch(&w, "feat", &[]);
        let mut delete = common::rwv_std();
        delete.args(["branch", "delete", "feat"]).args(flags);
        delete.current_dir(&w.workspace);

        let started = common::spawn_count::started(delete, &w._tmp.path().join("trace"));

        let in_it = started.touching(&w.workspace.join(LIB));
        assert_eq!(in_it.len(), TO_READ_A_STORE_ONCE, "{flags:?}: {in_it:#?}");
    }
}

#[test]
fn branch_delete_keeps_an_unlanded_branch_unless_discard_unlanded_is_given() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);
    let wt = w._tmp.path().join("scratch");
    common::git_in(
        w.workspace.join(LIB),
        &["worktree", "add", "-q", wt.to_str().unwrap(), "feat"],
    );
    let work = commit_in(&wt, "unlanded.txt");
    common::git_in(
        w.workspace.join(LIB),
        &["worktree", "remove", "--force", wt.to_str().unwrap()],
    );

    let out = run(&["branch", "delete", "feat", "--json"], &w.workspace);
    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    let doc = json(&out);
    assert_eq!(survivor(&doc, LIB)["reason"], "unlanded");
    assert!(has_branch(&w.workspace.join(LIB), "feat"));
    assert!(
        recorded(&w.workspace, "feat"),
        "the record stays with the project branch the members hold"
    );

    let out = run(
        &["branch", "delete", "feat", "--discard-unlanded"],
        &w.workspace,
    );
    assert!(out.status.success(), "{}", describe(&out));
    assert!(!has_branch(&w.workspace.join(LIB), "feat"));
    assert_eq!(backups_of(&w.workspace, LIB), vec![work]);
}

#[test]
fn branch_delete_of_a_declared_branch_needs_the_branch_its_commits_landed_on() {
    let w = weave(&[LIB]);

    let out = run(&["branch", "delete", "main"], &w.workspace);

    assert!(!out.status.success(), "{}", describe(&out));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("rwv explain target"),
        "{}",
        describe(&out)
    );
}

/// A branch with no record that only a member holds: refused once, naming
/// that member and no repo where the branch is absent, with `--target` for
/// this run offered; the run with `--target` judges only that member and
/// deletes the branch there, after a restore point where it had not landed.
#[test]
fn a_branch_only_a_member_holds_is_refused_naming_that_member_then_deleted_with_target() {
    let w = weave(&[LIB, APP]);
    let lib = w.workspace.join(LIB);
    common::git_in(&lib, &["branch", "stray", "main"]);
    let wt = w._tmp.path().join("scratch");
    common::git_in(
        &lib,
        &["worktree", "add", "-q", wt.to_str().unwrap(), "stray"],
    );
    let work = commit_in(&wt, "stray.txt");
    common::git_in(
        &lib,
        &["worktree", "remove", "--force", wt.to_str().unwrap()],
    );

    let out = run(&["branch", "delete", "stray"], &w.workspace);

    ends_in_route(&out, "target");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&format!("{LIB}: target unrecorded (stray)")),
        "{}",
        describe(&out)
    );
    assert!(
        stderr.contains(&format!("held by: {LIB}")),
        "{}",
        describe(&out)
    );
    assert!(
        !stderr.contains(&format!("projects/{PROJECT}:")),
        "{}",
        describe(&out)
    );
    assert!(!stderr.contains(APP), "{}", describe(&out));
    assert!(
        stderr.contains("rwv branch delete stray --target <T>"),
        "{}",
        describe(&out)
    );
    assert!(!stderr.contains("set-mode"), "{}", describe(&out));
    assert!(has_branch(&lib, "stray"));

    let out = run(
        &["branch", "delete", "stray", "--target", "main", "--json"],
        &w.workspace,
    );
    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    let doc = json(&out);
    assert_eq!(survivor(&doc, LIB)["reason"], "unlanded");
    assert!(has_branch(&lib, "stray"));

    let out = run(
        &[
            "branch",
            "delete",
            "stray",
            "--target",
            "main",
            "--discard-unlanded",
        ],
        &w.workspace,
    );
    assert!(out.status.success(), "{}", describe(&out));
    assert!(!has_branch(&lib, "stray"));
    assert_eq!(backups_of(&w.workspace, LIB), vec![work]);
    assert!(!recorded(&w.workspace, "stray"));
}

/// A branch no repo holds is refused as absent from the project repo,
/// with or without `--target`.
#[test]
fn a_branch_no_repo_holds_is_refused_as_absent() {
    let w = weave(&[LIB]);

    for args in [
        vec!["branch", "delete", "nowhere"],
        vec!["branch", "delete", "nowhere", "--target", "main"],
    ] {
        let out = run(&args, &w.workspace);

        ends_in_route(&out, "name");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(&format!(
                "projects/{PROJECT}: name no-such-branch (nowhere)"
            )),
            "{}",
            describe(&out)
        );
    }
}

#[test]
fn branch_delete_leaves_a_branch_a_checkout_is_on_and_names_it() {
    let w = weave(&[LIB]);
    let ww = create_workweave(&w.workspace, "feat");

    let out = run(
        &["branch", "delete", &minted("feat"), "--json"],
        &w.workspace,
    );

    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    let doc = json(&out);
    let left = survivor(&doc, LIB);
    assert_eq!(left["reason"], "checked-out");
    let detail = left["detail"][0].as_str().unwrap();
    assert!(detail.contains("is on it"), "{detail}");
    assert!(ww.exists());
    assert!(has_branch(&w.workspace.join(LIB), &minted("feat")));
    assert!(recorded(&w.workspace, &minted("feat")));
}

#[test]
fn branch_delete_leaves_a_branch_another_lands_into_and_the_line_it_prints_frees_it() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);
    common::git_in(project_dir(&w.workspace), &["branch", "child", "main"]);
    common::record_feature(&project_dir(&w.workspace), "child", "feat");

    let out = run(&["branch", "delete", "feat", "--json"], &w.workspace);

    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    let doc = json(&out);
    let left = survivor(&doc, &format!("projects/{PROJECT}"));
    assert_eq!(left["reason"], "dependents");
    let detail = left["detail"][0].as_str().unwrap();
    let line = "rwv branch set-mode child feature --target main";
    assert!(detail.contains(line), "{detail}");
    assert!(has_branch(&project_dir(&w.workspace), "feat"));
    assert!(recorded(&w.workspace, "feat"));

    let words: Vec<&str> = line.split(' ').skip(1).collect();
    succeed(&words, &w.workspace);
    succeed(&["branch", "delete", "feat"], &w.workspace);
    assert!(!has_branch(&project_dir(&w.workspace), "feat"));
}

#[test]
fn branch_delete_of_what_landed_here_asks_no_remote() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);
    let lib = w.workspace.join(LIB);
    common::git_in(&lib, &["push", "-q", "origin", "feat"]);
    common::take_offline(&lib);

    succeed(&["branch", "delete", "feat"], &w.workspace);

    assert!(!has_branch(&lib, "feat"));
    assert!(!recorded(&w.workspace, "feat"));
}

#[test]
fn a_push_branch_that_landed_only_here_stays_and_is_told_unless_its_repo_is_named() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);
    let lib = w.workspace.join(LIB);
    common::git_in(&lib, &["switch", "-q", "feat"]);
    commit_in(&lib, "work.txt");
    common::git_in(&lib, &["push", "-q", "origin", "feat"]);
    common::git_in(&lib, &["switch", "-q", "main"]);
    common::git_in(&lib, &["merge", "-q", "--ff-only", "feat"]);

    let flags = ["--discard-unlanded", "--delete-remote"];
    let args = [&["branch", "delete", "feat"][..], &flags].concat();
    let out = run(&args, &w.workspace);
    let said = describe(&out);

    assert_eq!(out.status.code(), Some(3), "{said}");
    assert!(!has_branch(&lib, "feat"));
    assert!(bare_has(bare_of(&w, LIB), "feat"), "{said}");
    assert!(recorded(&w.workspace, "feat"), "{said}");
    let told = format!("published: {LIB}: origin's copy of feat holds commits main does not reach");
    assert!(said.contains(&told), "{said}");
}

/// Colleagues' branches, fetched once and gone at the remote since: what asks
/// the remote for the branch in hand leaves the last hold on their commits.
#[test]
fn branch_delete_prunes_no_other_branch_though_its_name_begins_alike() {
    let w = weave(&[LIB]);
    feature_branch(&w, "x.1", &[LIB]);
    let lib = w.workspace.join(LIB);
    common::git_in(&lib, &["switch", "-q", "x.1"]);
    commit_in(&lib, "work.txt");
    let theirs = ["x.1:theirs", "x.1:x.10", "x.1:x.1-b/c"];
    common::git_in(
        &lib,
        &[&["push", "-q", "origin", "x.1"][..], &theirs].concat(),
    );
    common::git_in(&lib, &["switch", "-q", "main"]);
    common::git_in(
        bare_of(&w, LIB),
        &["branch", "-D", "x.1", "theirs", "x.10", "x.1-b/c"],
    );

    let out = run(&["branch", "delete", "x.1"], &w.workspace);

    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    let copies = common::git_in(&lib, &["branch", "-r", "--format=%(refname:short)"]);
    let copies: Vec<&str> = copies.lines().collect();
    for theirs in ["origin/theirs", "origin/x.10", "origin/x.1-b/c"] {
        assert!(copies.contains(&theirs), "{theirs} went: {copies:?}");
    }
}

#[test]
fn branch_delete_of_a_name_that_is_only_recorded_drops_the_record() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[]);
    common::git_in(project_dir(&w.workspace), &["branch", "-D", "feat"]);

    let out = succeed(&["branch", "delete", "feat"], &w.workspace);

    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("dropped the record of feat"), "{said}");
    assert!(!recorded(&w.workspace, "feat"));
    let again = run(&["branch", "delete", "feat"], &w.workspace);
    ends_in_route(&again, "name");
}

#[test]
fn a_branch_a_live_weave_branch_declares_never_belongs() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);
    let project = project_dir(&w.workspace);
    common::git_in(&project, &["switch", "-q", "-c", "line"]);
    let manifest = std::fs::read_to_string(project.join("rwv.toml")).unwrap();
    std::fs::write(
        project.join("rwv.toml"),
        manifest.replace("branch = \"main\"", "branch = \"feat\""),
    )
    .unwrap();
    common::git_in(&project, &["commit", "-qam", "line declares feat"]);
    common::git_in(&project, &["switch", "-q", "main"]);
    common::git_in(&project, &["config", "user.email", "t@t"]);

    let out = run(&["branch", "delete", "feat", "--json"], &w.workspace);

    assert!(out.status.success(), "{}", describe(&out));
    assert!(
        has_branch(&w.workspace.join(LIB), "feat"),
        "lib's `feat` is the branch `line` declares for it: no cleanup touches it"
    );
    assert!(!has_branch(&project, "feat"));
}

#[test]
fn a_commit_a_live_lock_pins_that_only_the_branch_reaches_keeps_the_branch() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);
    let wt = w._tmp.path().join("scratch");
    common::git_in(
        w.workspace.join(LIB),
        &["worktree", "add", "-q", wt.to_str().unwrap(), "feat"],
    );
    let pinned = commit_in(&wt, "pinned.txt");
    common::git_in(
        w.workspace.join(LIB),
        &["worktree", "remove", "--force", wt.to_str().unwrap()],
    );
    let project = project_dir(&w.workspace);
    common::git_in(&project, &["switch", "-q", "-c", "other"]);
    let url = common::file_url(bare_of(&w, LIB));
    common::fixture_lock(&project, &[(LIB, &url, &pinned)]);
    common::git_in(&project, &["config", "user.email", "t@t"]);
    common::git_in(&project, &["commit", "-qam", "other pins the work"]);
    common::git_in(&project, &["switch", "-q", "main"]);

    let out = run(
        &["branch", "delete", "feat", "--discard-unlanded", "--json"],
        &w.workspace,
    );

    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    let doc = json(&out);
    assert_eq!(
        survivor(&doc, LIB)["reason"],
        "pinned",
        "--discard-unlanded lifts the landed clause and no other"
    );
    assert!(has_branch(&w.workspace.join(LIB), "feat"));
}

#[test]
fn a_published_project_branch_whose_push_branch_has_not_landed_is_an_open_head() {
    let w = weave(&[LIB]);
    let ww = create_workweave(&w.workspace, "feat");
    let branch = minted("feat");
    let project_wt = ww.join("projects").join(PROJECT);
    commit_in(&project_wt, "pr.txt");
    common::git_in(&project_wt, &["push", "-q", "origin", &branch]);
    common::git_in(&project_wt, &["reset", "-q", "--hard", "main"]);

    let out = run(&["workweave", "delete", "feat", "--json"], &w.workspace);

    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    let doc = json(&out);
    assert_eq!(survivor(&doc, "projects/p")["reason"], "open-head");

    let out = run(
        &[
            "branch",
            "delete",
            &branch,
            "--discard-unlanded",
            "--delete-remote-unlanded",
            "projects/p",
        ],
        &w.workspace,
    );
    assert!(out.status.success(), "{}", describe(&out));
    assert!(
        !bare_has(&w.project_bare, &branch),
        "naming the repo deletes an open head; clause 3 is judged after it"
    );
    assert!(!has_branch(&project_dir(&w.workspace), &branch));
}

/// The two lines printed under the choice that gives a declared line up
/// unlanded, `<T>` filled where the operator names it.
fn retire_lines(stderr: &str, target: &str) -> Vec<String> {
    let mut lines = stderr
        .lines()
        .skip_while(|l| !l.starts_with("  give the line up unlanded"));
    lines.next().expect("the give-up choice is printed");
    lines
        .take_while(|l| l.starts_with("    "))
        .map(|l| l.trim().replace("<T>", target))
        .collect()
}

fn run_line(line: &str, dir: &Path) -> std::process::Output {
    let words: Vec<&str> = line.split_whitespace().collect();
    assert_eq!(words[0], "rwv", "{line}");
    run(&words[1..], dir)
}

#[test]
fn a_published_declared_line_is_given_up_by_the_two_lines_both_refusals_print() {
    let w = weave(&[LIB]);
    let ws = &w.workspace;
    succeed(&["branch", "create", "stable", "--declared"], ws);
    commit_in(&project_dir(ws), "stable.txt");
    succeed(&["push"], ws);
    succeed(&["switch", "main"], ws);
    assert!(bare_has(&w.project_bare, "stable"));

    let left = run(&["branch", "delete", "stable", "--target", "main"], ws);
    assert_eq!(left.status.code(), Some(3), "{}", describe(&left));
    let left_text = String::from_utf8_lossy(&left.stderr).into_owned();
    assert!(
        left_text.contains("left: projects/p stable: open-head"),
        "{left_text}"
    );
    assert_eq!(
        retire_lines(&left_text, "main"),
        [
            "rwv branch set-mode stable feature --target main",
            "rwv branch delete stable --discard-unlanded --delete-remote-unlanded projects/p",
            "rwv push"
        ]
    );

    let refused = run(
        &[
            "branch",
            "delete",
            "stable",
            "--target",
            "main",
            "--discard-unlanded",
            "--delete-remote-unlanded",
            "projects/p",
        ],
        ws,
    );
    let refused_text = common::cli::refused(&refused, State::ProtectedDeclaredMode);
    assert!(
        !refused_text.contains("pull --merge-upstream"),
        "{refused_text}"
    );
    let lines = retire_lines(&refused_text, "main");
    assert_eq!(lines, retire_lines(&left_text, "main"));

    for line in &lines {
        let out = run_line(line, ws);
        assert!(out.status.success(), "{line}: {}", describe(&out));
    }
    assert!(!bare_has(&w.project_bare, "stable"));
    assert!(!has_branch(&project_dir(ws), "stable"));
    let published_record = common::git()
        .args([
            "cat-file",
            "-e",
            &format!("rwv-records:{}", common::records::path("stable")),
        ])
        .current_dir(&w.project_bare)
        .output()
        .unwrap();
    assert!(
        !published_record.status.success(),
        "the published record of the retired line is gone once the printed push ran"
    );
}

#[test]
fn no_receipts_are_minted() {
    let w = weave(&[LIB]);
    create_workweave(&w.workspace, "feat");
    let index = common::index_file_of(project_dir(&w.workspace));

    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&index).unwrap()).unwrap();
    assert!(written.get("receipts").is_none(), "{written}");
    succeed(&["workweave", "delete", "feat"], &w.workspace);
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&index).unwrap()).unwrap();
    assert!(written.get("receipts").is_none(), "{written}");
}

#[test]
fn a_recreated_feature_branch_draws_no_doctor_finding() {
    let w = weave(&[LIB]);
    let ww = create_workweave(&w.workspace, "feat");
    let branch = minted("feat");
    let before = common::doctor_findings(&ww);

    common::git_in(ww.join(LIB), &["checkout", "-q", "--detach"]);
    common::git_in(w.workspace.join(LIB), &["branch", "-D", &branch]);
    succeed(&["update"], &ww);

    assert!(
        has_branch(&w.workspace.join(LIB), &branch),
        "update recreates the feature branch at its pin"
    );
    common::assert_no_new_findings(&ww, &before);
    let out = run(&["doctor", "--json", "--all"], &ww);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        !text.contains("unrecorded-ephemeral-branch") && !text.contains("branch-discipline"),
        "{text}"
    );
}

#[test]
fn land_retire_deletes_what_landed_into_the_target_it_names() {
    let w = weave(&[LIB]);
    let ww = create_workweave(&w.workspace, "feat");
    let branch = minted("feat");
    commit_in(&ww.join(LIB), "work.txt");

    let out = run(&["land", "--retire"], &ww);
    assert!(out.status.success(), "{}", describe(&out));
    assert!(!ww.exists());
    assert!(
        !has_branch(&w.workspace.join(LIB), &branch),
        "the landing put the work on main, so the branch landed"
    );
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(
        stderr.lines().last().map(str::trim_end),
        Some(
            format!(
                "{} is gone; continue in {}",
                ww.display(),
                w.workspace.display()
            )
            .as_str()
        ),
        "{stderr}"
    );

    let ww = create_workweave(&w.workspace, "later");
    let later = minted("later");
    common::git_in(w.workspace.join(LIB), &["branch", "elsewhere", "main"]);
    common::git_in(project_dir(&w.workspace), &["branch", "elsewhere", "main"]);
    succeed(
        &["branch", "set-mode", "elsewhere", "declared"],
        &w.workspace,
    );
    succeed(
        &[
            "branch",
            "set-mode",
            &later,
            "feature",
            "--target",
            "elsewhere",
        ],
        &ww,
    );
    commit_in(&ww.join(LIB), "more.txt");

    let out = run(&["land", "--retire", "--json", "--target", "main"], &ww);

    assert!(out.status.success(), "{}", describe(&out));
    let doc = json(&out);
    assert_eq!(doc["retired"], true);
    assert!(
        doc.get("survivors").is_none(),
        "judged against the target it landed into, not the record's: {doc}"
    );
    assert!(!has_branch(&project_dir(&w.workspace), &later));
    assert!(!has_branch(&w.workspace.join(LIB), &later));
    assert!(!ww.exists());
}

fn work_on(w: &common::PushWorkspace, member: &str, branch: &str, file: &str) -> String {
    let wt = w._tmp.path().join(format!("scratch-{file}"));
    common::git_in(
        w.workspace.join(member),
        &["worktree", "add", "-q", wt.to_str().unwrap(), branch],
    );
    let work = commit_in(&wt, file);
    common::git_in(
        w.workspace.join(member),
        &["worktree", "remove", "--force", wt.to_str().unwrap()],
    );
    work
}

/// `main` once declared `lib -> next`; a later feature named `next` gives lib
/// a branch of that name. Its unlanded work is not "landed" on itself.
#[test]
fn a_branch_is_never_proved_landed_on_itself() {
    let w = weave(&[LIB]);
    let project = project_dir(&w.workspace);
    let manifest = std::fs::read_to_string(project.join("rwv.toml")).unwrap();
    std::fs::write(
        project.join("rwv.toml"),
        manifest.replace("branch = \"main\"", "branch = \"next\""),
    )
    .unwrap();
    common::git_in(&project, &["commit", "-qam", "declare next"]);
    std::fs::write(project.join("rwv.toml"), &manifest).unwrap();
    common::git_in(&project, &["commit", "-qam", "declare main again"]);
    feature_branch(&w, "next", &[LIB]);
    let work = work_on(&w, LIB, "next", "unlanded.txt");

    let out = run(&["branch", "delete", "next", "--json"], &w.workspace);

    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    assert_eq!(survivor(&json(&out), LIB)["reason"], "unlanded");
    assert_eq!(
        common::git_in(w.workspace.join(LIB), &["rev-parse", "next"]),
        work
    );
}

/// `--delete-remote-unlanded` is under the pin rule: a published lock pinning
/// a commit only the push branch holds keeps it.
#[test]
fn delete_remote_unlanded_keeps_a_push_branch_a_published_lock_needs() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);
    let work = work_on(&w, LIB, "feat", "pinned.txt");
    common::git_in(w.workspace.join(LIB), &["push", "-q", "origin", "feat"]);
    let project = project_dir(&w.workspace);
    common::git_in(&project, &["switch", "-q", "-c", "other"]);
    let url = common::file_url(bare_of(&w, LIB));
    common::fixture_lock(&project, &[(LIB, &url, &work)]);
    common::git_in(&project, &["commit", "-qam", "other pins the work"]);
    common::git_in(&project, &["push", "-q", "origin", "other"]);
    common::git_in(&project, &["switch", "-q", "main"]);

    let out = run(
        &[
            "branch",
            "delete",
            "feat",
            "--discard-unlanded",
            "--delete-remote-unlanded",
            LIB,
            "--json",
        ],
        &w.workspace,
    );

    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    assert!(
        bare_has(bare_of(&w, LIB), "feat"),
        "origin/other's lock pins a commit only the push branch holds"
    );
    assert_eq!(survivor(&json(&out), LIB)["reason"], "pinned");
}

/// Whether the remote `remote` of the clone at `repo` has `branch`.
fn is_at(repo: &Path, remote: &str, branch: &str) -> bool {
    let name = format!("refs/heads/{branch}");
    !common::git_in(repo, &["ls-remote", remote, &name]).is_empty()
}

/// A commit after `branch` of the bare repository `at`, which no branch has yet.
fn theirs_after(at: &Path, branch: &str) -> String {
    let who = ["-c", "user.name=T", "-c", "user.email=t@t"];
    let tree = format!("{branch}^{{tree}}");
    let args = ["commit-tree", "-p", branch, "-m", "theirs", &tree];
    common::git_in(at, &[&who[..], &args].concat())
}

/// `feat` in each repo and at each remote, the project's only where `projects_too`,
/// and the remote of LIB refused to delete it.
fn refused_at_one_remote(projects_too: bool) -> (common::PushWorkspace, String) {
    let w = weave(&[LIB, APP]);
    feature_branch(&w, "feat", &[LIB, APP]);
    let project = project_dir(&w.workspace);
    common::git_in(&project, &["push", "-q", "origin", "main"]);
    let mut published = vec![w.workspace.join(LIB), w.workspace.join(APP)];
    published.extend(projects_too.then(|| project.clone()));
    for repo in &published {
        common::git_in(repo, &["push", "-q", "origin", "feat"]);
    }
    common::refuse_pushes_to(bare_of(&w, LIB), "refs/heads/feat");

    let args = ["branch", "delete", "feat", "--delete-remote", "--json"];
    let out = run(&args, &w.workspace);

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(3), "{said}");
    let doc = json(&out);
    let its = survivor(&doc, LIB);
    assert_eq!(its["reason"], "unconfirmed", "{said}");
    assert_eq!(its["site"], "remote origin", "{said}");
    if projects_too {
        let projects = survivor(&doc, &format!("projects/{PROJECT}"));
        assert_eq!(projects["reason"], "members", "{said}");
        assert_eq!(projects["site"], "remote origin", "{said}");
    }
    for repo in [&w.workspace.join(LIB), &w.workspace.join(APP), &project] {
        assert!(!has_branch(repo, "feat"), "{said}");
    }
    assert!(!bare_has(bare_of(&w, APP), "feat"), "{said}");
    assert!(bare_has(bare_of(&w, LIB), "feat"));
    assert_eq!(is_at(&project, "origin", "feat"), projects_too);
    assert!(recorded(&w.workspace, "feat"), "{said}");
    let line = its["choices"][0]["run"][0].as_str().unwrap().to_owned();
    std::fs::remove_file(bare_of(&w, LIB).join("hooks/update")).unwrap();
    (w, line)
}

#[test]
fn what_a_remote_refused_to_delete_goes_by_the_printed_line_once_the_remote_takes_it() {
    let (w, line) = refused_at_one_remote(true);

    let out = run_line(&line, &w.workspace);

    assert!(out.status.success(), "{line}: {}", describe(&out));
    assert!(!bare_has(bare_of(&w, LIB), "feat"));
    assert!(!is_at(&project_dir(&w.workspace), "origin", "feat"));
    assert!(!recorded(&w.workspace, "feat"));
}

#[test]
fn what_a_colleague_pushed_since_a_remote_refused_is_not_covered_by_the_first_word() {
    let (w, line) = refused_at_one_remote(false);
    let at = bare_of(&w, LIB);
    let theirs = theirs_after(at, "feat");
    common::git_in(at, &["update-ref", "refs/heads/feat", &theirs]);

    let out = run_line(&line, &w.workspace);

    assert_eq!(out.status.code(), Some(3), "{line}: {}", describe(&out));
    assert_eq!(common::git_in(at, &["rev-parse", "feat"]), theirs);
    assert!(recorded(&w.workspace, "feat"));
}

/// The colleague pushes as the branch goes here, which is after the remote was
/// asked and before it is told to delete anything.
#[test]
#[cfg(unix)]
fn a_branch_somebody_pushes_to_after_its_remote_was_asked_stays_there() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);
    let (lib, at) = (w.workspace.join(LIB), bare_of(&w, LIB));
    common::git_in(&lib, &["push", "-q", "origin", "feat"]);
    let theirs = theirs_after(at, "feat");
    common::write_executable(
        &lib.join(".git/hooks/reference-transaction"),
        format!(
            "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\nwhile read -r was is ref; do\n    \
             if [ \"$ref\" = refs/heads/feat ] && [ -z \"$(echo $is | tr -d 0)\" ]; then\n        \
             git --git-dir='{}' update-ref refs/heads/feat {theirs}\n    fi\ndone\n",
            at.display()
        ),
    );

    let args = ["branch", "delete", "feat", "--delete-remote", "--json"];
    let out = run(&args, &w.workspace);

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(3), "{said}");
    assert_eq!(common::git_in(at, &["rev-parse", "feat"]), theirs, "{said}");
    let doc = json(&out);
    let told = survivor(&doc, LIB)["detail"][0].as_str().unwrap();
    assert!(told.contains("somebody pushed to it"), "{said}");
    assert!(recorded(&w.workspace, "feat"), "{said}");
}

#[test]
fn a_branch_published_to_a_fork_is_found_there_again_by_the_printed_line() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);
    let lib = w.workspace.join(LIB);
    let fork = w._tmp.path().join("fork.git");
    common::git_in(w._tmp.path(), &["init", "-q", "--bare", "fork.git"]);
    common::git_in(&lib, &["remote", "add", "fork", fork.to_str().unwrap()]);
    common::git_in(&lib, &["config", "branch.feat.pushRemote", "fork"]);
    common::git_in(&lib, &["push", "-q", "fork", "feat"]);
    common::refuse_pushes_to(&fork, "refs/heads/feat");
    let args = ["branch", "delete", "feat", "--delete-remote", "--json"];
    let out = run(&args, &w.workspace);
    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    let doc = json(&out);
    assert_eq!(survivor(&doc, LIB)["site"], "remote fork");
    let line = survivor(&doc, LIB)["choices"][0]["run"][0].as_str();
    std::fs::remove_file(fork.join("hooks/update")).unwrap();

    let out = run_line(line.unwrap(), &w.workspace);

    let said = describe(&out);
    assert!(out.status.success() && !bare_has(&fork, "feat"), "{said}");
    assert!(!recorded(&w.workspace, "feat"), "{said}");
    let config = std::fs::read_to_string(lib.join(".git/config")).unwrap();
    assert!(!config.contains("feat"), "{config}");
}

#[test]
fn a_branch_that_stays_at_a_fork_is_found_there_by_a_later_delete() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);
    let lib = w.workspace.join(LIB);
    let fork = w._tmp.path().join("fork.git");
    common::git_in(w._tmp.path(), &["init", "-q", "--bare", "fork.git"]);
    common::git_in(&lib, &["remote", "add", "fork", fork.to_str().unwrap()]);
    common::git_in(&lib, &["config", "branch.feat.pushRemote", "fork"]);
    common::git_in(&lib, &["push", "-q", "fork", "feat"]);
    let told = describe(&succeed(&["branch", "delete", "feat"], &w.workspace));
    assert!(told.contains("fork's copy of feat"), "{told}");
    assert!(!has_branch(&lib, "feat") && bare_has(&fork, "feat"));

    let args = "branch delete feat --target main --delete-remote";
    let line = told.lines().find(|line| line.contains(args)).unwrap();
    let said = describe(&run_line(line.trim(), &w.workspace));

    assert!(!bare_has(&fork, "feat"), "{told}\n{said}");
}

/// The remote's own page merged the branch and deleted it.
#[test]
fn a_branch_its_remote_merged_and_deleted_goes_with_its_copy_and_no_other_does() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);
    let (lib, at) = (w.workspace.join(LIB), bare_of(&w, LIB));
    let work = work_on(&w, LIB, "feat", "work.txt");
    let more = ["push", "-q", "origin", "feat", "feat:theirs"];
    common::git_in(&lib, &more);
    common::git_in(at, &["update-ref", "refs/heads/main", &work]);
    common::git_in(at, &["branch", "-D", "feat", "theirs"]);
    let trace = w._tmp.path().join("trace");

    let out = common::rwv()
        .args(["branch", "delete", "feat"])
        .env("RWV_TEST_GIT_TRACE", &trace)
        .current_dir(&w.workspace)
        .output()
        .unwrap();

    let said = describe(&out);
    assert!(out.status.success(), "{said}");
    assert!(!has_branch(&lib, "feat") && !recorded(&w.workspace, "feat"));
    let copies = common::git_in(&lib, &["branch", "-r", "--format=%(refname:short)"]);
    assert!(!copies.contains("origin/feat"), "{copies}");
    assert!(copies.contains("origin/theirs"), "{copies}");
    if cfg!(feature = "test-pause") {
        let trace = std::fs::read_to_string(trace).unwrap();
        let asks = |line: &&str| {
            let mut words = line.split_whitespace();
            words.any(|word| ["ls-remote", "fetch"].contains(&word))
        };
        let asked: Vec<_> = trace.lines().filter(asks).collect();
        assert_eq!(asked.len(), 1, "{asked:?}");
    }
}

#[test]
fn a_copy_that_goes_as_its_remote_lacks_the_branch_leaves_a_restore_point_of_what_it_alone_holds() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);
    let (lib, at) = (w.workspace.join(LIB), bare_of(&w, LIB));
    common::git_in(&lib, &["push", "-q", "origin", "feat"]);
    let theirs = theirs_after(at, "feat");
    common::git_in(at, &["update-ref", "refs/heads/feat", &theirs]);
    common::git_in(&lib, &["fetch", "-q", "origin"]);
    common::git_in(at, &["branch", "-D", "feat"]);

    let args = ["branch", "delete", "feat", "--delete-remote"];
    let said = describe(&succeed(&args, &w.workspace));

    let copies = common::git_in(&lib, &["branch", "-r", "--format=%(refname:short)"]);
    assert!(!copies.contains("origin/feat"), "{copies}\n{said}");
    assert_eq!(backups_of(&w.workspace, LIB), [theirs], "{said}");
}

#[test]
#[cfg(feature = "test-pause")]
fn a_deletion_killed_once_the_remotes_answered_is_ended_by_the_same_line() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);
    let lib = w.workspace.join(LIB);
    common::git_in(&lib, &["push", "-q", "origin", "feat"]);
    let line = ["branch", "delete", "feat", "--delete-remote"];
    let mut delete = common::rwv_std();
    delete.args(line).current_dir(&w.workspace);
    let pause = w._tmp.path().join("pause");
    common::pause::Paused::spawn(delete, "branch-delete-remotes-answered", &pause)
        .unwrap_or_else(|e| panic!("{e}"))
        .kill();
    assert!(!has_branch(&lib, "feat") && !bare_has(bare_of(&w, LIB), "feat"));
    assert!(recorded(&w.workspace, "feat"));

    let said = describe(&succeed(&line, &w.workspace));

    assert!(!recorded(&w.workspace, "feat"), "{said}");
    let doctor = describe(&succeed(&["doctor", "--all"], &w.workspace));
    assert!(!doctor.contains("feat"), "{doctor}");
}

fn index_claim_of(ws: &Path) -> PathBuf {
    common::index_file_of(project_dir(ws)).with_extension("lock")
}

/// Run `lines` at once, each of which has to wait for whoever writes the project's
/// index or its records, and all of which then end well.
#[cfg(feature = "test-pause")]
#[expect(
    clippy::disallowed_methods,
    reason = "a test acting as the process that holds the lock another rwv meets"
)]
fn wait_for_the_index_and_end(w: &common::PushWorkspace, lines: &[&[&str]]) {
    use std::process::Stdio;
    let claim = index_claim_of(&w.workspace);
    let holder = std::fs::File::create_new(&claim).unwrap();
    holder.try_lock().unwrap();
    let trace = |i: usize| w._tmp.path().join(format!("{i}.trace"));
    let traces: Vec<PathBuf> = (0..lines.len()).map(trace).collect();
    let spawned = lines.iter().zip(&traces).map(|(line, trace)| {
        let mut rwv = common::rwv_std();
        rwv.args(*line).current_dir(&w.workspace);
        rwv.env(common::pause::TRACE_VARIABLE, trace);
        rwv.stdout(Stdio::piped()).stderr(Stdio::piped());
        rwv.spawn().unwrap()
    });
    let mut children: Vec<_> = spawned.collect();

    let waited = common::pause::until_each_passes(&mut children, &traces, "claim-held");
    std::fs::remove_file(&claim).unwrap();
    drop(holder);

    let ended = children
        .into_iter()
        .map(|it| it.wait_with_output().unwrap());
    let ended: Vec<_> = ended.collect();
    if let Err(i) = waited {
        panic!("{:?} waited for nobody: {}", lines[i], describe(&ended[i]));
    }
    for (line, out) in lines.iter().zip(&ended) {
        assert!(out.status.success(), "{line:?}: {}", describe(out));
    }
}

#[test]
#[cfg(feature = "test-pause")]
fn three_deletes_at_once_wait_for_each_other_and_all_end() {
    let w = weave(&[LIB]);
    let names = ["one", "two", "three"];
    for name in names {
        feature_branch(&w, name, &[LIB]);
    }

    let lines = names.map(|name| ["branch", "delete", name]);
    let lines: Vec<&[&str]> = lines.iter().map(|line| &line[..]).collect();
    wait_for_the_index_and_end(&w, &lines);

    for name in names {
        assert!(!recorded(&w.workspace, name), "{name}");
        assert!(!has_branch(&w.workspace.join(LIB), name), "{name}");
    }
}

#[test]
#[cfg(feature = "test-pause")]
fn a_workweave_delete_beside_a_branch_delete_waits_for_it_and_both_end() {
    let w = weave(&[LIB]);
    let seat = create_workweave(&w.workspace, "seat");
    feature_branch(&w, "feat", &[LIB]);

    let lines: [&[&str]; 2] = [
        &["branch", "delete", "feat"],
        &["workweave", "delete", "seat"],
    ];
    wait_for_the_index_and_end(&w, &lines);

    assert!(!seat.exists());
    for name in ["feat", &minted("seat")] {
        assert!(!recorded(&w.workspace, name), "{name}");
        assert!(!has_branch(&w.workspace.join(LIB), name), "{name}");
    }
}

#[test]
fn nobody_waits_for_the_remote_that_a_delete_asks() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);
    common::git_in(w.workspace.join(LIB), &["push", "-q", "origin", "feat"]);
    let hook = bare_of(&w, LIB).join("hooks/update");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let claim = index_claim_of(&w.workspace);
    let refuses = format!("#!/bin/sh\n[ ! -e '{}' ]\n", claim.display());
    common::write_executable(&hook, refuses);

    succeed(
        &["branch", "delete", "feat", "--delete-remote"],
        &w.workspace,
    );

    assert!(!bare_has(bare_of(&w, LIB), "feat") && !recorded(&w.workspace, "feat"));
}

/// "Landed on `T`'s remote-tracking branch" reads `T`'s upstream: a
/// colleague's remote whose `main` holds the work does not make it landed.
#[test]
fn delete_remote_reads_only_the_targets_upstream() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);
    let work = work_on(&w, LIB, "feat", "pr.txt");
    let lib = w.workspace.join(LIB);
    common::git_in(&lib, &["push", "-q", "origin", "feat"]);
    let colleague = w._tmp.path().join("colleague.git");
    common::git_in(
        w._tmp.path(),
        &["init", "-q", "--bare", colleague.to_str().unwrap()],
    );
    common::git_in(
        &lib,
        &["remote", "add", "colleague", colleague.to_str().unwrap()],
    );
    common::git_in(
        &lib,
        &[
            "push",
            "-q",
            "colleague",
            &format!("{work}:refs/heads/main"),
        ],
    );
    common::git_in(&lib, &["fetch", "-q", "colleague"]);
    common::git_in(&lib, &["config", "remote.pushDefault", "origin"]);

    let out = run(
        &[
            "branch",
            "delete",
            "feat",
            "--discard-unlanded",
            "--delete-remote",
            "--json",
        ],
        &w.workspace,
    );

    assert!(
        bare_has(bare_of(&w, LIB), "feat"),
        "origin/feat has not landed on origin/main; {}",
        describe(&out)
    );
}

/// A branch deleted locally and on its remote after one restore point is reported
/// as discarded once.
#[test]
fn a_branch_deleted_here_and_on_its_remote_is_reported_discarded_once() {
    let w = weave(&[LIB]);
    let ww = create_workweave(&w.workspace, "feat");
    let branch = minted("feat");
    commit_in(&ww.join(LIB), "lib.txt");
    common::git_in(ww.join(LIB), &["push", "-q", "origin", &branch]);

    let out = run(
        &[
            "workweave",
            "delete",
            "feat",
            "--discard-unlanded",
            "--delete-remote-unlanded",
            LIB,
        ],
        &w.workspace,
    );

    assert!(out.status.success(), "{}", describe(&out));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let discarded = format!("discarded unlanded branch: {LIB} {branch}");
    assert_eq!(stderr.matches(&discarded).count(), 1, "{stderr}");
    assert!(!bare_has(bare_of(&w, LIB), &branch));
}

#[test]
fn a_declaration_the_rules_own_fetch_brings_in_keeps_the_member_branch() {
    let w = weave(&[LIB]);
    feature_branch(&w, "feat", &[LIB]);
    let project = project_dir(&w.workspace);
    let lib = w.workspace.join(LIB);
    common::git_in(&lib, &["push", "-q", "origin", "feat"]);
    common::git_in(&project, &["push", "-q", "origin", "feat"]);
    common::git_in(&project, &["switch", "-q", "-c", "line"]);
    let manifest = std::fs::read_to_string(project.join("rwv.toml")).unwrap();
    std::fs::write(
        project.join("rwv.toml"),
        manifest.replace("branch = \"main\"", "branch = \"feat\""),
    )
    .unwrap();
    common::git_in(&project, &["commit", "-qam", "line declares feat"]);
    common::git_in(&project, &["push", "-q", "origin", "line"]);
    common::git_in(&project, &["switch", "-q", "main"]);
    common::git_in(&project, &["branch", "-D", "line"]);
    common::git_in(&project, &["update-ref", "-d", "refs/remotes/origin/line"]);

    let out = run(
        &["branch", "delete", "feat", "--delete-remote"],
        &w.workspace,
    );

    let said = describe(&out);
    assert!(
        said.contains(&format!("{LIB}: protected declared")),
        "{said}"
    );
    assert!(
        has_branch(&lib, "feat") && bare_has(bare_of(&w, LIB), "feat"),
        "`line`, fetched by the rule, declares lib's `feat`"
    );
    assert!(has_branch(&project, "feat"));
}

#[test]
fn a_pre_schema_tip_the_rule_acts_on_is_read_through_the_migration() {
    let w = weave(&[LIB]);
    feature_branch(&w, "old", &[LIB]);
    let project = project_dir(&w.workspace);
    common::git_in(&project, &["switch", "-q", "old"]);
    let manifest = std::fs::read_to_string(project.join("rwv.toml")).unwrap();
    std::fs::write(
        project.join("rwv.toml"),
        manifest.replace("branch = \"main\"", "version = \"main\""),
    )
    .unwrap();
    common::git_in(&project, &["commit", "-qam", "an earlier release's keys"]);
    common::git_in(&project, &["switch", "-q", "main"]);

    let deleted = run(&["branch", "delete", "old"], &w.workspace);
    let said = describe(&deleted);
    assert!(
        !said.contains("unparseable-project") && said.contains("unlanded"),
        "the rule reads the old keys through the migration and judges the work: {said}"
    );
    assert!(
        has_branch(&project, "old"),
        "the project's branch holds unlanded work, so it stays"
    );
}

/// A retire killed once it has removed a checkout: `rwv abort` makes it again on
/// the workweave's branch where it stood.
#[test]
#[cfg(feature = "test-pause")]
fn abort_makes_again_the_checkouts_a_stopped_retire_removed() {
    let w = weave(&[LIB]);
    let ww = create_workweave(&w.workspace, "feat");
    let tip = commit_in(&ww.join(LIB), "work.txt");
    let project = project_dir(&ww);
    let mut land = common::rwv_std();
    land.args(["land", "--retire"]).current_dir(&ww);
    let pause = w.workspace.parent().unwrap().join("pause");
    common::pause::Paused::spawn(land, "remove-deleted", &pause)
        .unwrap_or_else(|e| panic!("never reached remove-deleted: {e}"))
        .kill();
    assert!(!ww.join(LIB).exists());

    let out = run(&["abort"], &ww);

    assert!(out.status.success(), "{}", describe(&out));
    let said = describe(&out);
    assert!(said.contains("made again the checkout"), "{said}");
    assert_eq!(
        common::git_in(ww.join(LIB), &["rev-parse", "HEAD"]),
        tip,
        "{said}"
    );
    assert!(project.join("rwv.toml").exists(), "{said}");
    let doctor = describe(&run(&["doctor", "--all"], &w.workspace));
    assert!(!doctor.contains("interrupted-checkout-write"), "{doctor}");
    assert!(!doctor.contains("workweave-drift"), "{doctor}");
}

/// A retire killed as it removes the member's checkout, then an edit the
/// operator makes there, then `rwv abort`: the checkout is back at its
/// pre-op tip, and the edit is in the restore point the abort reports.
#[test]
#[cfg(feature = "test-pause")]
fn abort_after_a_killed_removal_keeps_an_edit_made_since_in_the_backup_it_names() {
    let w = weave(&[LIB]);
    let ww = create_workweave(&w.workspace, "feat");
    let tip = commit_in(&ww.join(LIB), "work.txt");
    let mut land = common::rwv_std();
    land.args(["land", "--retire"]).current_dir(&ww);
    let pause = w.workspace.parent().unwrap().join("pause");
    let held = common::pause::Paused::spawn(land, "remove-marked", &pause)
        .unwrap_or_else(|e| panic!("never reached remove-marked: {e}"));
    held.kill();
    let member = ww.join(LIB);
    std::fs::write(member.join("work.txt"), "typed after the kill\n").unwrap();

    let out = run(&["abort"], &ww);

    let said = describe(&out);
    assert!(out.status.success(), "{said}");
    assert_eq!(
        common::git_in(&member, &["rev-parse", "HEAD"]),
        tip,
        "{said}"
    );
    assert_eq!(
        common::git_in(&member, &["status", "--porcelain"]),
        "",
        "{said}"
    );
    let backup = said
        .lines()
        .find(|line| line.contains("what was written there since is kept as restore point"))
        .and_then(|line| line.split("kept as restore point ").nth(1))
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("no restore point named: {said}"));
    let reference = format!("refs/rwv/backup/{backup}");
    assert_eq!(
        common::git_in(
            w.workspace.join(LIB),
            &["show", &format!("{reference}:work.txt")]
        ),
        "typed after the kill",
        "{said}"
    );
}

/// A retire killed as it removes the member's checkout leaves a marker
/// keyed to its landing: `rwv doctor --fix` in another workspace reports it,
/// naming the operation and the workspace that holds it, and leaves it for
/// that landing's own `--continue` or `rwv abort`.
#[test]
#[cfg(feature = "test-pause")]
fn doctor_fix_elsewhere_leaves_a_removal_another_operation_began() {
    let w = weave(&[LIB]);
    let ww = create_workweave(&w.workspace, "feat");
    commit_in(&ww.join(LIB), "work.txt");
    let mut land = common::rwv_std();
    land.args(["land", "--retire"]).current_dir(&ww);
    let pause = w.workspace.parent().unwrap().join("pause");
    let held = common::pause::Paused::spawn(land, "remove-marked", &pause)
        .unwrap_or_else(|e| panic!("never reached remove-marked: {e}"));
    held.kill();
    let header: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(ww.join(".rwv-op")).unwrap()).unwrap();
    let op = header["id"].as_str().unwrap().to_owned();
    let markers = || {
        let linked = w.workspace.join(LIB).join(".git/rwv-linked");
        std::fs::read_dir(linked)
            .map(|keys| {
                keys.filter(|k| k.as_ref().unwrap().path().join("rwv-marker").exists())
                    .count()
            })
            .unwrap_or(0)
    };
    assert_eq!(markers(), 1);

    let fixed = describe(&run(&["doctor", "--fix"], &w.workspace));

    assert_eq!(markers(), 1, "{fixed}");
    assert!(ww.join(LIB).join("work.txt").exists(), "{fixed}");
    assert!(
        fixed.contains("interrupted-checkout-write remove")
            && fixed.contains(&format!(
                "a step of operation {op}, held in {}",
                ww.display()
            )),
        "{fixed}"
    );
    assert!(
        !fixed.contains("[fixed] core: interrupted-checkout-write"),
        "{fixed}"
    );
}

/// The name a workweave's feature is published under.
const TOPIC: &str = "topic";

/// The command lines printed under the choice whose phrase starts with
/// `phrase`, after a `published:` line.
fn published_route(stderr: &str, phrase: &str) -> Vec<String> {
    let mut lines = stderr
        .lines()
        .skip_while(|l| !l.starts_with("published: "))
        .skip_while(|l| !l.starts_with(&format!("  {phrase}")));
    lines
        .next()
        .unwrap_or_else(|| panic!("no choice `{phrase}` under a published copy:\n{stderr}"));
    lines
        .take_while(|l| l.starts_with("    "))
        .map(|l| l.trim().to_owned())
        .collect()
}

fn run_route(route: &[String], dir: &Path) {
    assert!(!route.is_empty());
    for line in route {
        let out = run_line(line, dir);
        assert!(out.status.success(), "{line}: {}", describe(&out));
    }
}

fn published_lines(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|l| l.starts_with("published: "))
        .collect()
}

/// A workweave's feature, its `lib` commit locked and published with
/// `rwv push`, then landed with `--retire` into `main` under `history`,
/// after `main` took a commit of its own in `lib` when `diverged`. What the
/// retire printed.
fn a_published_feature_retired(w: &common::PushWorkspace, history: &str, diverged: bool) -> String {
    a_published_feature_editing_retired(w, history, diverged, false)
}

/// [`a_published_feature_retired`], the feature also committing
/// `notes.txt` in the project repo when `edits_project`.
fn a_published_feature_editing_retired(
    w: &common::PushWorkspace,
    history: &str,
    diverged: bool,
    edits_project: bool,
) -> String {
    let ws = &w.workspace;
    succeed(&["branch", "set-history", history], ws);
    let ww = create_workweave(ws, "feat");
    succeed(&["branch", "rename", TOPIC], &ww);
    commit_in(&ww.join(LIB), "feature.txt");
    if edits_project {
        commit_in(&ww.join("projects").join(PROJECT), "notes.txt");
    }
    succeed(&["lock", "--commit"], &ww);
    succeed(&["push"], &ww);
    let branch = TOPIC.to_owned();
    assert!(bare_has(bare_of(w, LIB), &branch));
    assert!(bare_has(&w.project_bare, &branch));
    if diverged {
        commit_in(&ws.join(LIB), "main.txt");
        succeed(&["lock", "--commit"], ws);
        succeed(&["push"], ws);
    }
    let out = succeed(&["land", "--retire"], &ww);
    assert!(
        !has_branch(&project_dir(ws), TOPIC),
        "the landed project branch goes with the retire; {}",
        describe(&out)
    );
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The landed copy's route ends it: no published line is left, the remote
/// holds neither branch, and the published record is gone.
fn the_printed_route_clears_it(w: &common::PushWorkspace, said: &str, phrase: &str) {
    let ws = &w.workspace;
    let branch = TOPIC.to_owned();
    run_route(&published_route(said, phrase), ws);
    assert!(!bare_has(bare_of(w, LIB), &branch), "{said}");
    assert!(!bare_has(&w.project_bare, &branch), "{said}");
    let published_record = common::git()
        .args([
            "cat-file",
            "-e",
            &format!("rwv-records:{}", common::records::path(&branch)),
        ])
        .current_dir(&w.project_bare)
        .output()
        .unwrap();
    assert!(!published_record.status.success(), "{said}");
    let again = run(&["branch", "delete", &branch], ws);
    let again_said = describe(&again);
    assert!(published_lines(&again_said).is_empty(), "{again_said}");
}

/// A published feature a fast-forward landed: the retire names each
/// published copy and the publish of `main` that proves it landed; after
/// those lines, `rwv branch delete` names it landed and its printed route
/// clears it.
#[test]
fn a_published_feature_fast_forwarded_is_reported_and_its_printed_route_clears_it() {
    let w = weave(&[LIB]);
    let branch = TOPIC.to_owned();
    let said = a_published_feature_retired(&w, "linear", false);
    for repo in [LIB, "projects/p"] {
        assert!(
            said.contains(&format!(
                "published: {repo}: origin's copy of {branch} holds commits main does not reach, \
                 as last fetched"
            )),
            "{said}"
        );
    }
    run_route(&published_route(&said, "publish main"), &w.workspace);

    let out = succeed(&["branch", "delete", &branch], &w.workspace);
    let said = describe(&out);
    assert!(
        said.contains(&format!(
            "published: {LIB}: origin's copy of {branch} has landed on main"
        )),
        "{said}"
    );
    the_printed_route_clears_it(&w, &said, "delete what landed");
}

/// A published feature a linear landing replayed onto a `main` that moved:
/// its published copy holds the commits before the replay, which `main`
/// carries as other commits. The retire ends with status 0, the project
/// branch gone with it since its copy is no open pull request head; the
/// copy is named for that, never as unlanded work to give up, and its
/// printed route clears it.
#[test]
fn a_published_feature_a_linear_landing_replayed_is_named_carried_and_its_route_clears_it() {
    let w = weave(&[LIB]);
    let branch = TOPIC.to_owned();
    let said = a_published_feature_retired(&w, "linear", true);
    run_route(&published_route(&said, "publish main"), &w.workspace);

    let out = run(&["branch", "delete", &branch], &w.workspace);
    let said = describe(&out);
    for repo in [LIB, "projects/p"] {
        assert!(
            said.contains(&format!(
                "published: {repo}: origin's copy of {branch} holds only changes main already \
                 carries"
            )),
            "{said}"
        );
    }
    assert!(!said.contains("give it up"), "{said}");
    let plain = run(
        &["branch", "delete", &branch, "--delete-remote"],
        &w.workspace,
    );
    assert!(
        bare_has(bare_of(&w, LIB), &branch) && bare_has(&w.project_bare, &branch),
        "carrying every change proves nothing landed: --delete-remote alone leaves it; {}",
        describe(&plain)
    );
    let plain_said = describe(&plain);
    assert!(
        plain_said.contains(&format!(
            "published: {LIB}: origin's copy of {branch} holds only changes main already carries"
        )),
        "{plain_said}"
    );
    the_printed_route_clears_it(&w, &said, "delete it, keeping it as a restore point");
}

/// A project file the feature edits, replayed onto a `main` that moved: the
/// project's copy is carried while `main` holds that file as the copy has
/// it, and unlanded once `main` changes it again.
#[test]
fn a_published_project_copy_is_carried_while_main_holds_the_files_it_changed() {
    let w = weave(&[LIB]);
    let ws = &w.workspace;
    let branch = TOPIC.to_owned();
    let said = a_published_feature_editing_retired(&w, "linear", true, true);
    run_route(&published_route(&said, "publish main"), ws);
    let carried = format!(
        "published: projects/p: origin's copy of {branch} holds only changes main already carries"
    );
    let out = run(&["branch", "delete", &branch], ws);
    let said = describe(&out);
    assert!(said.contains(&carried), "{said}");

    std::fs::write(project_dir(ws).join("notes.txt"), "changed on main\n").unwrap();
    common::git_in(project_dir(ws), &["commit", "-qam", "notes on main"]);
    succeed(&["push", "--branch", "main"], ws);
    succeed(&["fetch"], ws);

    let out = run(&["branch", "delete", &branch], ws);
    let said = describe(&out);
    assert!(!said.contains(&carried), "{said}");
    assert!(
        said.contains(&format!(
            "published: projects/p: origin's copy of {branch} holds commits main does not reach, \
             as last fetched"
        )),
        "{said}"
    );
}

/// A published copy holding a commit `main` carries in no form, and the
/// project's copy pinning it, stay named unlanded once `main` is published.
#[test]
fn a_published_copy_with_a_commit_main_lacks_stays_unlanded() {
    let w = weave(&[LIB]);
    let ws = &w.workspace;
    let branch = TOPIC.to_owned();
    succeed(&["branch", "set-history", "linear"], ws);
    let ww = create_workweave(ws, "feat");
    succeed(&["branch", "rename", TOPIC], &ww);
    let lib = ww.join(LIB);
    commit_in(&lib, "feature.txt");
    succeed(&["lock", "--commit"], &ww);
    succeed(&["push"], &ww);
    commit_in(&lib, "extra.txt");
    succeed(&["lock", "--commit"], &ww);
    succeed(&["push"], &ww);
    let project = ww.join("projects").join(PROJECT);
    common::git_in(&lib, &["reset", "-q", "--hard", "HEAD~1"]);
    common::git_in(&project, &["reset", "-q", "--hard", "HEAD~1"]);
    let landed = run(&["land", "--retire"], &ww);
    assert_eq!(landed.status.code(), Some(3), "{}", describe(&landed));
    let said = String::from_utf8_lossy(&landed.stderr).into_owned();
    run_route(&published_route(&said, "publish main"), ws);

    let out = run(&["branch", "delete", &branch], ws);
    let said = describe(&out);
    for repo in [LIB, "projects/p"] {
        assert!(
            said.contains(&format!(
                "published: {repo}: origin's copy of {branch} holds commits main does not reach, \
                 as last fetched"
            )),
            "{said}"
        );
    }
    assert!(bare_has(bare_of(&w, LIB), &branch), "{said}");
}

/// The command lines printed under the choice whose phrase starts with
/// `phrase`, each placeholder `fill` names filled.
fn choice_lines(stderr: &str, phrase: &str, fill: &[(&str, &str)]) -> Vec<String> {
    let mut lines = stderr
        .lines()
        .skip_while(|l| !l.starts_with(&format!("  {phrase}")));
    lines
        .next()
        .unwrap_or_else(|| panic!("no choice `{phrase}`:\n{stderr}"));
    lines
        .take_while(|l| l.starts_with("    "))
        .map(|l| {
            fill.iter()
                .fold(l.trim().to_owned(), |line, (p, v)| line.replace(p, v))
        })
        .collect()
}

fn no_target(out: &std::process::Output) -> String {
    common::cli::refused(out, State::TargetNoTarget)
}

/// `branch delete` of a declared branch offers naming the branch its
/// commits landed on, and that line deletes it.
#[test]
fn branch_delete_of_a_declared_branch_runs_the_target_it_offers() {
    let w = weave(&[LIB]);
    let ws = &w.workspace;
    succeed(&["branch", "create", "stable", "--declared"], ws);
    succeed(&["switch", "main"], ws);

    let stderr = no_target(&run(&["branch", "delete", "stable"], ws));
    assert!(!stderr.contains("set-mode main"), "{stderr}");
    let lines = choice_lines(
        &stderr,
        "name the branch its commits should have landed on",
        &[("<T>", "main")],
    );
    assert_eq!(lines, ["rwv branch delete stable --target main"]);
    run_route(&lines, ws);
    assert!(!has_branch(&project_dir(ws), "stable"));
}

/// `land` on a declared branch offers a feature onto it, never recording
/// the branch as a feature, and the work landed from there lands into it.
#[test]
fn land_on_a_declared_branch_offers_a_feature_onto_it_and_that_lands() {
    let w = weave(&[LIB]);
    let ws = &w.workspace;

    let stderr = no_target(&run(&["land"], ws));
    assert!(!stderr.contains("set-mode"), "{stderr}");
    let lines = choice_lines(
        &stderr,
        "do the work in a feature onto this branch",
        &[("<ww>", "feat")],
    );
    run_route(&lines, ws);
    let ww = ws
        .parent()
        .unwrap()
        .join(".workweaves")
        .join(minted("feat"));
    let tip = commit_in(&ww.join(LIB), "feature.txt");
    succeed(&["land", "--retire"], &ww);
    assert_eq!(
        common::git_in(ws.join(LIB), &["rev-parse", "main"]),
        tip,
        "the feature landed into main"
    );
}

/// `sync` on a declared branch offers taking in its upstream and merging
/// another weave branch in, never recording the branch as a feature, and
/// each runs.
#[test]
fn sync_on_a_declared_branch_offers_pull_and_from_and_each_runs() {
    let w = weave(&[LIB]);
    let ws = &w.workspace;
    succeed(&["branch", "create", "stable", "--declared"], ws);
    succeed(&["switch", "main"], ws);

    let stderr = no_target(&run(&["sync"], ws));
    assert!(!stderr.contains("set-mode"), "{stderr}");
    run_route(
        &choice_lines(&stderr, "take in the incoming commits", &[]),
        ws,
    );
    run_route(
        &choice_lines(
            &stderr,
            "merge another weave branch's history in",
            &[("<branch>", "stable")],
        ),
        ws,
    );
}

/// What a person does in one checkout of a workweave while a removal of the
/// workweave takes another.
#[cfg(feature = "test-pause")]
#[derive(Debug, Clone, Copy, PartialEq)]
enum Meanwhile {
    Edits,
    AddsAFile,
    Stages,
    Commits,
}

#[cfg(feature = "test-pause")]
impl Meanwhile {
    fn file(self) -> &'static str {
        match self {
            Self::AddsAFile => "new.txt",
            _ => "work.txt",
        }
    }

    fn happens_in(self, dir: &Path) {
        std::fs::write(dir.join(self.file()), "typed meanwhile\n").unwrap();
        if matches!(self, Self::Stages | Self::Commits) {
            common::git_in(dir, &["add", "."]);
        }
        if self == Self::Commits {
            common::git_in(dir, &["commit", "-qm", "meanwhile"]);
        }
    }
}

#[cfg(feature = "test-pause")]
const DELETE: [&str; 6] = [
    "workweave",
    "delete",
    "--project",
    PROJECT,
    "feat",
    "--discard-unlanded",
];

/// `rwv args` in `at`, held once it has kept and marked what the checkout of APP
/// in `ww` holds and before that goes; let go once `meanwhile` ran.
#[cfg(feature = "test-pause")]
fn with_a_deed_while_it_removes(
    args: &[&str],
    (at, ww): (&Path, &Path),
    meanwhile: impl FnOnce(),
) -> std::process::Output {
    let mut rwv = common::rwv_std();
    rwv.args(args)
        .current_dir(at)
        .env("RWV_TEST_PAUSE_IN", ww.join(APP));
    let pause = ww.with_file_name("pause");
    let held = common::pause::Paused::spawn(rwv, "remove-marked", &pause)
        .unwrap_or_else(|e| panic!("never reached remove-marked: {e}"));
    meanwhile();
    held.release()
}

#[cfg(feature = "test-pause")]
#[test]
fn a_checkout_changed_while_a_removal_takes_another_stays_and_the_way_on_is_named() {
    let ways: [(&[&str], &str); 2] = [
        (&["land", "--retire"], "rwv land --continue"),
        (
            &DELETE,
            "rwv workweave delete feat --project p --discard-unlanded",
        ),
    ];
    for (verb, way_on) in ways {
        for deed in [
            Meanwhile::Edits,
            Meanwhile::AddsAFile,
            Meanwhile::Stages,
            Meanwhile::Commits,
        ] {
            let w = weave(&[APP, LIB]);
            let ww = create_workweave(&w.workspace, "feat");
            let lib = ww.join(LIB);
            commit_in(&lib, "work.txt");
            let is_landing = verb[0] == "land";
            let at = if is_landing { &ww } else { &w.workspace };

            let out = with_a_deed_while_it_removes(verb, (at, &ww), || deed.happens_in(&lib));

            let said = format!("{verb:?}, {deed:?}: {}", describe(&out));
            assert_eq!(out.status.code(), Some(1), "{said}");
            let typed = std::fs::read_to_string(lib.join(deed.file()));
            assert_eq!(typed.ok().as_deref(), Some("typed meanwhile\n"), "{said}");
            assert!(!ww.join(APP).exists(), "{said}");
            assert!(project_dir(&ww).join("rwv.toml").exists(), "{said}");
            let left = format!("{LIB} changed after it was judged");
            assert!(said.contains(&left), "{said}");
            assert!(said.contains(&format!("`{way_on}`")), "{said}");
            assert_eq!(said.contains("the landing is done"), is_landing, "{said}");
            if deed == Meanwhile::Commits {
                continue;
            }

            let again: Vec<&str> = way_on.split(' ').skip(1).collect();
            let out = run(&again, at);

            let said = describe(&out);
            assert_eq!(
                out.status.code(),
                Some(if is_landing { 3 } else { 1 }),
                "{said}"
            );
            assert!(said.contains(&format!("{LIB}: edits dirty")), "{said}");
            common::git_in(&lib, &["add", "."]);
            common::git_in(&lib, &["commit", "-qm", "meanwhile"]);
            let tip = common::git_in(&lib, &["rev-parse", "HEAD"]);

            let out = run(if is_landing { &DELETE[..5] } else { &again }, &w.workspace);

            assert!(!ww.exists(), "{}", describe(&out));
            let points_at = format!("--points-at={tip}");
            let names = ["for-each-ref", "--format=%(refname)", &points_at];
            let kept = common::git_in(w.workspace.join(LIB), &names);
            let by = match is_landing {
                true => "refs/heads/p--feat",
                false => "refs/rwv/backup/",
            };
            assert!(kept.contains(by), "{kept}: {}", describe(&out));
        }
    }
}

/// Consent to discard edits covers what was typed since only where the restore
/// point has it too.
#[cfg(feature = "test-pause")]
#[test]
fn what_is_typed_while_a_delete_discards_edits_is_in_the_restore_point_or_stays() {
    let discard: Vec<&str> = DELETE
        .into_iter()
        .chain(["--discard-uncommitted"])
        .collect();
    for deed in [Meanwhile::Edits, Meanwhile::AddsAFile] {
        let w = weave(&[APP, LIB]);
        let ww = create_workweave(&w.workspace, "feat");
        let lib = ww.join(LIB);
        commit_in(&lib, "work.txt");
        std::fs::write(lib.join("work.txt"), "typed before\n").unwrap();

        let at = (w.workspace.as_path(), ww.as_path());
        let out = with_a_deed_while_it_removes(&discard, at, || deed.happens_in(&lib));

        let said = format!("{deed:?}: {}", describe(&out));
        let home = w.workspace.join(LIB);
        let points = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup"];
        let in_a_point = common::git_in(&home, &points).lines().any(|point| {
            let show = ["show", &format!("{point}:{}", deed.file())];
            let held = common::git().args(show).current_dir(&home).output();
            held.unwrap().stdout == b"typed meanwhile\n"
        });
        let stays = std::fs::read_to_string(lib.join(deed.file()));
        let stays = stays.is_ok_and(|text| text == "typed meanwhile\n");
        assert!(in_a_point || stays, "{said}");
        assert_eq!(out.status.success(), !lib.exists(), "{said}");
    }
}

const OTHER: &str = "q";

/// A second project in the weave, presented there, listing the members of
/// [`PROJECT`], with a workweave `feat` of its own: that workweave.
fn beside_a_presented_project(w: &common::PushWorkspace) -> PathBuf {
    let ws = &w.workspace;
    let dir = ws.join("projects").join(OTHER);
    common::git_in(
        ws,
        &[
            "clone",
            "-q",
            &common::file_url(project_dir(ws)),
            &dir.to_string_lossy(),
        ],
    );
    common::git_in(&dir, &["config", "user.email", "test@test.com"]);
    common::git_in(&dir, &["config", "user.name", "Test"]);
    common::record_trunk(&dir);
    succeed(&["workweave", "create", "--project", OTHER, "feat"], ws);
    succeed(&["activate", OTHER], ws);
    let theirs = ws.parent().unwrap().join(".workweaves").join("q--feat");
    assert!(theirs.exists());
    theirs
}

/// The one command `out` prints that starts with `verb` and holds `holding`,
/// run in `dir` as printed.
fn run_printed(out: &std::process::Output, verb: &str, holding: &str, dir: &Path) {
    let said = describe(out);
    let printed: std::collections::BTreeSet<&str> = said
        .split(['`', '\n'])
        .map(str::trim)
        .filter(|line| line.starts_with(verb) && line.contains(holding))
        .collect();
    assert_eq!(printed.len(), 1, "{printed:?}\n{said}");
    run_line(printed.first().unwrap(), dir);
}

/// A refused delete of a project the weave does not present prints lines that
/// delete that project's workweave, never the presented one's of that name.
#[test]
fn a_refused_deletes_printed_line_names_its_project() {
    for (put_there, flag) in [
        ("keep.txt", "--discard-unrecognized"),
        ("github/o/lib/typed.txt", "--discard-uncommitted"),
    ] {
        let w = weave(&[LIB]);
        let ww = create_workweave(&w.workspace, "feat");
        let theirs = beside_a_presented_project(&w);
        std::fs::write(common::under(&ww, put_there), "typed\n").unwrap();
        let delete = ["workweave", "delete", "feat", "--project", PROJECT];

        let out = run(&delete, &w.workspace);

        assert!(!out.status.success(), "{}", describe(&out));
        run_printed(&out, "rwv workweave delete", flag, &w.workspace);
        assert!(theirs.join("projects").join(OTHER).exists(), "{flag}");
        assert!(!ww.exists(), "{flag}");
    }
}

#[cfg(feature = "test-pause")]
#[test]
fn a_stopped_deletes_printed_line_names_its_project() {
    let w = weave(&[APP, LIB]);
    let ww = create_workweave(&w.workspace, "feat");
    let theirs = beside_a_presented_project(&w);

    let out = with_a_deed_while_it_removes(&DELETE, (&w.workspace, &ww), || {
        commit_in(&ww.join(LIB), "work.txt");
    });

    assert_eq!(out.status.code(), Some(1), "{}", describe(&out));
    run_printed(&out, "rwv workweave delete", "feat", &w.workspace);
    assert!(theirs.join("projects").join(OTHER).exists());
    assert!(!ww.exists());
}

/// The line that deletes the clone a removed member leaves names the project
/// it was removed from: the presented project's entry stands.
#[test]
fn the_line_that_deletes_a_removed_members_clone_names_its_project() {
    let w = weave(&[LIB]);
    beside_a_presented_project(&w);

    let out = succeed(
        &["member", "remove", LIB, "--project", PROJECT],
        &w.workspace,
    );

    run_printed(
        &out,
        "rwv member remove",
        "--delete --project p",
        &w.workspace,
    );
    let theirs = w.workspace.join("projects").join(OTHER).join("rwv.toml");
    let listed = std::fs::read_to_string(theirs).unwrap();
    assert!(listed.contains(LIB), "{listed}");
}

#[test]
fn the_lines_a_published_branch_is_given_up_by_name_their_project() {
    let w = weave(&[LIB]);
    a_published_feature_retired(&w, "linear", true);
    beside_a_presented_project(&w);

    let out = run(
        &["branch", "delete", TOPIC, "--project", PROJECT],
        &w.workspace,
    );

    let said = describe(&out);
    let printed: Vec<&str> = said
        .lines()
        .filter_map(|line| line.strip_prefix("    rwv "))
        .collect();
    assert!(!printed.is_empty(), "{said}");
    for line in printed {
        assert!(line.contains("--project p"), "{line}\n{said}");
    }
}

/// Typed in another weave with `-C`, a refused delete prints a line that,
/// run as printed where it was typed, deletes the workweave it was typed for
/// and not the one of that name in the weave stood in.
#[test]
fn a_line_that_deletes_names_the_weave_it_was_typed_for() {
    for (put_there, flag) in [
        ("keep.txt", "--discard-unrecognized"),
        ("github/o/lib/typed.txt", "--discard-uncommitted"),
    ] {
        let (meant, stood_in) = (weave(&[LIB]), weave(&[LIB]));
        let ww = create_workweave(&meant.workspace, "feat");
        let theirs = create_workweave(&stood_in.workspace, "feat");
        std::fs::write(common::under(&ww, put_there), "typed\n").unwrap();
        let root = meant.workspace.to_string_lossy().into_owned();

        let out = run(
            &["-C", &root, "workweave", "delete", "feat"],
            &stood_in.workspace,
        );

        assert!(!out.status.success(), "{}", describe(&out));
        run_printed(&out, "rwv ", flag, &stood_in.workspace);
        assert!(!ww.exists(), "{flag}");
        assert!(project_dir(&theirs).exists(), "{flag}");
    }
}
