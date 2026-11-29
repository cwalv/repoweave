//! `rwv member split-branch`: on a declared branch, a member commit that
//! landed on a branch another configuration declares moves to a member branch
//! of the configuration's own, and the shared branch goes back.

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;

const MEMBER: &str = "github/acme/lib";
const SPLIT: &str = "rwv member split-branch github/acme/lib";

struct Weave {
    _ws: common::PushWorkspace,
    primary: PathBuf,
    member: PathBuf,
}

fn weave() -> Weave {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let primary = ws.workspace.clone();
    let member = primary.join(MEMBER);
    Weave {
        _ws: ws,
        primary,
        member,
    }
}

fn run(dir: &Path, args: &[&str]) -> Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let out = run(dir, args);
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "rwv {args:?}:\n{said}");
    said
}

fn commit_in(dir: &Path, message: &str) -> String {
    std::fs::write(dir.join("env.txt"), message).unwrap();
    common::git_in(dir, &["add", "env.txt"]);
    common::git_in(dir, &["commit", "-q", "-m", message]);
    common::git_in(dir, &["rev-parse", "HEAD"])
        .trim()
        .to_owned()
}

fn on_environment(weave: &Weave) -> (String, String) {
    let main_before = common::git_in(&weave.member, &["rev-parse", "main"])
        .trim()
        .to_owned();
    ok(&weave.primary, &["branch", "create", "env-x"]);
    ok(&weave.primary, &["branch", "set-mode", "env-x", "declared"]);
    let carried = commit_in(&weave.member, "env: a change for this machine class");
    (main_before, carried)
}

fn tip(dir: &Path, branch: &str) -> String {
    common::git_in(dir, &["rev-parse", branch])
        .trim()
        .to_owned()
}

fn status(weave: &Weave) -> String {
    let out = run(&weave.primary, &["status"]);
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn split_moves_the_change_onto_a_branch_of_the_configurations_own() {
    let weave = weave();
    let (main_before, carried) = on_environment(&weave);
    let project = weave.primary.join("projects/app");
    let commits_before = common::git_in(&project, &["rev-list", "--count", "HEAD"]);

    let said = ok(&weave.primary, &["member", "split-branch", MEMBER]);
    assert!(said.contains("1 commit now on env-x"), "{said}");

    assert_eq!(tip(&weave.member, "env-x"), carried);
    assert_eq!(tip(&weave.member, "main"), main_before, "main goes back");
    assert_eq!(
        common::git_in(&weave.member, &["symbolic-ref", "--short", "HEAD"]).trim(),
        "env-x"
    );
    let manifest: toml::Table = common::git_in(&project, &["show", "HEAD:rwv.toml"])
        .parse()
        .unwrap();
    assert_eq!(
        manifest["repositories"][MEMBER]["branch"].as_str(),
        Some("env-x")
    );
    assert!(common::git_in(&project, &["show", "HEAD:rwv.lock"]).contains(&carried));
    let commits_after = common::git_in(&project, &["rev-list", "--count", "HEAD"]);
    assert_eq!(
        commits_after.trim().parse::<u32>().unwrap(),
        commits_before.trim().parse::<u32>().unwrap() + 1,
        "one commit carries the entry and the pin"
    );
    assert!(
        !common::git_in(&weave.member, &["for-each-ref", "refs/rwv/backup"]).contains("main"),
        "the shared branch's old tip is reachable from env-x, so no restore point outlives the move"
    );
    assert!(
        !status(&weave).contains("pin unpinned"),
        "{}",
        status(&weave)
    );

    ok(&weave.primary, &["switch", "main"]);
    assert_eq!(
        common::git_in(&weave.member, &["rev-parse", "HEAD"]).trim(),
        main_before,
        "the default configuration does not carry the change"
    );
    let on_main = status(&weave);
    assert!(!on_main.contains("[ahead]"), "{on_main}");
}

#[test]
fn status_offers_the_split_and_plain_lock_names_it() {
    let weave = weave();
    on_environment(&weave);

    let said = status(&weave);
    assert!(said.contains("pin unpinned"), "{said}");
    assert!(said.contains(SPLIT), "{said}");

    let locked = ok(&weave.primary, &["lock"]);
    assert!(
        locked.contains("only env-x holds sit on 'main'") && locked.contains(SPLIT),
        "{locked}"
    );
}

#[test]
fn a_commit_on_the_configuration_that_owns_its_branch_offers_no_split() {
    let weave = weave();
    commit_in(&weave.member, "main: a change of main's own");

    let said = status(&weave);
    assert!(said.contains("pin unpinned"), "{said}");
    assert!(!said.contains(SPLIT), "{said}");

    let out = run(&weave.primary, &["member", "split-branch", MEMBER]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&format!("{MEMBER}: carries no commits only 'main' holds")),
        "{stderr}"
    );
    assert!(
        stderr.ends_with("rwv explain branch-not-splittable\n"),
        "{stderr}"
    );
}

#[test]
fn a_branch_of_the_new_name_holding_other_commits_refuses_and_changes_nothing() {
    let weave = weave();
    let (_, carried) = on_environment(&weave);
    common::git_in(&weave.member, &["checkout", "-q", "env-x"]);
    std::fs::write(weave.member.join("other.txt"), "other").unwrap();
    common::git_in(&weave.member, &["add", "other.txt"]);
    common::git_in(
        &weave.member,
        &["commit", "-q", "-m", "env-x: something the checkout lacks"],
    );
    let elsewhere = tip(&weave.member, "HEAD");
    common::git_in(&weave.member, &["checkout", "-q", "main"]);

    let out = run(&weave.primary, &["member", "split-branch", MEMBER]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("holding commits the checkout does not")
            && stderr.contains(&format!(
                "rwv member set-branch {MEMBER} <branch> --new --at <rev>"
            )),
        "{stderr}"
    );
    assert_eq!(tip(&weave.member, "env-x"), elsewhere);
    assert_eq!(tip(&weave.member, "main"), carried);
}

#[test]
fn split_names_its_members_and_lock_has_no_split_of_its_own() {
    let weave = weave();
    on_environment(&weave);
    assert_eq!(
        run(&weave.primary, &["member", "split-branch"])
            .status
            .code(),
        Some(2),
        "the members are named, never guessed"
    );
    assert_eq!(
        run(&weave.primary, &["lock", "--mint"]).status.code(),
        Some(2)
    );
    let out = run(
        &weave.primary,
        &["member", "split-branch", "github/acme/nope"],
    );
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.ends_with("rwv explain repo-not-in-manifest\n"),
        "{stderr}"
    );
}

#[test]
fn a_shared_branch_published_with_the_change_refuses_and_names_a_branch_without_moving_it() {
    let weave = weave();
    let (_, carried) = on_environment(&weave);
    common::git_in(&weave.member, &["push", "-q", "origin", "main"]);

    let said = status(&weave);
    assert!(!said.contains(SPLIT), "{said}");
    let out = run(&weave.primary, &["member", "split-branch", MEMBER]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("would rewrite what is published")
            && stderr.contains(&format!(
                "rwv member set-branch {MEMBER} <branch> --new --at <rev>"
            )),
        "{stderr}"
    );
    assert_eq!(tip(&weave.member, "main"), carried, "main is not moved");
    assert_eq!(tip(&weave.member, "origin/main"), carried);
}

fn run_printed_set_branch(weave: &Weave, refusal: &str, branch: &str, rev: &str) {
    let args = common::cli::printed_rwv_command(
        refusal,
        "member set-branch",
        &[("<branch>", branch), ("<rev>", rev)],
    );
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    ok(&weave.primary, &args);
}

#[test]
fn the_printed_set_branch_gives_a_refused_split_a_branch_of_its_own_and_the_lock_then_commits() {
    let weave = weave();
    let (_, carried) = on_environment(&weave);
    common::git_in(&weave.member, &["checkout", "-q", "env-x"]);
    std::fs::write(weave.member.join("other.txt"), "other").unwrap();
    common::git_in(&weave.member, &["add", "other.txt"]);
    common::git_in(
        &weave.member,
        &["commit", "-q", "-m", "env-x: something the checkout lacks"],
    );
    common::git_in(&weave.member, &["checkout", "-q", "main"]);
    let out = run(&weave.primary, &["member", "split-branch", MEMBER]);
    assert_eq!(out.status.code(), Some(1));

    run_printed_set_branch(
        &weave,
        &String::from_utf8_lossy(&out.stderr),
        "env-mine",
        &carried,
    );

    assert_eq!(tip(&weave.member, "env-mine"), carried);
    ok(&weave.primary, &["lock", "--commit"]);
}

#[test]
fn the_printed_set_branch_clears_a_published_shared_branch_refusal() {
    let weave = weave();
    let (_, carried) = on_environment(&weave);
    common::git_in(&weave.member, &["push", "-q", "origin", "main"]);
    let out = run(&weave.primary, &["member", "split-branch", MEMBER]);
    assert_eq!(out.status.code(), Some(1));

    run_printed_set_branch(
        &weave,
        &String::from_utf8_lossy(&out.stderr),
        "env-mine",
        &carried,
    );

    assert_eq!(tip(&weave.member, "env-mine"), carried);
    assert_eq!(tip(&weave.member, "main"), carried, "main is left as it is");
    ok(&weave.primary, &["lock", "--commit"]);
}

#[test]
fn the_printed_lock_commit_records_what_a_member_with_nothing_to_split_carries() {
    let weave = weave();
    commit_in(&weave.member, "main: a change of main's own");
    let out = run(&weave.primary, &["member", "split-branch", MEMBER]);
    assert_eq!(out.status.code(), Some(1));
    let printed = common::cli::printed_rwv_command(
        &String::from_utf8_lossy(&out.stderr),
        "lock --commit",
        &[],
    );
    let printed: Vec<&str> = printed.iter().map(String::as_str).collect();
    assert!(status(&weave).contains("pin unpinned"));

    ok(&weave.primary, &printed);

    let said = status(&weave);
    assert!(!said.contains("pin unpinned"), "{said}");
    ok(&weave.primary, &["lock"]);
}
