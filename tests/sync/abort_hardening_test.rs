//! E2E acceptance tests for `rwv abort`'s hardening:
//!
//! 1. **Restore to the starting state**: each repo is put back at its starting state.
//!    A tip that is neither the starting state nor one the op recorded, and holds
//!    commits the starting state does not reach, is kept as a restore point first.
//! 2. **What a reset discards is kept**: uncommitted edits, and the working
//!    copy of a stopped operation, are kept as restore points before the step that
//!    would discard them. No other abort writes a ref: the commits an abort
//!    discards unkept are the ones the op itself made.
//!
//! Each case manufactures the op-state file and starting state by hand (the
//! same shape `phase_reentry_test.rs` and the conflict-marker abort test
//! use) so the unit under test is the abort path itself, not whatever
//! the surrounding phase machine happened to produce.
//!
//! ## Lock-fixture audit (2026-08-12)
//!
//! Pre-fix, `write_lock` here wrote a TOML shape into `rwv.lock`, which is
//! JSON post-v0.17 and refused by the production parser at line 1 col 2.
//! An earlier fix flagged this class in `atomic_lease_acquisition_test`
//! (where an unparseable lock made every sync-under-test refuse at the
//! lock-read, letting refusal-shaped assertions pass by coincidence).
//!
//! Applying the same suspicion here: I replaced `write_lock` with garbage
//! (`!!!GARBAGE_NOT_PARSEABLE!!!`) and every one of the 9 tests still passed.
//! Reason: `run_abort` (`src/sync.rs`) uses `Project::from_dir_skip_lock` by
//! design — its comment: "abort's contract is 'the state is bad, get me
//! out'. rwv.lock may contain git conflict markers from the half-completed
//! rebase, so we must not try to parse it." So none of these tests routed
//! through a lock parse pre- or post-fix; each was testing what its name
//! claims. Verdict per test: WAS TESTING WHAT IT NAMES — for every case.
//!
//! The fix therefore does not change any assertion's meaning. It aligns
//! the fixture's on-disk contract with production so future regressions
//! (e.g. a new abort-path preflight that DOES parse the lock) can't be
//! masked by the fixture, and so the file stops shipping malformed content
//! for a file the rest of rwv treats as JSON.

use assert_cmd::Command as AssertCommand;
use predicates::prelude::*;
use std::path::{Path, PathBuf};

use crate::common;
use repoweave::refusal::RefusalKind;

// ---------------------------------------------------------------------------
// Helpers (kept local — mirroring e2e_sync_abort_test.rs style)
// ---------------------------------------------------------------------------

fn rwv() -> AssertCommand {
    common::rwv()
}

fn init_repo(path: &Path) -> String {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "-b", "main"]);
    std::fs::write(path.join("README.md"), "init\n").unwrap();
    common::git_in(path, &["add", "."]);
    common::git_in(path, &["commit", "-m", "initial"]);
    common::git_in(path, &["rev-parse", "HEAD"])
}

fn make_commit(repo: &Path, filename: &str, content: &str, msg: &str) -> String {
    std::fs::write(repo.join(filename), content).unwrap();
    common::git_in(repo, &["add", filename]);
    common::git_in(repo, &["commit", "-m", msg]);
    common::git_in(repo, &["rev-parse", "HEAD"])
}

fn write_manifest(project_dir: &Path, repos: &[(&str, &str)]) {
    let mut manifest_toml = String::from("[repositories]\n");
    for (path, url) in repos {
        manifest_toml.push_str(&format!(
            "[repositories.\"{path}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\nrole = \"owned\"\n"
        ));
    }
    std::fs::write(project_dir.join("rwv.toml"), &manifest_toml).unwrap();
}

const SERVER_URL: &str = "https://github.com/chatly/server.git";
const SERVER_PATH: &str = "github/chatly/server";

/// A workspace usable for in-place abort fixtures: one manifest repo
/// (`github/chatly/server`) plus a project repo with `rwv.toml`/`rwv.lock`
/// committed. Mirrors `make_locked_workspace` in `e2e_sync_abort_test.rs`
/// but kept local so this file's contract is self-contained.
struct Fixture {
    root: PathBuf,
    project_dir: PathBuf,
    server_dir: PathBuf,
}

fn make_fixture(parent: &Path, name: &str) -> Fixture {
    let root = parent.join(name);
    std::fs::create_dir_all(root.join("github/chatly")).unwrap();
    std::fs::create_dir_all(root.join("projects")).unwrap();

    let server_dir = root.join(SERVER_PATH);
    let server_sha = init_repo(&server_dir);

    let project_dir = root.join("projects").join("web-app");
    init_repo(&project_dir);
    common::set_up_lock_driver(&project_dir);
    write_manifest(&project_dir, &[(SERVER_PATH, SERVER_URL)]);
    common::fixture_lock(&project_dir, &[(SERVER_PATH, SERVER_URL, &server_sha)]);
    common::git_in(
        &project_dir,
        &["add", ".gitattributes", "rwv.toml", "rwv.lock"],
    );
    common::git_in(&project_dir, &["commit", "-m", "lock: initial"]);

    std::fs::write(root.join(".rwv-active"), "web-app\n").unwrap();

    Fixture {
        root,
        project_dir,
        server_dir,
    }
}

/// Plant a v2 owner record at the workspace root with the given op-id,
/// phase, and per-repo relocked_tips map (key → SHA). Mirrors the JSON
/// `rwv abort` reads: a sync that takes in the project and the one member.
fn plant_owner_record(workspace: &Path, op_id: &str, phase: &str, relocked_tips: &[(&str, &str)]) {
    plant_owner_record_journaling(workspace, op_id, phase, relocked_tips, Vec::new());
}

/// [`plant_owner_record`], with the steps the op journaled.
fn plant_owner_record_journaling(
    workspace: &Path,
    op_id: &str,
    phase: &str,
    relocked_tips: &[(&str, &str)],
    steps: Vec<repoweave::op_state::Intent>,
) {
    let json = format!(
        "{{\"id\": \"{op_id}\", \"verb\": \"sync\", \"history\": null, \"project\": \"web-app\", \
         \"source\": \"{root}\", \"target\": \"{root}\", \"retire\": false, \"phase\": \"{phase}\", \
         \"backends\": {{\"(project)\": \"git\", \"github/chatly/server\": \"git\"}}, \"started_at\": \"2026-05-27T10:00:00Z\", \"schema\": 11, \"release\": \"0.0.0\", \"take_in\": {take_in}}}",
        root = common::json_escaped(workspace),
        take_in = sync_plan(steps, relocked_tips),
    );
    std::fs::write(workspace.join(".rwv-op"), &json).unwrap();
}

fn attach(checkout: &Path, branch: Option<&str>) -> repoweave::op_state::Intent {
    repoweave::op_state::Intent::Attach {
        checkout: checkout.to_path_buf(),
        branch: branch.map(str::to_owned),
    }
}

fn sync_plan(steps: Vec<repoweave::op_state::Intent>, relocked_tips: &[(&str, &str)]) -> String {
    let planned = repoweave::vcs::CommitId::parse(&"0".repeat(40)).unwrap();
    let mut plan = repoweave::op_state::TakeInRecord::default();
    plan.sync_from = Some(repoweave::op_state::SyncFrom::Target("main".to_owned()));
    for intent in steps {
        plan.journal(intent);
    }
    for key in [
        repoweave::manifest::RepoKey::Project,
        repoweave::manifest::RepoKey::Member(
            repoweave::manifest::RepoPath::new(SERVER_PATH).unwrap(),
        ),
    ] {
        plan.upstream_tips.insert(key, planned.clone());
    }
    let mut plan = serde_json::to_value(&plan).unwrap();
    if !relocked_tips.is_empty() {
        let onto = relocked_tips
            .iter()
            .find(|(key, _)| *key == "(project)")
            .map_or_else(|| "0".repeat(40), |(_, sha)| (*sha).to_owned());
        let members: serde_json::Map<String, serde_json::Value> = relocked_tips
            .iter()
            .filter(|(key, _)| *key != "(project)")
            .map(|(key, sha)| ((*key).to_owned(), (*sha).into()))
            .collect();
        let n = plan["next_step"].as_u64().unwrap();
        plan["steps"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "n": n,
                "intent": {"relock": {"onto": onto, "members": members}},
            }));
        plan["next_step"] = (n + 1).into();
    }
    plan.to_string()
}

/// Create a `refs/rwv/pre-op/<op-id>` starting state pointing at `sha` in `repo`.
fn plant_savepoint(repo: &Path, op_id: &str, sha: &str) {
    common::savepoint::plant_at(repo, op_id, sha);
}

/// Every ref under `prefix` in `repo`, as `(refname, sha)`.
fn refs_under(repo: &Path, prefix: &str) -> Vec<(String, String)> {
    let out = common::git_in(
        repo,
        &["for-each-ref", "--format=%(refname) %(objectname)", prefix],
    );
    out.lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(r, o)| (r.to_owned(), o.to_owned()))
        .collect()
}

/// The ref abort used to write before it restored anything. No abort writes
/// one now.
const PRE_ABORT: &str = "refs/rwv/pre-abort/";
const BACKUP: &str = "refs/rwv/backup/";

fn assert_writes_no_ref(repo: &Path) {
    assert_eq!(refs_under(repo, PRE_ABORT), vec![], "no pre-abort ref");
    assert_eq!(refs_under(repo, BACKUP), vec![], "no restore point");
}

fn savepoint_sha(repo: &Path, op_id: &str) -> Option<String> {
    common::savepoint::checkout_tip(repo, op_id)
}

// ---------------------------------------------------------------------------
// Case 1: Untouched — repo tip == savepoint
// ---------------------------------------------------------------------------

/// When the repo's tip never moved, abort succeeds and writes no ref: there
/// is nothing the op made to keep.
#[test]
fn abort_untouched_is_a_noop_and_writes_no_ref() {
    let tmp = common::tempdir().unwrap();
    let ws = make_fixture(tmp.path(), "primary");

    let op_id = "20991231T000001Z";
    let server_pre = common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]);
    let project_pre = common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]);

    plant_savepoint(&ws.server_dir, op_id, &server_pre);
    plant_savepoint(&ws.project_dir, op_id, &project_pre);
    plant_owner_record(&ws.root, op_id, "replay", &[]);

    rwv()
        .arg("abort")
        .current_dir(&ws.root)
        .assert()
        .success()
        .stdout(predicate::str::contains("needed nothing"))
        .stdout(predicate::str::ends_with(
            "rwv abort: done: every repo the operation moved is back as it was\n",
        ));

    assert_eq!(
        common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]),
        server_pre
    );
    assert_eq!(
        common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]),
        project_pre
    );
    assert_writes_no_ref(&ws.server_dir);
    assert_writes_no_ref(&ws.project_dir);
    assert!(!ws.root.join(".rwv-op").exists());
}

/// A starting state taken with the checkout detached, which is now on `main` at
/// that same tip: abort switches it back to a detached HEAD at the starting state
/// and leaves `main` where it is.
#[test]
fn abort_switches_back_to_a_detached_savepoint_leaving_the_branch() {
    let tmp = common::tempdir().unwrap();
    let ws = make_fixture(tmp.path(), "primary");
    let op_id = "20991231T000011Z";
    let server_pre = common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]);
    let project_pre = common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]);
    common::savepoint::plant_on(
        &ws.server_dir,
        op_id,
        common::savepoint::SavedOn::Detached,
        &server_pre,
    );
    plant_savepoint(&ws.project_dir, op_id, &project_pre);
    plant_owner_record_journaling(
        &ws.root,
        op_id,
        "replay",
        &[],
        vec![attach(&ws.server_dir, Some("main"))],
    );

    rwv()
        .arg("abort")
        .current_dir(&ws.root)
        .assert()
        .success()
        .stdout(predicate::str::contains("switched back off 'main'"));

    assert_eq!(
        common::git_in(&ws.server_dir, &["branch", "--show-current"]),
        ""
    );
    assert_eq!(
        common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]),
        server_pre
    );
    assert_eq!(
        common::git_in(&ws.server_dir, &["rev-parse", "main"]),
        server_pre
    );
    assert!(savepoint_sha(&ws.server_dir, op_id).is_none());
    assert!(!ws.root.join(".rwv-op").exists());
}

/// A starting state taken on `main`, the checkout now on `topic` at a commit of
/// someone else's: abort switches back to `main`, `topic` keeping the
/// commit.
#[test]
fn abort_switches_back_to_the_branch_its_savepoint_names() {
    let tmp = common::tempdir().unwrap();
    let ws = make_fixture(tmp.path(), "primary");
    let op_id = "20991231T000012Z";
    let server_pre = common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]);
    let project_pre = common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]);
    common::savepoint::plant_on(
        &ws.server_dir,
        op_id,
        common::savepoint::SavedOn::Branch("main"),
        &server_pre,
    );
    plant_savepoint(&ws.project_dir, op_id, &project_pre);
    plant_owner_record_journaling(
        &ws.root,
        op_id,
        "replay",
        &[],
        vec![attach(&ws.server_dir, Some("topic"))],
    );
    common::git_in(&ws.server_dir, &["switch", "-q", "-c", "topic"]);
    let theirs = make_commit(&ws.server_dir, "theirs.txt", "theirs\n", "theirs");

    rwv()
        .args(["abort"])
        .current_dir(&ws.root)
        .assert()
        .success()
        .stdout(predicate::str::contains("switched back off 'topic'"));
    assert_eq!(
        common::git_in(&ws.server_dir, &["branch", "--show-current"]),
        "main"
    );
    assert_eq!(
        common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]),
        server_pre
    );
    assert_eq!(
        common::git_in(&ws.server_dir, &["rev-parse", "topic"]),
        theirs
    );
}

// ---------------------------------------------------------------------------
// Case 2: Converged — repo tip == recorded converged tip
// ---------------------------------------------------------------------------

/// When the repo's tip is the recorded converged tip (relock completed),
/// abort resets back to the starting state. The converged tip is a commit the op
/// made, so nothing is kept for it and the output names no restore point. This is
/// the "post-replay crash" path.
#[test]
fn abort_of_the_ops_own_converged_tip_keeps_it_in_the_branch_slot_in_one_line() {
    let tmp = common::tempdir().unwrap();
    let ws = make_fixture(tmp.path(), "primary");

    let op_id = "20991231T000002Z";

    let server_savepoint = common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]);
    let server_converged = make_commit(
        &ws.server_dir,
        "converged.txt",
        "converged\n",
        "server: converged",
    );

    let project_savepoint = common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]);

    plant_savepoint(&ws.server_dir, op_id, &server_savepoint);
    plant_savepoint(&ws.project_dir, op_id, &project_savepoint);
    plant_owner_record(
        &ws.root,
        op_id,
        "relock",
        &[(SERVER_PATH, &server_converged)],
    );

    let output = rwv()
        .arg("abort")
        .current_dir(&ws.root)
        .assert()
        .success()
        .stdout(predicate::str::contains("restored"))
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let server: Vec<&str> = stdout
        .lines()
        .filter(|line| line.starts_with(&format!("  {SERVER_PATH}: ")))
        .filter(|line| !line.contains(" reflinked, "))
        .collect();
    let [line] = server.as_slice() else {
        panic!("one line for the server:\n{stdout}");
    };
    assert!(
        line.contains("what abort discarded is kept as restore point main/aborted (restored)")
            && !stdout.contains(op_id),
        "{stdout}"
    );
    let show = line.split_once("this shows it: ").unwrap().1;
    let words: Vec<&str> = show.split_whitespace().collect();
    assert_eq!(words[0], "rwv");
    let listed = common::rwv().args(&words[1..]).output().unwrap();
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains("converged.txt"),
        "{listed:?}"
    );
    let held = common::rwv()
        .args(&words[1..])
        .args(["--", "converged.txt"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&held.stdout), "converged\n");

    assert_eq!(
        common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]),
        server_savepoint
    );
    assert_eq!(
        common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]),
        project_savepoint,
        "the project never moved; abort is a no-op there"
    );
    assert_eq!(
        refs_under(&ws.server_dir, BACKUP),
        vec![("refs/rwv/backup/main/aborted".to_owned(), server_converged)]
    );
    assert_writes_no_ref(&ws.project_dir);
    assert!(
        savepoint_sha(&ws.server_dir, op_id).is_none(),
        "starting state should be dropped after a successful restore"
    );
}

/// The starting state holds `saved` at `path`; the op's converged tip removed it
/// (and ignores `ign.txt`). Someone then made `made`, holding `text`, which
/// the reset to the starting state destroys: abort keeps it as a restore point first.
fn abort_keeps_what_the_reset_destroys(path: &str, made: &str, text: &str) {
    let tmp = common::tempdir().unwrap();
    let ws = make_fixture(tmp.path(), "primary");
    let op_id = "20991231T000013Z";
    let dir = &ws.server_dir;
    let saved = dir.join(path);
    std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
    std::fs::write(&saved, "saved\n").unwrap();
    common::git_in(dir, &["add", path]);
    common::git_in(dir, &["commit", "-qm", "saved path"]);
    let savepoint = common::git_in(dir, &["rev-parse", "HEAD"]);
    common::git_in(dir, &["rm", "-rq", path]);
    std::fs::write(dir.join(".gitignore"), "ign.txt\n").unwrap();
    common::git_in(dir, &["add", ".gitignore"]);
    common::git_in(dir, &["commit", "-qm", "converged"]);
    let converged = common::git_in(dir, &["rev-parse", "HEAD"]);
    let made_at = dir.join(made);
    std::fs::create_dir_all(made_at.parent().unwrap()).unwrap();
    std::fs::write(&made_at, format!("{text}\n")).unwrap();
    plant_savepoint(dir, op_id, &savepoint);
    let project_pre = common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]);
    plant_savepoint(&ws.project_dir, op_id, &project_pre);
    plant_owner_record(&ws.root, op_id, "relock", &[(SERVER_PATH, &converged)]);

    let out = common::cli::run(&["abort"], &ws.root);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .contains("what abort discarded is kept as restore point"),
        "{}",
        common::cli::describe(&out)
    );
    assert_eq!(common::git_in(dir, &["rev-parse", "HEAD"]), savepoint);
    let backups = refs_under(dir, BACKUP);
    assert_eq!(
        backups
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        [
            "refs/rwv/backup/main/aborted",
            "refs/rwv/backup/main/aborted-working-copy"
        ],
    );
    let backups = &backups[1..];
    assert_eq!(
        common::git_in(dir, &["show", &format!("{}:{made}", backups[0].1)]),
        text
    );
}

/// The how-to's way back: an edit the operator made at a stop, which abort
/// keeps in the checkout's slot, is listed by the slot's show and put back
/// by its restore, which keeps what stood first.
#[test]
fn an_edit_abort_kept_is_shown_and_restored_from_its_slot() {
    let tmp = common::tempdir().unwrap();
    let ws = make_fixture(tmp.path(), "primary");
    let op_id = "20991231T000015Z";
    let dir = &ws.server_dir;
    let savepoint = common::git_in(dir, &["rev-parse", "HEAD"]);
    let converged = make_commit(dir, "converged.txt", "converged\n", "converged");
    std::fs::write(dir.join("README.md"), "my edit at the stop\n").unwrap();
    plant_savepoint(dir, op_id, &savepoint);
    let project_pre = common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]);
    plant_savepoint(&ws.project_dir, op_id, &project_pre);
    plant_owner_record(&ws.root, op_id, "relock", &[(SERVER_PATH, &converged)]);
    let aborted = common::cli::run(&["abort"], &ws.root);
    assert!(
        aborted.status.success(),
        "{}",
        common::cli::describe(&aborted)
    );
    assert_ne!(
        std::fs::read_to_string(dir.join("README.md")).unwrap(),
        "my edit at the stop\n"
    );
    let slot = "main/aborted-working-copy";

    let shown = common::cli::run(&["restore-point", "show", SERVER_PATH, slot], &ws.root);
    assert!(shown.status.success(), "{}", common::cli::describe(&shown));
    assert!(
        String::from_utf8_lossy(&shown.stdout).contains("README.md"),
        "{}",
        common::cli::describe(&shown)
    );
    let restored = common::cli::run(
        &[
            "restore-point",
            "restore",
            SERVER_PATH,
            slot,
            "--",
            "README.md",
        ],
        &ws.root,
    );

    let said = common::cli::describe(&restored);
    assert!(restored.status.success(), "{said}");
    assert_eq!(
        std::fs::read_to_string(dir.join("README.md"))
            .unwrap()
            .replace("\r\n", "\n"),
        "my edit at the stop\n",
        "the restore checks the file out as git does, line endings included"
    );
    assert!(said.contains("kept-before-restore"), "{said}");
}

/// A change staged, then edited again in the working tree, before abort
/// resets the checkout the op converged: the restore point holds both, the staged
/// content as its second parent.
#[test]
fn abort_keeps_a_staged_change_the_working_tree_no_longer_holds() {
    let tmp = common::tempdir().unwrap();
    let ws = make_fixture(tmp.path(), "primary");
    let op_id = "20991231T000014Z";
    let dir = &ws.server_dir;
    let savepoint = common::git_in(dir, &["rev-parse", "HEAD"]);
    let converged = make_commit(dir, "converged.txt", "converged\n", "converged");
    std::fs::write(dir.join("README.md"), "staged\n").unwrap();
    common::git_in(dir, &["add", "README.md"]);
    std::fs::write(dir.join("README.md"), "edited after staging\n").unwrap();
    plant_savepoint(dir, op_id, &savepoint);
    let project_pre = common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]);
    plant_savepoint(&ws.project_dir, op_id, &project_pre);
    plant_owner_record(&ws.root, op_id, "relock", &[(SERVER_PATH, &converged)]);

    let out = common::cli::run(&["abort"], &ws.root);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let backups = refs_under(dir, BACKUP);
    assert_eq!(
        backups
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        [
            "refs/rwv/backup/main/aborted",
            "refs/rwv/backup/main/aborted-working-copy"
        ],
    );
    let backups = &backups[1..];
    let kept = &backups[0].1;
    assert_eq!(
        common::git_in(dir, &["show", &format!("{kept}:README.md")]),
        "edited after staging"
    );
    assert_eq!(
        common::git_in(dir, &["show", &format!("{kept}^2:README.md")]),
        "staged"
    );
}

#[test]
fn abort_keeps_an_ignored_file_at_a_path_the_savepoint_tracks() {
    abort_keeps_what_the_reset_destroys("ign.txt", "ign.txt", "ignored edit");
}

#[test]
fn abort_keeps_an_untracked_file_where_the_savepoint_has_a_directory() {
    abort_keeps_what_the_reset_destroys("d/file", "d", "file edit");
}

#[test]
fn abort_keeps_an_untracked_directory_where_the_savepoint_has_a_file() {
    abort_keeps_what_the_reset_destroys("p", "p/inner", "dir edit");
}

// ---------------------------------------------------------------------------
// Case 3: Mid-op — repo is in a VCS-native rebase
// ---------------------------------------------------------------------------

/// A record that journals a replay in a repo stopped in a rebase which
/// carries no key of that step, as a release before keyed stops left it:
/// abort cannot tell the stop for the op's own, so it refuses before
/// anything moves, naming the checkout and that the rebase there must be
/// finished or canceled first.
#[test]
fn abort_refuses_a_journaled_replay_whose_stop_carries_no_key() {
    let tmp = common::tempdir().unwrap();
    let ws = make_fixture(tmp.path(), "primary");

    let op_id = "20991231T000003Z";

    let base = common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]);
    make_commit(
        &ws.server_dir,
        "conflict.txt",
        "main version\n",
        "main: conflict base",
    );
    let server_savepoint = common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]);
    plant_savepoint(&ws.server_dir, op_id, &server_savepoint);
    common::git_in(&ws.server_dir, &["checkout", "-b", "diverge", &base]);
    make_commit(
        &ws.server_dir,
        "conflict.txt",
        "diverge version\n",
        "diverge: conflict",
    );
    common::git_in(&ws.server_dir, &["checkout", "main"]);
    let onto = common::git_in(&ws.server_dir, &["rev-parse", "diverge"]);
    let _ = crate::common::cleared_env::command("git")
        .args(["rebase", "diverge"])
        .current_dir(&ws.server_dir)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@test.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@test.com")
        .output();
    let rebasing = ws.server_dir.join(".git/rebase-merge");
    assert!(
        rebasing.exists(),
        "expected mid-rebase state on the server repo"
    );
    let stopped_at = common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]);

    let project_savepoint = common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]);
    plant_savepoint(&ws.project_dir, op_id, &project_savepoint);

    let id = |sha: &str| repoweave::vcs::CommitId::parse(sha).unwrap();
    plant_owner_record_journaling(
        &ws.root,
        op_id,
        "replay",
        &[],
        vec![repoweave::op_state::Intent::Replay(
            repoweave::op_state::Rebasing {
                repo: repoweave::manifest::RepoKey::Member(
                    repoweave::manifest::RepoPath::new(SERVER_PATH).unwrap(),
                ),
                branch: "main".to_owned(),
                base: id(&base),
                from: id(&server_savepoint),
                onto: id(&onto),
            },
        )],
    );

    let out = rwv().arg("abort").current_dir(&ws.root).output().unwrap();
    let stderr = common::cli::refused(&out, RefusalKind::ForeignTip);
    assert!(
        stderr.contains(&format!(
            "{SERVER_PATH}: finish or cancel the rebase in progress at {}",
            ws.server_dir.components().collect::<PathBuf>().display()
        )),
        "{stderr}"
    );
    assert!(
        stderr.contains("nothing is restored: abort restores every repo of the operation or none"),
        "{stderr}"
    );
    assert!(rebasing.exists(), "the stop is left as it stands");
    assert_eq!(
        common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]),
        stopped_at
    );
    assert!(refs_under(&ws.server_dir, "refs/rwv/backup/").is_empty());
    assert!(
        ws.root.join(".rwv-op").exists(),
        "a refused abort keeps the op"
    );
}

// ---------------------------------------------------------------------------
// Case 4: a tip the op did not write
// ---------------------------------------------------------------------------

/// A repo's tip that is neither the starting state nor one the op recorded, with
/// no stop of the op's standing there, is not the op's to move: abort leaves
/// it where it stands, keeps nothing, and ends the op.
#[test]
fn abort_leaves_a_tip_the_op_did_not_write_where_it_stands() {
    let tmp = common::tempdir().unwrap();
    let ws = make_fixture(tmp.path(), "primary");

    let op_id = "20991231T000004Z";

    let server_savepoint = common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]);
    let foreign_tip = make_commit(
        &ws.server_dir,
        "foreign.txt",
        "foreign commit\n",
        "foreign: someone else built on this",
    );
    plant_savepoint(&ws.server_dir, op_id, &server_savepoint);

    let project_savepoint = common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]);
    plant_savepoint(&ws.project_dir, op_id, &project_savepoint);
    let recorded_converged = "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef";
    plant_owner_record(
        &ws.root,
        op_id,
        "relock",
        &[(SERVER_PATH, recorded_converged)],
    );

    rwv()
        .arg("abort")
        .current_dir(&ws.root)
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "{SERVER_PATH}: left at {}, which this operation did not write",
            &foreign_tip[..12]
        )))
        .stdout(predicate::str::ends_with(format!(
            "rwv abort: done: every other repo the operation moved is back as it was; left \
             where each stands: {SERVER_PATH}\n"
        )));

    assert_eq!(
        common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]),
        foreign_tip
    );
    assert!(refs_under(&ws.server_dir, "refs/rwv/backup/").is_empty());
    assert!(!ws.root.join(".rwv-op").exists());
}

/// A clone deleted in the primary takes its starting state with it: where the
/// operation's record says it moves the member, the last line names it.
#[test]
fn abort_names_a_deleted_primary_clone_the_record_says_the_op_moves() {
    let tmp = common::tempdir().unwrap();
    let ws = make_fixture(tmp.path(), "primary");
    let op_id = "20991231T000005Z";
    let project_pre = common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]);
    plant_savepoint(&ws.project_dir, op_id, &project_pre);
    plant_owner_record(&ws.root, op_id, "replay", &[]);
    std::fs::remove_dir_all(&ws.server_dir).unwrap();

    rwv()
        .arg("abort")
        .current_dir(&ws.root)
        .assert()
        .success()
        .stdout(predicate::str::ends_with(format!(
            "rwv abort: done: every other repo the operation moved is back as it was; left \
             where each stands: {SERVER_PATH} (its checkout is missing)\n"
        )));
}

/// The same deletion of a member the record does not say the operation moves
/// leaves the old line.
#[test]
fn abort_does_not_name_a_deleted_primary_clone_the_op_never_moved() {
    let tmp = common::tempdir().unwrap();
    let ws = make_fixture(tmp.path(), "primary");
    let op_id = "20991231T000005Z";
    let project_pre = common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]);
    plant_savepoint(&ws.project_dir, op_id, &project_pre);
    plant_owner_record(&ws.root, op_id, "replay", &[]);
    let record = ws.root.join(".rwv-op");
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record).unwrap()).unwrap();
    json["take_in"]["upstream_tips"]
        .as_object_mut()
        .unwrap()
        .remove(SERVER_PATH)
        .unwrap();
    std::fs::write(&record, json.to_string()).unwrap();
    std::fs::remove_dir_all(&ws.server_dir).unwrap();

    rwv()
        .arg("abort")
        .current_dir(&ws.root)
        .assert()
        .success()
        .stdout(predicate::str::ends_with(
            "rwv abort: done: every repo the operation moved is back as it was\n",
        ));
}

/// A pull's or an update's record names the members it fetched: one it does
/// not name, whose clone is gone from the primary, is not said to be missing.
#[test]
fn a_pull_or_update_names_a_clone_missing_from_the_primary_only_where_its_record_does() {
    for verb in ["pull", "update-remote"] {
        for named in [true, false] {
            let tmp = common::tempdir().unwrap();
            let ws = make_fixture(tmp.path(), "primary");
            let op_id = "20991231T000005Z";
            let project_pre = common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]);
            plant_savepoint(&ws.project_dir, op_id, &project_pre);
            plant_owner_record(&ws.root, op_id, "replay", &[]);
            let record = ws.root.join(".rwv-op");
            let mut json: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&record).unwrap()).unwrap();
            json["verb"] = verb.into();
            if !named {
                json["take_in"]["upstream_tips"]
                    .as_object_mut()
                    .unwrap()
                    .remove(SERVER_PATH)
                    .unwrap();
            }
            std::fs::write(&record, json.to_string()).unwrap();
            std::fs::remove_dir_all(&ws.server_dir).unwrap();

            let out = rwv().arg("abort").current_dir(&ws.root).output().unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            let line = if named {
                format!(
                    "rwv abort: done: every other repo the operation moved is back as it was; \
                     left where each stands: {SERVER_PATH} (its checkout is missing)\n"
                )
            } else {
                "rwv abort: done: every repo the operation moved is back as it was\n".to_owned()
            };
            assert!(
                out.status.success() && stdout.ends_with(&line),
                "{verb}, named {named}:\n{stdout}{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Cross-cutting: pre-abort refs are written on every clean abort.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Legible refusal output
// ---------------------------------------------------------------------------

/// When repos are skipped (no starting state) or untouched, they must NOT produce
/// one line each — instead a single aggregate "summary:" line is emitted on
/// stdout. This avoids the 90-line noise seen in the motivating incident.
#[test]
fn abort_noise_collapses_to_summary_line() {
    let tmp = common::tempdir().unwrap();
    let ws = make_fixture(tmp.path(), "primary");

    let op_id = "20991231T000010Z";
    // Plant ONLY a project savepoint; server has no savepoint → NoSavepoint.
    // Project tip == savepoint → Untouched.
    let project_savepoint = common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]);
    plant_savepoint(&ws.project_dir, op_id, &project_savepoint);
    plant_owner_record(&ws.root, op_id, "replay", &[]);

    let assert = rwv().arg("abort").current_dir(&ws.root).assert().success();

    // A "summary:" line must appear somewhere in stdout.
    assert.stdout(predicate::str::contains("summary:"));
}

/// A tip slot holding a name rather than a commit id is a corrupt record.
/// Abort refuses it whole, naming the value, and never resolves the name:
/// nothing is reset and nothing is kept.
#[test]
fn abort_never_resolves_a_tag_name_in_an_owner_records_tip_slot() {
    let tmp = common::tempdir().unwrap();
    let ws = make_fixture(tmp.path(), "primary");

    let op_id = "20991231T000020Z";

    let server_savepoint = common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]);
    let server_converged = make_commit(
        &ws.server_dir,
        "converged.txt",
        "converged\n",
        "server: converged",
    );
    common::git_in(&ws.server_dir, &["tag", "v2.0", &server_converged]);
    let project_savepoint = common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]);
    plant_savepoint(&ws.server_dir, op_id, &server_savepoint);
    plant_savepoint(&ws.project_dir, op_id, &project_savepoint);
    plant_owner_record(&ws.root, op_id, "relock", &[(SERVER_PATH, "v2.0")]);

    let out = rwv().arg("abort").current_dir(&ws.root).output().unwrap();
    let stderr = common::cli::refused(&out, RefusalKind::UnreadableOpRecord);
    assert!(
        stderr.contains("'v2.0' is not a commit id"),
        "abort names the value in the slot.\nstderr:\n{stderr}"
    );
    assert!(refs_under(&ws.server_dir, "refs/rwv/backup/").is_empty());
    assert_eq!(
        common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]),
        server_converged
    );
    assert!(ws.root.join(".rwv-op").exists());
}

// ---------------------------------------------------------------------------
// Case: a checkout held by another process — abort restores every other
// repo, leaves the held one, keeps the op, and the rerun ends it once the
// hold is gone
// ---------------------------------------------------------------------------

/// An operation whose server moved, with the project checkout held by
/// another process (its `.git/index.lock` stands) when abort plans.
fn held_project_fixture(parent: &Path, op_id: &str) -> (Fixture, String, PathBuf) {
    let ws = make_fixture(parent, "primary");
    let server_savepoint = common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]);
    let server_converged = make_commit(
        &ws.server_dir,
        "converged.txt",
        "converged\n",
        "server: converged",
    );
    let project_savepoint = common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]);
    plant_savepoint(&ws.server_dir, op_id, &server_savepoint);
    plant_savepoint(&ws.project_dir, op_id, &project_savepoint);
    plant_owner_record(
        &ws.root,
        op_id,
        "relock",
        &[(SERVER_PATH, &server_converged)],
    );
    let index_lock = ws.project_dir.join(".git/index.lock");
    std::fs::write(&index_lock, b"").unwrap();
    (ws, server_savepoint, index_lock)
}

/// Abort meeting a checkout another process holds restores every other repo
/// of the operation, leaves the held one as it is, keeps the op and names
/// the wait; the rerun, once the hold is gone, ends the op.
#[test]
fn abort_restores_around_a_held_checkout_keeps_the_op_and_the_rerun_ends_it() {
    let tmp = common::tempdir().unwrap();
    let op_id = "20991231T000099Z";
    let (ws, server_savepoint, index_lock) = held_project_fixture(tmp.path(), op_id);
    let project_before = common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]);

    let output = rwv()
        .arg("abort")
        .current_dir(&ws.root)
        .output()
        .expect("rwv abort");
    let stderr = common::cli::refused(&output, RefusalKind::CheckoutBusy);
    assert!(stderr.contains("is held by"), "{stderr}");
    assert!(
        stderr.contains("abort restored everything else")
            && stderr.contains("the operation's record is kept"),
        "{stderr}"
    );
    assert!(
        stderr.contains(&format!(
            "wait for what holds {} to end",
            ws.project_dir.display()
        )) && stderr.contains("rerun:\n\trwv abort"),
        "the choice names the wait and the rerun:\n{stderr}"
    );

    assert_eq!(
        common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]),
        server_savepoint,
        "the repo no one holds is restored"
    );
    assert_eq!(
        common::git_in(&ws.project_dir, &["rev-parse", "HEAD"]),
        project_before,
        "the held repo is left exactly where it was"
    );
    assert!(
        ws.root.join(".rwv-op").exists(),
        "the op is kept for the rerun"
    );

    std::fs::remove_file(&index_lock).unwrap();
    rwv().arg("abort").current_dir(&ws.root).assert().success();
    assert!(
        !ws.root.join(".rwv-op").exists(),
        "the rerun ends the op once the hold is gone"
    );
    assert_eq!(
        common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]),
        server_savepoint
    );
}

/// The rerun of an abort that left a held checkout, killed at each point an
/// abort passes, is ended by the abort run again.
#[cfg(feature = "test-pause")]
#[test]
fn the_rerun_after_a_held_checkout_killed_anywhere_is_ended_by_abort_again() {
    for point in ["abort-begun", "abort-executed"] {
        let tmp = common::tempdir().unwrap();
        let op_id = "20991231T000099Z";
        let (ws, server_savepoint, index_lock) = held_project_fixture(tmp.path(), op_id);
        let partial = rwv()
            .arg("abort")
            .current_dir(&ws.root)
            .output()
            .expect("rwv abort");
        common::cli::refused(&partial, RefusalKind::CheckoutBusy);
        std::fs::remove_file(&index_lock).unwrap();

        let mut rerun = common::rwv_std();
        rerun.arg("abort").current_dir(&ws.root);
        common::pause::Paused::spawn(rerun, point, &tmp.path().join("pause"))
            .unwrap_or_else(|e| panic!("the rerun reaches {point}: {e}"))
            .kill();
        rwv().arg("abort").current_dir(&ws.root).assert().success();
        assert!(!ws.root.join(".rwv-op").exists(), "{point}");
        assert_eq!(
            common::git_in(&ws.server_dir, &["rev-parse", "HEAD"]),
            server_savepoint,
            "{point}"
        );
    }
}
