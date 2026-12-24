//! A checkout of a workweave whose making or removal was killed on the jj
//! engine: what a person did in it since is kept by whatever verb they run
//! next, and a removal cut short once the checkout's files went is named by
//! `rwv doctor`, which leaves one that a landing began to that landing.

use crate::common;
use crate::common::cli::{describe, run, succeed};
use crate::common::pause::Paused;
use std::path::{Path, PathBuf};

const APP: &str = "github/acme/app";
const CREATE: &[&str] = &["workweave", "create", "--project", "proj", "seat"];
const DELETE: &[&str] = &["workweave", "delete", "--project", "proj", "seat"];
const TYPED: &str = "typed after the kill\n";

struct Weave {
    of: common::PushWorkspace,
    seat: PathBuf,
}

/// What a person does in the checkout once rwv was killed.
#[derive(Debug, Clone, Copy)]
enum Deed {
    Edit,
    Commit,
}

impl Weave {
    fn new() -> Self {
        let of = common::build_workspace("proj", &[(APP, "owned")]);
        let seat = of
            .workspace
            .parent()
            .unwrap()
            .join(".workweaves/proj--seat");
        Self { of, seat }
    }

    fn with_a_seat() -> Self {
        let weave = Self::new();
        succeed(CREATE, weave.primary());
        weave
    }

    /// One whose seat holds a commit to land.
    fn with_work() -> Self {
        let weave = Self::with_a_seat();
        std::fs::write(weave.app().join("work.txt"), "work\n").unwrap();
        common::git_in(weave.app(), &["add", "."]);
        common::git_in(weave.app(), &["commit", "-qm", "work"]);
        weave
    }

    fn primary(&self) -> &Path {
        &self.of.workspace
    }

    fn app(&self) -> PathBuf {
        self.seat.join(APP)
    }

    /// `rwv args`, run in `at` and killed at `point` of its write in the
    /// seat's member checkout.
    fn killed(&self, args: &[&str], at: &Path, point: &str) {
        let mut rwv = common::rwv_std();
        rwv.args(args)
            .current_dir(at)
            .env("RWV_TEST_PAUSE_IN", self.app());
        let hold = self.primary().parent().unwrap().join("hold");
        let held = Paused::spawn(rwv, point, &hold);
        held.unwrap_or_else(|e| panic!("{e}")).kill();
    }

    /// Do `deed` in the checkout; the commit it made. The lock a kill left on
    /// the index goes first, as git's refusal says to do.
    fn worked_in(&self, deed: Deed) -> Option<String> {
        let app = self.app();
        std::fs::write(app.join("README"), TYPED).unwrap();
        std::fs::write(app.join("mine.txt"), TYPED).unwrap();
        let Deed::Commit = deed else {
            return None;
        };
        let lock = ["rev-parse", "--absolute-git-dir"];
        let lock = Path::new(&common::git_in(&app, &lock)).join("index.lock");
        if lock.exists() {
            std::fs::remove_file(lock).unwrap();
        }
        common::git_in(&app, &["add", "."]);
        common::git_in(&app, &["commit", "-qm", "after the kill"]);
        Some(common::git_in(&app, &["rev-parse", "HEAD"]))
    }

    /// A commit is kept on a branch, in a restore point or where the checkout
    /// stands; an edit in its file or in a restore point.
    fn assert_kept(&self, commit: Option<&str>, said: &str) {
        let home = self.primary().join(APP);
        let app = self.app();
        if let Some(commit) = commit {
            let refs = [
                "for-each-ref",
                "--contains",
                commit,
                "refs/heads",
                "refs/rwv/backup",
            ];
            let stands = app.exists() && common::git_in(&app, &["rev-parse", "HEAD"]) == commit;
            assert!(stands || !common::git_in(&home, &refs).is_empty(), "{said}");
            return;
        }
        let points = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup"];
        let points = common::git_in(&home, &points);
        for file in ["README", "mine.txt"] {
            let in_place = std::fs::read_to_string(app.join(file)).is_ok_and(|t| t == TYPED);
            let in_a_point = points.lines().any(|point| {
                let held = common::git()
                    .args(["show", &format!("{point}:{file}")])
                    .current_dir(&home)
                    .output()
                    .unwrap();
                held.stdout == TYPED.as_bytes()
            });
            assert!(in_place || in_a_point, "{file} is lost: {said}");
        }
    }
}

#[test]
fn what_was_done_in_a_checkout_since_its_making_was_killed_is_kept() {
    let steps = [
        ("create-added", false),
        ("store-index", true),
        ("store-marked", true),
    ];
    for (point, has_files) in steps {
        for deed in [Deed::Edit, Deed::Commit] {
            for next in [&["doctor", "--fix"][..], CREATE, DELETE] {
                let weave = Weave::new();
                weave.killed(CREATE, weave.primary(), point);
                let app = weave.app();
                assert!(app.join(".git").exists(), "{point}");
                assert_eq!(app.join("README").exists(), has_files, "{point}");
                let note = weave.primary().join(APP).join(".git/rwv-store-writing");
                assert_eq!(note.exists(), has_files, "{point}");
                assert!(!weave.seat.join("projects").exists(), "{point}");
                let commit = weave.worked_in(deed);

                let out = run(next, weave.primary());

                let said = format!("{point}, {deed:?}, rwv {next:?}: {}", describe(&out));
                weave.assert_kept(commit.as_deref(), &said);
            }
        }
    }
}

#[test]
fn what_was_done_in_a_checkout_since_its_removal_was_killed_is_kept() {
    for deed in [Deed::Edit, Deed::Commit] {
        for next in [&["doctor", "--fix"][..], DELETE] {
            let weave = Weave::with_a_seat();
            weave.killed(DELETE, weave.primary(), "remove-marked");
            assert!(weave.seat.join(".rwv-deleting").exists());
            let commit = weave.worked_in(deed);

            let out = run(next, weave.primary());

            let said = format!("{deed:?}, rwv {next:?}: {}", describe(&out));
            weave.assert_kept(commit.as_deref(), &said);
        }
    }
}

#[test]
fn what_was_done_in_a_checkout_since_a_retire_was_killed_removing_it_is_kept() {
    for deed in [Deed::Edit, Deed::Commit] {
        for next in [&["abort"][..], &["land", "--continue"]] {
            let weave = Weave::with_work();
            weave.killed(&["land", "--retire"], &weave.seat, "remove-marked");
            assert!(weave.seat.join(".rwv-op").exists());
            assert!(weave.seat.join(".rwv-deleting").exists());
            let commit = weave.worked_in(deed);

            let out = run(next, &weave.seat);

            let said = format!("{deed:?}, rwv {next:?}: {}", describe(&out));
            weave.assert_kept(commit.as_deref(), &said);
        }
    }
}

/// Until its files go, all in one rename, a checkout whose removal was killed
/// stands whole and there is nothing to name.
#[test]
fn a_removal_killed_once_the_checkouts_files_went_is_named_by_doctor_and_ended_by_the_delete() {
    let weave = Weave::with_a_seat();
    weave.killed(DELETE, weave.primary(), "tree-trashed");
    let app = weave.app();
    assert!(!app.exists() && weave.seat.exists());

    for at in [weave.primary(), &weave.seat] {
        let said = describe(&run(&["doctor"], at));
        let what = format!("a removal moved out of {} and was cut short", app.display());
        assert!(said.contains(&what), "{said}");
        assert!(said.contains("doctor --fix"), "{said}");
    }

    succeed(DELETE, weave.primary());
    assert!(!weave.seat.exists());
    let said = describe(&succeed(&["doctor", "--all"], weave.primary()));
    assert!(!said.contains("proj--seat"), "{said}");
}

#[test]
fn doctor_fix_elsewhere_leaves_a_removal_a_landing_began_to_that_landing() {
    let weave = Weave::with_work();
    weave.killed(&["land", "--retire"], &weave.seat, "tree-trashed");
    let app = weave.app();
    assert!(!app.exists() && weave.seat.join(".rwv-op").exists());
    let home = weave.primary().join(APP);
    let registered = common::git_in(&home, &["worktree", "list", "--porcelain"]);
    let seat = weave.seat.display();

    let said = describe(&run(&["doctor", "--fix"], weave.primary()));

    assert!(said.contains(&app.display().to_string()), "{said}");
    for ends in ["land --continue", "abort"] {
        assert!(said.contains(&format!("rwv -C {seat} {ends}")), "{said}");
    }
    assert!(!app.exists(), "it is not made again: {said}");
    let now = common::git_in(&home, &["worktree", "list", "--porcelain"]);
    assert_eq!(now, registered, "{said}");

    let said = describe(&succeed(&["land", "--continue"], &weave.seat));
    assert!(!weave.seat.exists(), "{said}");
}
