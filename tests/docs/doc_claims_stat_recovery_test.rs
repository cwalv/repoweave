//! The recovery `rwv explain doctor` gives for an edit git's recorded size and
//! timestamps hide: run as the page spells it, it makes `git status` see the
//! edit and keeps what was staged.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};

use crate::common;

const SECTION: &str = "## What a run reads of a checkout";

/// The command in backticks the doctor page's section on what a run reads
/// tells the reader to run in the member.
fn documented_recovery() -> String {
    let page = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/reference/explain/doctor.md"),
    )
    .unwrap();
    let section = page
        .split_once(SECTION)
        .unwrap_or_else(|| panic!("the doctor page has no section {SECTION:?}"))
        .1;
    let section = section.split("\n## ").next().unwrap();
    let paragraph = section
        .split("\n\n")
        .find(|p| p.contains("in the member"))
        .unwrap_or_else(|| panic!("the section names no command to run in the member"));
    let before = paragraph.split(" in the member").next().unwrap();
    let command = before.rsplit('`').nth(1).unwrap();
    command.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Run `command`, a pipeline of git commands with no quoting, in `dir`.
fn run_pipeline(dir: &Path, command: &str) {
    let mut input: Vec<u8> = Vec::new();
    for stage in command.split(" | ") {
        let words: Vec<&str> = stage.split_whitespace().collect();
        assert_eq!(
            words.first(),
            Some(&"git"),
            "{command:?}: {stage:?} is not git"
        );
        let mut child = common::git()
            .args(&words[1..])
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let fed = std::mem::take(&mut input);
        let writer = std::thread::spawn(move || {
            use std::io::Write;
            stdin.write_all(&fed)
        });
        let out = child.wait_with_output().unwrap();
        writer.join().unwrap().unwrap();
        assert!(
            out.status.success(),
            "{stage:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        input = out.stdout;
    }
}

fn porcelain_status(repo: &Path) -> String {
    let out = common::git()
        .args(["status", "--porcelain"])
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

fn set_mtime(path: &Path, at: SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(at)
        .unwrap();
}

#[test]
fn the_documented_recovery_makes_git_see_an_edit_its_stat_cache_hides() {
    let recovery = documented_recovery();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("member");
    std::fs::create_dir(&repo).unwrap();
    common::git_in(&repo, &["init", "-q", "--initial-branch=main"]);
    common::git_in(&repo, &["config", "core.trustctime", "false"]);
    let edited = repo.join("edited.txt");
    let staged = repo.join("staged.txt");
    let long_ago = SystemTime::now() - Duration::from_secs(3600);
    for (path, text) in [(&edited, "aaaa\n"), (&staged, "one\n")] {
        std::fs::write(path, text).unwrap();
        set_mtime(path, long_ago);
    }
    common::git_in(&repo, &["add", "."]);
    common::git_in(&repo, &["commit", "-q", "-m", "initial"]);
    std::fs::write(&staged, "two\n").unwrap();
    common::git_in(&repo, &["add", "staged.txt"]);
    std::fs::write(&edited, "bbbb\n").unwrap();
    set_mtime(&edited, long_ago);
    assert_eq!(
        porcelain_status(&repo),
        "M  staged.txt\n",
        "fixture check: git already sees the edit, so there is nothing to recover"
    );

    run_pipeline(&repo, &recovery);

    assert_eq!(
        porcelain_status(&repo),
        " M edited.txt\nM  staged.txt\n",
        "after `{recovery}`"
    );
    assert_eq!(std::fs::read_to_string(&edited).unwrap(), "bbbb\n");
}
