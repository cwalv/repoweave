//! `tests/required-tools.tsv` lists every program the suite starts by name,
//! and scripts/check-tools.sh checks the list before the first test.
//!
//! The list is held to the tests in both directions: a program a test starts
//! by a literal name is on it, and a row is a name some test or helper spells.
//! A program started through a binding, or by a script a test runs, is not
//! seen.

use regex::Regex;
use std::collections::BTreeSet;
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn listed() -> Vec<(String, String, String)> {
    let text = std::fs::read_to_string(root().join("tests/required-tools.tsv")).unwrap();
    text.lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            assert_eq!(fields.len(), 3, "a row is tool, scope, platform: {line:?}");
            assert!(
                ["suite", "tool_matrix", "skip"].contains(&fields[1]),
                "unknown scope in {line:?}"
            );
            assert!(
                ["any", "unix"].contains(&fields[2]),
                "unknown platform in {line:?}"
            );
            (fields[0].into(), fields[1].into(), fields[2].into())
        })
        .collect()
}

fn test_sources() -> Vec<(String, String)> {
    let tracked = crate::common::cleared_env::command("git")
        .args(["ls-files", "--", "tests"])
        .current_dir(root())
        .output()
        .unwrap();
    assert!(tracked.status.success());
    String::from_utf8_lossy(&tracked.stdout)
        .lines()
        .filter(|path| path.ends_with(".rs") && *path != "tests/source/required_tools_test.rs")
        .map(|path| {
            (
                path.to_owned(),
                std::fs::read_to_string(root().join(path)).unwrap(),
            )
        })
        .collect()
}

#[test]
fn every_program_a_test_starts_by_name_is_listed() {
    let spawn = Regex::new(
        r#"(?:cleared_env::command_on\([^"]*|(?:cleared_env::command|Command::new|skip_without_tool|resolve_tool_or_skip)\(\s*)"([A-Za-z0-9_.+-]+)""#,
    )
    .unwrap();
    let sources = test_sources();
    assert!(sources.len() > 100, "the scan saw {} files", sources.len());
    let started: BTreeSet<String> = sources
        .iter()
        .flat_map(|(_, text)| spawn.captures_iter(text).map(|c| c[1].to_owned()))
        .collect();
    assert!(started.contains("git"), "the scan found no spawn of git");
    let names: BTreeSet<String> = listed().into_iter().map(|(tool, _, _)| tool).collect();
    let unlisted: Vec<&String> = started.difference(&names).collect();
    assert!(
        unlisted.is_empty(),
        "started by name and not in tests/required-tools.tsv: {unlisted:?}"
    );
}

#[test]
fn every_listed_program_is_one_a_test_spells() {
    let sources = test_sources();
    let stale: Vec<String> = listed()
        .into_iter()
        .map(|(tool, _, _)| tool)
        .filter(|tool| {
            let quoted = format!("\"{tool}\"");
            !sources.iter().any(|(_, text)| text.contains(&quoted))
        })
        .collect();
    assert!(
        stale.is_empty(),
        "listed in tests/required-tools.tsv and spelled by no test: {stale:?}"
    );
}

#[cfg(unix)]
#[test]
fn the_check_names_every_missing_program_together() {
    let empty = crate::common::tempdir().unwrap();
    let out = crate::common::cleared_env::command("/bin/sh")
        .arg(root().join("scripts/check-tools.sh"))
        .args(["suite", "tool_matrix"])
        .env("PATH", empty.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let said = String::from_utf8_lossy(&out.stderr);
    for (tool, scope, platform) in listed() {
        if scope == "skip" || platform == "unix" && cfg!(windows) {
            continue;
        }
        assert!(
            said.split(&[' ', ':'][..]).any(|word| word == tool),
            "{tool} is not named in {said:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn the_check_passes_when_nothing_it_is_asked_for_is_missing() {
    let empty = crate::common::tempdir().unwrap();
    let out = crate::common::cleared_env::command("/bin/sh")
        .arg(root().join("scripts/check-tools.sh"))
        .arg("a-scope-no-row-has")
        .env("PATH", empty.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}
