//! A remedy `rwv doctor --all` prints for a workweave's finding, run as printed
//! from the primary, acts on that workweave and leaves the primary as it was.
//!
//! Each case gives the primary the same finding as the seat, so a line that
//! lost its address would repair the primary instead, or as well.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::common;

const PROJECT: &str = "p";
const OWNED: &str = "github/o/owned";
const REFERENCE: &str = "github/o/reference";

fn weave() -> (common::PushWorkspace, PathBuf) {
    let w = common::build_workspace(PROJECT, &[(OWNED, "owned"), (REFERENCE, "reference")]);
    common::rwv()
        .args(["workweave", "create", "--project", PROJECT, "feat"])
        .current_dir(&w.workspace)
        .assert()
        .success();
    let seat = w
        .workspace
        .parent()
        .unwrap()
        .join(".workweaves")
        .join(format!("{PROJECT}--feat"));
    (w, seat)
}

/// The text report of `rwv doctor --all` typed in `at`.
fn doctor_all(at: &Path) -> String {
    let out = common::rwv()
        .args(["doctor", "--all"])
        .current_dir(at)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The backticked `rwv` command on the report line holding `token` and
/// `needle`, whose arguments end with `verb`.
fn printed_command(report: &str, token: &str, needle: &str, verb: &str) -> Vec<String> {
    let line = report
        .lines()
        .find(|line| line.contains(token) && line.contains(needle))
        .unwrap_or_else(|| panic!("no `{token}` line naming {needle}:\n{report}"));
    let command = line
        .split('`')
        .skip(1)
        .step_by(2)
        .find(|command| command.starts_with("rwv ") && command.ends_with(verb))
        .unwrap_or_else(|| panic!("no `rwv … {verb}` on: {line}"));
    command
        .split_whitespace()
        .skip(1)
        .map(|word| word.trim_matches('\'').to_owned())
        .collect()
}

fn run_from(primary: &Path, args: &[String]) -> std::process::Output {
    common::rwv()
        .args(args)
        .current_dir(primary)
        .output()
        .unwrap()
}

fn branch(repo: &Path) -> String {
    common::git_in(repo, &["branch", "--show-current"])
        .trim()
        .to_owned()
}

fn head(repo: &Path) -> String {
    common::git_in(repo, &["rev-parse", "HEAD"])
        .trim()
        .to_owned()
}

fn lock(workspace: &Path) -> String {
    std::fs::read_to_string(workspace.join("projects").join(PROJECT).join("rwv.lock")).unwrap()
}

fn first_tracked(repo: &Path) -> PathBuf {
    let listed = common::git_in(repo, &["ls-files"]);
    repo.join(listed.lines().next().expect("the member tracks a file"))
}

fn writable(file: &Path) -> bool {
    std::fs::metadata(file).unwrap().permissions().mode() & 0o200 != 0
}

fn make_writable(file: &Path) {
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).unwrap();
}

#[test]
fn the_update_printed_for_a_seats_checkout_on_a_branch_moves_the_seats_checkout() {
    let (w, seat) = weave();
    let primary = &w.workspace;
    common::git_in(seat.join(OWNED), &["switch", "-c", "seat-wip"]);
    common::git_in(primary.join(OWNED), &["switch", "-c", "primary-wip"]);
    let primary_head = head(&primary.join(OWNED));
    let primary_lock = lock(primary);

    let report = doctor_all(primary);
    let update = printed_command(
        &report,
        "alignment/on-branch]",
        &seat.join(OWNED).display().to_string(),
        "update",
    );
    let out = run_from(primary, &update);

    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_ne!(
        branch(&seat.join(OWNED)),
        "seat-wip",
        "the line printed for the seat's checkout left it on `seat-wip`: {update:?}"
    );
    assert_eq!(
        (branch(&primary.join(OWNED)), head(&primary.join(OWNED))),
        ("primary-wip".to_owned(), primary_head),
        "the line printed for the seat's checkout moved the primary's: {update:?}"
    );
    assert_eq!(lock(primary), primary_lock, "the primary's lock changed");
}

#[test]
fn the_fix_printed_for_a_seats_writable_reference_settles_the_seats_files_only() {
    let (w, seat) = weave();
    let primary = &w.workspace;
    let seat_file = first_tracked(&seat.join(REFERENCE));
    let primary_file = first_tracked(&primary.join(REFERENCE));
    make_writable(&seat_file);
    make_writable(&primary_file);
    let primary_lock = lock(primary);

    let report = doctor_all(primary);
    let fix = printed_command(
        &report,
        "member-permissions/writable-reference]",
        &format!("{PROJECT}--feat"),
        "doctor --fix",
    );
    let out = run_from(primary, &fix);

    assert!(
        out.status.code().is_some_and(|code| code <= 1),
        "{}",
        common::cli::describe(&out)
    );
    assert!(
        !writable(&seat_file),
        "the line printed for the seat's reference member left {} writable: {fix:?}",
        seat_file.display()
    );
    assert!(
        writable(&primary_file),
        "the line printed for the seat's reference member settled the primary's {}: {fix:?}",
        primary_file.display()
    );
    assert_eq!(lock(primary), primary_lock, "the primary's lock changed");
}
