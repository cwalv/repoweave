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

const ORPHAN: &str = "github/o/orphan";

/// A clone of the owned member's remote at [`ORPHAN`] in the seat, which no
/// project lists.
fn orphan_in(w: &common::PushWorkspace, seat: &Path) -> PathBuf {
    let (_, bare) = w
        .manifest_bares
        .iter()
        .find(|(path, _)| path == OWNED)
        .unwrap();
    let orphan = seat.join(ORPHAN);
    common::git_in(
        seat,
        &[
            "clone",
            "--quiet",
            bare.to_str().unwrap(),
            orphan.to_str().unwrap(),
        ],
    );
    orphan
}

fn manifest(workspace: &Path) -> String {
    std::fs::read_to_string(workspace.join("projects").join(PROJECT).join("rwv.toml")).unwrap()
}

#[test]
fn the_remove_printed_for_an_orphaned_clone_in_a_seat_removes_it_as_printed() {
    let (w, seat) = weave();
    let primary = &w.workspace;
    let orphan = orphan_in(&w, &seat);
    let (primary_manifest, primary_lock) = (manifest(primary), lock(primary));

    let report = doctor_all(primary);
    let remove = printed_command(&report, "orphaned-clone]", ORPHAN, " --delete");
    let out = run_from(primary, &remove);

    assert!(
        out.status.success(),
        "{remove:?}: {}",
        common::cli::describe(&out)
    );
    assert!(
        !orphan.exists(),
        "the printed line left {}",
        orphan.display()
    );
    assert_eq!(
        (manifest(primary), lock(primary)),
        (primary_manifest, primary_lock),
        "the line printed for the seat's orphan changed the primary's project"
    );
}

#[test]
fn an_orphaned_clone_holding_what_no_remote_has_is_kept_until_the_printed_discard() {
    let (w, seat) = weave();
    let primary = &w.workspace;
    let orphan = orphan_in(&w, &seat);
    common::git_in(&orphan, &["commit", "--allow-empty", "-m", "only here"]);

    let report = doctor_all(primary);
    let remove = printed_command(&report, "orphaned-clone]", ORPHAN, " --delete");
    let refused = run_from(primary, &remove);
    assert!(
        !refused.status.success(),
        "{}",
        common::cli::describe(&refused)
    );
    assert!(
        orphan.exists(),
        "a commit no remote holds went with the clone"
    );

    let discard = printed_command(
        &report,
        "orphaned-clone]",
        ORPHAN,
        " --delete --discard-unpublished",
    );
    let out = run_from(primary, &discard);
    assert!(
        out.status.success(),
        "{discard:?}: {}",
        common::cli::describe(&out)
    );
    assert!(
        !orphan.exists(),
        "the printed discard left {}",
        orphan.display()
    );
}

/// A second project, `q`, with one owned member and a workweave `w`, left
/// inactive; returns the workweave's checkout of the member.
fn second_project_checkout(primary: &Path) -> PathBuf {
    let remotes = primary.parent().unwrap().join("q-remotes");
    std::fs::create_dir_all(&remotes).unwrap();
    let bare = remotes.join("q-member.git");
    common::init_bare_repo_with_commit(&bare);
    for args in [
        vec!["init", "q", "--history", "linear"],
        vec!["activate", "q"],
        vec!["member", "add", &common::file_url(&bare), "--role", "owned"],
        vec!["lock", "--commit"],
        vec!["workweave", "create", "w"],
        vec!["activate", PROJECT],
    ] {
        common::rwv()
            .args(&args)
            .current_dir(primary)
            .assert()
            .success();
    }
    let seat = primary.parent().unwrap().join(".workweaves").join("q--w");
    let mut found = Vec::new();
    let mut pending = vec![seat.clone()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.join(".git").is_file() {
                found.push(path);
            } else if path.is_dir()
                && entry.file_name() != "projects"
                && !path.join(".git").exists()
            {
                pending.push(path);
            }
        }
    }
    assert_eq!(found.len(), 1, "q--w holds one checkout: {found:?}");
    found.remove(0)
}

#[test]
fn the_fix_printed_under_all_for_another_projects_workweave_reaches_it() {
    let (w, _) = weave();
    let primary = &w.workspace;
    let checkout = second_project_checkout(primary);
    std::fs::remove_dir_all(&checkout).unwrap();

    let report = doctor_all(primary);
    let fix = printed_command(&report, "workweave-drift/missing]", "q--w", "--fix");
    let out = run_from(primary, &fix);

    assert!(
        out.status.success(),
        "{fix:?}: {}",
        common::cli::describe(&out)
    );
    assert!(
        checkout.join(".git").exists(),
        "the line printed for q--w's missing checkout, {fix:?}, did not create it:\n{}",
        common::cli::describe(&out)
    );
}
