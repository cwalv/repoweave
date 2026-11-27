//! `rwv adopt`: what moves into this weave, what stays, and what it refuses
//! before anything moves.

use std::path::{Path, PathBuf};

use repoweave::refusal::RefusalKind;

use crate::common;
use crate::common::cli::refused;

const LIB: &str = "local/acme/lib";

fn origin(tmp: &Path, name: &str) -> String {
    let origin = common::under(tmp, &format!("origins/{name}.git"));
    std::fs::create_dir_all(origin.parent().unwrap()).unwrap();
    common::init_bare_repo_with_commit(&origin);
    common::file_url(&origin)
}

fn rwv_ok(dir: &Path, args: &[&str]) {
    common::rwv().args(args).current_dir(dir).assert().success();
}

fn rwv_out(dir: &Path, args: &[&str]) -> std::process::Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

/// A weave at `tmp/<name>` whose project `project` holds the members `urls`
/// name, each cloned at its path and locked.
fn weave(tmp: &Path, name: &str, project: &str, members: &[(&str, &str)]) -> PathBuf {
    let ws = tmp.join(name);
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    rwv_ok(&ws, &["init", project, "--history", "linear"]);
    for (path, url) in members {
        add_member(&ws, project, path, url);
    }
    ws
}

fn add_member(ws: &Path, project: &str, path: &str, url: &str) {
    if !ws.join(path).exists() {
        common::git_in(ws, &["clone", "--quiet", url, path]);
    }
    rwv_ok(
        ws,
        &["member", "add", "--adopt", path, "--project", project],
    );
    rwv_ok(ws, &["lock", "--project", project]);
}

fn adopt(dest: &Path, sources: &[&Path]) -> std::process::Output {
    let mut cmd = common::rwv();
    cmd.arg("adopt");
    for source in sources {
        cmd.arg(source);
    }
    cmd.current_dir(dest).output().unwrap()
}

fn commit_in(dir: &Path, file: &str, body: &str) {
    std::fs::write(dir.join(file), body).unwrap();
    common::git_in(dir, &["add", file]);
    common::git_in(
        dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            file,
        ],
    );
}

/// The clone moves whole, so its uncommitted edit and a branch no remote has
/// arrive with it, and the project's workweave answers from this weave.
#[test]
fn a_project_moves_in_with_its_clone_and_its_workweave() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let dest = weave(tmp.path(), "dest", "app", &[]);
    rwv_ok(
        &source,
        &["workweave", "create", "--project", "tools", "seat"],
    );
    let clone = source.join(LIB);
    common::git_in(&clone, &["branch", "only-here"]);
    std::fs::write(clone.join("draft.txt"), "mine\n").unwrap();

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));

    let moved = dest.join(LIB);
    assert_eq!(
        std::fs::read_to_string(moved.join("draft.txt")).unwrap(),
        "mine\n"
    );
    assert!(common::git_in(&moved, &["branch", "--list", "only-here"]).contains("only-here"));
    assert!(!clone.exists());
    assert!(!source.join("projects/tools").exists());
    assert!(source.join("projects").is_dir());
    assert!(!source.join(".rwv-active").exists());
    let seat = tmp.path().join(".workweaves/tools--seat");
    let marker = std::fs::read_to_string(seat.join(".rwv-workweave")).unwrap();
    let here = repoweave::path_spelling::resolve(&dest).unwrap();
    assert!(
        marker.contains(&format!("\"primary\": {:?}", here.to_string_lossy())),
        "{marker}"
    );
    for checkout in ["projects/tools", LIB] {
        common::git_in(seat.join(checkout), &["status", "--short"]);
    }
    let status = rwv_out(&seat, &["status"]);
    assert!(
        status.status.success() && !String::from_utf8_lossy(&status.stderr).contains("could not"),
        "{}",
        common::cli::describe(&status)
    );
    rwv_ok(&dest, &["status", "--project", "tools"]);
    assert_eq!(
        std::fs::read_to_string(dest.join(".rwv-active"))
            .unwrap()
            .trim(),
        "app"
    );
}

/// A clone two source projects share moves only with both of them: moving it
/// for one takes it from the other.
#[test]
fn a_member_a_staying_project_shares_is_refused_and_both_move_together() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    rwv_ok(
        &source,
        &["init", "extra", "--history", "linear", "--no-activate"],
    );
    add_member(&source, "extra", LIB, &url);
    let dest = weave(tmp.path(), "dest", "app", &[]);

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    let stderr = refused(&out, RefusalKind::AdoptSharedMember);
    assert!(stderr.contains("extra"), "{stderr}");
    assert!(source.join(LIB).exists());
    assert!(source.join("projects/tools").exists());
    assert!(!dest.join(".rwv-adopt").exists());

    let out = adopt(
        &dest,
        &[
            &source.join("projects/tools"),
            &source.join("projects/extra"),
        ],
    );
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(dest.join(LIB).exists());
    assert!(dest.join("projects/extra").exists());
}

/// A member this weave already holds a clone of keeps that clone, and the
/// incoming clone stays where it was, with what it holds.
#[test]
fn a_member_the_pool_holds_at_the_pin_keeps_the_pools_clone() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let dest = weave(tmp.path(), "dest", "app", &[(LIB, &url)]);
    std::fs::write(source.join(LIB).join("draft.txt"), "theirs\n").unwrap();

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("the incoming clone stays at"),
        "{}",
        common::cli::describe(&out)
    );
    assert!(source.join(LIB).join("draft.txt").exists());
    assert!(!dest.join(LIB).join("draft.txt").exists());
    rwv_ok(&dest, &["status", "--project", "tools"]);
}

#[test]
fn a_pool_clone_without_the_incoming_pin_is_refused_before_anything_moves() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[]);
    let dest = weave(tmp.path(), "dest", "app", &[(LIB, &url)]);
    common::git_in(&source, &["clone", "--quiet", &url, LIB]);
    commit_in(&source.join(LIB), "only-here.txt", "x\n");
    add_member(&source, "tools", LIB, &url);

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    refused(&out, RefusalKind::AdoptPoolLacksPin);
    assert!(source.join("projects/tools").exists());
    assert!(source.join(LIB).join("only-here.txt").exists());
    assert!(!dest.join("projects/tools").exists());
}

#[test]
fn a_pool_path_holding_another_repository_is_refused() {
    let tmp = common::tempdir().unwrap();
    let ours = origin(tmp.path(), "acme/lib");
    let theirs = origin(tmp.path(), "other/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &theirs)]);
    let dest = weave(tmp.path(), "dest", "app", &[(LIB, &ours)]);

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    refused(&out, RefusalKind::AdoptPoolOccupied);
    assert!(source.join("projects/tools").exists());
}

#[test]
fn what_is_not_another_weaves_project_is_refused() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let dest = weave(tmp.path(), "dest", "app", &[]);
    rwv_ok(
        &source,
        &["workweave", "create", "--project", "tools", "seat"],
    );
    let seat_project = tmp.path().join(".workweaves/tools--seat/projects/tools");
    for named in [
        dest.join("projects/app"),
        source.join("projects/nothing"),
        source.join(LIB),
        seat_project,
    ] {
        let out = adopt(&dest, &[&named]);
        refused(&out, RefusalKind::AdoptSourceNotAProject);
    }
    assert!(source.join("projects/tools").exists());
}

#[test]
fn a_name_this_weave_has_is_refused() {
    let tmp = common::tempdir().unwrap();
    let source = weave(tmp.path(), "src", "app", &[]);
    let dest = weave(tmp.path(), "dest", "app", &[]);
    let out = adopt(&dest, &[&source.join("projects/app")]);
    refused(&out, RefusalKind::ProjectDirOccupied);
}

/// A run stopped partway leaves its plan, which refuses another adopt and
/// which `--continue` finishes from wherever the stop left things.
#[test]
fn a_stopped_adoption_is_finished_by_continue() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let other = origin(tmp.path(), "zeta/lib");
    let source = weave(
        tmp.path(),
        "src",
        "tools",
        &[(LIB, &url), ("zeta/lib", &other)],
    );
    let dest = weave(tmp.path(), "dest", "app", &[]);
    let blocked = dest.join("zeta");
    std::fs::write(&blocked, "in the way\n").unwrap();

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    std::fs::remove_file(&blocked).unwrap();
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    assert!(dest.join(LIB).exists());
    assert!(dest.join(".rwv-adopt").exists());

    let again = adopt(&dest, &[&source.join("projects/tools")]);
    refused(&again, RefusalKind::AdoptionInProgress);

    rwv_ok(&dest, &["adopt", "--continue"]);
    assert!(dest.join("zeta/lib").exists());
    assert!(dest.join("projects/tools").exists());
    assert!(!dest.join(".rwv-adopt").exists());
    rwv_ok(&dest, &["status", "--project", "tools"]);

    let none = rwv_out(&dest, &["adopt", "--continue"]);
    refused(&none, RefusalKind::NoAdoptionToContinue);
}
