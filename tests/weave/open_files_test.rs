//! A command that writes over many members goes through from a shell that lets a process
//! open few files at once, as a shell does at first.

use crate::common;
use common::{cli::describe, git_in};
use std::path::Path;
use std::process::{Command, Output};

const PROJECT: &str = "p";

/// A weave with so many members that what stands for all of them passes [`FEW`].
fn weave() -> common::PushWorkspace {
    let paths: Vec<String> = (10..30).map(|n| format!("github/o/m{n}")).collect();
    let members: Vec<(&str, &str)> = paths.iter().map(|path| (path.as_str(), "owned")).collect();
    common::build_workspace(PROJECT, &members)
}

const FEW: u32 = 60;

/// `rwv` as a shell starts it that has set `limit`, by the option that `sets` it.
fn under(at: &Path, (sets, limit): (&str, u32), args: &[&str]) -> Output {
    let mut shell: Command = common::cleared_env::command("sh");
    let runs = format!("ulimit {sets} {limit} && exec \"$0\" \"$@\"");
    shell
        .args(["-c", &runs, env!("CARGO_BIN_EXE_rwv")])
        .args(args);
    shell.current_dir(at).output().unwrap()
}

#[test]
fn a_command_over_many_members_opens_as_many_files_as_it_needs() {
    let of = weave();
    let (at, beside) = (&of.workspace, of.workspace.with_file_name("beside"));
    let beside = beside.to_str().unwrap();
    for args in [
        &["branch", "create", "other"][..],
        &["switch", "other"],
        &["switch", "main"],
        &["update"],
        &["lock", "--commit"],
        &["branch", "delete", "other"],
        &["workweave", "create", "w", "--basedir", beside],
        &["workweave", "delete", "w"],
    ] {
        let out = under(at, ("-S -n", FEW), args);
        assert!(out.status.success(), "{args:?}: {}", describe(&out));
    }
}

/// The hard limit is the system's word, and nothing here goes past it.
#[test]
fn where_no_more_may_be_open_that_is_said_with_what_helps_and_nothing_is_written() {
    let of = weave();
    let project = of.workspace.join("projects").join(PROJECT);
    let refs = || git_in(&project, &["for-each-ref"]);
    let before = refs();

    let out = under(&of.workspace, ("-n", FEW), &["branch", "create", "other"]);

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    let helps = format!("No more than {FEW} files may be open at once here");
    assert!(
        said.contains(&helps) && said.contains("`ulimit -H -n`"),
        "{said}"
    );
    assert_eq!(refs(), before, "{said}");
}
