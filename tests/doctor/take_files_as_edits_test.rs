//! `rwv doctor --fix --take-files-as-edits` acts on the checkouts of the
//! workspace it runs in and names the command for another workspace's.

use crate::common;

const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";

fn unrecorded_seat() -> (
    common::PushWorkspace,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let w = common::build_workspace("proj", &[(APP, "owned")]);
    let out = common::rwv()
        .args(["workweave", "create", "--project", "proj", "seat"])
        .current_dir(&w.workspace)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let seat = w.workspace.parent().unwrap().join(".workweaves/proj--seat");
    let app = seat.join(APP);
    let first = common::git_in(&app, &["ls-files"])
        .lines()
        .next()
        .expect("the member tracks a file")
        .to_owned();
    std::fs::write(app.join(first), "changed\n").unwrap();
    common::git_in(&app, &["reflog", "expire", "--expire=now", "--all"]);
    (w, seat, app)
}

fn doctor(args: &[&str], at: &std::path::Path) -> String {
    let out = common::rwv()
        .arg("doctor")
        .args(args)
        .current_dir(at)
        .output()
        .unwrap();
    common::cli::describe(&out)
}

#[test]
fn from_the_primary_a_seats_unrecorded_checkout_is_named_with_the_command_for_the_seat() {
    let (w, seat, app) = unrecorded_seat();
    let log = common::git_in(&app, &["reflog", "show", "HEAD"]);

    let said = doctor(
        &[
            "--all",
            "--fix",
            "--take-files-as-edits",
            app.to_str().unwrap(),
        ],
        &w.workspace,
    );

    assert!(said.contains("drift could not be read"), "{said}");
    assert!(said.contains("another workspace"), "{said}");
    assert!(
        said.contains(&format!(
            "rwv -C {}",
            repoweave::path_spelling::command_word(&seat)
        )),
        "{said}"
    );
    assert_eq!(common::git_in(&app, &["reflog", "show", "HEAD"]), log);
}

#[test]
fn from_the_seat_its_unrecorded_checkout_is_recorded() {
    let (_w, seat, app) = unrecorded_seat();

    let said = doctor(
        &["--fix", "--take-files-as-edits", app.to_str().unwrap()],
        &seat,
    );

    assert!(said.contains("recorded that its files stand"), "{said}");
    assert!(!said.contains("drift could not be read"), "{said}");
    assert!(
        !common::git_in(&app, &["reflog", "show", "HEAD"]).is_empty(),
        "the checkout records where it stands"
    );
}

#[test]
fn a_checkout_the_run_does_not_report_is_refused_and_nothing_is_recorded() {
    let (_w, seat, app) = unrecorded_seat();
    let log = common::git_in(&app, &["reflog", "show", "HEAD"]);

    let said = doctor(
        &["--fix", "--take-files-as-edits", "github/acme/nowhere"],
        &seat,
    );

    assert!(
        said.contains(
            &repoweave::path_spelling::native_relative("github/acme/nowhere")
                .display()
                .to_string()
        ),
        "{said}"
    );
    assert!(
        said.contains("names no checkout of this run's scope"),
        "{said}"
    );
    assert_eq!(common::git_in(&app, &["reflog", "show", "HEAD"]), log);
}

#[test]
fn the_same_command_run_again_finds_the_checkout_already_recorded() {
    let (_w, seat, app) = unrecorded_seat();
    let args = ["--fix", "--take-files-as-edits", app.to_str().unwrap()];
    assert!(doctor(&args, &seat).contains("recorded that its files stand"));

    let said = doctor(&args, &seat);

    assert!(said.contains("already recorded; nothing to do"), "{said}");
    assert!(!said.contains("names no checkout"), "{said}");
}

#[test]
fn only_the_named_checkout_is_recorded() {
    let w = common::build_workspace("proj", &[(APP, "owned"), (LIB, "owned")]);
    let out = common::rwv()
        .args(["workweave", "create", "--project", "proj", "seat"])
        .current_dir(&w.workspace)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let seat = w.workspace.parent().unwrap().join(".workweaves/proj--seat");
    for member in [APP, LIB] {
        let dir = seat.join(member);
        let first = common::git_in(&dir, &["ls-files"])
            .lines()
            .next()
            .expect("the member tracks a file")
            .to_owned();
        std::fs::write(dir.join(first), "changed\n").unwrap();
        common::git_in(&dir, &["reflog", "expire", "--expire=now", "--all"]);
    }
    let lib_log = common::git_in(seat.join(LIB), &["reflog", "show", "HEAD"]);

    let said = doctor(
        &[
            "--fix",
            "--take-files-as-edits",
            seat.join(APP).to_str().unwrap(),
        ],
        &seat,
    );

    assert!(said.contains("recorded that its files stand"), "{said}");
    assert!(
        !common::git_in(seat.join(APP), &["reflog", "show", "HEAD"]).is_empty(),
        "the named checkout records where it stands"
    );
    assert_eq!(
        common::git_in(seat.join(LIB), &["reflog", "show", "HEAD"]),
        lib_log,
        "the checkout no value names is left as it was"
    );
}
