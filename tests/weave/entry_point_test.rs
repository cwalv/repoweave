//! A project's named entry points: `rwv entry-point set` and `remove` write
//! `[run.<name>]` and commit it, and `rwv run <name>` runs the command, in the
//! project's directory, with the plugin envelope, its exit status rwv's own.

use crate::common;
use repoweave::refusal::RefusalKind;
use std::path::Path;
use std::process::Output;

const MEMBER: &str = "github/acme/lib";

fn rwv(dir: &Path, args: &[&str]) -> Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn set(dir: &Path, name: &str, command: &[&str]) -> Output {
    let mut args = vec!["entry-point", "set", name, "--"];
    args.extend(command);
    rwv(dir, &args)
}

#[test]
fn set_declares_the_entry_point_and_commits_it_and_remove_takes_it_out() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let project = ws.workspace.join("projects/app");

    let out = set(&ws.workspace, "install", &["git", "--version"]);

    assert!(out.status.success(), "{}", said(&out));
    let committed = common::git_in(&project, &["show", "HEAD:rwv.toml"]);
    assert!(
        committed.contains("[run.install]")
            && committed.contains(r#"command = ["git", "--version"]"#),
        "{committed}"
    );
    assert_eq!(common::git_in(&project, &["status", "--porcelain"]), "");
    let again = set(&ws.workspace, "install", &["git", "--version"]);
    assert!(
        said(&again).contains("nothing to change"),
        "{}",
        said(&again)
    );

    let out = rwv(&ws.workspace, &["entry-point", "remove", "install"]);

    assert!(out.status.success(), "{}", said(&out));
    assert!(!common::git_in(&project, &["show", "HEAD:rwv.toml"]).contains("[run.install]"));
}

#[test]
fn a_name_that_is_not_lowercase_words_is_refused() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);

    for name in ["Install", "two--dashes", "9lead", "trail-", "a_b"] {
        let out = set(&ws.workspace, name, &["git", "--version"]);
        common::cli::refused(&out, RefusalKind::EntryPointName);
    }
}

#[test]
fn an_undeclared_name_is_refused_naming_the_declared_ones() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    assert!(set(&ws.workspace, "install", &["git", "--version"])
        .status
        .success());

    let out = rwv(&ws.workspace, &["run", "deploy"]);

    let message = common::cli::refused(&out, RefusalKind::UndeclaredEntryPoint);
    assert!(message.contains("it declares install"), "{message}");
}

#[test]
fn run_with_no_name_lists_each_entry_point_and_its_command() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    assert!(set(&ws.workspace, "install", &["git", "--version"])
        .status
        .success());
    assert!(set(&ws.workspace, "check", &["git", "status"])
        .status
        .success());

    let out = rwv(&ws.workspace, &["run"]);

    assert!(out.status.success(), "{}", said(&out));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "check: git status\ninstall: git --version\n"
    );
}

/// The command runs in the project's directory with the arguments after
/// `--` appended, sees the plugin envelope, and its exit status is rwv's.
#[cfg(unix)]
#[test]
fn run_runs_the_command_in_the_project_directory_and_exits_with_its_status() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let script = "printf '%s|%s|%s|%s\\n' \"$(basename \"$PWD\")\" \"$RWV_PROJECT\" \"$(basename \"$RWV_WORKSPACE\")\" \"$1\"; exit 7";
    assert!(
        set(&ws.workspace, "report", &["sh", "-c", script, "report"])
            .status
            .success()
    );

    let out = rwv(
        &ws.workspace.join(MEMBER),
        &["run", "report", "--", "extra"],
    );

    assert_eq!(out.status.code(), Some(7), "{}", said(&out));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "app|app|ws|extra\n");
}

/// A hand-written table with a name rwv would not write, or no program,
/// does not parse.
#[test]
fn a_run_table_with_a_bad_name_or_no_program_does_not_parse() {
    for text in [
        "[repositories]\n[run.Bad]\ncommand = [\"git\"]\n",
        "[repositories]\n[run.install]\ncommand = []\n",
        "[repositories]\n[run.install]\ncommand = [\"git\"]\nshell = true\n",
    ] {
        assert!(
            repoweave::manifest::Manifest::from_toml_str(text).is_err(),
            "{text}"
        );
    }
}
