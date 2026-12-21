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
    let seat = sandbox.join(".workweaves").join("app--feat");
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
    let seat = whole.join(".workweaves").join("app--feat");

    let fixed = must(&primary, &["doctor", "--fix"]);
    assert!(fixed.contains("the weave root moved from"), "{fixed}");
    assert!(fixed.contains("carried workweave `feat`"), "{fixed}");

    let again = must(&primary, &["doctor", "--fix"]);
    assert!(
        !again.contains("the weave root moved from"),
        "a second run carries nothing: {again}"
    );

    common::git_in(seat.join(MEMBER), &["status", "--short"]);
    common::git_in(seat.join("projects/app"), &["status", "--short"]);
    let marker = std::fs::read_to_string(seat.join(".rwv-workweave")).unwrap();
    assert!(
        marker.contains(&serde_json::to_string(&primary).unwrap()),
        "{marker}"
    );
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
    let seat = sandbox.join(".workweaves").join("app--feat");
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

#[test]
fn a_file_url_under_the_old_root_is_carried_and_one_outside_it_is_named() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned"), ("github/acme/util", "owned")]);
    let sandbox = ws._tmp.path().to_path_buf();
    let primary = ws.workspace.clone();
    let inside = primary.join("remotes/lib.git");
    std::fs::create_dir_all(inside.parent().unwrap()).unwrap();
    common::git_in(
        &sandbox,
        &[
            "clone",
            "--bare",
            "-q",
            ws.manifest_bares[0].1.to_str().unwrap(),
            inside.to_str().unwrap(),
        ],
    );
    let old_url = common::file_url(&inside);
    must(&primary, &["member", "set-url", MEMBER, &old_url]);
    let records = primary.join("remotes/app.git");
    common::git_in(
        &sandbox,
        &[
            "clone",
            "--bare",
            "-q",
            ws.project_bare.to_str().unwrap(),
            records.to_str().unwrap(),
        ],
    );
    let old_records = common::file_url(&records);
    must(
        &primary,
        &["member", "set-url", "projects/app", &old_records],
    );
    must(
        &primary,
        &["workweave", "create", "--project", "app", "feat"],
    );

    let moved = sandbox.join("moved");
    std::fs::rename(&primary, &moved).unwrap();

    let fixed = must(&moved, &["doctor", "--fix"]);
    let new_url = common::file_url(moved.join("remotes/lib.git"));
    assert!(
        fixed.contains(&format!("from {old_url} to {new_url}")),
        "{fixed}"
    );
    assert!(
        fixed.contains(&format!(
            "projects/app of project `app` from {old_records} to {}",
            common::file_url(moved.join("remotes/app.git"))
        )),
        "the records remote is carried: {fixed}"
    );
    let remotes = common::git_in(moved.join("projects/app"), &["remote", "-v"]);
    let now_records = common::file_url(moved.join("remotes/app.git"));
    assert!(remotes.contains(now_records.as_str()), "{remotes}");
    assert!(!remotes.contains(old_records.as_str()), "{remotes}");
    let manifest = std::fs::read_to_string(moved.join("projects/app/rwv.toml")).unwrap();
    assert!(manifest.contains(&new_url), "{manifest}");
    assert!(!manifest.contains(&old_url), "{manifest}");
    let lock = std::fs::read_to_string(moved.join("projects/app/rwv.lock")).unwrap();
    assert!(lock.contains(&new_url), "{lock}");
    assert!(
        fixed.contains("github/acme/util")
            && fixed.contains("outside the weave root that moved, so it stays"),
        "a url outside the old root is named: {fixed}"
    );
    assert!(
        manifest.contains(&common::file_url(&ws.manifest_bares[1].1)),
        "{manifest}"
    );
}

#[test]
fn a_weave_with_no_workweave_carries_its_urls_by_the_root_it_remembers() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let sandbox = ws._tmp.path().to_path_buf();
    let primary = ws.workspace.clone();
    let inside = primary.join("remotes/lib.git");
    std::fs::create_dir_all(inside.parent().unwrap()).unwrap();
    common::git_in(
        &sandbox,
        &[
            "clone",
            "--bare",
            "-q",
            ws.manifest_bares[0].1.to_str().unwrap(),
            inside.to_str().unwrap(),
        ],
    );
    let old_url = common::file_url(&inside);
    must(&primary, &["member", "set-url", MEMBER, &old_url]);
    must(&primary, &["update"]);

    let moved = sandbox.join("moved");
    std::fs::rename(&primary, &moved).unwrap();

    let fixed = must(&moved, &["doctor", "--fix"]);
    let new_url = common::file_url(moved.join("remotes/lib.git"));
    assert!(
        fixed.contains(&format!("from {old_url} to {new_url}")),
        "{fixed}"
    );
    let again = must(&moved, &["doctor", "--fix"]);
    assert!(!again.contains("re-pointed"), "{again}");
}

/// A project repo holding a `projects/` directory of its own is shaped like a
/// weave root, and is still not the weave its state remembers.
#[test]
fn a_project_holding_a_projects_directory_remembers_the_weave_root_above_it() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let sandbox = ws._tmp.path().to_path_buf();
    let primary = ws.workspace.clone();
    std::fs::create_dir_all(primary.join("projects/app/projects")).unwrap();
    let inside = primary.join("remotes/lib.git");
    std::fs::create_dir_all(inside.parent().unwrap()).unwrap();
    common::git_in(
        &sandbox,
        &[
            "clone",
            "--bare",
            "-q",
            ws.manifest_bares[0].1.to_str().unwrap(),
            inside.to_str().unwrap(),
        ],
    );
    let old_url = common::file_url(&inside);
    must(&primary, &["member", "set-url", MEMBER, &old_url]);
    must(&primary, &["update"]);

    let moved = sandbox.join("moved");
    std::fs::rename(&primary, &moved).unwrap();

    let fixed = must(&moved, &["doctor", "--fix"]);
    let new_url = common::file_url(moved.join("remotes/lib.git"));
    assert!(
        fixed.contains(&format!("from {old_url} to {new_url}")),
        "{fixed}"
    );
}

/// The refusal's printed repair, `rwv doctor --fix` run from the weave's new
/// location, is what lets the refused verb run again in the workweave.
#[test]
fn a_seat_refused_after_its_weave_moved_runs_again_once_the_printed_fix_runs() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let sandbox = ws._tmp.path().to_path_buf();
    let primary = ws.workspace.clone();
    must(
        &primary,
        &["workweave", "create", "--project", "app", "feat"],
    );
    let seat = sandbox.join(".workweaves").join("app--feat");
    let moved = sandbox.join("moved");
    std::fs::rename(&primary, &moved).unwrap();

    let refused = rwv_in(&seat, &["status"]);
    let said = common::cli::refused(&refused, repoweave::refusal::RefusalKind::DanglingPrimary);
    assert!(
        said.contains("run `rwv doctor --fix` from its new location"),
        "{said}"
    );

    must(&moved, &["doctor", "--fix"]);
    let status = must(&seat, &["status"]);
    assert!(status.contains("app--feat"), "{status}");
}

/// The refusal's other exit: a workweave tree copied away from its primary
/// cannot stand on its own, so the refusal sends the operator to a weave of
/// their own, made by the `rwv clone` it prints, where the refused verb runs.
#[test]
fn a_copied_seat_refused_for_a_missing_primary_is_replaced_by_the_printed_clone() {
    let ws = common::build_workspace("app", &[(MEMBER, "owned")]);
    let sandbox = ws._tmp.path().to_path_buf();
    let primary = ws.workspace.clone();
    must(
        &primary,
        &["workweave", "create", "--project", "app", "feat"],
    );
    common::git_in(
        primary.join("projects/app"),
        &["push", "-q", "origin", "HEAD"],
    );
    let seat = sandbox.join(".workweaves").join("app--feat");
    let copy = sandbox.join("copy");
    let copied = crate::common::cleared_env::command("cp")
        .args(["-a"])
        .arg(&seat)
        .arg(&copy)
        .status()
        .unwrap();
    assert!(copied.success());
    std::fs::remove_dir_all(&primary).unwrap();

    let refused = rwv_in(&copy, &["status"]);
    let said = common::cli::refused(&refused, repoweave::refusal::RefusalKind::DanglingPrimary);
    let printed = "rwv clone <the project's url>";
    assert!(
        said.contains(&format!("`{printed}` in an empty directory")),
        "{said}"
    );

    let own = sandbox.join("own");
    std::fs::create_dir(&own).unwrap();
    let url = common::file_url(&ws.project_bare);
    let clone: Vec<&str> = printed
        .replace("<the project's url>", &url)
        .leak()
        .split_whitespace()
        .skip(1)
        .collect();
    must(&own, &clone);
    let status = must(&own, &["status"]);
    assert!(status.contains(MEMBER), "{status}");
}
