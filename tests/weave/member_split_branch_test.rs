//! `rwv member split-branch`: on a declared branch, a member commit that
//! landed on a branch another configuration declares moves to a member branch
//! of the configuration's own, and the shared branch goes back: all of it, for every
//! member named, or nothing.

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;

const MEMBER: &str = "github/acme/lib";
const OTHER: &str = "github/acme/other";
const SPLIT: &str = "rwv member split-branch github/acme/lib";

struct Weave {
    _ws: common::PushWorkspace,
    primary: PathBuf,
    member: PathBuf,
}

fn weave() -> Weave {
    weave_of(&[MEMBER])
}

fn weave_of(members: &[&str]) -> Weave {
    let members: Vec<_> = members.iter().map(|member| (*member, "owned")).collect();
    let ws = common::build_workspace("app", &members);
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

/// `env-x` checked out, and a commit of its own on `main` in each of two members.
fn two_on_environment() -> Weave {
    let weave = weave_of(&[MEMBER, OTHER]);
    on_environment(&weave);
    commit_in(&weave.primary.join(OTHER), "env: of the other");
    weave
}

/// All that a split writes: the refs, what each checkout is on, and the files.
fn stands(weave: &Weave) -> Vec<String> {
    let project = weave.primary.join("projects/app");
    let mut stands = Vec::new();
    for dir in [&project, &weave.member, &weave.primary.join(OTHER)] {
        if dir.exists() {
            for args in [
                &["for-each-ref", "--format=%(refname) %(objectname)"][..],
                &["symbolic-ref", "HEAD"],
                &["status", "--porcelain"],
            ] {
                stands.push(common::git_in(dir, args));
            }
        }
    }
    let files = ["rwv.toml", "rwv.lock"].map(|file| project.join(file));
    stands.extend(files.map(|file| std::fs::read_to_string(file).unwrap()));
    stands
}

#[track_caller]
fn refused(weave: &Weave, args: &[&str]) -> String {
    let out = run(&weave.primary, args);
    let said = common::cli::describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    said
}

fn on(dir: &Path) -> String {
    common::git_in(dir, &["branch", "--show-current"])
}

#[test]
fn a_split_the_commit_hook_says_no_to_changes_nothing_and_goes_whole_once_it_says_yes() {
    let weave = two_on_environment();
    let other = weave.primary.join(OTHER);
    let project = weave.primary.join("projects/app");
    let hook = project.join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    common::write_executable(&hook, "#!/bin/sh\necho not today >&2\nexit 1\n");
    let split = ["member", "split-branch", MEMBER, OTHER];
    let before = stands(&weave);
    let old = tip(&project, "HEAD");

    let said = refused(&weave, &split);

    assert!(said.contains("not today"), "{said}");
    assert_eq!(stands(&weave), before, "{said}");
    std::fs::remove_file(hook).unwrap();

    let said = ok(&weave.primary, &split);

    assert_eq!([on(&weave.member), on(&other)], ["env-x"; 2], "{said}");
    assert_eq!(tip(&project, "HEAD^"), old, "one commit for both: {said}");
    let message = common::git_in(&project, &["log", "-1", "--format=%B"]);
    for member in [MEMBER, OTHER] {
        let dir = weave.primary.join(member);
        assert_eq!(tip(&dir, "main"), tip(&dir, "env-x^"), "{said}");
        let branch = format!("{member}: branch main -> env-x");
        let repin = format!("Rwv-Repin: \"{member}\"");
        assert!(message.contains(&branch), "{message}");
        assert!(message.contains(&repin), "{message}");
    }
}

#[test]
fn an_edit_refuses_the_split_and_leaves_no_branch_behind() {
    let weave = two_on_environment();
    std::fs::write(weave.primary.join(OTHER).join("env.txt"), "an edit\n").unwrap();
    let before = stands(&weave);

    let said = refused(&weave, &["member", "split-branch", MEMBER, OTHER]);

    assert!(said.contains("env.txt"), "{said}");
    assert_eq!(stands(&weave), before, "{said}");
}

#[test]
fn a_branch_of_the_new_name_is_made_or_comes_along_where_the_checkout_has_it() {
    for starts_at in [None, Some("main~1"), Some("main")] {
        let weave = weave();
        let (main_before, carried) = on_environment(&weave);
        common::git_in(&weave.member, &["branch", "-D", "env-x"]);
        if let Some(at) = starts_at {
            common::git_in(&weave.member, &["branch", "env-x", at]);
        }

        let said = ok(&weave.primary, &["member", "split-branch", MEMBER]);

        assert_eq!(on(&weave.member), "env-x", "{starts_at:?}: {said}");
        assert_eq!(
            tip(&weave.member, "env-x"),
            carried,
            "{starts_at:?}: {said}"
        );
        assert_eq!(
            tip(&weave.member, "main"),
            main_before,
            "{starts_at:?}: {said}"
        );
    }
}

#[test]
fn a_branch_of_the_new_name_that_only_the_remote_has_is_made_to_take_in_from_there() {
    let weave = weave();
    let (main_before, carried) = on_environment(&weave);
    let member = &weave.member;
    common::git_in(member, &["branch", "-D", "env-x"]);
    common::git_in(member, &["push", "-q", "origin", "main~1:refs/heads/env-x"]);
    common::git_in(member, &["fetch", "-q", "origin"]);

    let said = ok(&weave.primary, &["member", "split-branch", MEMBER]);

    assert_eq!(tip(member, "env-x"), carried, "{said}");
    assert_eq!(tip(member, "main"), main_before, "{said}");
    let upstream = ["rev-parse", "--abbrev-ref", "env-x@{upstream}"];
    assert_eq!(common::git_in(member, &upstream), "origin/env-x", "{said}");
}

#[test]
fn a_branch_of_the_new_name_that_takes_in_from_another_refuses_and_changes_nothing() {
    let weave = weave();
    let (_, carried) = on_environment(&weave);
    let member = &weave.member;
    common::git_in(member, &["push", "-q", "origin", "main~1:refs/heads/else"]);
    common::git_in(member, &["fetch", "-q", "origin"]);
    common::git_in(member, &["branch", "-q", "-u", "origin/else", "env-x"]);
    let before = stands(&weave);

    let said = refused(&weave, &["member", "split-branch", MEMBER]);

    assert!(said.contains("env-x takes in from origin/else"), "{said}");
    assert_eq!(stands(&weave), before, "{said}");
    common::git_in(member, &["branch", "--unset-upstream", "env-x"]);
    ok(&weave.primary, &["member", "split-branch", MEMBER]);
    assert_eq!(tip(member, "env-x"), carried);
}

#[cfg(unix)]
#[test]
fn a_split_killed_midway_is_whole_or_not_there_with_the_next_command() {
    use std::os::unix::process::ExitStatusExt;
    for killed_in in ["projects/app", MEMBER, OTHER] {
        let weave = two_on_environment();
        let gits_parent = "\"$(ps -o ppid= -p $PPID | tr -d ' ')\"";
        let kills = common::ends_its_own::ends_its_own(gits_parent, "rwv");
        let hooks = weave.primary.join(killed_in).join(".git").join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let does = format!(
            "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\ngrep -q refs/heads/ || exit 0\n\
             rm -f \"$0\"\n{kills}\n"
        );
        common::write_executable(&hooks.join("reference-transaction"), does);
        let tips = [MEMBER, OTHER].map(|member| tip(&weave.primary.join(member), "main"));

        let out = run(&weave.primary, &["member", "split-branch", MEMBER, OTHER]);
        assert_eq!(out.status.signal(), Some(9), "{killed_in}");

        let said = ok(&weave.primary, &["lock"]);
        assert!(said.contains("was cut short and"), "{killed_in}: {said}");
        assert!(said.contains("rwv member split-branch"), "{said}");
        let is_split = on(&weave.member) == "env-x";
        for (member, carried) in [MEMBER, OTHER].into_iter().zip(tips) {
            let dir = weave.primary.join(member);
            let (branch, main) = match is_split {
                true => ("env-x", format!("{carried}^")),
                false => ("main", carried.clone()),
            };
            assert_eq!(on(&dir), branch, "{killed_in}: {said}");
            assert_eq!(tip(&dir, "HEAD"), carried, "{killed_in}: {said}");
            assert_eq!(tip(&dir, "main"), tip(&dir, &main), "{killed_in}: {said}");
        }
        let project = weave.primary.join("projects/app");
        let committed = common::git_in(&project, &["show", "HEAD:rwv.toml"]);
        let declared = committed.matches("\"env-x\"").count();
        assert_eq!(declared, 2 * usize::from(is_split), "{killed_in}: {said}");
    }
}

#[test]
fn a_commit_made_on_the_shared_branch_while_a_split_is_planned_stays_on_a_branch() {
    let weave = weave();
    on_environment(&weave);
    let mut rwv = common::rwv_std();
    rwv.args(["member", "split-branch", MEMBER])
        .current_dir(&weave.primary);
    let pause = weave.primary.with_file_name("pause");
    let held = common::pause::Paused::spawn(rwv, "split-judged", &pause)
        .unwrap_or_else(|why| panic!("{why}"));
    let theirs = commit_in(&weave.member, "made meanwhile");

    let said = common::cli::describe(&held.release());

    let leads = ["branch", "--contains", &theirs, "--format=%(refname:short)"];
    let leads = common::git_in(&weave.member, &leads);
    assert!(!leads.is_empty(), "{said}");
    assert_eq!(tip(&weave.member, "HEAD"), theirs, "{said}");
}

#[test]
fn a_workweave_without_a_checkout_of_the_member_leaves_the_primarys_branches_alone() {
    let weave = weave();
    on_environment(&weave);
    ok(&weave.primary, &["switch", "main"]);
    ok(
        &weave.primary,
        &["workweave", "create", "w", "--branch", "env-x"],
    );
    let seat = weave.primary.with_file_name(".workweaves").join("app--w");
    std::fs::remove_dir_all(seat.join(MEMBER)).unwrap();
    let before = stands(&weave);

    let out = run(&seat, &["member", "split-branch", MEMBER]);

    let said = common::cli::describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("has no checkout in this workspace"), "{said}");
    assert_eq!(stands(&weave), before, "{said}");
}
