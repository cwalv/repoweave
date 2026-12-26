//! Each `alignment` state names the command that returns the checkout to where
//! its workspace expects it. These tests reach the state, take the command
//! from the output that prints it, run it as printed, and look again.

use std::path::{Path, PathBuf};

use crate::common;

const PROJECT: &str = "p";
const OWNED: &str = "github/o/owned";

struct Seat {
    ws: common::PushWorkspace,
}

fn seat() -> Seat {
    Seat {
        ws: common::build_workspace(PROJECT, &[(OWNED, "owned")]),
    }
}

impl Seat {
    fn primary(&self) -> &Path {
        &self.ws.workspace
    }

    fn project(&self) -> PathBuf {
        self.primary().join("projects").join(PROJECT)
    }

    fn workweave(&self) -> PathBuf {
        let out = common::rwv()
            .args(["workweave", "create", "--project", PROJECT, "feat"])
            .current_dir(self.primary())
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", common::cli::describe(&out));
        self.primary()
            .parent()
            .unwrap()
            .join(".workweaves")
            .join(format!("{PROJECT}--feat"))
    }
}

fn commit(repo: &Path, name: &str) -> String {
    std::fs::write(repo.join(name), "x\n").unwrap();
    common::git_in(repo, &["add", name]);
    common::git_in(repo, &["commit", "-qm", name]);
    common::git_in(repo, &["rev-parse", "HEAD"])
}

fn output_of(args: &[&str], dir: &Path) -> String {
    let out = common::rwv().args(args).current_dir(dir).output().unwrap();
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// The `alignment` sub-kinds `rwv doctor --json` reports for a path ending in
/// `member`.
fn alignment(dir: &Path, member: &str) -> Vec<String> {
    let out = common::rwv()
        .args(["doctor", "--json"])
        .current_dir(dir)
        .output()
        .unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    doc["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["kind"] == "alignment" && v["repo_path"].as_str().unwrap().ends_with(member))
        .map(|v| v["sub_kind"].as_str().unwrap().to_owned())
        .collect()
}

/// The first command printed on a line of its own under `choices:` that starts
/// with `prefix`, with each placeholder filled.
fn choice(text: &str, prefix: &str, fill: &[(&str, &str)]) -> String {
    let mut command = text
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with(prefix))
        .unwrap_or_else(|| panic!("no `{prefix}` choice is printed in:\n{text}"))
        .to_owned();
    for (placeholder, value) in fill {
        command = command.replace(placeholder, value);
    }
    command
}

fn run(command: &str, dir: &Path) {
    let out = common::run_advised(command, dir);
    assert!(
        out.status.success(),
        "`{command}`: {}",
        common::cli::describe(&out)
    );
}

/// A checkout on a branch whose commits another ref holds: the `rwv update`
/// doctor prints moves it back. Catches advice whose command leaves the
/// checkout on its own branch, so the finding stands.
#[test]
fn an_on_branch_checkout_is_returned_by_the_advised_update() {
    let s = seat();
    let ww = s.workweave();
    let owned = ww.join(OWNED);
    let expected = common::checkout_ref(&owned).unwrap();
    common::git_in(&owned, &["switch", "-c", "wip"]);
    assert_eq!(alignment(&ww, OWNED), ["on-branch"]);
    let before = common::doctor_findings(&ww);

    let text = output_of(&["doctor"], &ww);
    run(&common::advised_command(&text, "rwv update"), &ww);

    assert_eq!(alignment(&ww, OWNED), Vec::<String>::new());
    common::assert_on_branch(&owned, &expected);
    common::assert_no_new_findings(&ww, &before);
}

/// A checkout detached where its workspace expects a branch: the advised
/// `rwv update` returns it. Catches advice whose command leaves it detached.
#[test]
fn a_detached_checkout_is_returned_by_the_advised_update() {
    let s = seat();
    let ww = s.workweave();
    let owned = ww.join(OWNED);
    let expected = common::checkout_ref(&owned).unwrap();
    common::git_in(&owned, &["switch", "--detach"]);
    assert_eq!(alignment(&ww, OWNED), ["detached"]);
    let before = common::doctor_findings(&ww);

    let text = output_of(&["doctor"], &ww);
    run(&common::advised_command(&text, "rwv update"), &ww);

    assert_eq!(alignment(&ww, OWNED), Vec::<String>::new());
    common::assert_on_branch(&owned, &expected);
    common::assert_no_new_findings(&ww, &before);
}

fn advised(text: &str, prefix: &str, fill: &[(&str, &str)]) -> String {
    let mut command = common::advised_command(text, prefix);
    for (placeholder, value) in fill {
        command = command.replace(placeholder, value);
    }
    command
}

fn keep_then_update(ww: &Path, owned: &Path, tip: &str) {
    let text = output_of(&["doctor"], ww);
    let keep = advised(&text, "git -C", &[("<name>", "kept-work"), ("<sha>", tip)]);
    run(&keep, ww);
    let update = advised(&text, "rwv update", &[]);
    run(&update, ww);
    assert!(
        common::git_in(owned, &["branch", "--contains", tip]).contains("kept-work"),
        "the branch the advice created still holds the commit"
    );
}

/// A checkout on its own branch holding commits no other ref reaches: the
/// printed VCS action keeps them on a branch and then `rwv update` returns the
/// checkout. Catches an `update` that still leaves the checkout on the branch
/// after the work is kept, or one that loses the commit.
#[test]
fn stray_commits_on_a_branch_are_kept_then_the_advised_update_returns_the_checkout() {
    let s = seat();
    let ww = s.workweave();
    let owned = ww.join(OWNED);
    let expected = common::checkout_ref(&owned).unwrap();
    common::git_in(&owned, &["switch", "-c", "wip"]);
    let tip = commit(&owned, "stray.txt");
    assert_eq!(alignment(&ww, OWNED), ["on-branch-with-stray-commits"]);

    keep_then_update(&ww, &owned, &tip);

    assert_eq!(alignment(&ww, OWNED), Vec::<String>::new());
    common::assert_on_branch(&owned, &expected);
}

/// A detached checkout holding commits no branch reaches: keep them on a
/// branch, then the advised `rwv update`. Catches an `update` that leaves the
/// checkout detached after the work is kept.
#[test]
fn unpushed_commits_on_a_detached_checkout_are_kept_then_the_advised_update_returns_it() {
    let s = seat();
    let ww = s.workweave();
    let owned = ww.join(OWNED);
    let expected = common::checkout_ref(&owned).unwrap();
    commit(&owned, "own.txt");
    common::git_in(&owned, &["switch", "--detach", "HEAD~1"]);
    let tip = commit(&owned, "loose.txt");
    assert_eq!(alignment(&ww, OWNED), ["detached-with-unpushed-commits"]);

    keep_then_update(&ww, &owned, &tip);

    assert_eq!(alignment(&ww, OWNED), Vec::<String>::new());
    common::assert_on_branch(&owned, &expected);
}

fn feature_without_a_lock_entry(s: &Seat) {
    let project = s.project();
    common::git_in(&project, &["switch", "-qc", "feat"]);
    common::record_feature(&project, "feat", "main");
    common::fixture_lock(&project, &[]);
    common::git_in(&project, &["commit", "-qam", "no lock entry"]);
}

/// A member with no lock entry whose feature branch exists nowhere: the
/// `rwv member pin <m> <rev> --commit` doctor prints pins it. Catches a pin that
/// leaves the member reported as `unaligned`.
#[test]
fn an_unaligned_member_is_cleared_by_the_advised_member_pin() {
    let s = seat();
    feature_without_a_lock_entry(&s);
    let owned = s.primary().join(OWNED);
    let head = common::git_in(&owned, &["rev-parse", "HEAD"]);
    assert_eq!(alignment(s.primary(), OWNED), ["unaligned"]);

    let text = output_of(&["doctor"], s.primary());
    run(
        &advised(&text, "rwv member pin", &[("<rev>", &head)]),
        s.primary(),
    );

    assert_eq!(alignment(s.primary(), OWNED), Vec::<String>::new());
    assert!(!output_of(&["status"], s.primary()).contains("alignment unaligned"));
}

/// The same member, resolved by starting its feature branch with the printed
/// VCS action and then `rwv update`. Catches an `update` that still reports
/// the member as `unaligned` once its branch exists.
#[test]
fn an_unaligned_member_is_cleared_by_starting_its_branch_then_the_advised_update() {
    let s = seat();
    feature_without_a_lock_entry(&s);
    let owned = s.primary().join(OWNED);
    let head = common::git_in(&owned, &["rev-parse", "HEAD"]);
    assert_eq!(alignment(s.primary(), OWNED), ["unaligned"]);

    let text = output_of(&["status"], s.primary());
    run(
        &choice(&text, "git -C", &[("<name>", "feat"), ("<sha>", &head)]),
        s.primary(),
    );
    run(&choice(&text, "rwv update", &[]), s.primary());

    assert_eq!(alignment(s.primary(), OWNED), Vec::<String>::new());
    assert!(!output_of(&["status"], s.primary()).contains("alignment unaligned"));
}

/// A project repo on no branch: status prints `rwv switch <branch>`; running
/// it clears the finding. Catches a switch that leaves the project repo
/// detached or the workspace state unrecorded.
#[test]
fn a_detached_project_repo_is_returned_by_the_advised_switch() {
    let s = seat();
    common::git_in(s.project(), &["switch", "--detach"]);
    assert_eq!(alignment(s.primary(), "projects/p"), ["project-detached"]);

    let text = output_of(&["status"], s.primary());
    run(&choice(&text, "rwv switch", &[]), s.primary());

    assert_eq!(alignment(s.primary(), "projects/p"), Vec::<String>::new());
    assert!(!output_of(&["status"], s.primary()).contains("project detached"));
}

/// A workspace whose record of what it last aligned for is unreadable: status
/// reports `project unaligned` and the printed `rwv update` records the
/// state. Catches an `update` that leaves the record absent.
#[test]
fn a_project_with_no_aligned_record_is_cleared_by_the_advised_update() {
    let s = seat();
    let update = common::rwv()
        .arg("update")
        .current_dir(s.primary())
        .output()
        .unwrap();
    assert!(update.status.success());
    let state = PathBuf::from(common::git_in(
        s.project(),
        &["rev-parse", "--absolute-git-dir"],
    ))
    .join("rwv-workspace-state");
    let sound = std::fs::read(&state).unwrap();
    std::fs::write(&state, &sound[..sound.len() / 2]).unwrap();

    let text = output_of(&["status"], s.primary());
    assert!(text.contains("alignment project unaligned"), "{text}");
    run(&choice(&text, "rwv update", &[]), s.primary());

    let after = output_of(&["status"], s.primary());
    assert!(!after.contains("project unaligned"), "{after}");
}

/// The first choice the text report prints after an alignment finding is a
/// field of the same finding in `--json`, for each state that prints one.
/// Catches a JSON report that leaves a consumer less than the text reader.
#[test]
fn the_json_finding_carries_the_first_choice_the_text_report_prints() {
    let s = seat();
    let ww = s.workweave();
    let owned = ww.join(OWNED);
    common::git_in(&owned, &["switch", "-c", "wip"]);
    commit(&owned, "stray.txt");

    let text = output_of(&["doctor"], &ww);
    let out = common::rwv()
        .args(["doctor", "--json"])
        .current_dir(&ww)
        .output()
        .unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let nexts: Vec<&str> = doc["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["kind"] == "alignment" && v["repo_path"].as_str().unwrap().ends_with(OWNED))
        .map(|v| v["next"].as_str().expect("the finding carries `next`"))
        .collect();
    assert_eq!(nexts.len(), 1, "{doc:#}");
    assert!(nexts[0].contains('`'), "{}", nexts[0]);
    assert!(
        text.contains(&format!("; {}", nexts[0])),
        "{text}\n{}",
        nexts[0]
    );
}
