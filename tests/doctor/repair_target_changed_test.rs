//! `repair-target-changed`: the `.rwv-workweave` marker a `rwv doctor --fix`
//! repair re-reads is gone between the scan and the repair.

use std::path::PathBuf;

use crate::common;
use crate::common::cli::{describe, refused, succeed};
use repoweave::refusal::RefusalKind;

fn seat_of(w: &common::PushWorkspace) -> PathBuf {
    w.workspace
        .parent()
        .unwrap()
        .join(".workweaves")
        .join(format!("{}--feat", w.project_name))
}

fn workweave(w: &common::PushWorkspace) -> PathBuf {
    succeed(
        &["workweave", "create", "--project", &w.project_name, "feat"],
        &w.workspace,
    );
    seat_of(w)
}

fn held_doctor_fix(w: &common::PushWorkspace, seat: &std::path::Path) -> std::process::Output {
    let mut fix = common::rwv_std();
    fix.args(["doctor", "--fix"]).current_dir(&w.workspace);
    let held = common::pause::Paused::spawn(
        fix,
        "doctor-repairs-begun",
        &w.workspace.parent().unwrap().join("pause-repairs"),
    )
    .unwrap_or_else(|e| panic!("doctor --fix reaches its repairs: {e}"));
    std::fs::remove_file(seat.join(".rwv-workweave")).unwrap();
    held.release()
}

fn empty_index(w: &common::PushWorkspace) {
    let index = common::index_file_of(w.workspace.join("projects").join(&w.project_name));
    let mut emptied: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&index).unwrap()).unwrap();
    emptied["workweaves"] = serde_json::json!({});
    std::fs::write(&index, serde_json::to_string_pretty(&emptied).unwrap()).unwrap();
}

fn point_parent_nowhere(w: &common::PushWorkspace, seat: &std::path::Path) {
    let marker = seat.join(".rwv-workweave");
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
    json["parent"] = serde_json::json!(w.workspace.parent().unwrap().join("gone-parent"));
    std::fs::write(&marker, serde_json::to_string(&json).unwrap()).unwrap();
}

fn text_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
}

/// Drives `doctor --fix` with the marker vanishing after the scan, then
/// reruns the advised `rwv doctor --fix`. Returns what the held run printed
/// and what the rerun printed.
fn vanish_then_rerun(
    w: &common::PushWorkspace,
    seat: &std::path::Path,
) -> (std::process::Output, std::process::Output) {
    let held = held_doctor_fix(w, seat);
    let advised = common::advised_command(&text_of(&held), "rwv doctor --fix");
    let rerun = common::run_advised(&advised, &w.workspace);
    (held, rerun)
}

/// A workweave on disk but absent from the index is reported
/// `unregistered-workweave`; its marker vanishing between the scan and the
/// adoption must fail that repair as a race, not adopt a workweave nobody
/// surveyed. The run exits 1 with a `core-finding` naming the vanished
/// marker and routes to `repair-target-changed`; re-running `rwv doctor --fix`,
/// the advice, completes without it.
#[test]
fn a_marker_vanishing_before_the_adoption_fails_the_repair_and_the_rerun_completes() {
    let w = common::build_workspace("proj", &[("github/acme/app", "owned")]);
    let seat = workweave(&w);
    empty_index(&w);

    let (held, rerun) = vanish_then_rerun(&w, &seat);

    refused(&held, RefusalKind::RepairTargetChanged);
    assert!(
        text_of(&held).contains("vanished before --fix could adopt the workweave"),
        "the vanished marker is reported:\n{}",
        describe(&held)
    );
    assert!(
        !text_of(&rerun).contains("vanished before --fix"),
        "the rerun does not race:\n{}",
        describe(&rerun)
    );
    assert!(
        !text_of(&rerun).contains("core-finding"),
        "the rerun completes its repairs:\n{}",
        describe(&rerun)
    );
}

/// The same race on `dangling-parent`: the marker names a parent that does
/// not exist, and vanishes before the re-point. Reachable only for a
/// workweave the index does not record (a recorded one has its marker
/// restored first, from the index), so the unregistered adoption fails with
/// it. The rerun completes without either.
#[test]
fn a_marker_vanishing_before_the_re_point_fails_the_repair_and_the_rerun_completes() {
    let w = common::build_workspace("proj", &[("github/acme/app", "owned")]);
    let seat = workweave(&w);
    empty_index(&w);
    point_parent_nowhere(&w, &seat);

    let (held, rerun) = vanish_then_rerun(&w, &seat);

    refused(&held, RefusalKind::RepairTargetChanged);
    assert!(
        text_of(&held).contains("vanished before --fix could re-point it"),
        "the vanished marker is reported:\n{}",
        describe(&held)
    );
    assert!(
        !text_of(&rerun).contains("vanished before --fix")
            && !text_of(&rerun).contains("core-finding"),
        "the rerun completes:\n{}",
        describe(&rerun)
    );
}
