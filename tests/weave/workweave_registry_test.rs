//! Tests for the workweave index a project clone keeps.
//!
//! Covers the acceptance criteria added by the workweave-addressing
//! design (§5): create-records / delete-removes / marker round-trip
//! guard, doctor's prune / adopt / tracked-index findings, and
//! per-workweave placement.

use assert_cmd::Command;
use predicates::prelude::*;
use std::path::{Path, PathBuf};

use crate::common;
use repoweave::refusal::RefusalKind;

fn rwv() -> Command {
    common::rwv()
}

fn init_repo_with_commit(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "--initial-branch=main"]);
    common::git_in(path, &["config", "user.email", "test@test.com"]);
    common::git_in(path, &["config", "user.name", "Test"]);
    std::fs::write(path.join("README"), "init").unwrap();
    common::git_in(path, &["add", "."]);
    common::git_in(path, &["commit", "-m", "initial"]);
}

/// Build a minimal workspace with a single project + one repo.
fn make_workspace(tmp: &Path, project: &str) -> PathBuf {
    let ws = tmp.join("ws");
    let repo_path = ws.join("github/org/repo");
    init_repo_with_commit(&repo_path);

    let project_dir = ws.join("projects").join(project);
    std::fs::create_dir_all(&project_dir).unwrap();

    let manifest = format!(
        r#"history = "linear"
[repositories."github/org/repo"]
type = "git"
url = "file://{repo}"
branch = "main"
role = "owned"
"#,
        repo = common::url_path(&repo_path)
    );
    std::fs::write(project_dir.join("rwv.toml"), manifest).unwrap();
    common::make_project_repo(&project_dir);

    ws
}

fn index_path(ws: &Path, project: &str) -> PathBuf {
    common::index_file_of(ws.join("projects").join(project))
}

fn read_index(ws: &Path, project: &str) -> serde_json::Value {
    let text = std::fs::read_to_string(index_path(ws, project)).expect("index must exist");
    serde_json::from_str(&text).expect("index must parse")
}

// ---------------------------------------------------------------------------
// create-records / delete-removes
// ---------------------------------------------------------------------------

#[test]
fn create_records_workweave_in_the_index() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");

    let weaveroot = tmp.path().join(".workweaves");
    std::fs::create_dir_all(&weaveroot).unwrap();

    rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .success();

    let idx = read_index(&ws, "web-app");
    assert!(
        idx.get("basedir").is_none(),
        "a basedir nobody set is the compiled-in default and is not written: {idx}"
    );
    assert_eq!(
        idx["workweaves"]["feat"]["parent"].as_str().unwrap(),
        repoweave::path_spelling::resolve(&ws)
            .unwrap()
            .to_string_lossy(),
        "a workweave created from the primary records the primary as its parent"
    );
    let recorded_path = idx["workweaves"]["feat"]["path"]
        .as_str()
        .unwrap()
        .to_string();
    let ww_dir = weaveroot.join("web-app--feat");
    assert_eq!(
        recorded_path,
        repoweave::path_spelling::resolve(&ww_dir)
            .unwrap_or_else(|_| ww_dir.clone())
            .to_string_lossy()
    );
}

// The container is recorded in the same canonical form as the placements under
// it. macOS reproduces this for free — `tempfile` hands out a path under `/var`,
// which is a symlink to `/private/var` — so an explicit symlink is what makes
// the same assertion bite on Linux instead of only in CI.

#[test]
fn a_symlinked_container_is_recorded_canonicalized() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");

    let real = tmp.path().join("real-container");
    std::fs::create_dir_all(&real).unwrap();
    let link = tmp.path().join("link-container");
    repoweave::symlink::create(&real, &link, repoweave::symlink::LinkTarget::Directory).unwrap();

    rwv()
        .args([
            "workweave",
            "set-default-create-basedir",
            "--project",
            "web-app",
            &link.to_string_lossy(),
        ])
        .current_dir(&ws)
        .assert()
        .success();

    rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .success();

    let idx = read_index(&ws, "web-app");
    let container = idx["basedir"].as_str().unwrap();
    assert_eq!(
        container,
        repoweave::path_spelling::resolve(&real)
            .unwrap()
            .to_string_lossy()
    );

    let placement = idx["workweaves"]["feat"]["path"].as_str().unwrap();
    assert!(
        repoweave::path_spelling::CanonicalPath::of(std::path::Path::new(container)).contains(
            &repoweave::path_spelling::CanonicalPath::of(std::path::Path::new(placement))
        ),
        "placement {placement} must sit under the recorded container {container}"
    );
}

#[test]
fn set_container_records_a_symlinked_path_canonicalized() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");

    let real = tmp.path().join("real-container");
    std::fs::create_dir_all(&real).unwrap();
    let link = tmp.path().join("link-container");
    repoweave::symlink::create(&real, &link, repoweave::symlink::LinkTarget::Directory).unwrap();

    rwv()
        .args([
            "workweave",
            "set-default-create-basedir",
            "--project",
            "web-app",
        ])
        .arg(&link)
        .current_dir(&ws)
        .assert()
        .success();

    let idx = read_index(&ws, "web-app");
    assert_eq!(
        idx["basedir"].as_str().unwrap(),
        repoweave::path_spelling::resolve(&real)
            .unwrap()
            .to_string_lossy()
    );
}

#[test]
fn delete_removes_registry_entry() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");

    let weaveroot = tmp.path().join(".workweaves");
    std::fs::create_dir_all(&weaveroot).unwrap();

    rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .success();
    rwv()
        .args(["workweave", "delete", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .success();

    let idx = read_index(&ws, "web-app");
    assert!(
        idx["workweaves"].get("feat").is_none(),
        "delete must remove the registry entry"
    );
}

#[test]
fn delete_refuses_when_marker_round_trip_fails() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");

    let weaveroot = tmp.path().join(".workweaves");
    std::fs::create_dir_all(&weaveroot).unwrap();

    rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .success();

    // Sabotage the marker: rewrite `primary` to a foreign path.
    let ww_dir = weaveroot.join("web-app--feat");
    let marker_path = ww_dir.join(".rwv-workweave");
    let marker = std::fs::read_to_string(&marker_path).unwrap();
    let foreign = "/tmp/does-not-belong-here";
    let mut sabotaged: serde_json::Value = serde_json::from_str(&marker).unwrap();
    sabotaged["primary"] = serde_json::Value::String(foreign.to_string());
    std::fs::write(
        &marker_path,
        serde_json::to_string_pretty(&sabotaged).unwrap(),
    )
    .unwrap();

    // Delete must refuse: the marker no longer round-trips.
    rwv()
        .args(["workweave", "delete", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .failure()
        .stderr(predicate::str::contains("primary").or(predicate::str::contains("foreign")));

    // The directory must survive an aborted delete.
    assert!(ww_dir.exists());
}

// ---------------------------------------------------------------------------
// list uses the registry (missing index → empty)
// ---------------------------------------------------------------------------

#[test]
fn list_returns_empty_when_no_registry() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");

    // No workweave create ran; no `.rwv-workweave-index` should exist.
    assert!(!index_path(&ws, "web-app").exists());

    rwv()
        .args(["workweave", "list", "--project", "web-app"])
        .current_dir(&ws)
        .assert()
        .success()
        .stdout("");
}

// ---------------------------------------------------------------------------
// doctor: prune stale, adopt orphan
// ---------------------------------------------------------------------------

/// A workweave whose directory is removed by hand leaves its registrations
/// in the project clone: doctor keeps them and the entry, naming the delete,
/// which drops both.
#[test]
fn a_workweave_removed_by_hand_keeps_its_entry_until_it_is_deleted() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");

    let weaveroot = tmp.path().join(".workweaves");
    std::fs::create_dir_all(&weaveroot).unwrap();

    rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .success();

    let ww_dir = weaveroot.join("web-app--feat");
    std::fs::remove_dir_all(&ww_dir).unwrap();

    rwv()
        .args(["doctor", "--fix"])
        .current_dir(&ws)
        .assert()
        .stdout(predicate::str::contains(
            "`rwv workweave delete feat --project web-app`",
        ))
        .stdout(predicate::str::contains("pruned stale registry entry").not());
    assert!(read_index(&ws, "web-app")["workweaves"]
        .get("feat")
        .is_some());

    rwv()
        .args(["workweave", "delete", "feat", "--project", "web-app"])
        .current_dir(&ws)
        .assert()
        .success();
    assert!(read_index(&ws, "web-app")["workweaves"]
        .get("feat")
        .is_none());
}

/// An entry whose directory is gone and that the project clone registers
/// nothing inside of is pruned by doctor --fix.
#[test]
fn doctor_fix_prunes_stale_registry_entry() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");

    let weaveroot = tmp.path().join(".workweaves");
    std::fs::create_dir_all(&weaveroot).unwrap();

    rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .success();

    let ww_dir = weaveroot.join("web-app--feat");
    std::fs::remove_dir_all(&ww_dir).unwrap();
    common::git_in(ws.join("projects/web-app"), &["worktree", "prune"]);

    rwv()
        .args(["doctor"])
        .current_dir(&ws)
        .assert()
        .stdout(predicate::str::contains("stale-registry-entry"));

    rwv()
        .args(["doctor", "--fix"])
        .current_dir(&ws)
        .assert()
        .stdout(predicate::str::contains(
            "[fixed] core: pruned stale registry entry",
        ));

    let idx = read_index(&ws, "web-app");
    assert!(idx["workweaves"].get("feat").is_none());
}

#[test]
fn doctor_fix_adopts_unregistered_workweave() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");

    let weaveroot = tmp.path().join(".workweaves");
    std::fs::create_dir_all(&weaveroot).unwrap();

    rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .success();

    // Delete the registry entry (simulating a workspace whose index was
    // wiped or predates the registry). The workweave dir stays.
    let idx_p = index_path(&ws, "web-app");
    let mut idx: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&idx_p).unwrap()).unwrap();
    idx["workweaves"] = serde_json::json!({});
    std::fs::write(&idx_p, serde_json::to_string_pretty(&idx).unwrap()).unwrap();

    // Doctor without --fix must surface the unregistered workweave.
    rwv()
        .args(["doctor"])
        .current_dir(&ws)
        .assert()
        .stdout(predicate::str::contains(
            "not recorded in the workweave index",
        ));

    // Doctor with --fix must adopt it.
    rwv()
        .args(["doctor", "--fix"])
        .current_dir(&ws)
        .assert()
        .stdout(predicate::str::contains("[fixed] core: adopted workweave"));

    let idx = read_index(&ws, "web-app");
    assert!(
        idx["workweaves"].get("feat").is_some(),
        "adopt must add the entry back to the registry"
    );
}

/// Every `kind` `rwv doctor --json` raises in `ws`, sorted, with the sub-kind
/// key appended for the findings that carry one — the token an operator would
/// key a remedy off.
fn doctor_kinds(ws: &Path) -> Vec<String> {
    let out = rwv()
        .args(["doctor", "--json"])
        .current_dir(ws)
        .output()
        .expect("rwv should run");
    let doc: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("`--json` must emit parseable JSON");
    let mut kinds: Vec<String> = doc["violations"]
        .as_array()
        .expect("`violations` must be present")
        .iter()
        .map(|v| {
            let kind = v["kind"].as_str().expect("a violation carries a kind");
            match v["sub_kind"].as_object().and_then(|o| o.keys().next()) {
                Some(sub) => format!("{kind}/{sub}"),
                None => kind.to_owned(),
            }
        })
        .collect();
    kinds.sort();
    kinds
}

/// A `.rwv-workweave-index` that does not parse is reported as itself, not as
/// the `unregistered-workweave` whose named repair reads the same file.
///
/// Two arms over one fixture, differing only in whether the index parses. The
/// first is the control: the same workweave, the same empty registry, an index
/// that parses — `unregistered-workweave`, and `--fix` performs the adoption
/// it names. Without it a scan that reported nothing at all would satisfy the
/// second arm's absence assertion. In the second arm `--fix` rebuilds the
/// index from the workweave's marker, as the adoption recorded it.
#[test]
fn an_unparseable_index_reports_itself_and_doctor_fix_rebuilds_it() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");

    let weaveroot = tmp.path().join(".workweaves");
    std::fs::create_dir_all(&weaveroot).unwrap();

    rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .success();

    let idx_p = index_path(&ws, "web-app");
    let recorded = std::fs::read_to_string(&idx_p).unwrap();

    let mut emptied: serde_json::Value = serde_json::from_str(&recorded).unwrap();
    emptied["workweaves"] = serde_json::json!({});
    std::fs::write(&idx_p, serde_json::to_string_pretty(&emptied).unwrap()).unwrap();

    let control = doctor_kinds(&ws);
    assert!(
        control.contains(&"workweave-tree-integrity/unregistered-workweave".to_string()),
        "an index that parses and records nothing must report the orphan: {control:?}"
    );
    assert!(
        !control.contains(&"unreadable-workweave-index".to_string()),
        "and must not report an unreadable index: {control:?}"
    );
    rwv()
        .args(["doctor", "--fix"])
        .current_dir(&ws)
        .assert()
        .stdout(predicate::str::contains("[fixed] core: adopted workweave"));
    let emptied_then_adopted: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&idx_p).unwrap()).unwrap();

    std::fs::write(&idx_p, "{ this is not json").unwrap();

    let kinds = doctor_kinds(&ws);
    assert!(
        kinds.contains(&"unreadable-workweave-index".to_string()),
        "an index that does not parse must name the parse failure: {kinds:?}"
    );
    assert!(
        !kinds.contains(&"workweave-tree-integrity/unregistered-workweave".to_string()),
        "and must not also report the orphan, whose repair reads the same file: {kinds:?}"
    );

    rwv().args(["doctor"]).current_dir(&ws).assert().stdout(
        predicate::str::contains("workweave index does not parse")
            .and(predicate::str::contains("not recorded in the workweave index").not()),
    );

    rwv()
        .args(["doctor", "--fix"])
        .current_dir(&ws)
        .assert()
        .stdout(
            predicate::str::contains(
                "[fixed] core: unreadable-workweave-index of project `web-app`: rebuilt it \
                 listing 1 workweave(s) the project clone's checkouts hold: feat",
            )
            .and(predicate::str::contains("[fixed] core: adopted workweave").not()),
        );
    let rebuilt: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&idx_p).unwrap()).unwrap();
    assert_eq!(
        rebuilt["workweaves"], emptied_then_adopted["workweaves"],
        "--fix rebuilds the index the workweave on disk records"
    );
}

/// An index naming a field this rwv does not know was written by a newer
/// rwv: every verb that reads it refuses naming the upgrade, and `rwv doctor
/// --fix` reports it and leaves it as it is, where it rebuilds a malformed one.
#[test]
fn an_index_a_newer_rwv_wrote_is_reported_and_not_rebuilt() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .success();
    let idx_p = index_path(&ws, "web-app");
    let mut held: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&idx_p).unwrap()).unwrap();
    held["basedir"] = serde_json::json!(tmp.path().join("seats"));
    held["later-field"] = serde_json::json!({"kept": true});
    let newer = serde_json::to_string_pretty(&held).unwrap();
    std::fs::write(&idx_p, &newer).unwrap();

    let out = rwv()
        .args(["doctor", "--json"])
        .current_dir(&ws)
        .output()
        .unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        doc["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| { v["kind"] == "unreadable-workweave-index" && v["sub_kind"] == "newer" }),
        "{doc:#}"
    );
    rwv()
        .args(["workweave", "list", "--project", "web-app"])
        .current_dir(&ws)
        .assert()
        .failure()
        .stderr(predicate::str::contains("later-field"))
        .stderr(predicate::str::contains("written by a newer rwv"));
    rwv()
        .args(["doctor", "--fix"])
        .current_dir(&ws)
        .assert()
        .stdout(predicate::str::contains("rebuilt it").not())
        .stdout(predicate::str::contains("written by a newer rwv"));
    assert_eq!(
        std::fs::read_to_string(&idx_p).unwrap(),
        newer,
        "`rwv doctor --fix` leaves a newer rwv's index as it is"
    );
}

/// A marker naming a field this rwv does not know was written by a newer rwv:
/// a verb run in the workweave refuses naming the upgrade rather than
/// restoring the marker from the index, and `rwv doctor --fix` reports it and
/// leaves it as it is.
#[test]
fn a_marker_a_newer_rwv_wrote_refuses_and_nothing_rewrites_it() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .success();
    let seat = tmp.path().join(".workweaves").join("web-app--feat");
    let marker = seat.join(".rwv-workweave");
    let mut held: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
    held["later-field"] = serde_json::json!("kept");
    let newer = serde_json::to_string_pretty(&held).unwrap();
    std::fs::write(&marker, &newer).unwrap();

    rwv()
        .arg("status")
        .current_dir(&seat)
        .assert()
        .failure()
        .stderr(predicate::str::contains("later-field"))
        .stderr(predicate::str::contains("written by a newer rwv"));
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), newer);

    let out = rwv()
        .args(["doctor", "--json"])
        .current_dir(&ws)
        .output()
        .unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let unreadable = doc["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| {
            v["kind"] == "workweave-tree-integrity"
                && v["sub_kind"].get("unreadable-marker").is_some()
        })
        .count();
    assert_eq!(unreadable, 1, "one finding per marker: {doc:#}");

    rwv()
        .args(["doctor", "--fix"])
        .current_dir(&ws)
        .assert()
        .stdout(predicate::str::contains("written by a newer rwv").count(1));
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap(),
        newer,
        "`rwv doctor --fix` leaves a newer rwv's marker as it is"
    );
}

/// A malformed index is not rebuilt while a workweave the rebuild would list
/// holds a marker a newer rwv wrote: the rebuild would drop that workweave.
#[test]
fn a_malformed_index_is_not_rebuilt_past_a_marker_a_newer_rwv_wrote() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    for name in ["feat", "other"] {
        rwv()
            .args(["workweave", "create", "--project", "web-app", name])
            .current_dir(&ws)
            .assert()
            .success();
    }
    let marker = tmp
        .path()
        .join(".workweaves")
        .join("web-app--feat")
        .join(".rwv-workweave");
    let mut held: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
    held["later-field"] = serde_json::json!("kept");
    std::fs::write(&marker, serde_json::to_string_pretty(&held).unwrap()).unwrap();
    let idx_p = index_path(&ws, "web-app");
    std::fs::write(&idx_p, "{ this is not json").unwrap();

    rwv()
        .args(["doctor", "--fix"])
        .current_dir(&ws)
        .assert()
        .stdout(predicate::str::contains("rebuilt it").not());
    assert_eq!(
        std::fs::read_to_string(&idx_p).unwrap(),
        "{ this is not json",
        "the index is left for the newer rwv, not rebuilt without `feat`"
    );
}

/// A workweave created under `seats`, away from the default basedir, whose
/// project then holds the index an earlier release kept: at the old path,
/// recording `container`, with the workweave's marker naming no workweave.
fn earlier_release_index(tmp: &Path, container: Option<&Path>) -> (PathBuf, PathBuf) {
    let ws = make_workspace(tmp, "web-app");
    let seats = tmp.join("seats");
    rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .arg("--basedir")
        .arg(&seats)
        .current_dir(&ws)
        .assert()
        .success();
    let seat = seats.join("web-app--feat");
    let project_dir = ws.join("projects/web-app");
    std::fs::remove_file(index_path(&ws, "web-app")).unwrap();
    let mut old = serde_json::json!({
        "workweaves": { "feat": seat },
        "receipts": [],
    });
    if let Some(container) = container {
        old["container"] = serde_json::json!(container);
    }
    std::fs::write(
        common::old_path_index_of(&project_dir),
        serde_json::to_string_pretty(&old).unwrap(),
    )
    .unwrap();
    std::fs::write(
        seat.join(".rwv-workweave"),
        serde_json::to_string(&serde_json::json!({
            "primary": ws,
            "project": "web-app",
            "parent": ws,
        }))
        .unwrap(),
    )
    .unwrap();
    (ws, seats)
}

/// The rehearsal's primary `rwv doctor --migrate` on a 0.25.0 weave whose
/// workweaves live in a container of their own, then `rwv workweave create`:
/// the new workweave goes where the earlier release put them, not beside the
/// primary.
#[test]
fn the_rebuild_carries_the_earlier_release_container_into_the_basedir() {
    let tmp = common::tempdir().unwrap();
    let seats = tmp.path().join("seats");
    let (ws, seats) = earlier_release_index(tmp.path(), Some(&seats));

    let migrated = rwv()
        .args(["doctor", "--migrate"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(
        migrated.status.success(),
        "{}",
        common::cli::describe(&migrated)
    );
    let stdout = String::from_utf8_lossy(&migrated.stdout);
    let carried = repoweave::path_spelling::resolve(&seats).unwrap();
    assert!(
        stdout.contains(&format!("new workweaves go in {}", carried.display())),
        "{stdout}"
    );
    assert_eq!(
        read_index(&ws, "web-app")["basedir"].as_str(),
        Some(carried.to_string_lossy().as_ref())
    );

    rwv()
        .args(["workweave", "create", "--project", "web-app", "fresh"])
        .current_dir(&ws)
        .assert()
        .success();
    assert!(seats.join("web-app--fresh").is_dir());
    assert!(!tmp.path().join(".workweaves/web-app--fresh").exists());
}

/// An index whose basedir nothing can tell: the rebuild says where new
/// workweaves will go and prints the line that records the directory the
/// existing ones stand in, which, run as printed, sends the next one there.
#[test]
fn a_rebuild_that_cannot_know_the_basedir_prints_the_line_that_records_it() {
    let tmp = common::tempdir().unwrap();
    let (ws, seats) = earlier_release_index(tmp.path(), None);

    let migrated = rwv()
        .args(["doctor", "--migrate"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(
        migrated.status.success(),
        "{}",
        common::cli::describe(&migrated)
    );
    let stdout = String::from_utf8_lossy(&migrated.stdout);
    assert!(
        stdout.contains("no basedir was recorded, so new workweaves are created in"),
        "{stdout}"
    );
    let line = stdout
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("rwv -C") && line.contains("set-default-create-basedir"))
        .unwrap_or_else(|| panic!("no basedir line in:\n{stdout}"));
    assert!(
        line.contains(&repoweave::path_spelling::command_word(
            &repoweave::path_spelling::resolve(&seats).unwrap()
        )),
        "{line}"
    );
    let ran = common::run_advised(line, &ws);
    assert!(ran.status.success(), "{}", common::cli::describe(&ran));

    rwv()
        .args(["workweave", "create", "--project", "web-app", "fresh"])
        .current_dir(&ws)
        .assert()
        .success();
    assert!(seats.join("web-app--fresh").is_dir());
    assert!(!tmp.path().join(".workweaves/web-app--fresh").exists());
}

#[test]
fn the_index_lives_in_the_clone_and_leaves_the_project_checkout_untouched() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    let project_dir = ws.join("projects").join("web-app");

    rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .success();

    assert!(
        project_dir
            .join(".git")
            .join("rwv-workweave-index")
            .is_file(),
        "the index is kept in the clone's shared directory"
    );
    assert!(
        !common::old_path_index_of(&project_dir).exists(),
        "nothing writes the path earlier releases kept it at"
    );
    assert_eq!(
        common::git_in(&project_dir, &["status", "--porcelain", "--ignored"]),
        "",
        "the project checkout holds no index file, ignored or not"
    );
    assert!(
        !project_dir.join(".gitignore").exists(),
        "no `.gitignore` entry is needed"
    );
}

// ---------------------------------------------------------------------------
// RWV_WORKWEAVE_DIR is inert
// ---------------------------------------------------------------------------

#[test]
fn env_var_no_longer_steers_placement_or_output() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");

    // A container distinct from the compiled-in default. If the env var
    // still had any effect, the workweave would land here instead.
    let decoy = tmp.path().join("decoy-container");
    std::fs::create_dir_all(&decoy).unwrap();

    let assert = rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .env("RWV_WORKWEAVE_DIR", &decoy)
        .current_dir(&ws)
        .assert()
        .success();
    let stderr = String::from_utf8_lossy(&assert.get_output().stderr);
    assert!(
        !stderr.to_lowercase().contains("rwv_workweave_dir"),
        "the retired env var must not appear in output: {stderr}"
    );

    assert!(
        decoy.read_dir().unwrap().next().is_none(),
        "RWV_WORKWEAVE_DIR must not steer placement — the decoy container it named must stay empty"
    );

    let idx = read_index(&ws, "web-app");
    let recorded_path = PathBuf::from(idx["workweaves"]["feat"]["path"].as_str().unwrap());
    let default_container =
        repoweave::path_spelling::resolve(&repoweave::workweave_index::default_basedir(&ws))
            .unwrap();
    assert_eq!(
        recorded_path.parent().unwrap(),
        default_container,
        "workweave must land under the compiled-in default container"
    );
}

// ---------------------------------------------------------------------------
// per-workweave placement (--dir override)
// ---------------------------------------------------------------------------

#[test]
fn per_workweave_dir_override_lands_and_records_absolute_path() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");

    let alt = tmp.path().join("alt-container");
    std::fs::create_dir_all(&alt).unwrap();
    let custom = alt.join("custom-name");

    rwv()
        .args([
            "workweave",
            "create",
            "--project",
            "web-app",
            "feat",
            "--dir",
            &custom.to_string_lossy(),
        ])
        .current_dir(&ws)
        .assert()
        .success();

    assert!(custom.exists(), "workweave must land at --dir path");
    assert!(custom.join(".rwv-workweave").exists());

    let idx = read_index(&ws, "web-app");
    let recorded_path = idx["workweaves"]["feat"]["path"].as_str().unwrap();
    let expected = repoweave::path_spelling::resolve(&custom)
        .unwrap_or_else(|_| custom.clone())
        .to_string_lossy()
        .into_owned();
    assert_eq!(recorded_path, expected);

    // Even though the workweave lives outside the container, list / delete
    // work via the registry.
    rwv()
        .args(["workweave", "list", "--project", "web-app"])
        .current_dir(&ws)
        .assert()
        .success()
        .stdout(predicate::str::contains("feat"));

    rwv()
        .args(["workweave", "delete", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .success();
    assert!(!custom.exists());
}

/// A workweave made with `--dir` in a directory whose name does not spell
/// its name stays a workweave of its project however its index entry is lost:
/// the rebuild of an unreadable index lists it, doctor reports it when the
/// index parses and lacks it and `--fix` adopts it, and a verb run inside it
/// lists it on its own. Each exit is run as its text prints it.
#[test]
fn a_dir_workweave_named_otherwise_than_its_directory_survives_a_lost_entry() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    let far = tmp.path().join("elsewhere").join("xyz");
    rwv()
        .args([
            "workweave",
            "create",
            "--project",
            "web-app",
            "far",
            "--dir",
        ])
        .arg(&far)
        .current_dir(&ws)
        .assert()
        .success();
    let idx_p = index_path(&ws, "web-app");
    let lists_far = || {
        let path = read_index(&ws, "web-app")["workweaves"]["far"]["path"]
            .as_str()
            .map(PathBuf::from);
        path.is_some_and(|path| {
            repoweave::path_spelling::resolve(&path).unwrap()
                == repoweave::path_spelling::resolve(&far).unwrap()
        })
    };
    let run_printed = |text: &str, needle: &str| {
        let line = text
            .lines()
            .map(str::trim)
            .find(|line| line.starts_with("rwv ") && line.contains(needle))
            .unwrap_or_else(|| panic!("no `{needle}` line printed:\n{text}"));
        let words = shell_words(line);
        let out = rwv().args(&words[1..]).current_dir(&far).output().unwrap();
        assert!(
            out.status.success(),
            "{line}:\n{}",
            common::cli::describe(&out)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };

    std::fs::write(&idx_p, "garbage{").unwrap();
    let out = rwv().args(["status"]).current_dir(&far).output().unwrap();
    let printed = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let fixed = run_printed(&printed, "doctor --fix");
    assert!(fixed.contains("checkouts hold: far"), "{fixed}");
    assert!(lists_far(), "the rebuild must list `far`");

    let mut emptied = read_index(&ws, "web-app");
    emptied["workweaves"] = serde_json::json!({});
    std::fs::write(&idx_p, serde_json::to_string_pretty(&emptied).unwrap()).unwrap();
    assert!(
        doctor_kinds(&ws).contains(&"workweave-tree-integrity/unregistered-workweave".to_string())
    );
    rwv()
        .args(["doctor", "--fix"])
        .current_dir(&ws)
        .assert()
        .success()
        .stdout(predicate::str::contains("adopted workweave `far`"));
    assert!(lists_far(), "doctor --fix must adopt `far`");

    std::fs::write(&idx_p, serde_json::to_string_pretty(&emptied).unwrap()).unwrap();
    let out = rwv().args(["status"]).current_dir(&far).output().unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("listed workweave `far`"),
        "{}",
        common::cli::describe(&out)
    );
    assert!(lists_far(), "a verb run inside must list `far`");

    rwv()
        .args(["workweave", "delete", "--project", "web-app", "far"])
        .current_dir(&ws)
        .assert()
        .success();
    assert!(!far.exists());
}

/// A marker written before markers carried their workweave's name refuses
/// every verb run inside it, naming the migration, which runs from there and
/// takes the name the project's index records.
#[test]
fn a_marker_without_a_name_takes_the_one_its_index_records() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    let far = tmp.path().join("elsewhere").join("xyz");
    rwv()
        .args([
            "workweave",
            "create",
            "--project",
            "web-app",
            "far",
            "--dir",
        ])
        .arg(&far)
        .current_dir(&ws)
        .assert()
        .success();
    let marker = far.join(".rwv-workweave");
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
    json.as_object_mut().unwrap().remove("name").unwrap();
    std::fs::write(&marker, serde_json::to_string_pretty(&json).unwrap()).unwrap();

    let out = rwv().args(["status"]).current_dir(&far).output().unwrap();
    let refusal = common::cli::refused(&out, RefusalKind::Unmigrated);
    assert!(refusal.contains("rwv doctor --migrate"), "{refusal}");
    assert_eq!(marker_name(&far), None, "a refusing verb writes nothing");

    let out = rwv()
        .args(["doctor", "--migrate"])
        .current_dir(&far)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(marker_name(&far).as_deref(), Some("far"));
}

fn weave_an_earlier_release_left(ws: &Path, tmp: &Path, listed: &[&str]) -> [PathBuf; 3] {
    common::earlier_release_weave(ws, tmp, "web-app", listed)
}

fn marker_name(dir: &Path) -> Option<String> {
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join(".rwv-workweave")).unwrap())
            .unwrap();
    json["name"].as_str().map(str::to_owned)
}

fn listed_workweaves(ws: &Path) -> Vec<String> {
    let out = rwv()
        .args(["workweave", "list", "--project", "web-app"])
        .current_dir(ws)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| !line.starts_with("target:"))
        .map(|line| line.split('\t').next().unwrap_or(line).trim().to_owned())
        .collect()
}

/// One `rwv doctor --migrate` names every workweave an earlier release left
/// from the index that release kept, `--dir` ones included, writes the index
/// the clone keeps and removes the old one: driven once from the primary and
/// once from inside the nested workweave, which refuses every other verb.
#[test]
fn one_doctor_migrate_names_every_workweave_from_the_index_an_earlier_release_kept() {
    for from_inside in [false, true] {
        let tmp = common::tempdir().unwrap();
        let ws = make_workspace(tmp.path(), "web-app");
        let dirs = weave_an_earlier_release_left(&ws, tmp.path(), &["ww", "far", "nest"]);

        let out = rwv()
            .args(["status"])
            .current_dir(&dirs[1])
            .output()
            .unwrap();
        let refusal = common::cli::refused(&out, RefusalKind::Unmigrated);
        assert!(refusal.contains("rwv doctor --migrate"), "{refusal}");

        let from = if from_inside { &dirs[2] } else { &ws };
        let out = rwv()
            .args(["doctor", "--migrate"])
            .current_dir(from)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", common::cli::describe(&out));
        for (dir, name) in dirs.iter().zip(["ww", "far", "nest"]) {
            assert_eq!(marker_name(dir).as_deref(), Some(name), "{}", dir.display());
            let out = rwv().args(["status"]).current_dir(dir).output().unwrap();
            assert!(out.status.success(), "{}", common::cli::describe(&out));
        }
        assert_eq!(listed_workweaves(&ws), ["far", "nest", "ww"]);
        assert!(!ws.join("projects/web-app/.rwv-workweave-index").exists());

        let again = rwv()
            .args(["doctor", "--migrate"])
            .current_dir(from)
            .output()
            .unwrap();
        assert!(again.status.success(), "{}", common::cli::describe(&again));
        assert!(
            String::from_utf8_lossy(&again.stdout).contains("nothing from an earlier release"),
            "{}",
            common::cli::describe(&again)
        );
    }
}

/// A workweave an earlier release left that no index records is withheld by
/// `--migrate`: one run migrates the rest, the index included, lists it with
/// the verb that names it, and fails; plain `rwv doctor` reports the root
/// with the same verb, and not as unmigrated state.
#[test]
fn a_workweave_no_record_names_is_withheld_while_the_rest_migrates() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    let dirs = weave_an_earlier_release_left(&ws, tmp.path(), &["ww", "nest"]);
    let far = &dirs[1];

    let out = rwv()
        .args(["doctor", "--migrate"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    let printed = String::from_utf8_lossy(&out.stdout);
    let withheld = printed
        .lines()
        .skip_while(|line| !line.starts_with("[withheld] marker-name: "))
        .nth(1)
        .unwrap_or_else(|| panic!("no withheld marker-name line:\n{printed}"));
    assert!(
        withheld.contains("workweave create <name> --project web-app --dir"),
        "{withheld}"
    );
    assert_eq!(marker_name(far), None);
    assert_eq!(marker_name(&dirs[0]).as_deref(), Some("ww"));
    assert_eq!(marker_name(&dirs[2]).as_deref(), Some("nest"));
    assert!(
        !ws.join("projects/web-app/.rwv-workweave-index").exists(),
        "the index moved in the same run"
    );

    let out = rwv().args(["doctor"]).current_dir(&ws).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        !text.contains("unmigrated"),
        "a root no record names is not unmigrated state:\n{text}"
    );
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| line.contains("workweave create"))
        .unwrap_or_else(|| panic!("no naming verb printed:\n{text}"));
    assert!(line.contains("--project web-app"), "{line}");
}

/// A workweave directory renamed by hand: `rwv doctor --all --fix` records
/// its checkouts where they stand instead of pruning them, and lists it under
/// its marker's name. What a checkout had marked for its next commit stays.
#[test]
fn a_workweave_moved_by_hand_is_recorded_where_it_stands_under_its_marker_name() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    rwv()
        .args(["workweave", "create", "--project", "web-app", "ww"])
        .current_dir(&ws)
        .assert()
        .success();
    let was = tmp.path().join(".workweaves").join("web-app--ww");
    let now = tmp.path().join(".workweaves").join("web-app--zz");
    let checkout = now.join("projects/web-app");
    std::fs::write(was.join("projects/web-app/staged.txt"), "staged\n").unwrap();
    common::git_in(was.join("projects/web-app"), &["add", "staged.txt"]);
    std::fs::rename(&was, &now).unwrap();

    let out = rwv()
        .args(["doctor", "--all", "--fix", "--project", "web-app"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(
        !String::from_utf8_lossy(&out.stdout)
            .lines()
            .any(|line| line.contains("stale-checkout-registration") && line.ends_with("pruned")),
        "{}",
        common::cli::describe(&out)
    );

    let listed = read_index(&ws, "web-app")["workweaves"]["ww"]["path"]
        .as_str()
        .map(PathBuf::from)
        .expect("the workweave stays listed as `ww`");
    assert_eq!(
        repoweave::path_spelling::resolve(&listed).unwrap(),
        repoweave::path_spelling::resolve(&now).unwrap()
    );
    assert!(read_index(&ws, "web-app")["workweaves"].get("zz").is_none());
    assert_eq!(
        common::git_in(&checkout, &["status", "--porcelain"]).trim(),
        "A  staged.txt"
    );
    for repo in [checkout.clone(), now.join("github/org/repo")] {
        let listed = common::git_in(&repo, &["worktree", "list", "--porcelain"]);
        assert!(!listed.contains("prunable"), "{listed}");
    }
    let out = rwv().args(["status"]).current_dir(&now).output().unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
}

/// Two markers claiming one name: `rwv doctor --fix` adopts neither over the
/// other however often it runs, `workweave delete <name>` deletes nothing,
/// and the verb each refusal prints, run verbatim, names the other one.
#[test]
fn a_name_two_markers_claim_is_neither_adopted_nor_deleted_until_one_is_named_otherwise() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    let create = |name: &str, dir: Option<&Path>| {
        let mut cmd = rwv();
        cmd.args(["workweave", "create", "--project", "web-app", name]);
        if let Some(dir) = dir {
            cmd.arg("--dir").arg(dir);
        }
        cmd.current_dir(&ws).assert().success();
    };
    create("a", None);
    let a = tmp.path().join(".workweaves").join("web-app--a");
    let b = tmp.path().join("elsewhere").join("b");
    create("b", Some(&b));
    let mut index = read_index(&ws, "web-app");
    index["workweaves"].as_object_mut().unwrap().remove("b");
    std::fs::write(
        index_path(&ws, "web-app"),
        serde_json::to_string_pretty(&index).unwrap(),
    )
    .unwrap();
    let marker = b.join(".rwv-workweave");
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
    json["name"] = serde_json::json!("a");
    std::fs::write(&marker, serde_json::to_string_pretty(&json).unwrap()).unwrap();
    let recorded_a = || {
        read_index(&ws, "web-app")["workweaves"]["a"]["path"]
            .as_str()
            .map(|path| repoweave::path_spelling::resolve(Path::new(path)).unwrap())
    };
    let a_canonical = repoweave::path_spelling::resolve(&a).ok();

    for _ in 0..2 {
        rwv()
            .args(["doctor", "--fix", "--project", "web-app"])
            .current_dir(&ws)
            .output()
            .unwrap();
        assert_eq!(recorded_a(), a_canonical);
    }
    assert!(
        doctor_kinds(&ws).contains(&"workweave-tree-integrity/duplicate-name".to_string()),
        "{:?}",
        doctor_kinds(&ws)
    );
    let out = rwv().args(["status"]).current_dir(&b).output().unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(recorded_a(), a_canonical);

    let out = rwv()
        .args(["workweave", "delete", "--project", "web-app", "a"])
        .current_dir(&ws)
        .output()
        .unwrap();
    let refusal = common::cli::refused(&out, RefusalKind::RegistryPathDisagreement);
    assert!(a.is_dir() && b.is_dir());
    let line = refusal
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("rwv ") && line.contains("workweave create"))
        .unwrap_or_else(|| panic!("no naming verb printed:\n{refusal}"));
    let words = shell_words(line);
    let out = rwv().args(&words[1..]).current_dir(&ws).output().unwrap();
    assert!(
        out.status.success(),
        "{line}:\n{}",
        common::cli::describe(&out)
    );

    assert_eq!(marker_name(&b).as_deref(), Some("b"));
    assert_eq!(recorded_a(), a_canonical);
    assert_eq!(listed_workweaves(&ws), ["a", "b"]);
}

/// A `cp -a` duplicate of a workweave is a copy its own checkouts prove: the
/// VCS records them in the original. Whatever it holds, `doctor --fix` leaves
/// it, and the command it prints removes it and nothing else.
#[cfg(unix)]
#[test]
fn doctor_fix_leaves_a_copied_workweave_and_names_the_command_that_removes_it() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    rwv()
        .args(["workweave", "create", "--project", "web-app", "a"])
        .current_dir(&ws)
        .assert()
        .success();
    let original = tmp.path().join(".workweaves").join("web-app--a");
    let copy = tmp.path().join(".workweaves").join("web-app--a copy");
    let copied = crate::common::cleared_env::command("cp")
        .arg("-a")
        .arg(&original)
        .arg(&copy)
        .status()
        .unwrap();
    assert!(copied.success());
    let fix = || {
        let out = rwv()
            .args(["doctor", "--fix", "--project", "web-app"])
            .current_dir(&ws)
            .output()
            .unwrap();
        common::cli::describe(&out)
    };

    let member = copy.join("github/org/repo");
    let text = fix();
    assert!(member.join(".git").exists(), "a clean copy stays:\n{text}");
    assert!(text.contains("is a copy: "), "{text}");
    assert!(!text.contains("changed or untracked path(s)"), "{text}");

    let exclude = ws.join("github/org/repo/.git/info/exclude");
    std::fs::write(exclude, "*.env\n").unwrap();
    std::fs::write(member.join("local.env"), "TOKEN=only-here\n").unwrap();
    let text = fix();
    assert!(member.join("local.env").exists(), "{text}");
    assert!(!text.contains("changed or untracked path(s)"), "{text}");

    std::fs::write(member.join("mine.txt"), "mine").unwrap();
    let text = fix();
    assert!(member.join("mine.txt").exists(), "{text}");
    assert!(
        text.contains("holds 1 changed or untracked path(s) (mine.txt)"),
        "{text}"
    );

    assert!(
        text.contains("delete it") && !text.contains("rm -rf"),
        "{text}"
    );
    std::fs::remove_dir_all(&copy).unwrap();
    let kinds = doctor_kinds(&ws);
    assert!(
        !kinds.iter().any(|kind| kind.contains("duplicate-name")),
        "{kinds:?}"
    );
    rwv()
        .args(["status"])
        .current_dir(&original)
        .assert()
        .success();
}

/// A linked checkout of the project clone that no workweave holds, an
/// operator's own, is no workweave: the index rebuild lists none for it, and
/// doctor neither adopts nor reports it, with the index whole or rebuilt.
#[test]
fn an_operators_own_checkout_of_the_project_clone_is_left_alone() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    rwv()
        .args(["workweave", "create", "--project", "web-app", "ww"])
        .current_dir(&ws)
        .assert()
        .success();
    let own = tmp.path().join("own-checkout");
    common::git_in(
        ws.join("projects/web-app"),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "mine",
            &own.to_string_lossy(),
        ],
    );
    let before = read_index(&ws, "web-app");
    for kind in doctor_kinds(&ws) {
        assert!(!kind.starts_with("workweave-tree-integrity"), "{kind}");
    }
    rwv()
        .args(["doctor", "--fix", "--project", "web-app"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert_eq!(read_index(&ws, "web-app"), before);

    std::fs::write(index_path(&ws, "web-app"), "garbage{").unwrap();
    rwv()
        .args(["doctor", "--fix", "--project", "web-app"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert_eq!(listed_workweaves(&ws), ["ww"]);
    assert!(!own.join(".rwv-workweave").exists());
    assert_eq!(
        common::git_in(&own, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "mine"
    );
}

/// A workweave whose branch is gone from the project clone keeps its name
/// and its entry: doctor reports it once, as a project repo on no branch, and
/// `--fix` changes neither its marker nor the index.
#[test]
fn a_workweave_whose_branch_is_gone_is_left_alone_and_reported_once() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    rwv()
        .args(["workweave", "create", "--project", "web-app", "ww"])
        .current_dir(&ws)
        .assert()
        .success();
    let ww = tmp.path().join(".workweaves").join("web-app--ww");
    common::git_in(ww.join("projects/web-app"), &["checkout", "-q", "--detach"]);
    common::git_in(
        ws.join("projects/web-app"),
        &["branch", "-D", "web-app--ww"],
    );
    let index = read_index(&ws, "web-app");
    let marker = std::fs::read_to_string(ww.join(".rwv-workweave")).unwrap();

    let reported: Vec<String> = doctor_kinds(&ws)
        .into_iter()
        .filter(|kind| {
            kind.starts_with("workweave-tree-integrity") || kind.starts_with("alignment")
        })
        .collect();
    assert_eq!(reported, ["alignment"]);
    rwv()
        .args(["doctor", "--fix", "--project", "web-app"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert_eq!(read_index(&ws, "web-app"), index);
    assert_eq!(
        std::fs::read_to_string(ww.join(".rwv-workweave")).unwrap(),
        marker
    );
}

fn shell_words(line: &str) -> Vec<String> {
    line.split_whitespace()
        .map(|word| word.trim_matches('`').to_owned())
        .collect()
}

// ---------------------------------------------------------------------------
// per-workweave basedir (--basedir)
// ---------------------------------------------------------------------------

#[test]
fn basedir_places_one_workweave_under_it_and_records_the_path() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");

    let alt = tmp.path().join("alt-basedir");
    std::fs::create_dir_all(&alt).unwrap();

    rwv()
        .args([
            "workweave",
            "create",
            "--project",
            "web-app",
            "feat",
            "--basedir",
            &alt.to_string_lossy(),
        ])
        .current_dir(&ws)
        .assert()
        .success();

    let placed = alt.join("web-app--feat");
    assert!(
        placed.join(".rwv-workweave").exists(),
        "workweave must land at <basedir>/<project>--<name>"
    );
    let idx = read_index(&ws, "web-app");
    let expected = repoweave::path_spelling::resolve(&placed)
        .unwrap_or_else(|_| placed.clone())
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        idx["workweaves"]["feat"]["path"].as_str().unwrap(),
        expected
    );

    // The override is for one run: the recorded default is untouched.
    rwv()
        .args(["workweave", "create", "--project", "web-app", "next"])
        .current_dir(&ws)
        .assert()
        .success();
    assert!(
        !alt.join("web-app--next").exists(),
        "a later create without --basedir must not reuse the override"
    );
}

/// `--dir` names the workweave's own path and `--basedir` the directory above
/// it; asking for both is refused and nothing is placed.
#[test]
fn basedir_together_with_dir_is_refused() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");

    let dir = tmp.path().join("exact");
    let basedir = tmp.path().join("above");
    std::fs::create_dir_all(&basedir).unwrap();

    let out = rwv()
        .args([
            "workweave",
            "create",
            "--project",
            "web-app",
            "feat",
            "--dir",
            &dir.to_string_lossy(),
            "--basedir",
            &basedir.to_string_lossy(),
        ])
        .current_dir(&ws)
        .output()
        .unwrap();

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr:\n{stderr}");
    assert!(
        stderr.contains("--dir")
            && stderr.contains("--basedir")
            && stderr.contains("cannot be used with"),
        "the refusal must name both flags:\n{stderr}"
    );
    assert!(!dir.exists(), "nothing may be placed at --dir");
    assert!(
        basedir.read_dir().unwrap().next().is_none(),
        "nothing may be placed under --basedir"
    );
}

// ---------------------------------------------------------------------------
// set-default-create-basedir verb
// ---------------------------------------------------------------------------

#[test]
fn set_default_create_basedir_verb_records_the_basedir() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");

    let alt = tmp.path().join("alt-container");
    std::fs::create_dir_all(&alt).unwrap();

    rwv()
        .args([
            "workweave",
            "set-default-create-basedir",
            "--project",
            "web-app",
            &alt.to_string_lossy(),
        ])
        .current_dir(&ws)
        .assert()
        .success();

    let idx = read_index(&ws, "web-app");
    let recorded = idx["basedir"].as_str().unwrap();
    let expected = repoweave::path_spelling::resolve(&alt)
        .unwrap_or_else(|_| alt.clone())
        .to_string_lossy()
        .into_owned();
    assert_eq!(recorded, expected);

    // Subsequent workweave create lands in the recorded container.
    rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .success();

    let expected_ww_dir = alt.join("web-app--feat");
    assert!(expected_ww_dir.exists());
}

/// Held where the first file of the change is staged and killed there: the
/// index is the old one or the new one, never part of either, and typing the verb
/// again ends what was cut short and records the basedir beside the entry.
#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn set_default_create_basedir_killed_in_its_write_leaves_a_whole_index_and_the_next_run_ends_it() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .success();
    let before = read_index(&ws, "web-app");
    let alt = tmp.path().join("alt-container");
    std::fs::create_dir_all(&alt).unwrap();
    let args = [
        "workweave",
        "set-default-create-basedir",
        "--project",
        "web-app",
        alt.to_str().unwrap(),
    ];
    let mut cmd = common::rwv_std();
    cmd.args(args).current_dir(&ws);
    let held = common::pause::Paused::spawn(cmd, "durable-file-staged", &tmp.path().join("pause"))
        .expect("the verb stages a file");

    held.kill();

    let now = read_index(&ws, "web-app");
    assert!(
        now == before || (now["basedir"].is_string() && now["workweaves"] == before["workweaves"]),
        "{now:#}"
    );
    rwv().args(args).current_dir(&ws).assert().success();
    let after = read_index(&ws, "web-app");
    assert!(after["basedir"].is_string(), "{after:#}");
    assert_eq!(after["workweaves"], before["workweaves"]);
    let status = rwv().arg("status").current_dir(&ws).output().unwrap();
    let said = String::from_utf8_lossy(&status.stderr);
    assert!(!said.contains("cut short"), "{said}");
}

/// A recorded name that is not a workweave name is a corrupt index, refused
/// where the index is read: doctor names the file and the name rather than
/// treating the entry as recorded while every reader that needs the name
/// passes over it.
#[test]
fn an_index_recording_an_illegal_workweave_name_is_refused_at_load() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path(), "web-app");
    std::fs::create_dir_all(tmp.path().join(".workweaves")).unwrap();
    rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .current_dir(&ws)
        .assert()
        .success();

    let control = doctor_kinds(&ws);
    assert!(
        !control.contains(&"unreadable-workweave-index".to_string()),
        "the index create wrote reads: {control:?}"
    );

    let idx_p = index_path(&ws, "web-app");
    let mut index: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&idx_p).unwrap()).unwrap();
    let entry = index["workweaves"]["feat"].clone();
    index["workweaves"] = serde_json::json!({ "fe--at": entry });
    std::fs::write(&idx_p, serde_json::to_string_pretty(&index).unwrap()).unwrap();

    let kinds = doctor_kinds(&ws);
    assert!(
        kinds.contains(&"unreadable-workweave-index".to_string()),
        "an index recording an illegal name must not read as an index: {kinds:?}"
    );
    rwv()
        .args(["doctor"])
        .current_dir(&ws)
        .assert()
        .stdout(predicate::str::contains(
            "'fe--at' is not a valid workweave name",
        ));
}
