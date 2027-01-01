//! `rwv workweave delete` of a workweave whose landing stopped and whose
//! project checkout is gone ends that landing, and with it the claim the
//! landing held on its target: what other verbs then do in the primary.

use crate::common::cli::describe;
#[cfg(feature = "test-pause")]
use crate::common::pause::Paused;
use crate::common::{self, git_in};
use std::path::{Path, PathBuf};
use std::process::Output;

const APP: &str = "github/acme/app";

struct Stopped {
    w: common::PushWorkspace,
    seat: PathBuf,
}

fn run(dir: &Path, args: &[&str]) -> Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

#[track_caller]
fn succeeds(dir: &Path, args: &[&str]) {
    let out = run(dir, args);
    assert!(out.status.success(), "{args:?}: {}", describe(&out));
}

fn commit(dir: &Path, text: &str) {
    std::fs::write(dir.join("a.txt"), format!("{text}\n")).unwrap();
    git_in(dir, &["commit", "-qam", text]);
}

impl Stopped {
    fn new() -> Self {
        let w = common::build_workspace("proj", &[(APP, "owned")]);
        let app = w.workspace.join(APP);
        std::fs::write(app.join("a.txt"), "old\n").unwrap();
        git_in(&app, &["add", "."]);
        git_in(&app, &["commit", "-qm", "files"]);
        succeeds(&w.workspace, &["lock", "--commit"]);
        succeeds(
            &w.workspace,
            &["workweave", "create", "--project", "proj", "seat"],
        );
        let seat = w.workspace.parent().unwrap().join(".workweaves/proj--seat");
        commit(&seat.join(APP), "landed");
        commit(&app, "theirs");
        succeeds(&w.workspace, &["lock", "--commit"]);
        let landing = run(&seat, &["land"]);
        assert!(!landing.status.success(), "{}", describe(&landing));
        std::fs::remove_dir_all(seat.join("projects/proj")).unwrap();
        git_in(seat.join(APP), &["rebase", "--abort"]);
        Self { w, seat }
    }

    fn delete_args(name: &str) -> [&str; 5] {
        [
            "workweave",
            "delete",
            name,
            "--discard-uncommitted",
            "--discard-unlanded",
        ]
    }

    fn delete(&self, name: &str) -> Output {
        run(&self.w.workspace, &Self::delete_args(name))
    }

    fn app(&self) -> PathBuf {
        self.w.workspace.join(APP)
    }

    fn primary_goes_on(&self) {
        commit(&self.app(), "after");
        succeeds(&self.w.workspace, &["lock", "--commit"]);
        succeeds(&self.w.workspace, &["push"]);
    }
}

#[test]
fn a_deleted_workweave_leaves_no_claim_that_stops_the_primary() {
    let s = Stopped::new();

    let delete = s.delete("seat");

    assert!(delete.status.success(), "{}", describe(&delete));
    assert!(!s.seat.exists());
    s.primary_goes_on();
}

#[test]
fn a_record_that_goes_unasked_with_a_landing_is_named() {
    let s = Stopped::new();
    std::fs::remove_dir_all(s.seat.join(APP)).unwrap();

    let delete = s.delete("seat");

    let said = describe(&delete);
    assert!(delete.status.success(), "{said}");
    let why = "the record of a missing folder went unasked";
    assert!(said.contains(why), "{said}");
}

#[cfg(feature = "test-pause")]
#[test]
fn a_delete_killed_before_it_wrote_anything_is_run_again_and_releases_the_claim() {
    let s = Stopped::new();
    let mut delete = common::rwv_std();
    delete
        .args(Stopped::delete_args("seat"))
        .current_dir(&s.w.workspace);
    let at = s.w.workspace.parent().unwrap().join("held-delete");
    let held = Paused::spawn(delete, "effect-1", &at).unwrap_or_else(|e| panic!("{e}"));
    held.kill();

    let again = s.delete("seat");

    assert!(again.status.success(), "{}", describe(&again));
    assert!(!s.seat.exists());
    s.primary_goes_on();
}

#[cfg(feature = "test-pause")]
#[test]
fn a_delete_killed_before_it_released_the_claim_leaves_it_held_and_names_what_releases_it() {
    let s = Stopped::new();
    let mut delete = common::rwv_std();
    delete
        .args(Stopped::delete_args("seat"))
        .current_dir(&s.w.workspace);
    let at = s.w.workspace.parent().unwrap().join("held-delete");
    let held = Paused::spawn(delete, "workweave-delete-folder-removed", &at)
        .unwrap_or_else(|e| panic!("{e}"));
    held.kill();

    let push = run(&s.w.workspace, &["push"]);

    let said = describe(&push);
    assert!(!push.status.success(), "{said}");
    assert!(said.contains("claim-owner-unreachable"), "{said}");
    assert!(!said.contains("--continue"), "{said}");
    let releases = said.lines().map(str::trim);
    let mut releases = releases.filter(|line| line.contains("--forget-gone-workspace"));
    let released = common::run_advised(releases.next().unwrap(), &s.w.workspace);
    assert!(released.status.success(), "{}", describe(&released));
    s.primary_goes_on();
}
