//! An undo, an abort and the taking back rwv does by itself, each killed at
//! about ten moments spread over its run and typed again, in checkouts where a
//! person's files lie.

use super::jj_every_verb_test::{upstream_ahead, Fixture};
use super::jj_log_test::{conflicting, primary, project, run, run_ok, World};
use super::jj_undo_test::{
    all, assert_all_settled, assert_jj_agrees, assert_same, at_primary, commit, id, last, said,
};
use super::jj_write_race_test::{git, ok, write, Landing, APP};
use crate::common::pause::{Paused, TRACE_VARIABLE};
use std::path::{Path, PathBuf};
use std::process::Command;

const MOMENTS: usize = 10;

/// `rwv <args>` in `at`, about to be killed.
struct Start {
    l: Landing,
    at: PathBuf,
    args: Vec<String>,
    /// All that stands once it has ended, whatever cut it short before.
    wanted: Wanted,
    /// The checkout a person's files lie in.
    files: PathBuf,
    /// The refusal of a run whose work the killed one had finished.
    done: &'static str,
    /// What a person had typed into `a.txt` at a stop.
    typed_at_the_stop: bool,
}

/// A place a run can be held at: a point, and the checkout below the fixture's
/// root, or the number, that narrows it.
type Moment = (String, Option<PathBuf>);

fn root(l: &Landing) -> PathBuf {
    primary(l).parent().unwrap().to_path_buf()
}

const LYING: [(&str, &str); 4] = [
    ("mine.txt", "not staged\n"),
    ("staged.txt", "staged, and more\n"),
    ("loose.txt", "untracked\n"),
    (".env", "ignored\n"),
];

/// The object git keeps `staged\n` as.
const STAGED: &str = "19d9cc8584ac2c7dcf57d2680375e80f099dc481";

const SINCE: (&str, &str) = ("since.txt", "typed since\n");

fn lay_edits(dir: &Path) {
    write(dir, "staged.txt", "staged\n");
    git(dir, &["add", "staged.txt"]);
    for (path, text) in &LYING[..3] {
        write(dir, path, text);
    }
}

fn lay(l: &Landing, dir: &Path) {
    write(&l.app, ".git/info/exclude", ".env\n");
    lay_edits(dir);
    write(dir, LYING[3].0, LYING[3].1);
}

/// Everything as it stands, and as it stands with files lying in `dir`. They
/// are gone again: a verb that moves the checkout refuses over edits, so they
/// come after it.
struct Wanted {
    bare: World,
    with_files: World,
}

impl Wanted {
    fn of(l: &Landing, dir: &Path) -> Self {
        let bare = all(l);
        lay(l, dir);
        let with_files = all(l);
        git(dir, &["reset", "-q"]);
        git(dir, &["checkout", "-q", "mine.txt"]);
        sweep(dir);
        Self { bare, with_files }
    }
}

fn sweep(dir: &Path) {
    for path in ["staged.txt", "loose.txt", ".env", SINCE.0] {
        let _ = std::fs::remove_file(dir.join(path));
    }
}

fn lies(dir: &Path, (path, text): (&str, &str)) -> bool {
    std::fs::read_to_string(dir.join(path)).is_ok_and(|now| now == text)
}

/// Each file lies where it was put or is in a restore point, and what was
/// staged is in the index or in a restore point.
fn assert_held(dir: &Path, files: &[(&str, &str)], when: &str) {
    let points = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup"];
    let points = git(dir, &points);
    for (path, text) in files {
        let holds = |point: &str| {
            let mut show = crate::common::git();
            show.args(["show", &format!("{point}:{path}")]);
            show.current_dir(dir).output().unwrap().stdout == text.as_bytes()
        };
        let held = lies(dir, (*path, *text)) || points.lines().any(holds);
        assert!(held, "{path} is gone, {when}");
    }
    let index = git(dir, &["ls-files", "--stage"]);
    let kept = ["rev-list", "--objects", "--glob=refs/rwv/backup/*"];
    assert!(
        index.contains(STAGED) || git(dir, &kept).contains(STAGED),
        "what was staged is gone, {when}"
    );
}

impl Start {
    /// The undo of what `verb`, run in `at` with files lying in `files`, did.
    fn undo_of(l: Landing, at: &Path, verb: &[&str], files: &Path) -> Self {
        let wanted = Wanted::of(&l, files);
        ok(&l.rwv(verb).current_dir(at).output().unwrap());
        lay(&l, files);
        let args = ["undo".to_owned(), id(&last(&l))];
        assert!(all(&l) != wanted.with_files, "{verb:?} changed nothing");
        Self {
            at: primary(&l),
            l,
            args: args.into(),
            wanted,
            files: files.to_path_buf(),
            done: "already-undone",
            typed_at_the_stop: false,
        }
    }

    fn abort(l: Landing, wanted: Wanted, files: &Path) -> Self {
        Self {
            at: l.seat.clone(),
            l,
            args: vec!["abort".to_owned()],
            wanted,
            files: files.to_path_buf(),
            done: "no-op-recorded",
            typed_at_the_stop: false,
        }
    }

    fn command(&self) -> Command {
        let args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        let mut cmd = self.l.rwv(&args);
        cmd.current_dir(&self.at).env_remove("RWV_TEST_PAUSE_IN");
        cmd
    }

    /// Whether an abort set the files aside, as it does with edits made in a
    /// checkout it moves and an undo never does; the restore point that holds
    /// them is listed then.
    fn set_aside(&self, when: &str) -> bool {
        if LYING.iter().all(|file| lies(&self.files, *file)) {
            return false;
        }
        assert_eq!(self.args, ["abort"], "a file moved: {when}");
        let list = self.l.rwv(&["restore-point", "list"]).output().unwrap();
        let listed = said(&list);
        assert!(listed.contains("/aborted-working-copy"), "{listed}\n{when}");
        true
    }

    fn assert_ended(&self, when: &str) {
        if self.set_aside(when) {
            assert_held(&self.files, &LYING, when);
            sweep(&self.files);
            assert_same(&all(&self.l), &self.wanted.bare, when);
        } else {
            assert_same(&all(&self.l), &self.wanted.with_files, when);
        }
        assert_all_settled(&self.l, when);
        assert_jj_agrees(&self.l, when);
        if self.typed_at_the_stop {
            let points = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup"];
            let points = git(&self.l.app, &points);
            let holds = |point: &str| git(&self.l.app, &["show", &format!("{point}:a.txt")]);
            assert!(points.lines().any(|p| holds(p) == "half"), "{when}");
        }
    }

    /// Each moment a run nobody kills passes, first pass first.
    fn moments(&self) -> Vec<Moment> {
        let trace = root(&self.l).join("trace");
        let out = self.command().env(TRACE_VARIABLE, &trace).output().unwrap();
        ok(&out);
        self.assert_ended(&format!("not killed: {}", said(&out)));
        let mut passed: Vec<Moment> = Vec::new();
        for line in std::fs::read_to_string(&trace).unwrap().lines() {
            let moment = match line.split_once('@') {
                Some((point, narrowed)) => {
                    let below = Path::new(narrowed).strip_prefix(root(&self.l));
                    let below = below.unwrap_or(Path::new(narrowed));
                    (point.to_owned(), Some(below.to_path_buf()))
                }
                None => (line.to_owned(), None),
            };
            if !passed.contains(&moment) {
                passed.push(moment);
            }
        }
        passed
    }

    fn kill_at(&self, (point, narrowed): &Moment) {
        let mut cmd = self.command();
        match narrowed {
            Some(n) if n.as_os_str().to_str().unwrap().parse::<u32>().is_ok() => {
                cmd.env("RWV_TEST_PAUSE_IN", n);
            }
            Some(below) => {
                cmd.env("RWV_TEST_PAUSE_IN", root(&self.l).join(below));
            }
            None => {}
        }
        let held = Paused::spawn(cmd, point, &root(&self.l).join("held"));
        held.unwrap_or_else(|e| panic!("{e}")).kill();
    }

    fn assert_goes_on_after_a_kill_at(&self, moment: &Moment) {
        self.kill_at(moment);
        assert_held(&self.files, &LYING, "as the kill left it");
        write(&self.files, SINCE.0, SINCE.1);

        let again = self.command().output().unwrap();

        let words = said(&again);
        assert!(
            again.status.success() || words.contains(self.done),
            "{words}"
        );
        assert_held(&self.files, &[SINCE], &words);
        let _ = std::fs::remove_file(self.files.join(SINCE.0));
        self.assert_ended(&words);
    }
}

fn spread(all: &[Moment]) -> Vec<&Moment> {
    let picked = (0..MOMENTS).map(|n| n * (all.len() - 1) / (MOMENTS - 1));
    let mut picked: Vec<_> = picked.collect();
    picked.dedup();
    picked.into_iter().map(|n| &all[n]).collect()
}

fn killed_at_each_moment(make: impl Fn() -> Start) {
    let passed = make().moments();
    assert!(passed.len() >= MOMENTS, "{passed:?}");
    let mut wrong = Vec::new();
    for moment in spread(&passed) {
        let start = make();
        let one = std::panic::AssertUnwindSafe(|| start.assert_goes_on_after_a_kill_at(moment));
        if let Err(why) = std::panic::catch_unwind(one) {
            let why = why.downcast_ref::<String>().cloned().unwrap_or_default();
            wrong.push(format!(
                "`rwv {}` killed at {moment:?}: {why}",
                start.args.join(" ")
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} red:\n{}\nof {passed:?}",
        wrong.len(),
        wrong.join("\n\n")
    );
}

fn primary_moved_on() -> Landing {
    let l = Landing::new();
    commit(&l.app, "theirs.txt", "theirs\n");
    ok(&at_primary(&l, &["lock", "--commit"]));
    l
}

mod an_undo_killed_and_typed_again_puts_all_back {
    use super::*;

    fn landing() -> Start {
        let l = Landing::new();
        let (seat, app) = (l.seat.clone(), l.app.clone());
        Start::undo_of(l, &seat, &["land"], &app)
    }

    #[test]
    fn of_a_landing() {
        killed_at_each_moment(landing);
    }

    #[test]
    fn of_a_sync() {
        killed_at_each_moment(|| {
            let l = primary_moved_on();
            let seat = l.seat.clone();
            Start::undo_of(l, &seat, &["sync"], &seat.join(APP))
        });
    }

    #[test]
    fn of_a_pull() {
        killed_at_each_moment(|| {
            let l = upstream_ahead().l;
            ok(&at_primary(&l, &["fetch"]));
            let (at, app) = (primary(&l), l.app.clone());
            Start::undo_of(l, &at, &["pull"], &app)
        });
    }

    #[test]
    fn of_a_lock() {
        killed_at_each_moment(|| {
            let l = Landing::new();
            let seat = l.seat.clone();
            Start::undo_of(l, &seat, &["lock", "--commit"], &seat.join(APP))
        });
    }

    #[test]
    fn of_a_workweave_made() {
        killed_at_each_moment(|| {
            let l = Landing::new();
            let (at, app) = (primary(&l), l.app.clone());
            Start::undo_of(l, &at, &["workweave", "create", "second"], &app)
        });
    }

    #[test]
    fn of_a_workweave_deleted_with_edits() {
        killed_at_each_moment(|| {
            let l = Landing::new();
            lay_edits(&l.seat.join(APP));
            let (at, app) = (primary(&l), l.app.clone());
            let delete = [
                "workweave",
                "delete",
                "seat",
                "--discard-uncommitted",
                "--discard-unlanded",
            ];
            Start::undo_of(l, &at, &delete, &app)
        });
    }

    #[test]
    fn of_a_member_removed() {
        killed_at_each_moment(|| {
            let f = Fixture::new().with_lib();
            let lib = f.lib();
            let l = f.l;
            let (at, app) = (primary(&l), l.app.clone());
            Start::undo_of(l, &at, &["member", "remove", &lib], &app)
        });
    }

    #[test]
    fn of_an_undo() {
        killed_at_each_moment(|| {
            let mut undo = landing();
            let landed = all(&undo.l);
            ok(&undo.command().output().unwrap());
            undo.args[1] = id(&last(&undo.l));
            undo.wanted.with_files = landed;
            undo
        });
    }
}

mod an_abort_killed_and_typed_again_puts_all_back {
    use super::*;

    /// `rwv <verb>` in the seat, killed as its write in `dir` has moved the refs,
    /// and files put there since.
    fn killed_writing(l: Landing, verb: &str, dir: &Path) -> Start {
        let wanted = Wanted::of(&l, dir);
        let mut cmd = l.rwv(&[verb]);
        cmd.env("RWV_TEST_PAUSE_IN", dir);
        let held = Paused::spawn(cmd, "store-refs", &root(&l).join("held-first"));
        held.unwrap_or_else(|e| panic!("{e}")).kill();
        let private = git(dir, &["rev-parse", "--absolute-git-dir"]);
        let _ = std::fs::remove_file(Path::new(&private).join("index.lock"));
        lay(&l, dir);
        Start::abort(l, wanted, dir)
    }

    fn stopped(verb: &str) -> Start {
        let l = conflicting().l;
        let app = l.app.clone();
        let wanted = Wanted::of(&l, &app);
        assert!(!run(&l, &[verb]).status.success());
        lay(&l, &app);
        write(&l.seat.join(APP), "a.txt", "half\n");
        let mut abort = Start::abort(l, wanted, &app);
        abort.typed_at_the_stop = true;
        abort
    }

    #[test]
    fn of_a_landing_killed_as_it_wrote() {
        killed_at_each_moment(|| {
            let l = Landing::new();
            let app = primary(&l).join(APP);
            killed_writing(l, "land", &app)
        });
    }

    #[test]
    fn of_a_sync_killed_as_it_wrote() {
        killed_at_each_moment(|| {
            let l = primary_moved_on();
            let app = repoweave::path_spelling::resolve(&l.seat)
                .unwrap()
                .join(APP);
            killed_writing(l, "sync", &app)
        });
    }

    #[test]
    fn of_a_landing_that_stopped() {
        killed_at_each_moment(|| stopped("land"));
    }

    #[test]
    fn of_a_sync_that_stopped() {
        killed_at_each_moment(|| stopped("sync"));
    }
}

/// An undo killed after its first repo, with a commit made since in the second,
/// is taken back by the next rwv; here that one is killed too.
#[test]
fn an_undo_being_taken_back_after_a_kill_is_taken_back_through_a_second_kill() {
    killed_at_each_moment(|| {
        let l = Landing::new();
        let app = l.app.clone();
        run_ok(&l, &["land"]);
        lay(&l, &app);
        let landed = id(&last(&l));
        let mut wanted = Wanted {
            bare: World::new(),
            with_files: all(&l),
        };
        let main = || [&app, &project(&l)].map(|dir| git(dir, &["rev-parse", "main"]));
        let stood = main();
        let mut undo = l.rwv(&["undo", &landed]);
        undo.current_dir(primary(&l));
        let held = Paused::spawn(undo, "undo-part-made", &root(&l).join("held-first"));
        held.unwrap_or_else(|e| panic!("{e}")).kill();
        let left = main();
        assert_eq!(left[0], stood[0], "the member was not to be written yet");
        assert_ne!(left[1], stood[1], "the project was to be undone");
        write(&app, "by-hand.txt", "by hand\n");
        git(&app, &["add", "by-hand.txt"]);
        git(&app, &["commit", "-qm", "by hand", "by-hand.txt"]);
        let of_the_member = |thing: &String| {
            let dir = app.display().to_string();
            [
                format!("ref {APP} refs/heads/main"),
                format!("checkout {APP} default"),
                format!("index {dir}"),
            ]
            .contains(thing)
                || thing.ends_with("by-hand.txt")
        };
        wanted.with_files.extend(
            all(&l)
                .into_iter()
                .filter(|(thing, _)| of_the_member(thing)),
        );
        Start {
            at: primary(&l),
            l,
            args: vec!["undo".to_owned(), landed],
            wanted,
            files: app,
            done: "undo-blocked",
            typed_at_the_stop: false,
        }
    });
}
