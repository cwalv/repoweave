//! What the jj engine leaves to git's own code is `src/jj/by_git.rs`, whole:
//! no other file of it starts a git or opens a repository on git's backend.

use crate::common::src_scan::production_lines;

const RUNS_GIT: [&str; 4] = ["running_git", "GitVcs", "git_vcs(", "Command::new(\"git"];

const LIST: &str = "jj/by_git.rs";

#[test]
fn only_the_named_list_of_the_jj_engine_runs_git() {
    let runs_git: Vec<_> = production_lines()
        .into_iter()
        .filter(|line| line.file.starts_with("jj/") && !line.file.ends_with("_tests.rs"))
        .filter(|line| RUNS_GIT.iter().any(|needle| line.text.contains(needle)))
        .collect();
    assert!(
        runs_git.iter().any(|line| line.file == LIST),
        "the scan finds nothing in {LIST} itself, so it is pointed at the wrong tree"
    );
    let elsewhere: Vec<String> = runs_git
        .iter()
        .filter(|line| line.file != LIST)
        .map(|line| format!("{}: {}", line.site(), line.text.trim()))
        .collect();
    assert!(
        elsewhere.is_empty(),
        "name it in {LIST} and call it there:\n{}",
        elsewhere.join("\n")
    );
}
