//! `rwv retire <project>` reduces a project to a pointer in one commit, then
//! removes the member clones no other project names, and judges everything
//! that would be lost before anything moves.

use std::path::{Path, PathBuf};

use crate::common;

const MEMBER: &str = "github/acme/lib";

fn retire(ws: &Path, args: &[&str]) -> std::process::Output {
    let mut all = vec!["retire", "app"];
    all.extend_from_slice(args);
    common::rwv().args(&all).current_dir(ws).output().unwrap()
}

fn said(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn manifest(ws: &Path) -> String {
    std::fs::read_to_string(ws.join("projects/app/rwv.toml")).unwrap()
}

fn weave() -> (common::PushWorkspace, PathBuf) {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let primary = ws.workspace.clone();
    (ws, primary)
}

#[test]
fn a_retire_with_no_successor_spelled_refuses_naming_the_spellings() {
    let (_ws, primary) = weave();
    let out = retire(&primary, &[]);
    assert!(!out.status.success());
    let text = said(&out);
    for spelling in ["--to-project", "--to-url", "--no-successor"] {
        assert!(text.contains(spelling), "{text}");
    }
    assert!(!manifest(&primary).contains("[retired]"));
}

/// A member's clone holding a commit no remote has refuses the whole retire
/// before anything moves: the project is not retired and the clone stands.
#[test]
fn unpublished_member_work_refuses_before_anything_moves() {
    let (_ws, primary) = weave();
    let member = common::under(&primary, MEMBER);
    std::fs::write(member.join("mine.txt"), "mine\n").unwrap();
    common::git_in(&member, &["add", "mine.txt"]);
    common::git_in(&member, &["commit", "-q", "-m", "mine"]);

    let out = retire(&primary, &["--no-successor"]);
    assert!(!out.status.success(), "{}", said(&out));
    assert!(said(&out).contains("no remote has"), "{}", said(&out));
    assert!(!manifest(&primary).contains("[retired]"));
    assert!(member.join("mine.txt").exists());
}

/// A file the project's VCS ignores (a tracker's local database) is not in
/// its history, so a retire refuses until it is exported or kept on purpose.
#[test]
fn ignored_files_in_the_project_refuse_until_kept_on_purpose() {
    let (_ws, primary) = weave();
    let project = primary.join("projects/app");
    std::fs::create_dir_all(project.join(".tracker")).unwrap();
    std::fs::write(project.join(".tracker/db"), "issues\n").unwrap();
    std::fs::write(project.join(".git/info/exclude"), ".tracker/\n").unwrap();

    let out = retire(&primary, &["--no-successor"]);
    assert!(!out.status.success(), "{}", said(&out));
    let text = said(&out);
    assert!(
        text.contains(".tracker/") && text.contains("--keep-ignored"),
        "{text}"
    );
    assert!(!manifest(&primary).contains("[retired]"));

    let out = retire(&primary, &["--no-successor", "--keep-ignored"]);
    assert!(out.status.success(), "{}", said(&out));
    assert!(manifest(&primary).contains("[retired]"));
    assert!(project.join(".tracker/db").exists());
}

/// Killed between its commit and the clone removals, the retire leaves the
/// project retired and the clone standing; run again, it removes the clone.
#[test]
fn a_retire_killed_after_its_commit_is_finished_by_running_it_again() {
    let (ws, primary) = weave();
    let member = common::under(&primary, MEMBER);
    let mut cmd = common::rwv_std();
    cmd.args(["retire", "app", "--no-successor"])
        .current_dir(&primary);
    common::pause::Paused::spawn(cmd, "retire-committed", &ws._tmp.path().join("pause"))
        .unwrap_or_else(|e| panic!("the retire reaches its commit: {e}"))
        .kill();
    assert!(manifest(&primary).contains("[retired]"));
    assert!(member.exists(), "the kill came before the removals");

    let out = retire(&primary, &[]);
    assert!(out.status.success(), "{}", said(&out));
    assert!(!member.exists(), "the second run finishes the removals");
}

/// A member another project also names stays on disk; only its entry goes.
#[test]
fn a_member_another_project_names_stays_on_disk() {
    let (_ws, primary) = weave();
    let other = primary.join("projects/other");
    std::fs::create_dir_all(&other).unwrap();
    let app_manifest = manifest(&primary);
    std::fs::write(other.join("rwv.toml"), &app_manifest).unwrap();
    common::git_in(&other, &["init", "-q", "-b", "main"]);
    common::git_in(&other, &["add", "rwv.toml"]);
    common::git_in(&other, &["commit", "-q", "-m", "other"]);

    let out = retire(&primary, &["--to-project", "other"]);
    assert!(out.status.success(), "{}", said(&out));
    assert!(common::under(&primary, MEMBER).exists());
    assert!(
        said(&out).contains("project `other` names it too"),
        "{}",
        said(&out)
    );
}
