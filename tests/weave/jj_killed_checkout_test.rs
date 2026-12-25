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
        let of = common::build_verbatim_workspace("proj", &[(APP, "owned")], Some("linear"));
        let seat = common::under(of.workspace.parent().unwrap(), ".workweaves/proj--seat");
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
        common::under(&self.seat, APP)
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
                assert!(common::says(&said, &used), "{said}");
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
    assert!(common::names_path(&said, &weave.app()), "{said}");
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
        assert!(
            common::says(&said, &app) && said.contains("mine.txt"),
            "{said}"
        );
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
        assert!(common::says(&said, &what), "{said}");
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
    let seat = repoweave::path_spelling::command_word(&weave.seat);

    let said = describe(&run(&["doctor", "--fix"], weave.primary()));

    assert!(common::names_path(&said, &app), "{said}");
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
        let of = common::build_verbatim_workspace(
            "proj",
            &[(first, "owned"), (APP, "owned")],
            Some("linear"),
        );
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

/// A making killed before the checkout was whole.
const HALF_MADE: [&str; 3] = ["create-added", "store-index", "store-marked"];

impl Weave {
    fn lock(&self) -> PathBuf {
        let private = ["rev-parse", "--absolute-git-dir"];
        Path::new(&common::git_in(self.app(), &private)).join("locked")
    }

    fn says(&self, args: &[&str]) -> String {
        describe(&run(args, self.primary()))
    }
}

#[test]
fn a_checkout_whose_making_was_killed_is_named_by_status_and_doctor() {
    let mut wrong = Vec::new();
    for point in HALF_MADE {
        let weave = Weave::new();
        weave.killed(CREATE, weave.primary(), point);
        let app = weave.app().display().to_string();
        for verb in ["status", "doctor"] {
            let said = weave.says(&[verb]);
            if !common::says(&said, &app) || !said.contains("rwv doctor --fix") {
                wrong.push(format!("{point}, rwv {verb}: {said}"));
            }
        }
        assert!(weave.lock().exists(), "{point}: a reader writes nothing");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What git shows as deleted there was never written, so a commit of all edits
/// would record deletions nobody made.
#[test]
fn no_verb_offers_a_commit_of_all_edits_in_a_half_made_checkout() {
    for point in HALF_MADE {
        for next in [
            &["status"][..],
            &["doctor"],
            &["doctor", "--all"],
            &["doctor", "--fix"],
            &["lock"],
            CREATE,
            DELETE,
        ] {
            let weave = Weave::new();
            weave.killed(CREATE, weave.primary(), point);
            let said = weave.says(next);
            assert!(!said.contains("commit --all"), "{point}, {next:?}: {said}");
        }
    }
}

#[test]
fn doctor_fix_finishes_a_checkout_whose_making_was_killed_around_what_was_put_there() {
    for point in HALF_MADE {
        for touched in [false, true] {
            let weave = Weave::new();
            weave.killed(CREATE, weave.primary(), point);
            if touched {
                weave.worked_in(Deed::Edit);
            }

            let said = weave.says(&["doctor", "--fix"]);

            let said = format!("{point}, touched {touched}: {said}");
            let app = weave.app();
            let edits = common::git_in(&app, &["status", "--porcelain"]);
            let theirs = match touched {
                true => "M README\n?? mine.txt",
                false => "",
            };
            assert_eq!(edits, theirs, "{said}");
            let on = common::git_in(&app, &["symbolic-ref", "--short", "HEAD"]);
            assert_eq!(on, "proj--seat", "{said}");
            assert!(!weave.lock().exists(), "{said}");
            assert!(app.join("README").exists(), "{said}");
        }
    }
}

#[test]
fn a_making_that_runs_is_not_called_cut_short_and_nothing_takes_its_checkout() {
    for point in ["create-added", "store-index"] {
        let weave = Weave::new();
        let mut create = common::rwv_std();
        create
            .args(CREATE)
            .current_dir(weave.primary())
            .env("RWV_TEST_PAUSE_IN", weave.app());
        let hold = weave.primary().parent().unwrap().join("hold");
        let held = Paused::spawn(create, point, &hold).unwrap_or_else(|e| panic!("{e}"));

        for verb in [&["status"][..], &["doctor"]] {
            let said = weave.says(verb);
            for calls in ["cut short", "interrupted"] {
                assert!(!said.contains(calls), "{point}, {verb:?}: {said}");
            }
            assert!(!said.contains("commit --all"), "{point}, {verb:?}: {said}");
        }
        assert!(weave.lock().exists(), "{point}");

        let out = held.release();
        assert!(out.status.success(), "{point}: {}", describe(&out));
        let edits = common::git_in(weave.app(), &["status", "--porcelain"]);
        assert_eq!(edits, "", "{point}");
        assert!(!weave.lock().exists(), "{point}");
    }
}

#[test]
fn a_checkout_that_only_lacked_the_end_of_its_making_is_whole_and_nobody_is_told() {
    let weave = Weave::new();
    weave.killed(CREATE, weave.primary(), "create-whole");
    let app = weave.app().display().to_string();
    let named = format!("{app}: a create");
    let said = weave.says(&["status"]);
    assert!(!common::says(&said, &named), "{said}");
    assert!(weave.lock().exists(), "{said}");

    let said = weave.says(&["workweave", "create", "--project", "proj", "other"]);

    assert!(!common::says(&said, &app), "{said}");
    assert!(!weave.lock().exists(), "{said}");
    let edits = common::git_in(weave.app(), &["status", "--porcelain"]);
    assert_eq!(edits, "", "{said}");
}

#[test]
fn an_undo_of_a_create_killed_making_a_checkout_takes_it_away_or_names_what_stands_there() {
    for is_used in [false, true] {
        let weave = Weave::new();
        weave.killed(CREATE, weave.primary(), "create-added");
        if is_used {
            weave.worked_in_with_a_log(Deed::Edit);
        }
        let settled = weave.says(&["undo"]);
        assert!(settled.contains("cut short"), "{settled}");

        let out = run(&["undo"], weave.primary());

        let said = describe(&out);
        assert_eq!(out.status.success(), !is_used, "{said}");
        assert_eq!(weave.seat.exists(), is_used, "{said}");
        if is_used {
            weave.assert_kept(None, &said);
            weave.assert_its_log_stands(&said);
            let app = weave.app().display().to_string();
            assert!(
                common::says(&said, &app) && said.contains("mine.txt"),
                "{said}"
            );
        }
    }
}

/// Where a person moved HEAD to since the kill.
const MOVES: [&[&[&str]]; 3] = [
    &[&["switch", "-qc", "mine"]],
    &[&["checkout", "-q", "--detach"]],
    &[&["switch", "-qc", "mine"], &["checkout", "-q", "--detach"]],
];

impl Weave {
    /// Kill a create at `point`, then make `moves` and delete a file; HEAD as it
    /// then stands.
    fn moved_since(&self, point: &str, moves: &[&[&str]]) -> String {
        self.killed(CREATE, self.primary(), point);
        for args in moves {
            common::git_in(self.app(), args);
        }
        let _ = std::fs::remove_file(self.app().join("README"));
        self.head()
    }

    fn head(&self) -> String {
        let private = ["rev-parse", "--absolute-git-dir"];
        let private = common::git_in(self.app(), &private);
        std::fs::read_to_string(Path::new(&private).join("HEAD")).unwrap()
    }
}

#[test]
fn a_checkout_made_whole_is_whole_wherever_a_person_moved_its_head() {
    for moves in MOVES {
        let weave = Weave::new();
        let head = weave.moved_since("create-whole", moves);
        let named = format!("{}: a create", weave.app().display());
        let said = weave.says(&["status"]);
        assert!(!common::says(&said, &named), "{moves:?}: {said}");

        let other = &["workweave", "create", "--project", "proj", "other"];
        for next in [&["doctor", "--fix"][..], other] {
            let said = format!("{moves:?}, {next:?}: {}", weave.says(next));

            assert!(!common::says(&said, &named), "{said}");
            assert_eq!(weave.head(), head, "{said}");
            assert!(!weave.app().join("README").exists(), "{said}");
        }
        assert!(!weave.lock().exists(), "{moves:?}");
    }
}

/// With git's logs off nothing says that HEAD once came to the branch.
#[test]
fn a_checkout_whose_making_was_cut_short_is_left_where_a_person_moved_its_head() {
    for (point, logs) in [("create-added", true), ("create-whole", false)] {
        for moves in MOVES {
            if point == "create-added" && moves.len() == 1 && moves[0][0] == "checkout" {
                continue; // HEAD is detached there from the start.
            }
            let weave = Weave::new();
            if !logs {
                let off = ["config", "core.logAllRefUpdates", "false"];
                common::git_in(weave.primary().join(APP), &off);
            }
            let head = weave.moved_since(point, moves);

            let said = weave.says(&["doctor", "--fix"]);

            let said = format!("{point}, {moves:?}: {said}");
            assert_eq!(weave.head(), head, "{said}");
            assert!(!weave.app().join("README").exists(), "{said}");
            let app = repoweave::path_spelling::command_word(&weave.app());
            let ends = format!("git -C {app} worktree unlock .");
            assert!(said.contains(&ends), "{said}");
            common::git_in(weave.app(), &["worktree", "unlock", "."]);
            let said = weave.says(&["doctor"]);
            assert!(!said.contains("interrupted-checkout-write"), "{said}");
        }
    }
}

/// Without rwv's own words on it a checkout is somebody's, however it looks.
#[test]
fn a_half_made_checkout_a_person_unlocked_is_left_to_them() {
    for next in [&["doctor", "--fix"][..], &["lock"], CREATE, DELETE] {
        let weave = Weave::new();
        weave.killed(CREATE, weave.primary(), "create-added");
        let app = weave.app();
        common::git_in(&app, &["worktree", "unlock", "."]);
        weave.worked_in(Deed::Edit);

        let said = weave.says(next);

        weave.assert_kept(None, &format!("{next:?}: {said}"));
    }
}

/// Only rwv's own words say that a checkout is not finished; any other lock
/// changes nothing but what git itself refuses over it.
#[test]
fn a_lock_a_person_set_says_nothing_of_a_making_and_stays() {
    let without_paths = |weave: &Weave, said: String| {
        common::path_as(&said, weave.primary().parent().unwrap(), "<root>")
    };
    let lock = ["worktree", "lock", "--reason", "usb disk", "."];
    let weave = Weave::with_a_seat();
    for verb in [&["status"][..], &["doctor"], &["doctor", "--all"]] {
        let before = without_paths(&weave, weave.says(verb));
        common::git_in(weave.app(), &lock);
        let after = without_paths(&weave, weave.says(verb));
        assert_eq!(before, after, "{verb:?}");
        let reason = std::fs::read_to_string(weave.lock()).unwrap();
        assert_eq!(reason.trim_end(), "usb disk");
        common::git_in(weave.app(), &["worktree", "unlock", "."]);
    }

    common::git_in(weave.app(), &lock);
    let said = weave.says(DELETE);
    assert!(weave.app().join("README").exists(), "{said}");
    assert!(said.contains("git worktree lock holds it"), "{said}");
    assert!(weave.lock().exists(), "{said}");

    let weave = Weave::with_work();
    weave.killed(&["land", "--retire"], &weave.seat, "remove-marked");
    common::git_in(weave.app(), &lock);
    let said = describe(&succeed(&["abort"], &weave.seat));
    assert!(weave.app().join("work.txt").exists(), "{said}");
    assert!(weave.lock().exists(), "{said}");
}

/// Doctor in the primary leaves the removal to the landing, whose abort is what
/// makes the checkout again.
#[test]
fn abort_makes_a_checkout_again_whose_removal_was_killed_once_its_files_went() {
    let weave = Weave::with_work();
    weave.killed(&["land", "--retire"], &weave.seat, "tree-trashed");
    assert!(!weave.app().exists());
    run(&["doctor", "--fix"], weave.primary());

    let said = describe(&run(&["abort"], &weave.seat));

    let app = weave.app();
    let work = std::fs::read_to_string(app.join("work.txt"));
    assert_eq!(work.ok().as_deref(), Some("work\n"), "{said}");
    let edits = common::git_in(&app, &["status", "--porcelain"]);
    assert_eq!(edits, "", "{said}");
    let on = common::git_in(&app, &["symbolic-ref", "--short", "HEAD"]);
    assert_eq!(on, "proj--seat", "{said}");
}

/// A build that keeps to git knows nothing of rwv's words on the lock.
#[test]
fn the_git_engine_takes_nothing_of_a_checkout_the_jj_engine_was_killed_making() {
    let verbs = [
        &["status"][..],
        &["doctor"],
        &["doctor", "--fix"],
        CREATE,
        DELETE,
    ];
    for verb in verbs {
        let weave = Weave::new();
        weave.killed(CREATE, weave.primary(), "create-added");
        weave.worked_in(Deed::Edit);

        let mut rwv = common::rwv_std();
        rwv.args(verb)
            .current_dir(weave.primary())
            .env("RWV_TEST_ENGINE", "git");
        let said = format!("{verb:?}: {}", describe(&rwv.output().unwrap()));

        weave.assert_kept(None, &said);
        assert!(!said.contains("commit --all"), "{said}");
        let seat = weave.seat.display().to_string();
        assert!(verb[0] != "doctor" || common::says(&said, &seat), "{said}");
    }
}

/// Killed while the checkout still says that it is being made.
#[test]
fn the_edits_an_undo_was_killed_before_putting_back_are_put_back_or_named() {
    for is_moved in [false, true] {
        let (weave, first) = Weave::of_two();
        let out = describe(&weave.typed_in_while_it_goes(&first));
        assert!(!weave.app().exists(), "{out}");
        let point = if is_moved {
            "create-added"
        } else {
            "create-whole"
        };
        weave.killed(&["undo", &weave.last_entry()], weave.primary(), point);
        assert!(weave.lock().exists(), "{point}");
        if is_moved {
            common::git_in(weave.app(), &["switch", "-qc", "mine"]);
        }
        let head = weave.head();

        let said = describe(&succeed(&[APART[0].0], weave.primary()));

        assert_eq!(weave.head(), head, "{said}");
        let readme = weave.holds("README");
        assert_eq!(readme == TYPED, !is_moved, "{readme:?}: {said}");
        let named = format!("what {} held before", weave.app().display());
        assert_eq!(common::says(&said, &named), is_moved, "{said}");
    }
}
