//! A `jj` command run in one checkout moves another's branch: the next `rwv`
//! verb there finds that checkout on its branch, at the new commit.

use crate::common;
use crate::common::jj_command::{colocate, jj, rebase};
use serde_json::Value;

const APP: &str = "github/acme/app";

#[test]
fn status_in_a_workweave_whose_branch_jj_rebased_elsewhere_reads_it_on_the_new_commit() {
    let w = common::build_workspace("proj", &[(APP, "owned")]);
    let out = common::rwv()
        .args(["workweave", "create", "--project", "proj", "seat"])
        .current_dir(&w.workspace)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let seat = w.workspace.parent().unwrap().join(".workweaves/proj--seat");
    let (home, app) = (w.workspace.join(APP), seat.join(APP));
    let branch = common::git_in(&app, &["branch", "--show-current"]);
    std::fs::write(app.join("two.txt"), "two\n").unwrap();
    std::fs::write(app.join("edited.txt"), "committed\n").unwrap();
    common::git_in(&app, &["add", "."]);
    common::git_in(&app, &["commit", "-q", "-m", "two"]);
    std::fs::write(app.join("edited.txt"), "edited\n").unwrap();
    std::fs::write(home.join("ahead.txt"), "ahead\n").unwrap();
    common::git_in(&home, &["add", "."]);
    common::git_in(&home, &["commit", "-q", "-m", "ahead"]);
    let ahead = common::git_in(&home, &["rev-parse", "HEAD"]);
    colocate(&home);
    jj(&home, |_| {});
    rebase(
        &home,
        common::git_in(&app, &["rev-parse", "HEAD"]).trim(),
        ahead.trim(),
    );

    let out = common::rwv()
        .args(["status", "--json"])
        .current_dir(&seat)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));

    let status: Value = serde_json::from_slice(&out.stdout).unwrap();
    let repos = status["repos"].as_array().unwrap();
    let row = repos.iter().find(|r| r["path"] == APP).unwrap();
    assert_eq!(row["branch"], branch.trim(), "{row:#}");
    assert_eq!(
        row["edits"],
        serde_json::json!({"changed": 1, "marked_for_commit": 0, "unresolved": 0, "untracked": 0})
    );
    let head = common::git_in(&app, &["symbolic-ref", "HEAD"]);
    assert_eq!(head.trim(), format!("refs/heads/{}", branch.trim()));
    let parent = common::git_in(&app, &["rev-parse", "HEAD~1"]);
    assert_eq!(parent.trim(), ahead.trim());
    let edited = std::fs::read_to_string(app.join("edited.txt")).unwrap();
    assert_eq!(edited, "edited\n");
    assert!(app.join("ahead.txt").exists());
}
