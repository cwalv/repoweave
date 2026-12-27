//! git's `branch.<b>.mergeOptions` is the operator's for the merges typed by
//! hand: a merge rwv makes moves the branch and brings every file whatever it
//! says.

use std::path::Path;

use super::pull_test::{stderr, weave, Weave, MEMBER, PROJECT};
use crate::common;

const OPTIONS: [&str; 3] = ["--squash", "--no-commit", "--strategy=ours"];

fn commit(repo: &Path, file: &str) {
    std::fs::write(repo.join(file), file).unwrap();
    common::git_in(repo, &["add", file]);
    common::git_in(repo, &["commit", "-m", file]);
}

fn succeeds(weave: &Weave, args: &[&str]) {
    let out = weave.rwv(args);
    assert!(out.status.success(), "rwv {args:?}: {}", stderr(&out));
}

/// `rwv args` run as `git -c branch.main.mergeOptions=<options>` runs an alias
/// of the operator's that starts it.
fn under_dash_c(weave: &Weave, options: &str, args: &[&str]) {
    let rwv = env!("CARGO_BIN_EXE_rwv");
    let alias = format!("!cd \"${{GIT_PREFIX:-.}}\" && '{rwv}'");
    let set = common::git()
        .args(["config", "--global", "alias.rwv-here", &alias])
        .output()
        .unwrap();
    assert!(set.status.success(), "{}", stderr(&set));
    let ran = common::git()
        .args([
            "-c",
            &format!("branch.main.mergeOptions={options}"),
            "rwv-here",
        ])
        .args(args)
        .current_dir(&weave.primary)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{options} {args:?}: {}", stderr(&ran));
}

fn a_pull_takes_the_upstream_whatever_the_merge_options_and_however_they_are_given(dash_c: bool) {
    for options in OPTIONS {
        for merges in [false, true] {
            let weave = weave();
            let upstream = weave.forge_project_commit(None, None);
            let project = weave.primary.join("projects").join(PROJECT);
            let mut pull = vec!["pull"];
            if merges {
                commit(&project, "mine.txt");
                pull.push("--merge-upstream");
            }
            if dash_c {
                under_dash_c(&weave, options, &pull);
            } else {
                weave.git_project(&["config", "branch.main.mergeOptions", options]);
                succeeds(&weave, &pull);
            }

            let holds = ["merge-base", "--is-ancestor", &upstream, "main"];
            weave.git_project(&holds);
            assert!(project.join("notes.txt").exists(), "{options} {merges}");
            assert_eq!(project.join("mine.txt").exists(), merges, "{options}");
            assert_eq!(weave.git_project(&["status", "--porcelain"]), "");
        }
    }
}

#[test]
fn a_pull_takes_the_upstream_in_whatever_the_branchs_merge_options_say() {
    a_pull_takes_the_upstream_whatever_the_merge_options_and_however_they_are_given(false);
}

#[test]
fn a_pull_takes_the_upstream_in_whatever_a_dash_c_says_of_the_merge_options() {
    a_pull_takes_the_upstream_whatever_the_merge_options_and_however_they_are_given(true);
}

#[test]
fn a_landing_that_merges_brings_every_file_whatever_the_branches_merge_options_say() {
    for options in OPTIONS {
        let weave = weave();
        succeeds(&weave, &["branch", "set-history", "merge"]);
        succeeds(&weave, &["workweave", "create", "w"]);
        let seat = weave
            .parent
            .join(".workweaves")
            .join(format!("{PROJECT}--w"));
        commit(&seat.join(MEMBER), "feature.txt");
        commit(&weave.primary.join(MEMBER), "main.txt");
        succeeds(&weave, &["lock", "--commit"]);
        for branch in ["main", &format!("{PROJECT}--w")] {
            let key = format!("branch.{branch}.mergeOptions");
            weave.git_member(&["config", &key, options]);
            weave.git_project(&["config", &key, options]);
        }

        let landed = common::rwv().arg("land").current_dir(&seat).output();

        let landed = landed.unwrap();
        assert!(landed.status.success(), "{options}: {}", stderr(&landed));
        let on_main = weave.git_member(&["ls-tree", "--name-only", "main"]);
        for file in ["feature.txt", "main.txt"] {
            assert!(on_main.contains(file), "{options}: no {file}: {on_main}");
        }
        assert_eq!(weave.git_member(&["status", "--porcelain"]), "");
    }
}
