//! `rwv doctor --kind` — the report filter.
//!
//! The filter narrows the report to named finding kinds, text and `--json`
//! both. Three pins, each an executed outcome:
//!
//!   1. The text view shows only the named kind, ITEMIZED — the filter is
//!      the drill-down that replaces `--json | jq`, so a kind whose class
//!      normally collapses to a per-class count line renders its records.
//!      Findings of other kinds are absent.
//!   2. `--json` carries the subset: the same records it would carry
//!      unfiltered, minus the other kinds — record shape untouched.
//!   3. An unknown kind name refuses, naming the valid set — a typo must
//!      not produce an empty report that reads as "clean".
//!   4. An integration issue's kind is a kind too: naming it admits those
//!      issues, and under `--json` a non-empty view fails the run, which is
//!      how CI escalates a warning such as `tool-missing`.
//!   5. That gate in its CI place: a clone over a missing tool exits 0 with
//!      the warning, and `--kind tool-missing` fails the same weave.
//!
//! The fixture holds findings of two kinds at once: two redundant orphaned
//! starting states (a collapsed reclamation class) and one misnamed workweave
//! directory (an itemized tree-integrity finding), so every assertion about
//! presence has a live absence to check against.

use std::path::{Path, PathBuf};

use crate::common;

fn make_workspace(parent: &Path, name: &str) -> PathBuf {
    let root = parent.join(name);
    std::fs::create_dir_all(root.join("github")).unwrap();
    std::fs::create_dir_all(root.join("projects")).unwrap();
    root
}

fn init_git_repo(path: &Path) -> String {
    std::fs::create_dir_all(path).unwrap();
    let run = |args: &[&str], dir: &Path| {
        let out = common::git()
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@test.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@test.com")
            .output()
            .expect("git command failed to start");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    run(&["init", "--initial-branch=main", "-q"], path);
    std::fs::write(path.join("README.md"), "init\n").unwrap();
    run(&["add", "README.md"], path);
    run(&["commit", "-q", "-m", "init"], path);
    run(&["rev-parse", "HEAD"], path)
}

fn write_manifest(project_dir: &Path, repos: &[(&str, &str)]) {
    std::fs::create_dir_all(project_dir).unwrap();
    let mut manifest = String::new();
    for (path, url) in repos {
        manifest.push_str(&format!(
            "[repositories.\"{path}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\nrole = \"owned\"\n"
        ));
    }
    std::fs::write(project_dir.join("rwv.toml"), manifest).unwrap();
}

fn add_savepoint(repo: &Path, op_id: &str, sha: &str) {
    common::savepoint::plant_at(repo, op_id, sha);
}

/// Two redundant starting states + one misnamed workweave dir, two kinds live.
fn two_kind_fixture(parent: &Path) -> PathBuf {
    let root = make_workspace(parent, "ws");
    let repo_rel = "github/acme/server";
    let repo_abs = root.join(repo_rel);
    let head_sha = init_git_repo(&repo_abs);
    write_manifest(
        &root.join("projects").join("my-app"),
        &[(repo_rel, "https://github.com/acme/server.git")],
    );
    add_savepoint(&repo_abs, "511111111111111111", &head_sha);
    add_savepoint(&repo_abs, "522222222222222222", &head_sha);

    // Misnamed dir: valid marker naming this primary, project half of the
    // basename disagreeing with it.
    let ww_dir = root
        .parent()
        .expect("workspace root has a parent")
        .join(".workweaves")
        .join("other--feat-x");
    std::fs::create_dir_all(&ww_dir).unwrap();
    let primary = repoweave::path_spelling::resolve(&root).unwrap();
    std::fs::write(
        ww_dir.join(".rwv-workweave"),
        common::workweave_marker(&primary, "my-app", "feat-x", &primary),
    )
    .unwrap();
    root
}

fn rwv() -> assert_cmd::Command {
    common::rwv()
}

/// Pin 1: the text view of `--kind` shows only the named kind, itemized.
///
/// **Mutation evidence**, each an actual revert in `run_check` (check.rs):
/// dropping the `filter.admits` retain reddens the absence assertion (the
/// misnamed-dir line comes back); rendering the filtered set through
/// `violations_to_issues` instead of `itemized_violations_to_issues`
/// reddens the itemized assertions (the count line reappears and the
/// per-item lines vanish).
#[test]
fn kind_filter_text_shows_only_the_named_kind_itemized() {
    let tmp = common::tempdir().unwrap();
    let root = two_kind_fixture(tmp.path());

    let out = rwv()
        .args(["doctor", "--kind", "orphaned-starting-state"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "`--kind` admits a finding regardless of severity — exit 1 on the \
         two warning-severity matches"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);

    // Itemized: two per-item savepoint lines, not one count line.
    let item_lines = stdout
        .lines()
        .filter(|l| l.contains("orphaned-starting-state"))
        .count();
    assert_eq!(
        item_lines, 2,
        "the filter is the drill-down: each record renders its own line; \
         got:\n{stdout}"
    );
    assert!(
        !stdout.contains("redundant orphaned-starting-state findings"),
        "the count line must not render under the filter; got:\n{stdout}"
    );
    // Other kinds absent — including itemized ones and integration noise.
    assert!(
        !stdout.contains("disagrees with its records"),
        "a finding of another kind must be absent; got:\n{stdout}"
    );
    assert!(
        !stdout.contains("vscode-workspace") && !stdout.contains("rwv-ours"),
        "an integration issue is out of a view that names none of its kinds; \
         got:\n{stdout}"
    );
}

/// Pin 2: `--json --kind` carries the subset — same records, fewer of them.
///
/// **Mutation evidence**: dropping the `filter.admits` retain in
/// `run_check_json` reddens the subset assertion (the tree-integrity
/// record comes back).
#[test]
fn kind_filter_json_carries_the_subset_with_unchanged_records() {
    let tmp = common::tempdir().unwrap();
    let root = two_kind_fixture(tmp.path());

    let parse = |raw: &[u8]| -> serde_json::Value {
        serde_json::from_slice(raw).expect("doctor --json parses")
    };

    let unfiltered = parse(
        &rwv()
            .args(["doctor", "--json"])
            .current_dir(&root)
            .output()
            .unwrap()
            .stdout,
    );
    let filtered = parse(
        &rwv()
            .args(["doctor", "--json", "--kind", "orphaned-starting-state"])
            .current_dir(&root)
            .output()
            .unwrap()
            .stdout,
    );

    let of_kind = |doc: &serde_json::Value, kind: &str| -> Vec<serde_json::Value> {
        doc["violations"]
            .as_array()
            .expect("violations is an array")
            .iter()
            .filter(|v| v["kind"] == kind)
            .cloned()
            .collect()
    };

    // The unfiltered run carries both kinds (the fixture's premise). The
    // misnamed dir yields two tree-integrity records: `misnamed-dir` for its
    // basename, which `my-app` does not render, and `unregistered-workweave`
    // for the workweave its marker names.
    assert_eq!(of_kind(&unfiltered, "orphaned-starting-state").len(), 2);
    let mut tree_sub_kinds: Vec<String> = of_kind(&unfiltered, "workweave-tree-integrity")
        .iter()
        .map(|v| match &v["sub_kind"] {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Object(o) => o.keys().next().unwrap().clone(),
            other => panic!("unexpected sub_kind shape: {other}"),
        })
        .collect();
    tree_sub_kinds.sort();
    assert_eq!(tree_sub_kinds, ["misnamed-dir", "unregistered-workweave"]);

    // The filtered run carries the named kind's records BYTE-IDENTICAL to
    // their unfiltered selves, and nothing of any other kind.
    assert_eq!(
        of_kind(&filtered, "orphaned-starting-state"),
        of_kind(&unfiltered, "orphaned-starting-state"),
        "filtering selects a subset; it must not reshape the records"
    );
    let filtered_total = filtered["violations"].as_array().unwrap().len();
    assert_eq!(
        filtered_total, 2,
        "no record of another kind survives the filter; got: {filtered}"
    );
}

/// Pin 3: an unknown kind refuses, naming the valid set. Silently-empty
/// output would read as "clean", which is the one thing a typo must never
/// produce.
///
/// **Mutation evidence**: skipping the validation in `KindFilter::new`
/// (accepting unknown names) reddens the exit-status assertion — the run
/// succeeds with an empty report instead of refusing.
#[test]
fn kind_filter_refuses_an_unknown_kind_naming_the_valid_set() {
    let tmp = common::tempdir().unwrap();
    let root = two_kind_fixture(tmp.path());

    let out = rwv()
        .args(["doctor", "--kind", "no-such-kind"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "an unknown kind must refuse, not render an empty (clean-looking) \
         report"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("no-such-kind"),
        "the refusal names the offending value; got:\n{stderr}"
    );
    assert!(
        stderr.contains("orphaned-starting-state") && stderr.contains("alignment"),
        "the refusal lists the valid set the operator can pick from; \
         got:\n{stderr}"
    );
}

/// The register agreement behind the filter: `CheckViolation::kind` must equal
/// the `kind` tag serialization actually emits, for every corpus specimen —
/// every wire kind must be admissible by name, and the corpus must carry every
/// kind `ViolationKind::ALL` lists.
#[test]
fn a_violations_kind_is_the_tag_serialization_emits_for_the_whole_corpus() {
    use common::doctor_corpus::corpus;
    use repoweave::check::{KindFilter, ViolationKind};
    use std::collections::{BTreeSet, HashMap};

    let sampled: BTreeSet<String> = corpus().iter().map(|v| v.kind().to_string()).collect();
    let listed: BTreeSet<String> = ViolationKind::ALL.iter().map(ToString::to_string).collect();
    assert_eq!(sampled, listed, "the corpus and ViolationKind::ALL differ");

    let valid: std::collections::BTreeSet<String> = KindFilter::valid_kinds().into_iter().collect();
    assert!(
        valid.len() >= 30,
        "the schema walk recovered only {} kinds — it has stopped reading \
         the register",
        valid.len()
    );

    for v in corpus() {
        let declared = v.kind().to_string();
        let doc = serde_json::to_value(common::doctor_corpus::wire_document(
            vec![v],
            Vec::new(),
            Path::new("/ws"),
            &HashMap::new(),
            None,
            Vec::new(),
            vec![],
        ))
        .expect("doctor payload serializes");
        let emitted = doc["violations"][0]["kind"]
            .as_str()
            .expect("a violation serializes a kind tag")
            .to_string();
        assert_eq!(
            declared, emitted,
            "kind must state the tag serialization emits"
        );
        assert!(
            valid.contains(&declared),
            "every emitted kind is admissible by name: `{declared}` missing \
             from the schema-derived set {valid:?}"
        );
    }
}

/// Pin 4: `--kind tool-missing` admits the integration issue, and under
/// `--json` the filtered view fails the run on it while the same warning
/// leaves an unfiltered run green.
///
/// The control is the same weave with the tool on `PATH`: a filter that
/// admitted nothing, or a run that failed for another reason, would read the
/// same as one that failed on the finding.
#[cfg(unix)]
#[test]
fn kind_filter_admits_an_integration_issue_kind_and_json_fails_on_it() {
    let tmp = common::tempdir().unwrap();
    let root = two_kind_fixture(tmp.path());
    let member = root.join("github/acme/server");
    std::fs::write(
        member.join("package.json"),
        "{\"name\": \"server\", \"version\": \"0.1.0\"}\n",
    )
    .unwrap();
    let no_npm = common::tool_only_bin("git");
    let with_npm = tmp.path().join("with-npm");
    std::fs::create_dir_all(&with_npm).unwrap();
    std::os::unix::fs::symlink(which::which("git").unwrap(), with_npm.join("git")).unwrap();
    let npm = with_npm.join("npm");
    common::write_executable(&npm, "#!/bin/sh\nexit 0\n");

    let run = |args: &[&str], path: &Path| {
        rwv()
            .args(args)
            .current_dir(&root)
            .env("PATH", path)
            .output()
            .unwrap()
    };
    let parse = |raw: &[u8]| -> serde_json::Value {
        serde_json::from_slice(raw).expect("doctor --json parses")
    };

    let filtered = run(&["doctor", "--json", "--kind", "tool-missing"], &no_npm);
    let doc = parse(&filtered.stdout);
    let issues = doc["issues"].as_array().expect("issues is an array");
    assert!(
        !issues.is_empty()
            && issues
                .iter()
                .all(|i| i["kind"] == "tool-missing" && i["severity"] == "warning"),
        "the view holds the tool-missing warning and nothing else; got: {doc}"
    );
    assert!(
        issues.iter().any(|i| i["integration"] == "npm-workspaces"),
        "the npm finding is among them; got: {doc}"
    );
    assert_eq!(
        doc["violations"].as_array().map(Vec::len),
        Some(0),
        "violations of other kinds stay out; got: {doc}"
    );
    assert!(
        !filtered.status.success(),
        "a non-empty filtered view fails the run"
    );

    let control = run(&["doctor", "--json", "--kind", "tool-missing"], &with_npm);
    assert!(
        control.status.success(),
        "control: with the tool installed the view is empty and the run passes; got: {}",
        parse(&control.stdout)
    );

    let text = run(&["doctor", "--kind", "tool-missing"], &no_npm);
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(
        stdout.contains("[warning: tool-missing] npm-workspaces: npm is not on PATH")
            && stdout.contains("package-lock.json, which it writes, does not exist")
            && !stdout.contains("orphaned-starting-state"),
        "the text view lists the admitted issue and no other kind; got:\n{stdout}"
    );
}

/// The issue register is read off its schema, unit and data-carrying variants
/// alike, and no name in it is also a violation kind — a shared name would
/// make one `--kind` admit two unrelated findings.
#[test]
fn issue_kinds_are_admissible_and_share_no_name_with_violation_kinds() {
    use repoweave::check::KindFilter;

    let issue_kinds = KindFilter::issue_kinds();
    for tag in [
        "tool-missing",
        "integration-failed",
        "member-incompatibility",
    ] {
        assert!(
            issue_kinds.iter().any(|k| k == tag),
            "the schema walk lost `{tag}`: {issue_kinds:?}"
        );
    }
    let valid = KindFilter::valid_kinds();
    let distinct: std::collections::BTreeSet<&String> = valid.iter().collect();
    assert_eq!(
        distinct.len(),
        valid.len(),
        "a kind name appears in both registers: {valid:?}"
    );
}

/// The CI recipe: a clone over a missing ecosystem tool exits 0 with
/// a `tool-missing` warning, so the job's gate is `rwv doctor --kind
/// tool-missing`, which fails on that weave and passes once the tool is
/// installed.
#[cfg(unix)]
#[test]
fn a_clone_passes_over_a_missing_tool_and_the_kind_gate_fails_it() {
    let tmp = common::tempdir().unwrap();
    let seed = |name: &str, file: &str, body: &str, pinned: &[(&str, &str)]| -> String {
        let bare = tmp.path().join(format!("{name}.git"));
        common::git_in(
            tmp.path(),
            &[
                "init",
                "--bare",
                "--initial-branch=main",
                bare.to_str().unwrap(),
            ],
        );
        let work = tmp.path().join(format!("{name}-work"));
        common::git_in(
            tmp.path(),
            &["clone", bare.to_str().unwrap(), work.to_str().unwrap()],
        );
        std::fs::write(work.join(file), body).unwrap();
        if !pinned.is_empty() {
            common::fixture_lock_at_remote_tips(&work, pinned);
        }
        common::git_in(&work, &["add", "."]);
        common::git_in(
            &work,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@test.com",
                "commit",
                "-m",
                "seed",
            ],
        );
        common::git_in(&work, &["push", "origin", "main"]);
        common::file_url(&bare)
    };
    let member = seed(
        "web",
        "package.json",
        "{\"name\": \"web\", \"version\": \"0.1.0\"}\n",
        &[],
    );
    let project = seed(
        "app",
        "rwv.toml",
        &format!(
            "[repositories.\"local/acme/web\"]\ntype = \"git\"\nurl = \"{member}\"\n\
             branch = \"main\"\nrole = \"owned\"\n"
        ),
        &[("local/acme/web", member.as_str())],
    );

    let no_npm = common::tool_only_bin("git");
    let with_npm = tmp.path().join("with-npm");
    std::fs::create_dir_all(&with_npm).unwrap();
    std::os::unix::fs::symlink(which::which("git").unwrap(), with_npm.join("git")).unwrap();
    let npm = with_npm.join("npm");
    common::write_executable(&npm, "#!/bin/sh\nexit 0\n");

    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let run = |args: &[&str], path: &Path| {
        let out = common::rwv()
            .args(args)
            .current_dir(&ws)
            .env("PATH", path)
            .output()
            .unwrap();
        let report = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), report)
    };

    let (ok, report) = run(&["clone", &project], &no_npm);
    assert!(ok, "clone must not fail over a missing tool:\n{report}");
    assert!(
        report.contains("[warning: tool-missing] npm-workspaces: npm is not on PATH"),
        "clone must report the missing tool as a warning:\n{report}"
    );

    let (ok, report) = run(&["doctor", "--kind", "tool-missing"], &no_npm);
    assert!(!ok, "the gate must fail while npm is missing:\n{report}");

    let (ok, report) = run(&["doctor", "--kind", "tool-missing"], &with_npm);
    assert!(ok, "control: with npm installed the gate passes:\n{report}");
}

/// `--fix --kind` repairs the named kinds and nothing else in scope: a weave
/// whose integration file is missing and whose `projects/` holds an empty
/// directory gets the file regenerated and keeps the directory until
/// `projectless-dir` is named.
#[test]
fn fix_with_kind_repairs_only_the_named_kinds() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    common::rwv()
        .args(["init", "demo", "--history", "linear"])
        .current_dir(&ws)
        .assert()
        .success();
    let surfaced = ws.join("demo.code-workspace");
    let generated = ws.join("projects").join("demo").join("demo.code-workspace");
    let _ = std::fs::remove_file(&surfaced);
    std::fs::remove_file(&generated).unwrap();
    let empty = ws.join("projects").join("empty");
    std::fs::create_dir(&empty).unwrap();

    let fix = |kind: &str| {
        common::rwv()
            .args(["doctor", "--fix", "--kind", kind])
            .current_dir(&ws)
            .assert()
            .success()
    };

    fix("managed-file-missing");
    assert!(generated.is_file(), "the named kind is repaired");
    assert!(
        empty.is_dir(),
        "a finding of a kind `--kind` does not name is left as it stands"
    );

    std::fs::remove_file(&generated).unwrap();
    fix("projectless-dir");
    assert!(!empty.exists(), "naming its kind repairs it");
    assert!(
        !generated.exists(),
        "an integration issue of a kind `--kind` does not name is left as it stands"
    );
}
