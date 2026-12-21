//! Runs the command blocks of the front-door pages (the README quick start,
//! the tutorial, the release-line how-to) and of the how-to recipes against the
//! built binary in a hermetic sandbox. `tests/docs/front-door-recipes.sh` holds the steps and
//! checks that each one is still written in its page verbatim.
//!
//! Each page is a test of its own: every recipe builds a sandbox of its own, so
//! the pages run side by side rather than as one serial script.

#![cfg(unix)]

use std::path::PathBuf;

use crate::common;

fn script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/docs/front-door-recipes.sh")
}

fn run_page(page: &str) {
    let bins = PathBuf::from(env!("CARGO_BIN_EXE_rwv"))
        .parent()
        .unwrap()
        .to_path_buf();
    let scratch = common::tempdir().unwrap();
    let out = crate::common::cleared_env::command("bash")
        .arg(script())
        .arg(&bins)
        .arg(page)
        .env("TMPDIR", scratch.path())
        .output()
        .expect("bash should be available");
    let log = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success(),
        "front-door recipe {page} failed:\n{log}"
    );
    assert!(
        log.lines().any(|line| line == format!("== {page}")),
        "{page} was not run:\n{log}"
    );
}

macro_rules! pages {
    ($($test:ident => $page:literal),* $(,)?) => {
        const PAGES: &[&str] = &[$($page),*];
        $(
            #[test]
            fn $test() {
                run_page($page);
            }
        )*
    };
}

pages! {
    tutorial => "tutorial",
    readme => "readme",
    release_line => "release-line",
    create_a_project => "create-a-project",
    add_a_repo => "add-a-repo",
    add_an_integration => "add-an-integration",
    migrate => "migrate",
    bring_home => "bring-home",
    each => "each",
    pr_review => "pr-review",
    stops => "stops",
    lineage => "lineage",
}

#[test]
fn every_page_the_script_runs_by_default_has_a_test() {
    let script = std::fs::read_to_string(script()).unwrap();
    let defaults = script
        .lines()
        .find_map(|line| line.strip_prefix("PAGES=${*:-"))
        .and_then(|rest| rest.strip_suffix('}'))
        .expect("the script names its default pages as PAGES=${*:-...}");
    assert_eq!(defaults.split_whitespace().collect::<Vec<_>>(), PAGES);
}

#[test]
fn the_script_carries_the_fsync_switch_through_its_own_cleared_environment() {
    let script = std::fs::read_to_string(script()).unwrap();
    let reexec = script
        .lines()
        .find(|line| line.contains("exec env -i"))
        .expect("the script clears its environment");
    assert!(
        reexec.contains(&format!(
            "${{{0}:+{0}=\"${0}\"}}",
            common::cleared_env::FSYNC_SWITCH
        )),
        "{reexec}"
    );
}
