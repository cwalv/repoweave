//! `rwv member place`: what it refuses before it changes anything, and what it
//! carries when it succeeds.

use std::path::{Path, PathBuf};

use repoweave::refusal::RefusalKind;

use crate::common;
use crate::common::cli::refused;

const OLD: &str = "local/acme/old";
const NEW: &str = "local/acme/new";

fn origin(tmp: &Path, name: &str) -> String {
    let origin = common::under(tmp, &format!("origins/{name}.git"));
    std::fs::create_dir_all(origin.parent().unwrap()).unwrap();
    common::init_bare_repo_with_commit(&origin);
    common::file_url(&origin)
}

/// A weave whose project `demo` holds the member `OLD`, a clone of a remote whose url places it at `NEW`, locked.
fn weave(tmp: &Path) -> (PathBuf, String) {
    let ws = tmp.join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    common::rwv()
        .args(["init", "demo", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();
    let url = origin(tmp, "acme/new");
    common::git_in(&ws, &["clone", "--quiet", &url, OLD]);
    common::rwv()
        .args(["member", "add", "--adopt", OLD])
        .current_dir(&ws)
        .assert()
        .success();
    common::rwv()
        .arg("lock")
        .current_dir(&ws)
        .assert()
        .success();
    (ws, url)
}

fn place(ws: &Path, from: &str) -> std::process::Output {
    common::rwv()
        .args(["member", "place", from])
        .current_dir(ws)
        .output()
        .unwrap()
}

fn manifest(ws: &Path) -> String {
    std::fs::read_to_string(ws.join("projects/demo/rwv.toml")).unwrap()
}

/// A refused move leaves the entry, the clone and the lock as they were: a
/// verb that moved the clone before judging the rest strands the member.
fn assert_untouched(ws: &Path, manifest_before: &str) {
    assert_eq!(manifest(ws), manifest_before);
    assert!(common::under(ws, OLD).join(".git").exists());
}

/// A role and the pin are carried to the new key, and the move is one commit
/// of the project repo holding the entry and the pin together. A move that
/// rebuilt the entry from the url would reset the role.
#[test]
fn the_move_carries_the_role_and_commits_entry_and_pin_together() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    common::rwv()
        .args(["member", "set-role", OLD, "dependency"])
        .current_dir(&ws)
        .assert()
        .success();
    let project = ws.join("projects/demo");
    let before = common::git_in(&project, &["rev-list", "--count", "HEAD"]);

    let out = place(&ws, OLD);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let text = manifest(&ws);
    assert!(text.contains(NEW) && !text.contains(OLD), "{text}");
    let held: toml::Value = text.parse().unwrap();
    assert_eq!(
        held["repositories"][NEW]["role"].as_str(),
        Some("dependency")
    );
    let after = common::git_in(&project, &["rev-list", "--count", "HEAD"]);
    assert_eq!(
        after.trim().parse::<u32>().unwrap(),
        before.trim().parse::<u32>().unwrap() + 1
    );
    let committed = common::git_in(&project, &["show", "HEAD:rwv.lock"]);
    assert!(
        committed.contains(NEW) && !committed.contains(OLD),
        "{committed}"
    );
    assert_eq!(
        common::git_in(&project, &["status", "--porcelain"]).trim(),
        ""
    );
}

/// An entry the manifest does not list is refused by name.
#[test]
fn a_path_the_manifest_does_not_list_is_refused() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    let before = manifest(&ws);
    refused(
        &place(&ws, "local/acme/none"),
        RefusalKind::RepoNotInManifest,
    );
    assert_untouched(&ws, &before);
}

/// A placement another entry holds is refused, so one placing never overwrites
/// a member.
#[test]
fn a_target_another_entry_holds_is_refused() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    let url = origin(tmp.path(), "elsewhere/new");
    common::git_in(&ws, &["clone", "--quiet", &url, NEW]);
    common::rwv()
        .args(["member", "add", "--adopt", NEW])
        .current_dir(&ws)
        .assert()
        .success();
    let before = manifest(&ws);
    refused(&place(&ws, OLD), RefusalKind::OccupiedPlacement);
    assert_untouched(&ws, &before);
}

/// A target holding something while the source clone is still there is
/// refused: a clone moved over another would destroy one.
#[test]
fn a_target_that_exists_beside_the_source_clone_is_refused() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    std::fs::create_dir_all(common::under(&ws, NEW)).unwrap();
    let before = manifest(&ws);
    refused(&place(&ws, OLD), RefusalKind::OccupiedPlacement);
    assert_untouched(&ws, &before);
}

/// With the source gone, a target that is a directory and not a clone is
/// refused rather than re-keyed onto.
#[test]
fn a_target_that_is_not_a_clone_is_refused() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    std::fs::remove_dir_all(common::under(&ws, OLD)).unwrap();
    std::fs::create_dir_all(common::under(&ws, NEW)).unwrap();
    let before = manifest(&ws);
    refused(&place(&ws, OLD), RefusalKind::NonCloneAtPlacement);
    assert_eq!(manifest(&ws), before);
}

/// With the source gone, a clone of another remote at the target is not the
/// member's checkout and is refused.
#[test]
fn a_clone_of_another_remote_at_the_target_is_refused() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    std::fs::remove_dir_all(common::under(&ws, OLD)).unwrap();
    let other = origin(tmp.path(), "elsewhere/new");
    common::git_in(&ws, &["clone", "--quiet", &other, NEW]);
    let before = manifest(&ws);
    refused(&place(&ws, OLD), RefusalKind::ForeignCloneAtPlacement);
    assert_eq!(manifest(&ws), before);
}

/// No clone at either path leaves nothing to move or to re-key onto.
#[test]
fn no_clone_at_either_path_is_refused() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    std::fs::remove_dir_all(common::under(&ws, OLD)).unwrap();
    let before = manifest(&ws);
    refused(&place(&ws, OLD), RefusalKind::MissingCanonicalClone);
    assert_eq!(manifest(&ws), before);
}

/// A member another project lists keeps its entry there, which would name a
/// path nothing holds.
#[test]
fn a_member_another_project_lists_is_refused() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    common::rwv()
        .args(["init", "other", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();
    common::rwv()
        .args(["member", "add", "--adopt", OLD, "--project", "other"])
        .current_dir(&ws)
        .assert()
        .success();
    let before = manifest(&ws);
    refused(&place(&ws, OLD), RefusalKind::SharedCloneReferenced);
    assert_untouched(&ws, &before);
}

/// A key that is already its url's placement changes nothing and succeeds.
#[test]
fn a_key_already_at_its_placement_is_a_no_op() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    assert!(place(&ws, OLD).status.success());
    let before = manifest(&ws);
    assert!(place(&ws, NEW).status.success());
    assert_eq!(manifest(&ws), before);
    assert!(common::under(&ws, NEW).join(".git").exists());
}

/// A url that places the member nowhere has no destination, and the verb
/// refuses rather than guess one.
#[test]
fn a_url_that_places_nowhere_is_refused() {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    let manifest_path = ws.join("projects/demo/rwv.toml");
    let text = std::fs::read_to_string(&manifest_path).unwrap();
    let url = text
        .lines()
        .find_map(|l| l.strip_prefix("url = \""))
        .and_then(|l| l.strip_suffix('"'))
        .unwrap()
        .to_owned();
    std::fs::write(&manifest_path, text.replace(&url, "not a url or shorthand")).unwrap();
    let before = manifest(&ws);
    refused(&place(&ws, OLD), RefusalKind::UnresolvableRepoSource);
    assert_untouched(&ws, &before);
}

/// set-url then place is a whole rename: the clone ends holding a remote at
/// the new url beside the old one, and doctor finds no origin-url-mismatch.
#[test]
fn set_url_then_place_ends_with_a_remote_at_the_new_url() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    common::rwv()
        .args(["init", "demo", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();
    let old_url = origin(tmp.path(), "acme/old");
    let new_url = origin(tmp.path(), "acme/new");
    common::git_in(&ws, &["clone", "--quiet", &old_url, OLD]);
    for args in [
        vec!["member", "add", "--adopt", OLD],
        vec!["lock"],
        vec!["member", "set-url", OLD, new_url.as_str()],
    ] {
        common::rwv()
            .args(&args)
            .current_dir(&ws)
            .assert()
            .success();
    }
    let out = place(&ws, OLD);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let remotes = common::git_in(&common::under(&ws, NEW), &["remote", "-v"]);
    assert!(remotes.contains(&new_url), "{remotes}");
    assert!(remotes.contains(&old_url), "{remotes}");
    let doctor = common::rwv()
        .arg("doctor")
        .current_dir(&ws)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&doctor.stdout),
        String::from_utf8_lossy(&doctor.stderr)
    );
    assert!(!text.contains("origin-url-mismatch"), "{text}");
}
