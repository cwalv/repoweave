//! `rwv doctor --locked` and the pipeline's `pin` violation both compare
//! a repo's tip against its `rwv.lock` entry, and neither reads the other. What
//! keeps them from drifting apart is measured here.
//!
//! Two properties, and the split between them is the point:
//!
//! - Where both surfaces enumerate the same lock entry, they must report the
//!   same two revisions in the same spelling. Existing coverage pins each
//!   surface against a hand-written expectation in a SHA-form fixture, where
//!   `ResolvedRevisionId`'s canonical and display forms coincide — so it cannot
//!   see a surface that starts rendering the other one. These use a tag-form
//!   lock, where the two forms differ.
//!
//! - `--locked` walks the raw lock, so a lock entry whose repo is absent from
//!   disk is one of its findings. The pipeline's freshness comparison walks the
//!   resolved lock, which `LockFile::resolve_versions` builds by dropping
//!   exactly those entries, and `scan_pins` reads what the world load read — it
//!   cannot re-read disk to recover them, so no `pin` is reachable there. Its coverage
//!   check reads the raw lock and finds the entry, so it stays quiet too. The
//!   divergence is structural, not a spelling difference, and the second test
//!   pins the whole finding set on that fixture so either side changing shows up
//!   here.

use assert_cmd::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};

use crate::common;

const DRIFTED: &str = "github/acme/drifted";
const CLEAN: &str = "github/acme/clean";
const SERVER: &str = "github/acme/server";
const ABSENT: &str = "github/acme/absent-reference";
const UNLOCKED: &str = "github/acme/unlocked-reference";

fn rwv_cmd() -> Command {
    let mut cmd = common::rwv();
    cmd.current_dir(std::env::temp_dir());
    cmd
}

fn init_repo(path: &Path) -> String {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "-b", "main"]);
    std::fs::write(path.join("README.md"), "init\n").unwrap();
    common::git_in(path, &["add", "."]);
    common::git_in(path, &["commit", "-m", "initial"]);
    common::git_in(path, &["rev-parse", "HEAD"])
}

fn commit_more(path: &Path) -> String {
    std::fs::write(path.join("extra.txt"), "more\n").unwrap();
    common::git_in(path, &["add", "."]);
    common::git_in(path, &["commit", "-m", "second"]);
    common::git_in(path, &["rev-parse", "HEAD"])
}

/// A workspace whose project directory is the git repo `rwv doctor` expects, so
/// the only violations left are the lock ones under test.
fn make_workspace(parent: &Path) -> (PathBuf, PathBuf) {
    let root = parent.join("ws");
    std::fs::create_dir_all(root.join("github/acme")).unwrap();
    let project_dir = root.join("projects/my-app");
    std::fs::create_dir_all(&project_dir).unwrap();
    (root, project_dir)
}

fn seal_project_repo(project_dir: &Path) {
    common::git_in(project_dir, &["init", "-b", "main"]);
    common::set_up_lock_driver(project_dir);
    common::git_in(project_dir, &["add", "."]);
    common::git_in(project_dir, &["commit", "-m", "initial"]);
}

fn write_manifest(project_dir: &Path, repos: &[(&str, &str)]) {
    // Every `repo` here is `github/acme/<name>` — mint a URL `placement`
    // derives back to that exact path, or the placement-disagreement scan
    // (unrelated to what this file measures) reports on every fixture entry.
    let mut toml = String::from("[repositories]\n");
    for (repo, role) in repos {
        let name = repo.rsplit('/').next().expect("repo has a final segment");
        toml.push_str(&format!(
            "[repositories.{repo:?}]\ntype = \"git\"\nurl = \"https://github.com/acme/{name}.git\"\nbranch = \"main\"\nrole = \"{role}\"\n"
        ));
    }
    std::fs::write(project_dir.join("rwv.toml"), toml).unwrap();
}

fn write_lock(project_dir: &Path, repos: &[(&str, &str)]) {
    let entries: Vec<String> = repos
        .iter()
        .map(|(repo, version)| {
            format!(
                "{repo:?}: {{\"type\": \"git\", \"url\": \"https://example.invalid/{repo}.git\", \"version\": {version:?}}}"
            )
        })
        .collect();
    let raw = format!("{{\"repositories\": {{{}}}}}", entries.join(","));
    let lock = repoweave::manifest::LockFile::from_json_str(&raw).unwrap();
    repoweave::lock::write_lock_in(&repoweave::views::Views::new(), &lock, project_dir).unwrap();
}

fn run_locked(cwd: &Path) -> (String, bool) {
    let out = rwv_cmd()
        .args(["doctor", "--locked"])
        .current_dir(cwd)
        .output()
        .expect("rwv failed to start");
    (
        String::from_utf8(out.stdout).expect("stdout not utf-8"),
        out.status.success(),
    )
}

fn run_doctor_text(cwd: &Path) -> String {
    let out = rwv_cmd()
        .args(["doctor"])
        .current_dir(cwd)
        .output()
        .expect("rwv failed to start");
    String::from_utf8(out.stdout).expect("stdout not utf-8")
}

fn run_doctor_json(cwd: &Path) -> Value {
    let out = rwv_cmd()
        .args(["doctor", "--json"])
        .current_dir(cwd)
        .output()
        .expect("rwv failed to start");
    let stdout = String::from_utf8(out.stdout).expect("stdout not utf-8");
    serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("invalid JSON: {e}\n{stdout}"))
}

/// The `--locked` line for `repo`, with the leading `<repo>: ` stripped.
fn locked_line(stdout: &str, repo: &str) -> String {
    let prefix = format!("{repo}: ");
    stdout
        .lines()
        .find_map(|l| l.strip_prefix(&prefix))
        .unwrap_or_else(|| panic!("`--locked` printed no line for {repo}; got:\n{stdout}"))
        .to_owned()
}

/// The `(tip, lock)` pair out of a `tip <a> ≠ lock <b>` line. Panics rather than
/// returning an `Option`: a parse that quietly yields nothing is how a
/// comparison test passes while comparing nothing.
fn drift_pair(stdout: &str, repo: &str) -> (String, String) {
    let line = locked_line(stdout, repo);
    let rest = line
        .strip_prefix("tip ")
        .unwrap_or_else(|| panic!("`--locked` line for {repo} is not a drift line: {line:?}"));
    let (tip, lock) = rest
        .split_once(" ≠ lock ")
        .unwrap_or_else(|| panic!("`--locked` drift line for {repo} unparseable: {line:?}"));
    assert!(
        !tip.is_empty() && !lock.is_empty(),
        "`--locked` drift line for {repo} carried an empty revision: {line:?}"
    );
    (tip.to_owned(), lock.to_owned())
}

fn violations_for(doc: &Value, repo: &str) -> Vec<Value> {
    doc.get("violations")
        .and_then(|v| v.as_array())
        .unwrap_or_else(|| panic!("violations missing or not an array: {doc}"))
        .iter()
        .filter(|v| v.get("path").and_then(|p| p.as_str()) == Some(repo))
        .cloned()
        .collect()
}

fn kinds(violations: &[Value]) -> Vec<String> {
    let mut out: Vec<String> = violations
        .iter()
        .map(|v| {
            v.get("kind")
                .and_then(|k| k.as_str())
                .unwrap_or_else(|| panic!("violation without a kind: {v}"))
                .to_owned()
        })
        .collect();
    out.sort();
    out
}

/// Both surfaces name the same two revisions, in the same spelling, for a lock
/// entry both of them enumerate — and neither reports the repo that matches.
///
#[test]
fn locked_and_pin_agree_on_the_revisions_they_report() {
    let tmp = common::tempdir().unwrap();
    let (root, project_dir) = make_workspace(tmp.path());

    let drifted = root.join(DRIFTED);
    let drifted_pin = init_repo(&drifted);
    let drifted_tip = commit_more(&drifted);

    let clean_tip = init_repo(&root.join(CLEAN));

    write_manifest(&project_dir, &[(DRIFTED, "owned"), (CLEAN, "owned")]);
    write_lock(
        &project_dir,
        &[(DRIFTED, &drifted_pin), (CLEAN, &clean_tip)],
    );
    seal_project_repo(&project_dir);

    let (stdout, ok) = run_locked(&root);
    assert!(
        !ok,
        "`--locked` must exit non-zero on drift; got:\n{stdout}"
    );
    assert_eq!(
        locked_line(&stdout, CLEAN),
        "ok",
        "the matching repo must read `ok`; got:\n{stdout}"
    );
    let (locked_tip, locked_lock) = drift_pair(&stdout, DRIFTED);

    let doc = run_doctor_json(&root);
    assert!(
        violations_for(&doc, CLEAN).is_empty(),
        "the matching repo must raise no violation; got:\n{doc}"
    );
    let stale = violations_for(&doc, DRIFTED);
    assert_eq!(
        kinds(&stale),
        vec!["pin".to_owned()],
        "the drifted repo's violations must be `pin`; got:\n{doc}"
    );
    let stale = stale
        .iter()
        .find(|v| v["kind"] == "pin")
        .expect("a pin record");
    let json_actual = stale.get("actual").and_then(|v| v.as_str()).unwrap();
    let json_locked = stale.get("locked").and_then(|v| v.as_str()).unwrap();

    let shown = |revision: &str| repoweave::vcs::short_revision(revision).to_owned();
    assert_eq!(
        (locked_tip.clone(), locked_lock.clone()),
        (shown(json_actual), shown(json_locked)),
        "`--locked` and `pin` must name the same tip and the same lock \
         revision, abbreviated in text; `--locked` said tip={locked_tip} \
         lock={locked_lock}, the pipeline said actual={json_actual} locked={json_locked}"
    );
    let text = run_doctor_text(&root);
    let stale_line = format!(
        "{DRIFTED} locked={} actual={};",
        shown(json_locked),
        shown(json_actual)
    );
    assert!(
        text.contains(&stale_line),
        "doctor's text names the revisions as `--locked` does: wanted {stale_line:?} in:\n{text}"
    );
    assert_eq!(
        (json_actual, json_locked),
        (drifted_tip.as_str(), drifted_pin.as_str()),
        "both surfaces must report the tip SHA against the lock's pin"
    );
}

/// A lock entry whose repo is absent from disk is `--locked`'s finding and the
/// pipeline's silence, and the silence is deliberate.
///
/// `resolve_versions` drops the entry before `scan_pins` runs, so no
/// `pin` is reachable for it. The role is `reference`, which is exempt
/// from `dangling-reference` because a reference clone is allowed to be absent.
/// Coverage reads the raw lock, which carries the entry, so it is quiet — a
/// coverage check reading the resolved lock instead would call the entry missing
/// and tell the operator to write one `rwv.lock` already has.
///
/// The two `reference` repos differ in exactly one fact: whether the lock names
/// them. Without the second, "the pipeline reports nothing" is equally true of a
/// pipeline whose coverage check does nothing at all.
#[test]
fn locked_reports_an_absent_lock_entry_the_pipeline_stays_quiet_about() {
    let tmp = common::tempdir().unwrap();
    let (root, project_dir) = make_workspace(tmp.path());

    let server_tip = init_repo(&root.join(SERVER));

    write_manifest(
        &project_dir,
        &[
            (SERVER, "owned"),
            (ABSENT, "reference"),
            (UNLOCKED, "reference"),
        ],
    );
    write_lock(
        &project_dir,
        &[(SERVER, &server_tip), (ABSENT, &server_tip)],
    );
    seal_project_repo(&project_dir);

    let lock_text = std::fs::read_to_string(project_dir.join("rwv.lock")).unwrap();
    assert!(
        lock_text.contains(ABSENT),
        "fixture is vacuous: the lock must carry an entry for the absent repo"
    );
    assert!(
        !lock_text.contains(UNLOCKED),
        "fixture is vacuous: the control repo must have no lock entry"
    );
    for repo in [ABSENT, UNLOCKED] {
        assert!(
            !root.join(repo).exists(),
            "fixture is vacuous: {repo} must not be on disk"
        );
    }

    let (stdout, ok) = run_locked(&root);
    assert!(
        !ok,
        "`--locked` must exit non-zero for a lock entry with no repo on disk; got:\n{stdout}"
    );
    assert_eq!(
        locked_line(&stdout, SERVER),
        "ok",
        "the present repo must read `ok`; got:\n{stdout}"
    );
    let absent_line = locked_line(&stdout, ABSENT);
    assert!(
        absent_line.starts_with("missing on disk"),
        "`--locked` must name the condition for the absent repo; got: {absent_line:?}"
    );
    assert!(
        absent_line.contains("run `rwv update` to materialize it"),
        "`--locked` must name the verb that materializes the repo; got: {absent_line:?}"
    );

    let doc = run_doctor_json(&root);
    assert!(
        violations_for(&doc, SERVER).is_empty(),
        "the present, matching repo must raise no violation; got:\n{doc}"
    );
    assert_eq!(
        kinds(&violations_for(&doc, ABSENT)),
        Vec::<String>::new(),
        "an absent-on-disk `reference` repo the lock does name is a state the \
         pipeline has nothing correct to say about; got:\n{doc}"
    );
    assert_eq!(
        kinds(&violations_for(&doc, UNLOCKED)),
        vec!["pin".to_owned()],
        "the same repo without a lock entry is what `pin` `none` is for, \
         so the silence above is about this lock and not a dead check; got:\n{doc}"
    );
}

#[test]
fn a_checkout_that_is_there_and_does_not_open_is_neither_missing_nor_at_an_unknown_revision() {
    let tmp = common::tempdir().unwrap();
    let (root, project_dir) = make_workspace(tmp.path());
    let [server, clean] = [SERVER, CLEAN].map(|repo| init_repo(&root.join(repo)));
    write_manifest(&project_dir, &[(SERVER, "owned"), (CLEAN, "owned")]);
    write_lock(&project_dir, &[(SERVER, &server), (CLEAN, &clean)]);
    seal_project_repo(&project_dir);
    std::fs::write(root.join(SERVER).join(".git/HEAD"), "no head\n").unwrap();
    std::fs::write(root.join(CLEAN).join(".git/config"), "[no config\n").unwrap();

    let (stdout, ok) = run_locked(&root);
    assert!(!ok, "{stdout}");
    let doc = run_doctor_json(&root);
    for repo in [SERVER, CLEAN] {
        let line = locked_line(&stdout, repo);
        assert!(line.contains("does not read ("), "{line}");
        assert_eq!(
            kinds(&violations_for(&doc, repo)),
            ["head-unreadable"],
            "{doc}"
        );
    }
}
