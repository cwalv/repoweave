//! `rwv undo` of a landing in a build that keeps no operation log refuses by
//! name and changes nothing.

use crate::common;
use crate::common::unchanged::{assert_unchanged, everything};
use repoweave::refusal::RefusalKind;
use std::path::Path;
use std::process::Output;

const APP: &str = "github/acme/app";

fn run(dir: &Path, args: &[&str]) -> Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

#[test]
fn an_undo_after_a_landing_is_refused_as_having_no_log_and_changes_nothing() {
    let w = common::build_workspace("proj", &[(APP, "owned")]);
    let root = w.workspace.clone();
    let made = run(&root, &["workweave", "create", "--project", "proj", "seat"]);
    assert!(made.status.success(), "{}", common::cli::describe(&made));
    let seat = root.parent().unwrap().join(".workweaves/proj--seat");
    let app = seat.join(APP);
    std::fs::write(app.join("landed.txt"), "landed\n").unwrap();
    common::git_in(&app, &["add", "landed.txt"]);
    common::git_in(&app, &["commit", "-qm", "landed"]);
    let landed = run(&seat, &["land"]);
    assert!(
        landed.status.success(),
        "{}",
        common::cli::describe(&landed)
    );
    let top = root.parent().unwrap();
    let before = everything(top);

    let out = run(&seat, &["undo"]);

    let said = common::cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(
        said.contains(&RefusalKind::NoOperationLog.token()),
        "{said}"
    );
    assert_unchanged(&before, top, &said);
}
