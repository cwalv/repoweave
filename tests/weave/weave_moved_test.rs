//! A weave directory moved, restored at another path, or renamed: one
//! `rwv doctor --fix` from the new root carries every workweave.
//!
//! Mutations that each turn a test here red: skipping the checkout reattach
//! (the link stays at the old root and the seat's git fails), skipping the
//! record rewrite (a parked land's abort names a root that is gone), dropping
//! the `is_workspace_root` guard (the other-workspace workweave is rewritten),
//! and dropping the rebase onto the directory beside the root (the container
//! moved with the root is not found).

use crate::common;
use repoweave::manifest::{ProjectName, WorkweaveName};
use repoweave::path_spelling::CanonicalPath;
use repoweave::workweave_index;
use std::path::Path;

const MEMBER: &str = "github/acme/lib";

fn rwv_in(dir: &Path, args: &[&str]) -> std::process::Output {
    common::rwv()
        .current_dir(dir)
        .args(args)
        .output()
        .expect("rwv runs")
}

fn text(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn must(dir: &Path, args: &[&str]) -> String {
    let out = rwv_in(dir, args);
    let shown = text(&out);
    assert!(
        out.status.success(),
        "rwv {args:?} in {}: {shown}",
        dir.display()
    );
    shown
}

fn commit(dir: &Path, file: &str, content: &str) {
    std::fs::write(dir.join(file), content).unwrap();
    common::git_in(dir, &["add", file]);
    common::git_in(dir, &["commit", "-q", "-m", content.trim()]);
}

#[test]
fn a_parked_land_survives_the_weave_and_its_container_moving() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let sandbox = ws._tmp.path().to_path_buf();
    let primary = ws.workspace.clone();
    must(
        &primary,
        &["workweave", "create", "--project", "app", "feat"],
    );
    let seat = sandbox.join(".workweaves/app--feat");
    commit(&seat.join(MEMBER), "s.txt", "seat\n");
    must(&seat, &["lock", "--commit"]);
    commit(&primary.join(MEMBER), "s.txt", "main\n");
    must(&primary, &["lock", "--commit"]);
    let parked = rwv_in(&seat, &["land", "--history", "linear"]);
    assert!(
        !parked.status.success(),
        "the land must park: {}",
        text(&parked)
    );

    let whole = sandbox.join("whole");
    std::fs::create_dir(&whole).unwrap();
    std::fs::rename(&primary, whole.join("renamed")).unwrap();
    std::fs::rename(sandbox.join(".workweaves"), whole.join(".workweaves")).unwrap();
    let primary = whole.join("renamed");
    let seat = whole.join(".workweaves/app--feat");

    let fixed = must(&primary, &["doctor", "--fix"]);
    assert!(fixed.contains("the weave root moved from"), "{fixed}");
    assert!(fixed.contains("carried workweave `feat`"), "{fixed}");

    let again = must(&primary, &["doctor", "--fix"]);
    assert!(
        !again.contains("the weave root moved from"),
        "a second run carries nothing: {again}"
    );

    common::git_in(&seat.join(MEMBER), &["status", "--short"]);
    common::git_in(&seat.join("projects/app"), &["status", "--short"]);
    let marker = std::fs::read_to_string(seat.join(".rwv-workweave")).unwrap();
    assert!(marker.contains(primary.to_str().unwrap()), "{marker}");
    let listed = must(&primary, &["workweave", "list"]);
    assert!(listed.contains(seat.to_str().unwrap()), "{listed}");

    let aborted = must(&seat, &["abort"]);
    assert!(
        !aborted.contains(sandbox.join("ws").to_str().unwrap()),
        "{aborted}"
    );
    let status = must(&seat, &["status"]);
    assert!(status.contains("app--feat"), "{status}");
}

#[test]
fn a_workweave_forked_from_another_existing_weave_is_not_carried() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let other = common::build_workspace("app", &[(MEMBER, "owned")]);
    let sandbox = ws._tmp.path().to_path_buf();
    let primary = ws.workspace.clone();
    must(
        &primary,
        &["workweave", "create", "--project", "app", "feat"],
    );
    let seat = sandbox.join(".workweaves/app--feat");
    let project = ProjectName::new("app").unwrap();
    let name = WorkweaveName::new("feat").unwrap();
    workweave_index::record_workweave(
        &primary,
        &project,
        &name,
        CanonicalPath::of(&seat),
        CanonicalPath::of(&other.workspace),
    )
    .unwrap();

    let fixed = must(&primary, &["doctor", "--fix"]);
    assert!(!fixed.contains("the weave root moved from"), "{fixed}");
    let index = workweave_index::read(&primary, &project).unwrap().unwrap();
    assert_eq!(
        index.workweaves[&name].parent,
        CanonicalPath::of(&other.workspace)
    );
}
