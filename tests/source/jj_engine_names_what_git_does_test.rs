//! What the jj engine leaves to git's own code is `src/jj/by_git.rs`, by name,
//! and `src/jj/capture.rs`, which stores what it keeps through git: no other
//! file of it starts a git or opens a repository on git's backend.

use crate::common::src_scan::production_lines;
use std::collections::BTreeSet;

const RUNS_GIT: [&str; 4] = ["running_git", "GitVcs", "git_vcs(", "Command::new(\"git"];

const LISTED: [&str; 2] = ["jj/by_git.rs", "jj/capture.rs"];

#[test]
fn only_the_named_files_of_the_jj_engine_run_git() {
    let runs_git: Vec<_> = production_lines()
        .into_iter()
        .filter(|line| line.file.starts_with("jj/") && !line.file.ends_with("tests.rs"))
        .filter(|line| RUNS_GIT.iter().any(|needle| line.text.contains(needle)))
        .collect();
    let elsewhere: Vec<String> = runs_git
        .iter()
        .filter(|line| !LISTED.contains(&line.file.as_str()))
        .map(|line| format!("{}: {}", line.site(), line.text.trim()))
        .collect();
    assert!(
        elsewhere.is_empty(),
        "name it in {} and call it there:\n{}",
        LISTED[0],
        elsewhere.join("\n")
    );
    let files: BTreeSet<&str> = runs_git.iter().map(|line| line.file.as_str()).collect();
    assert_eq!(
        files,
        BTreeSet::from(LISTED),
        "a listed file that runs no git leaves the list"
    );
}
