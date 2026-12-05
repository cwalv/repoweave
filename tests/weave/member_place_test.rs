//! `rwv member place`: what it refuses before it changes anything, and what it
//! carries when it succeeds.

use std::path::{Path, PathBuf};

use repoweave::diagnosis::State;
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

/// A key of the member's entry this release does not know, which
/// `ignore-if-unknown` lists, moves with the entry, and its entry stays listed.
fn the_move_carries_a_key_listed_as(entry: &str, moved_entry: &str) {
    let tmp = common::tempdir().unwrap();
    let (ws, _) = weave(tmp.path());
    let project = ws.join("projects/demo");
    let text = manifest(&ws);
    let role = "role = \"owned\"\n";
    assert!(text.contains(role), "{text}");
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "ignore-if-unknown = [{entry:?}]\n{}",
            text.replacen(
                role,
                &format!("{role}mirror = \"https://mirror.example/new\"\n"),
                1
            )
        ),
    )
    .unwrap();
    common::git_in(&project, &["commit", "-qam", "a newer rwv's key"]);

    let out = place(&ws, OLD);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let text = manifest(&ws);
    let held: toml::Value = text.parse().unwrap();
    assert_eq!(
        held["repositories"][NEW]["mirror"].as_str(),
        Some("https://mirror.example/new"),
        "{text}"
    );
    assert!(!text.contains(OLD), "{text}");
    assert_eq!(
        held["ignore-if-unknown"].as_array().unwrap()[0].as_str(),
        Some(moved_entry),
        "{text}"
    );
    let committed = common::git_in(&project, &["show", "HEAD:rwv.toml"]);
    assert_eq!(committed.trim_end(), text.trim_end());
}

#[test]
fn the_move_carries_a_listed_key_this_release_does_not_know() {
    the_move_carries_a_key_listed_as("repositories.*.mirror", "repositories.*.mirror");
}

/// An entry naming the member by its key moves with it.
#[test]
fn the_move_renames_an_entry_naming_the_member_by_its_key() {
    the_move_carries_a_key_listed_as(
        &format!("repositories.\"{OLD}\".mirror"),
        &format!("repositories.\"{NEW}\".mirror"),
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

/// A weave holding `OLD`, a clone of the acme/old remote, with the entry's url set to the acme/new remote.
fn renamed_weave(tmp: &Path) -> (PathBuf, String, String) {
    let ws = tmp.join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    common::rwv()
        .args(["init", "demo", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();
    let old_url = origin(tmp, "acme/old");
    let new_url = origin(tmp, "acme/new");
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
    (ws, old_url, new_url)
}

fn stderr(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn doctor_text(ws: &Path) -> String {
    let doctor = common::rwv()
        .arg("doctor")
        .current_dir(ws)
        .output()
        .unwrap();
    format!(
        "{}{}",
        String::from_utf8_lossy(&doctor.stdout),
        stderr(&doctor)
    )
}

/// set-url then place is a whole rename: the clone ends holding a remote at
/// the new url beside the old one, doctor finds no remote-url-mismatch, and
/// the verb says it added the remote.
#[test]
fn set_url_then_place_ends_with_a_remote_at_the_new_url() {
    let tmp = common::tempdir().unwrap();
    let (ws, old_url, new_url) = renamed_weave(tmp.path());
    let out = place(&ws, OLD);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stderr(&out).contains(&format!("remote acme added at {new_url}")));

    let remotes = common::git_in(common::under(&ws, NEW), &["remote", "-v"]);
    assert!(remotes.contains(&new_url), "{remotes}");
    assert!(remotes.contains(&old_url), "{remotes}");
    let text = doctor_text(&ws);
    assert!(!text.contains("remote-url-mismatch"), "{text}");
}

/// A key already at its placement whose clone has no remote at its url
/// converges: the remote is added and said, and a second run changes nothing.
#[test]
fn a_key_at_its_placement_gains_the_url_remote_once() {
    let tmp = common::tempdir().unwrap();
    let (ws, _, new_url) = renamed_weave(tmp.path());
    assert!(place(&ws, OLD).status.success());
    let clone = common::under(&ws, NEW);
    common::git_in(&clone, &["remote", "remove", "acme"]);

    let again = place(&ws, NEW);
    assert!(again.status.success(), "{}", stderr(&again));
    assert!(stderr(&again).contains(&format!("remote acme added at {new_url}")));
    assert!(!stderr(&again).contains("nothing to change"));
    assert!(common::git_in(&clone, &["remote", "-v"]).contains(&new_url));

    let settled = place(&ws, NEW);
    assert!(settled.status.success(), "{}", stderr(&settled));
    assert!(stderr(&settled).contains("nothing to change"));
    assert!(!stderr(&settled).contains("added at"));
}

/// A remote name another url holds refuses before the clone moves: the clone
/// stays at its old path and gains nothing. The one line it prints, run with a
/// name filled in, clears it, and the place then runs.
#[test]
fn a_taken_remote_name_refuses_before_the_clone_moves() {
    let tmp = common::tempdir().unwrap();
    let (ws, _, _) = renamed_weave(tmp.path());
    let clone = common::under(&ws, OLD);
    common::git_in(
        &clone,
        &["remote", "add", "acme", "file:///elsewhere/other.git"],
    );
    let remotes = common::git_in(&clone, &["remote", "-v"]);
    let before = manifest(&ws);

    let refusal = refused(&place(&ws, OLD), State::NameTaken);

    assert_untouched(&ws, &before);
    assert!(!common::under(&ws, NEW).exists());
    assert_eq!(common::git_in(&clone, &["remote", "-v"]), remotes);

    let printed: Vec<&str> = refusal
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("git "))
        .collect();
    assert_eq!(printed.len(), 1, "{refusal}");
    let line = printed[0].replace("<r>", "renamed");
    let ran = crate::common::cleared_env::command("sh")
        .args(["-c", &line])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{line}: {}", stderr(&ran));

    let again = place(&ws, OLD);
    assert!(again.status.success(), "{}", stderr(&again));
    assert!(common::under(&ws, NEW).join(".git").exists());
}
