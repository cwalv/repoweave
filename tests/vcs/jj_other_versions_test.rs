//! A store that a `jj` of another release wrote to: what an old one dropped is
//! named by a verb that only reads and put back by the next that writes, and
//! what a newer one wrote is refused by both. Doctor names a `jj` on `PATH`
//! that is too old.

use crate::common;
use crate::common::jj_command::{
    colocate, jj_workspace, write_as_a_jj_before_0_45, written_by_another_jj,
};
use crate::common::unchanged::{assert_unchanged, everything};
use jj_lib::object_id::ObjectId as _;
use jj_lib::ref_name::WorkspaceName;
use pollster::FutureExt as _;
use serde_json::Value;
use std::path::Path;

const APP: &str = "github/acme/app";

fn head_of_the_seat(home: &Path) -> Option<String> {
    let repo = jj_workspace(home).load_at_head().block_on().unwrap();
    let heads = &repo.view().store_view().git_heads;
    let of_the_seat = heads
        .iter()
        .find(|(name, _)| *name != WorkspaceName::DEFAULT);
    Some(of_the_seat?.1.as_normal()?.hex())
}

#[test]
fn a_head_an_old_jj_dropped_is_named_once_by_status_and_put_back_by_a_lock() {
    let weave = common::build_workspace("proj", &[(APP, "owned")]);
    let root = weave.workspace.parent().unwrap();
    common::cli::succeed(
        &["workweave", "create", "--project", "proj", "seat"],
        &weave.workspace,
    );
    let seat = root.join(".workweaves/proj--seat");
    let (home, app) = (weave.workspace.join(APP), seat.join(APP));
    std::fs::write(app.join("two.txt"), "two\n").unwrap();
    common::git_in(&app, &["add", "."]);
    common::git_in(&app, &["commit", "-q", "-m", "two"]);
    common::cli::succeed(&["lock", "--commit"], &seat);
    let stands = common::git_in(&app, &["rev-parse", "HEAD"]);
    assert_eq!(head_of_the_seat(&home), Some(stands.clone()));
    write_as_a_jj_before_0_45(&home);
    assert_eq!(head_of_the_seat(&home), None);
    let before = everything(root);

    for args in [&["status"][..], &["status", "--json"], &["doctor", "--all"]] {
        let said = common::cli::describe(&common::cli::run(args, &seat));
        assert_unchanged(&before, root, &said);
        assert_eq!(said.matches("older than 0.45").count(), 1, "{said}");
        assert!(said.contains(&app.display().to_string()), "{said}");
    }

    std::fs::write(app.join("three.txt"), "three\n").unwrap();
    common::git_in(&app, &["add", "."]);
    common::git_in(&app, &["commit", "-q", "-m", "three"]);
    common::cli::succeed(&["lock", "--commit"], &seat);
    let stands = common::git_in(&app, &["rev-parse", "HEAD"]);
    assert_eq!(head_of_the_seat(&home), Some(stands));
}

#[test]
fn a_store_a_newer_jj_wrote_to_is_refused_alike_by_verbs_that_read_and_that_write() {
    let weave = common::build_workspace("proj", &[(APP, "owned")]);
    let home = weave.workspace.join(APP);
    if !home.join(".jj").exists() {
        colocate(&home);
    }
    std::fs::write(home.join("two.txt"), "two\n").unwrap();
    common::git_in(&home, &["add", "."]);
    common::git_in(&home, &["commit", "-q", "-m", "two"]);
    let view = jj_workspace(&home).load_at_head().block_on().unwrap();
    let field_14 = [14 << 3 | 2, 1, b'x'];
    written_by_another_jj(&home, view.view().store_view(), &field_14, &[]);
    let before = everything(&home);

    for args in [
        &["status"][..],
        &["doctor"],
        &["lock", "--commit"],
        &["workweave", "create", "--project", "proj", "seat"],
    ] {
        let said = common::cli::describe(&common::cli::run(args, &weave.workspace));
        assert!(said.contains("view field 14"), "rwv {args:?}: {said}");
        assert_unchanged(&before, &home, &format!("rwv {args:?}: {said}"));
    }
}

#[cfg(unix)]
#[test]
fn doctor_names_a_jj_on_path_older_than_0_45_and_no_other() {
    let weave = common::build_workspace("proj", &[(APP, "owned")]);
    let bin = weave.workspace.parent().unwrap().join("bin");
    let path = common::cargo_stand_in_path(&bin);
    let jj = bin.join("jj");
    let found = |says: Option<&str>| {
        match says {
            Some(says) => common::write_executable(&jj, format!("#!/bin/sh\necho '{says}'\n")),
            None => std::fs::remove_file(&jj).unwrap(),
        }
        let out = common::rwv()
            .args(["doctor", "--json"])
            .current_dir(&weave.workspace)
            .env("PATH", &path)
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{e}: {}", common::cli::describe(&out)));
        let violations = report["violations"].as_array().unwrap().clone();
        violations
            .into_iter()
            .find(|v| v["kind"] == "outdated-vcs-tool")
    };

    let old = found(Some("jj 0.44.0")).expect("an old jj is named");
    assert_eq!(old["installed"], "0.44.0");
    assert_eq!(old["absolute_path"], jj.display().to_string());
    assert_eq!(found(Some("jj 0.45.0")), None);
    assert_eq!(found(Some("no version")), None);
    assert_eq!(found(None), None);
}
