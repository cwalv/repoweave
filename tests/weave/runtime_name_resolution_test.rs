//! A workweave's runtime name comes from the primary-side registry entry that
//! records its directory, never from the directory's own basename.
//!
//! Two arms, and both fixtures are built by the shipped binary rather than by
//! hand where that is possible at all:
//!
//!   1. **Drifted basename.** `workweave create --dir` places a registered
//!      workweave at a directory whose basename spells a different name than
//!      the registry records. Runtime works, on the recorded name — including
//!      the ephemeral ref a later `rwv member add` mints from inside it.
//!   2. **Unregistered directory.** A marker-bearing directory no entry names
//!      has no name at all. Verbs that act on the identity refuse and route to
//!      the condition; verbs that only report proceed and say what they found.
//!
//! Restore the basename parse in `by_marker` and arm 1 fails on the name it
//! reports and on the ref it mints. Let the absence fall back to the basename
//! and arm 2 fails on both halves at once — the refusals stop refusing and the
//! reports stop reporting.

use assert_cmd::Command;
use std::path::{Path, PathBuf};

use crate::common;

use common::src_scan::{production_lines, SourceLine};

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

/// A workspace with one project (`web-app`) and one manifest repo.
fn make_workspace(tmp: &Path) -> PathBuf {
    let ws = tmp.join("ws");
    let repo_path = ws.join("github/org/repo");
    init_repo_with_commit(&repo_path);

    let project_dir = ws.join("projects/web-app");
    std::fs::create_dir_all(&project_dir).unwrap();
    std::fs::write(
        project_dir.join("rwv.toml"),
        format!(
            "[repositories.\"github/org/repo\"]\ntype = \"git\"\nurl = \"file://{repo}\"\nbranch = \"main\"\nrole = \"owned\"\n",
            repo = common::url_path(&repo_path)
        ),
    )
    .unwrap();
    init_repo_with_commit(&project_dir);
    common::record_trunk(&project_dir);
    ws
}

/// A repo `rwv member add` can add, as the url it is added by.
fn a_member_to_add(base: &Path) -> String {
    let second = base.join("org").join("second");
    init_repo_with_commit(&second);
    common::file_url(&second)
}

fn index_path(ws: &Path) -> PathBuf {
    common::index_file_of(ws.join("projects/web-app"))
}

fn read_index(ws: &Path) -> serde_json::Value {
    let raw = std::fs::read_to_string(index_path(ws)).expect("index should exist after create");
    serde_json::from_str(&raw).expect("index should parse")
}

/// Drop `name`'s placement entry, leaving the directory on disk with its
/// marker and no record naming it. This is the state
/// `WorkweaveTreeIntegrityKind::UnregisteredWorkweave` reports and
/// `rwv doctor --fix` repairs.
fn deregister(ws: &Path, name: &str) {
    let mut index = read_index(ws);
    let removed = index
        .get_mut("workweaves")
        .and_then(|w| w.as_object_mut())
        .and_then(|w| w.remove(name));
    assert!(
        removed.is_some(),
        "fixture: `{name}` must be recorded before this test removes it"
    );
    std::fs::write(index_path(ws), serde_json::to_string(&index).unwrap()).unwrap();
}

/// The `resolution` block of `rwv status --json`.
fn status_resolution(dir: &Path) -> serde_json::Value {
    let out = rwv()
        .args(["status", "--json"])
        .current_dir(dir)
        .output()
        .expect("status should run");
    assert!(
        out.status.success(),
        "status --json must succeed in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("status --json should parse");
    parsed
        .get("resolution")
        .cloned()
        .expect("status --json carries a resolution block")
}

fn branch_names(repo: &Path) -> Vec<String> {
    let out = common::git()
        .args([
            "for-each-ref",
            "--format=%(refname:lstrip=2)",
            "refs/heads/",
        ])
        .current_dir(repo)
        .output()
        .expect("git should be available");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Create workweave `feat` in the project's own container, where its basename
/// and the record agree. This is what `deregister` then strips the record from,
/// so the unregistered arm turns on the missing entry alone and not on any
/// second oddity of placement.
fn make_registered_workweave(ws: &Path) -> PathBuf {
    rwv()
        .args(["workweave", "create", "--project", "web-app", "feat"])
        .current_dir(ws)
        .assert()
        .success();
    let dir = read_index(ws)["workweaves"]["feat"]["path"]
        .as_str()
        .map(PathBuf::from)
        .expect("fixture: create must record a placement");
    assert!(dir.join(".rwv-workweave").exists());
    dir
}

/// Create workweave `seat` at a directory whose basename names no workweave of
/// the project, and remove its record: only its marker names it.
fn make_unlistable_workweave(ws: &Path, container: &Path) -> PathBuf {
    let dir = container.join("seat-dir");
    rwv()
        .args([
            "workweave",
            "create",
            "--project",
            "web-app",
            "seat",
            "--dir",
            dir.to_str().unwrap(),
        ])
        .current_dir(ws)
        .assert()
        .success();
    assert!(dir.join(".rwv-workweave").exists());
    deregister(ws, "seat");
    dir
}

/// Create workweave `feat` at a directory whose basename says `drifted`.
/// The placement override is the shipped way to produce this divergence, so
/// the fixture is rwv's own output and not a hand-written record.
fn make_drifted_workweave(ws: &Path, container: &Path) -> PathBuf {
    let dir = container.join("web-app--drifted");
    rwv()
        .args([
            "workweave",
            "create",
            "--project",
            "web-app",
            "feat",
            "--dir",
            dir.to_str().unwrap(),
        ])
        .current_dir(ws)
        .assert()
        .success();
    assert!(
        dir.join(".rwv-workweave").exists(),
        "fixture: the workweave must exist at the overridden placement"
    );
    assert_eq!(
        read_index(ws)["workweaves"]["feat"]["path"]
            .as_str()
            .map(Path::new),
        Some(repoweave::path_spelling::resolve(&dir).unwrap().as_path()),
        "fixture: the registry must record `feat` at the drifted directory"
    );
    dir
}

// ---------------------------------------------------------------------------
// Arm 1 — a basename that disagrees with the record
// ---------------------------------------------------------------------------

/// The reported identity is the one the registry holds. The basename's own
/// name half (`drifted`) is discovery; it never reaches a consumer.
#[test]
fn drifted_basename_reports_the_recorded_name() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path());
    let container = tmp.path().join("elsewhere");
    std::fs::create_dir_all(&container).unwrap();

    let dir = make_drifted_workweave(&ws, &container);

    let resolution = status_resolution(&dir);
    assert_eq!(
        resolution.get("workweave").and_then(|v| v.as_str()),
        Some("web-app--feat"),
        "the identity must be the recorded name, not the basename's: {resolution}"
    );
}

/// The ephemeral ref a verb mints from inside a drifted workweave carries the
/// recorded name. This is the failure the runtime-name doctrine exists to
/// prevent: a name taken from the directory mints a ref the registry's records
/// do not contain.
#[test]
fn drifted_basename_mints_the_recorded_name() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path());
    let container = tmp.path().join("elsewhere");
    std::fs::create_dir_all(&container).unwrap();

    let dir = make_drifted_workweave(&ws, &container);

    // A second repo, added from inside the workweave: `rwv member add` cuts a
    // worktree there on a freshly minted ephemeral ref. The source sits at
    // `<owner>/<repo>` because that is what the local-path derivation reads.
    let second = tmp.path().join("org").join("second");
    init_repo_with_commit(&second);
    rwv()
        .args(["member", "add", &common::file_url(&second)])
        .current_dir(&dir)
        .assert()
        .success();

    let canonical_second = ws.join("local").join("org").join("second");
    assert!(
        canonical_second.exists(),
        "fixture: the canonical clone must land where the derivation names it"
    );
    let branches = branch_names(&canonical_second);
    assert!(
        branches.iter().any(|b| b == "web-app--feat"),
        "the minted ref must spell the recorded name; branches: {branches:?}"
    );
    assert!(
        !branches.iter().any(|b| b == "web-app--drifted"),
        "no ref may spell the directory's basename; branches: {branches:?}"
    );
}

// ---------------------------------------------------------------------------
// Arm 2 — a marker-bearing directory no record names
// ---------------------------------------------------------------------------

/// A workweave whose entry is gone, in a directory whose basename names no
/// workweave, is listed again by the first verb run inside it, under the name
/// its marker records, and the verb acts on that identity.
#[test]
fn a_workweave_whose_entry_is_gone_is_listed_again_by_a_verb_run_inside_it() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path());
    let dir = make_unlistable_workweave(&ws, &tmp.path().join("elsewhere"));

    let out = rwv()
        .args(["status"])
        .current_dir(&dir)
        .output()
        .expect("verb should run");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{combined}");
    assert!(combined.contains("listed workweave `seat`"), "{combined}");
    assert!(
        !combined.contains("the workweave index has no entry for this directory"),
        "{combined}"
    );
    assert_eq!(
        status_resolution(&dir)
            .get("workweave")
            .and_then(|v| v.as_str()),
        Some("web-app--seat")
    );
}

/// `rwv doctor` in the primary reports a workweave whose entry is gone
/// wherever its directory is, and `--fix` adopts it under its marker's name.
#[test]
fn doctor_reports_and_adopts_a_workweave_whose_entry_is_gone_wherever_it_sits() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path());
    let outside = tmp.path().join("elsewhere");
    std::fs::create_dir_all(&outside).unwrap();
    let dir = make_unlistable_workweave(&ws, &outside);

    let doctor = rwv().args(["doctor"]).current_dir(&ws).output().unwrap();
    let doctor_out = format!(
        "{}{}",
        String::from_utf8_lossy(&doctor.stdout),
        String::from_utf8_lossy(&doctor.stderr)
    );
    assert!(
        doctor_out.contains("present on disk but not recorded in the workweave index"),
        "doctor must report the unregistered workweave: {doctor_out}"
    );
    let _ = rwv().args(["doctor", "--fix"]).current_dir(&ws).output();
    let index: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(common::index_file_of(ws.join("projects/web-app"))).unwrap(),
    )
    .unwrap();
    assert!(index["workweaves"].get("seat").is_some(), "{index}");
    assert_eq!(
        status_resolution(&dir)
            .get("workweave")
            .and_then(|v| v.as_str()),
        Some("web-app--seat")
    );
}

/// `rwv doctor --fix` is what the refusals send the operator to, so the loop
/// has to close: after the fix the recorded name is back and the verbs that
/// refused proceed.
#[test]
fn doctor_fix_restores_the_recorded_name_the_refusals_named() {
    let tmp = common::tempdir().unwrap();
    let ws = make_workspace(tmp.path());
    let dir = make_registered_workweave(&ws);
    deregister(&ws, "feat");

    // Not asserted successful: `--fix` reports this fixture's unrelated
    // findings too (no git repo at the project dir, so the merge-driver plant
    // fails). What is asserted is the repair the refusals above promise.
    let _ = rwv().args(["doctor", "--fix"]).current_dir(&ws).output();

    let resolution = status_resolution(&dir);
    let identity = resolution
        .get("workweave")
        .and_then(|v| v.as_str())
        .expect("the fix must restore a recorded identity");
    rwv()
        .args(["member", "add", &a_member_to_add(tmp.path())])
        .current_dir(&dir)
        .assert()
        .success();

    // Adoption names the orphan from its basename, which is what makes the
    // remedy honest about being a repair rather than a restoration: the name
    // that came back is the one the directory spells.
    assert_eq!(identity, "web-app--feat");
}

// ---------------------------------------------------------------------------
// The matcher itself, which no run on a non-folding filesystem can see
// ---------------------------------------------------------------------------

/// The body of the production function named `needle`, comments dropped.
fn function_body(file: &str, needle: &str) -> Vec<SourceLine> {
    let lines = production_lines();
    let start = lines
        .iter()
        .position(|l| l.file == file && l.text.contains(needle))
        .unwrap_or_else(|| panic!("`{needle}` must exist in {file}"));
    let mut body = Vec::new();
    for line in &lines[start..] {
        body.push(line.clone());
        if line.text == "}" && body.len() > 1 {
            break;
        }
    }
    assert!(
        body.len() >= 3 && body.last().expect("non-empty").text == "}",
        "the slicer must yield a whole body for `{needle}`, not {} lines ending `{}`",
        body.len(),
        body.last().map(|l| l.text.as_str()).unwrap_or("")
    );
    body
}

fn body_text(body: &[SourceLine]) -> String {
    body.iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A recorded path and the directory a resolution walked into are compared by
/// asking the filesystem which object each one is, not by comparing their
/// spellings. On a folding filesystem `canonicalize` hands back the spelling
/// it was asked with, so two spellings of one workweave compare unequal and
/// the entry recording it is never found.
///
/// This is a source pin because it is not observable at runtime here: on a
/// case-sensitive filesystem `canonicalize` resolves every alias, so the two
/// matchers agree on every directory a test can build. Reduce `same_directory`
/// to the resolved-spelling comparison and the whole suite stays green.
#[test]
fn the_registry_match_reads_filesystem_identity() {
    let matcher = body_text(&function_body("path_spelling.rs", "fn same_directory("));
    assert!(
        matcher.contains(".dev()") && matcher.contains(".ino()"),
        "the match must read filesystem identity: {matcher}"
    );

    let asks = body_text(&function_body(
        "workweave.rs",
        "fn workweave_name_for_path(",
    ));
    assert!(
        asks.contains("entry_at("),
        "the inverse lookup must ask the index: {asks}"
    );
    let methods = body_text(&function_body("workweave_index.rs", "fn entry_at("));
    let (lookup, _) = methods.split_once("\n    }\n").unwrap();
    assert!(
        lookup.contains("same_directory("),
        "the index must compare through that one matcher: {lookup}"
    );
    for body in [asks.as_str(), lookup] {
        assert!(
            !body.contains("canonicalize"),
            "the inverse lookup must not compare paths itself: {body}"
        );
    }
}
