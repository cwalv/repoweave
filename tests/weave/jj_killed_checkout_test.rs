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
    Stage,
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

    /// The newest log entry; each is named by when it was made.
    fn last_entry(&self) -> String {
        let said = describe(&succeed(&["undo", "--list"], self.primary()));
        let is_entry = |word: &&str| {
            let parts = word.split_once('-');
            parts.is_some_and(|(at, id)| {
                at.len() == 13
                    && at.bytes().all(|b| b.is_ascii_digit())
                    && id.len() == 8
                    && id.bytes().all(|b| b.is_ascii_hexdigit())
            })
        };
        let words = said.split(|c: char| !c.is_ascii_alphanumeric() && c != '-');
        let newest = words.filter(is_entry).max();
        newest.unwrap_or_else(|| panic!("{said}")).to_owned()
    }

    /// Do `deed` in the checkout; the commit it made. The lock a kill left on
    /// the index goes first, as git's refusal says to do.
    fn worked_in(&self, deed: Deed) -> Option<String> {
        let app = self.app();
        std::fs::write(app.join("README"), TYPED).unwrap();
        std::fs::write(app.join("mine.txt"), TYPED).unwrap();
        if let Deed::Edit = deed {
            return None;
        }
        let lock = ["rev-parse", "--absolute-git-dir"];
        let lock = Path::new(&common::git_in(&app, &lock)).join("index.lock");
        if lock.exists() {
            std::fs::remove_file(lock).unwrap();
        }
        common::git_in(&app, &["add", "README", "mine.txt"]);
        if let Deed::Stage = deed {
            return None;
        }
        common::git_in(&app, &["commit", "-qm", "after the kill"]);
        Some(common::git_in(&app, &["rev-parse", "HEAD"]))
    }

    /// What of a person's work is gone. A commit is kept on a branch, in a
    /// restore point or where the checkout stands; an edit in its file or in a
    /// restore point.
    fn lost(&self, commit: Option<&str>, said: &str) -> Vec<String> {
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
            let is_kept = stands || !common::git_in(&home, &refs).is_empty();
            let lost = (!is_kept).then(|| format!("the commit is lost: {said}"));
            return Vec::from_iter(lost);
        }
        let points = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup"];
        let points = common::git_in(&home, &points);
        let is_lost = |file: &&str| {
            let in_place = std::fs::read_to_string(app.join(file)).is_ok_and(|t| t == TYPED);
            let in_a_point = points.lines().any(|point| {
                let held = common::git()
                    .args(["show", &format!("{point}:{file}")])
                    .current_dir(&home)
                    .output()
                    .unwrap();
                held.stdout == TYPED.as_bytes()
            });
            !in_place && !in_a_point
        };
        let lost = ["README", "mine.txt"].into_iter().filter(is_lost);
        lost.map(|file| format!("{file} is lost: {said}")).collect()
    }

    fn assert_kept(&self, commit: Option<&str>, said: &str) {
        let lost = self.lost(commit, said);
        assert!(lost.is_empty(), "{}", lost.join("\n"));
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

/// A verb that has nothing to do with the seat an undo was killed in, and where
/// it runs.
const APART: [(&str, bool); 2] = [("lock", false), ("land", true)];

impl Weave {
    /// Two seats, of which the one with work was landed and retired; the entry
    /// of that.
    fn retired() -> (Self, String) {
        let weave = Self::with_work();
        let exclude = weave.primary().join(APP).join(".git/info/exclude");
        std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
        std::fs::write(exclude, "*.log\n").unwrap();
        let other = ["workweave", "create", "--project", "proj", "other"];
        succeed(&other, weave.primary());
        succeed(&["land", "--retire"], &weave.seat);
        assert!(!weave.seat.exists());
        let landed = weave.last_entry();
        (weave, landed)
    }

    fn run_apart(&self, (verb, in_the_other_seat): (&str, bool)) -> std::process::Output {
        let other = self.seat.with_file_name("proj--other");
        let at = if in_the_other_seat {
            &other
        } else {
            self.primary()
        };
        run(&[verb], at)
    }

    /// [`Weave::worked_in`], with a file git ignores.
    fn worked_in_with_a_log(&self, deed: Deed) -> Option<String> {
        let commit = self.worked_in(deed);
        std::fs::write(self.app().join("mine.log"), TYPED).unwrap();
        commit
    }

    fn assert_its_log_stands(&self, said: &str) {
        let log = std::fs::read_to_string(self.app().join("mine.log"));
        assert!(log.is_ok_and(|text| text == TYPED), "{said}");
    }
}

#[test]
fn what_was_done_in_a_checkout_since_an_undo_was_killed_making_it_again_is_kept() {
    for point in ["create-added", "store-index", "store-marked"] {
        for deed in [Deed::Edit, Deed::Stage, Deed::Commit] {
            for next in APART {
                let (weave, landed) = Weave::retired();
                weave.killed(&["undo", &landed], weave.primary(), point);
                assert!(weave.app().join(".git").exists(), "{point}");
                let commit = weave.worked_in_with_a_log(deed);

                let out = weave.run_apart(next);

                let said = format!("{point}, {deed:?}, {next:?}: {}", describe(&out));
                weave.assert_kept(commit.as_deref(), &said);
                weave.assert_its_log_stands(&said);
                if let ("store-marked", _) | (_, Deed::Stage | Deed::Commit) = (point, deed) {
                    continue;
                }
                assert!(out.status.success(), "{said}");
                let app = weave.app();
                let used = format!("{} was used since", app.display());
                assert!(said.contains(&used), "{said}");
                let edits = common::git_in(&app, &["status", "--porcelain"]);
                assert_eq!(edits, "M README\n?? mine.txt", "{said}");
                assert_eq!(
                    std::fs::read_to_string(app.join("work.txt")).unwrap(),
                    "work\n",
                    "{said}"
                );
                let on = common::git_in(&app, &["symbolic-ref", "--short", "HEAD"]);
                assert_eq!(on, "proj--seat", "{said}");
            }
        }
    }
}

#[test]
fn a_checkout_an_undo_was_killed_making_again_is_whole_after_the_next_verb() {
    for point in ["create-added", "store-index", "store-marked"] {
        let (weave, landed) = Weave::retired();
        weave.killed(&["undo", &landed], weave.primary(), point);

        let said = describe(&weave.run_apart(APART[0]));

        let app = weave.app();
        assert!(said.contains("it is finished now\n"), "{point}: {said}");
        let edits = common::git_in(&app, &["status", "--porcelain"]);
        assert_eq!(edits, "", "{point}: {said}");
        assert!(app.join("work.txt").exists(), "{point}: {said}");
    }
}

/// An undo of an undo takes the checkout away that the first made again.
#[test]
fn what_was_done_in_a_checkout_since_an_undo_was_killed_removing_it_is_kept() {
    for deed in [Deed::Edit, Deed::Stage, Deed::Commit] {
        for next in APART {
            let (weave, landed) = Weave::retired();
            succeed(&["undo", &landed], weave.primary());
            let undone = weave.last_entry();
            assert_ne!(undone, landed);
            weave.killed(&["undo", &undone], weave.primary(), "remove-marked");
            assert!(weave.app().join("README").exists());
            let commit = weave.worked_in_with_a_log(deed);

            let out = weave.run_apart(next);

            let said = format!("{deed:?}, {next:?}: {}", describe(&out));
            weave.assert_kept(commit.as_deref(), &said);
            weave.assert_its_log_stands(&said);
        }
    }
}

#[test]
fn an_undo_refuses_to_make_a_checkout_where_a_person_works_in_a_half_made_one() {
    let (weave, landed) = Weave::retired();
    weave.killed(CREATE, weave.primary(), "create-added");
    weave.worked_in_with_a_log(Deed::Edit);

    let out = run(&["undo", &landed], weave.primary());

    let said = describe(&out);
    assert!(!out.status.success(), "{said}");
    weave.assert_kept(None, &said);
    weave.assert_its_log_stands(&said);
    assert!(said.contains(&weave.app().display().to_string()), "{said}");
}

/// With a commit made since on the branch it moved, the undo cannot be finished,
/// and so it is to be taken back.
#[test]
fn a_half_made_checkout_that_holds_a_persons_file_does_not_go_with_an_undo_taken_back() {
    for next in APART {
        let (weave, landed) = Weave::retired();
        weave.killed(&["undo", &landed], weave.primary(), "create-added");
        weave.worked_in_with_a_log(Deed::Edit);
        let home = weave.primary().join(APP);
        std::fs::write(home.join("README"), "moved on\n").unwrap();
        common::git_in(&home, &["commit", "-qam", "moved on"]);

        let out = weave.run_apart(next);

        let said = format!("{next:?}: {}", describe(&out));
        assert!(!out.status.success(), "{said}");
        weave.assert_kept(None, &said);
        weave.assert_its_log_stands(&said);
        let app = weave.app().display().to_string();
        assert!(said.contains(&app) && said.contains("mine.txt"), "{said}");
        assert!(!said.contains("commit --all"), "{said}");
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

impl Weave {
    /// One whose seat was made by an undo, with another member beside the app;
    /// and where that is: it goes first when the seat does.
    fn of_two() -> (Self, PathBuf) {
        let first = "github/acme/aaa";
        let of = common::build_workspace("proj", &[(first, "owned"), (APP, "owned")]);
        let seats = of.workspace.parent().unwrap().join(".workweaves");
        let seat = seats.join("proj--seat");
        let weave = Self { of, seat };
        succeed(CREATE, weave.primary());
        succeed(&["land", "--retire"], &weave.seat);
        succeed(&["undo", &weave.last_entry()], weave.primary());
        let first = weave.seat.join(first);
        (weave, first)
    }

    /// Undo the newest entry, which removes the seat, and type in the app while
    /// the checkout `first` goes.
    fn typed_in_while_it_goes(&self, first: &Path) -> std::process::Output {
        let mut undo = common::rwv_std();
        undo.args(["undo", &self.last_entry()])
            .current_dir(self.primary())
            .env("RWV_TEST_PAUSE_IN", first);
        let hold = self.primary().parent().unwrap().join("hold");
        let held = Paused::spawn(undo, "remove-marked", &hold);
        let held = held.unwrap_or_else(|e| panic!("{e}"));
        assert!(self.app().exists());
        self.worked_in(Deed::Edit);
        let out = held.release();
        std::fs::remove_dir_all(hold).unwrap();
        out
    }

    fn holds(&self, file: &str) -> String {
        std::fs::read_to_string(self.app().join(file)).unwrap_or_default()
    }
}

#[test]
fn what_is_typed_in_a_checkout_while_an_undo_removes_another_comes_back_with_its_undo() {
    let (weave, first) = Weave::of_two();

    let said = describe(&weave.typed_in_while_it_goes(&first));

    assert!(!weave.app().exists(), "{said}");
    weave.assert_kept(None, &said);
    assert!(said.contains("restore point"), "{said}");
    let back = describe(&succeed(&["undo", &weave.last_entry()], weave.primary()));
    assert_eq!(weave.holds("README"), TYPED, "{back}");
    assert_eq!(weave.holds("mine.txt"), TYPED, "{back}");
}

#[test]
fn the_edits_an_undo_was_killed_putting_back_are_put_back_or_named() {
    let mut wrong = Vec::new();
    let points = [
        "undo-checkout-made",
        "restorebackup-marked",
        "restorebackup-index",
    ];
    for point in points {
        for touched in [false, true] {
            let (weave, first) = Weave::of_two();
            let out = describe(&weave.typed_in_while_it_goes(&first));
            assert!(!weave.app().exists(), "{out}");
            weave.killed(&["undo", &weave.last_entry()], weave.primary(), point);
            assert!(weave.app().join("README").exists(), "{point}");
            if touched {
                std::fs::write(weave.app().join("README"), "typed later\n").unwrap();
            }

            let out = weave.run_apart(APART[0]);

            let said = format!("{point}, touched {touched}: {}", describe(&out));
            let (readme, mine) = (weave.holds("README"), weave.holds("mine.txt"));
            let is_right = match touched {
                false => readme == TYPED && mine == TYPED,
                true => readme == "typed later\n" && said.contains("restore point"),
            };
            if !is_right || !out.status.success() {
                wrong.push(format!("README {readme:?}, mine.txt {mine:?}: {said}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}
