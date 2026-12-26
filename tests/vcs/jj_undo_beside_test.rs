//! Two agents in one weave at one moment: an undo typed while another verb
//! runs, and another verb typed while an undo runs. One of the two waits or
//! refuses and names the other, and goes through once that one has ended.

use super::jj_every_verb_test::{upstream_ahead, Fixture};
use super::jj_landings_at_once_test::{undo_held_after_its_plan, Two};
use super::jj_log_test::{entries_of, primary, project, World};
use super::jj_undo_test::{all, assert_all_settled, assert_jj_agrees, commit, id, last, said};
use super::jj_write_race_test::{git, ok, seat_of, Landing, APP};
use crate::common::pause::{Paused, TRACE_VARIABLE};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

fn root(l: &Landing) -> PathBuf {
    primary(l).parent().unwrap().to_path_buf()
}

fn rwv_in(l: &Landing, at: &Path, args: &[&str]) -> Command {
    let mut cmd = l.rwv(args);
    cmd.current_dir(at).env_remove("RWV_TEST_PAUSE_IN");
    cmd
}

fn run(l: &Landing, at: &Path, args: &[&str]) -> Output {
    rwv_in(l, at, args).output().unwrap()
}

/// What a verb typed beside another came to, and what that one said.
struct Beside {
    typed: Output,
    waited: bool,
    first: Output,
}

/// Run `typed` beside a verb that is held, and let that one go once `typed` has
/// ended or waits for it.
fn beside(l: &Landing, mut typed: Command, let_go: impl FnOnce() -> Output) -> Beside {
    let trace = root(l).join("trace-beside");
    typed.env(TRACE_VARIABLE, &trace);
    typed.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = typed.spawn().unwrap();
    let waits = || {
        let passed = std::fs::read_to_string(&trace).unwrap_or_default();
        passed.lines().any(|point| point == "store-waited-for")
    };
    let mut waited = false;
    while child.try_wait().unwrap().is_none() && !waited {
        std::thread::sleep(Duration::from_millis(20));
        waited = waits();
    }
    let first = let_go();
    let typed = child.wait_with_output().unwrap();
    Beside {
        typed,
        waited,
        first,
    }
}

impl Beside {
    fn words(&self) -> String {
        format!(
            "typed beside it (waited: {}): {}\nthe one that ran: {}",
            self.waited,
            said(&self.typed),
            said(&self.first)
        )
    }

    fn assert_the_first_ended(&self) {
        assert!(self.first.status.success(), "{}", self.words());
    }

    /// Whether the verb typed was refused, which then names `verb`.
    fn was_refused_beside(&self, verb: &str) -> bool {
        if self.typed.status.success() {
            return false;
        }
        let text = said(&self.typed);
        let names = [
            format!("`rwv {verb}` is not finished in"),
            format!("aborts the `rwv {verb}` recorded at"),
            format!("{verb} in progress ("),
        ];
        assert!(
            names.iter().any(|name| text.contains(name)),
            "{}",
            self.words()
        );
        true
    }
}

fn rows<T>(all: impl IntoIterator<Item = (String, T)>, run: impl Fn(T)) {
    let mut wrong = Vec::new();
    for (name, row) in all {
        let one = std::panic::AssertUnwindSafe(|| run(row));
        if let Err(why) = std::panic::catch_unwind(one) {
            let why = why.downcast_ref::<String>().cloned().unwrap_or_default();
            wrong.push(format!("{name}: {why}"));
        }
    }
    let count = wrong.len();
    assert!(wrong.is_empty(), "{count} red:\n{}", wrong.join("\n\n"));
}

fn mains(l: &Landing) -> World {
    let mut state = all(l);
    state.retain(|thing, _| thing.starts_with("ref ") && thing.ends_with("refs/heads/main"));
    state
}

/// The undo of `entry` in `at`, typed again until it goes through, with each
/// later verb it names undone before it.
fn undone_with_what_stands_on_it(l: &Landing, at: &Path, entry: &str, words: &str) {
    let mut out = run(l, at, &["undo", entry]);
    if !out.status.success() {
        let text = said(&out);
        assert!(text.contains("undo-blocked"), "{text}\n{words}");
        let later = id(&last(l));
        assert!(
            text.contains(&format!("rwv undo {later}")),
            "{text}\n{words}"
        );
        ok(&run(l, at, &["undo", &later]));
        out = run(l, at, &["undo", entry]);
    }
    assert!(out.status.success(), "{}\n{words}", said(&out));
}

fn assert_sound(l: &Landing, words: &str) {
    assert_all_settled(l, words);
    assert_jj_agrees(l, words);
    for dir in [l.app.clone(), project(l)] {
        let edits = git(&dir, &["status", "--porcelain"]);
        assert_eq!(edits, "", "{}: {words}", dir.display());
    }
}

/// The primary's lock pins the member where its main is.
fn assert_pinned(l: &Landing, words: &str) {
    let lock = git(&project(l), &["show", "main:rwv.lock"]);
    let main = git(&l.app, &["rev-parse", "main"]);
    assert!(lock.contains(&main), "{main} is not in {lock}\n{words}");
}

/// An undo of the first landing, typed in the primary while the second seat's
/// landing, or its abort, is held.
fn undo_beside(two: &Two, landed: &str, before: &World, let_go: impl FnOnce() -> Output) {
    let typed = rwv_in(&two.l, &primary(&two.l), &["undo", landed]);
    let ran = beside(&two.l, typed, let_go);
    let words = ran.words();
    ran.assert_the_first_ended();
    if !ran.waited && !said(&ran.typed).contains("undo-blocked") {
        assert!(ran.was_refused_beside("land"), "both ran: {words}");
    }
    assert_sound(&two.l, &words);
    assert_pinned(&two.l, &words);
    undone_with_what_stands_on_it(&two.l, &primary(&two.l), landed, &words);
    assert_eq!(&mains(&two.l), before, "{words}");
    assert_sound(&two.l, &words);
}

/// `rwv <args>` in `at`, held in the hook git runs before it makes a commit of
/// the project's.
#[cfg(unix)]
fn held_in_a_hook(l: &Landing, at: &Path, args: &[&str]) -> impl FnOnce() -> Output {
    let [here, go] = ["in-the-hook", "leave-the-hook"].map(|name| root(l).join(name));
    let waits = format!(
        "#!/bin/sh\nmkdir '{}' 2>/dev/null || exit 0\n\
         n=0; while [ ! -e '{}' ] && [ $n -lt 1200 ]; do sleep 0.05; n=$((n+1)); done\n",
        here.display(),
        go.display()
    );
    crate::common::write_executable(&project(l).join(".git/hooks/pre-commit"), waits);
    let mut cmd = rwv_in(l, at, args);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    while !here.exists() {
        if child.try_wait().unwrap().is_some() {
            panic!("no hook ran: {}", said(&child.wait_with_output().unwrap()));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    move || {
        std::fs::write(go, "").unwrap();
        child.wait_with_output().unwrap()
    }
}

/// Two seats of which the first has landed: the entry of that, and where each
/// main stood before it.
fn one_landed() -> (Two, String, World) {
    let two = Two::new();
    let before = mains(&two.l);
    ok(&run(&two.l, &two.seats[0], &["land"]));
    let landed = id(&last(&two.l));
    (two, landed, before)
}

#[test]
fn an_undo_typed_beside_a_landing_that_runs_waits_or_names_it() {
    let points = [
        "leased-in-place",
        "composed",
        "relocking",
        "relock-committed",
        "store-files",
        "store-refs",
        "landed",
        "ending",
    ];
    rows(points.map(|point| (point.to_owned(), point)), |point| {
        let (two, landed, before) = one_landed();
        let held = two.held(&two.seats[1], &["land"], point);
        undo_beside(&two, &landed, &before, || held.release());
    });
}

/// Neither is in the log yet when the other asks about it.
#[test]
fn an_undo_that_goes_on_from_its_plan_while_a_landing_runs_leaves_both_whole() {
    let points = ["leased-in-place", "composed"];
    rows(points.map(|point| (point.to_owned(), point)), |point| {
        let (two, landed, _) = one_landed();
        let undo = undo_held_after_its_plan(&two, &landed);
        let landing = two.held(&two.seats[1], &["land"], point);
        let undo = undo.release();
        let landing = landing.release();
        let words = format!("{}\n{}", said(&undo), said(&landing));
        let one = undo.status.success() || landing.status.success();
        assert!(one, "neither went through: {words}");
        if !landing.status.success() {
            let on = run(&two.l, &two.seats[1], &["land", "--continue"]);
            assert!(on.status.success(), "{}\n{words}", said(&on));
        }
        assert!(two.landed(1), "{words}");
        assert_sound(&two.l, &words);
        assert_pinned(&two.l, &words);
    });
}

/// It has read nothing of its target yet, so the two run one after the other.
#[test]
fn an_undo_goes_through_before_a_landing_that_holds_no_target_yet() {
    let points = ["recorded", "claimed"];
    rows(points.map(|point| (point.to_owned(), point)), |point| {
        let (two, landed, before) = one_landed();
        let held = two.held(&two.seats[1], &["land"], point);
        let undone = run(&two.l, &primary(&two.l), &["undo", &landed]);
        let stood = mains(&two.l);
        let first = held.release();
        let words = format!("{}\n{}", said(&undone), said(&first));
        assert!(undone.status.success() && first.status.success(), "{words}");
        assert_eq!(stood, before, "{words}");
        assert!(!two.landed(0) && two.landed(1), "{words}");
        assert_sound(&two.l, &words);
    });
}

#[cfg(unix)]
#[test]
fn an_undo_typed_beside_a_landing_whose_hook_runs_waits_or_names_it() {
    let (two, landed, before) = one_landed();
    let held = held_in_a_hook(&two.l, &two.seats[1], &["land"]);
    undo_beside(&two, &landed, &before, held);
}

/// The seat's first sync is undone while its second runs.
#[test]
fn an_undo_typed_beside_a_sync_of_the_same_seat_waits_or_names_it() {
    let points = ["op-savepoint-taken", "store-files", "store-refs"];
    rows(points.map(|point| (point.to_owned(), point)), |point| {
        let l = Landing::new();
        let seat = repoweave::path_spelling::resolve(&l.seat).unwrap();
        let move_on = |path: &str| {
            commit(&l.app, path, "theirs\n");
            ok(&run(&l, &primary(&l), &["lock", "--commit"]));
        };
        move_on("theirs.txt");
        let tips = || [APP, "projects/proj"].map(|r| git(&seat.join(r), &["rev-parse", "HEAD"]));
        let before = tips();
        ok(&run(&l, &seat, &["sync"]));
        let synced = id(&last(&l));
        move_on("more.txt");
        let mut sync = rwv_in(&l, &seat, &["sync"]);
        sync.env("RWV_TEST_PAUSE_IN", seat.join(APP));
        let held = Paused::spawn(sync, point, &root(&l).join("held"));
        let held = held.unwrap_or_else(|e| panic!("{e}"));

        let typed = rwv_in(&l, &seat, &["undo", &synced]);
        let ran = beside(&l, typed, || held.release());

        let words = ran.words();
        ran.assert_the_first_ended();
        if !ran.waited {
            assert!(ran.was_refused_beside("sync"), "both ran: {words}");
        }
        assert_sound(&l, &words);
        undone_with_what_stands_on_it(&l, &seat, &synced, &words);
        assert_eq!(tips(), before, "{words}");
    });
}

/// The second seat's landing stopped once it had landed, and is being aborted.
fn abort_held(two: &Two, point: &str) -> Paused {
    let kept = two.seats[1].join("kept.txt");
    std::fs::write(&kept, "mine\n").unwrap();
    let stopped = run(&two.l, &two.seats[1], &["land", "--retire"]);
    assert!(!stopped.status.success(), "{}", said(&stopped));
    two.held(&two.seats[1], &["abort"], point)
}

const OF_AN_ABORT: [&str; 5] = [
    "abort-begun",
    "abort-retaken",
    "store-files",
    "store-refs",
    "abort-executed",
];

#[test]
fn an_undo_typed_beside_an_abort_that_runs_waits_or_names_it() {
    let points = OF_AN_ABORT.map(|point| (point.to_owned(), point));
    rows(points, |point| {
        let (two, landed, before) = one_landed();
        let held = abort_held(&two, point);
        undo_beside(&two, &landed, &before, || held.release());
    });
}

#[test]
fn an_abort_or_a_continue_typed_beside_an_abort_names_it_and_changes_nothing() {
    let each = OF_AN_ABORT.into_iter().flat_map(|point| {
        let ways = [&["abort"][..], &["land", "--continue"]];
        ways.map(|args| (format!("{args:?} at {point}"), (point, args)))
    });
    rows(each, |(point, args)| {
        let (two, _, _) = one_landed();
        let stood = mains(&two.l);
        let held = abort_held(&two, point);
        let typed = rwv_in(&two.l, &two.seats[1], args);
        let ran = beside(&two.l, typed, || held.release());
        let words = ran.words();
        ran.assert_the_first_ended();
        assert!(ran.was_refused_beside("land"), "both ran: {words}");
        let again = said(&run(&two.l, &two.seats[1], args));
        assert!(again.contains("no-op-recorded"), "{again}\n{words}");
        assert_eq!(mains(&two.l), stood, "{words}");
        assert_sound(&two.l, &words);
    });
}

/// A verb typed beside an undo: where, and what of.
struct Typed {
    l: Landing,
    at: PathBuf,
    args: Vec<String>,
    /// The entry whose undo runs.
    undoes: String,
    /// Whether it writes in a workspace the undo holds.
    is_in_its_way: bool,
    /// Whether what the verb is to do is done.
    is_done: Box<dyn Fn(&Landing) -> bool>,
}

fn with_a_landing(l: Landing) -> (Landing, String) {
    ok(&run(&l, &l.seat, &["land"]));
    let landed = id(&last(&l));
    (l, landed)
}

fn typed_beside_an_undo(which: &str) -> Typed {
    let of = |(l, undoes): (Landing, String), at: PathBuf, args: &[&str], is_done| Typed {
        l,
        at,
        args: args.iter().map(ToString::to_string).collect(),
        undoes,
        is_in_its_way: ["lock", "member remove"].contains(&which),
        is_done,
    };
    let has = |dir: PathBuf, path: &'static str| -> Box<dyn Fn(&Landing) -> bool> {
        Box::new(move |_| dir.join(path).exists())
    };
    match which {
        "sync" => {
            let l = Landing::new();
            let other = seat_of(&l.w, "other");
            commit(&l.app, "theirs.txt", "theirs\n");
            ok(&run(&l, &primary(&l), &["lock", "--commit"]));
            let done = has(other.join(APP), "theirs.txt");
            of(with_a_landing(l), other, &["sync"], done)
        }
        "lock" => {
            let l = Landing::new();
            let at = l.seat.clone();
            let lock = at.join("projects/proj/rwv.lock");
            let seat = at.join(APP);
            let made = with_a_landing(l);
            commit(&seat, "since.txt", "since\n");
            let done = move |_: &Landing| {
                let tip = git(&seat, &["rev-parse", "HEAD"]);
                std::fs::read_to_string(&lock).unwrap().contains(&tip)
            };
            of(made, at, &["lock", "--commit"], Box::new(done))
        }
        "pull" => {
            let l = upstream_ahead().l;
            let at = primary(&l);
            ok(&run(&l, &at, &["fetch"]));
            ok(&run(&l, &at, &["pull"]));
            let pulled = id(&last(&l));
            let done = has(l.app.clone(), "theirs.txt");
            of((l, pulled), at, &["pull"], done)
        }
        "create" => {
            let l = Landing::new();
            let done = has(l.seat.with_file_name("proj--second"), APP);
            let at = primary(&l);
            of(
                with_a_landing(l),
                at,
                &["workweave", "create", "second"],
                done,
            )
        }
        "delete" => {
            let l = Landing::new();
            let other = seat_of(&l.w, "other");
            let at = primary(&l);
            of(
                with_a_landing(l),
                at,
                &["workweave", "delete", "other"],
                Box::new(move |_| !other.exists()),
            )
        }
        "member remove" => {
            let f = Fixture::new().with_lib();
            let lib = f.lib();
            let l = f.l;
            let at = primary(&l);
            let toml = at.join("projects/proj/rwv.toml");
            let key = lib.clone();
            let done = move |_: &Landing| !std::fs::read_to_string(&toml).unwrap().contains(&key);
            let made = with_a_landing(l);
            of(made, at, &["member", "remove", &lib], Box::new(done))
        }
        other => panic!("{other}"),
    }
}

const VERBS: [&str; 6] = ["sync", "lock", "pull", "create", "delete", "member remove"];

fn a_verb_typed_beside_an_undo_held_at(point: &'static str) {
    rows(VERBS.map(|v| (format!("{v} at {point}"), v)), |verb| {
        let t = typed_beside_an_undo(verb);
        let at = primary(&t.l);
        let mut undo = rwv_in(&t.l, &at, &["undo", &t.undoes]);
        if point.starts_with("store-") {
            undo.env("RWV_TEST_PAUSE_IN", at.join(APP));
        }
        let held = Paused::spawn(undo, point, &root(&t.l).join("held"));
        let held = held.unwrap_or_else(|e| panic!("{e}"));
        let args: Vec<&str> = t.args.iter().map(String::as_str).collect();

        let ran = beside(&t.l, rwv_in(&t.l, &t.at, &args), || held.release());

        let words = ran.words();
        ran.assert_the_first_ended();
        let was_refused = match said(&ran.typed).contains("the VCS marks it in use") {
            true => verb == "pull" && point.starts_with("store-"),
            false => ran.was_refused_beside("undo"),
        };
        let went_beside = !was_refused && !ran.waited && point != "undo-ended";
        assert!(!(t.is_in_its_way && went_beside), "both ran: {words}");
        if was_refused || !(t.is_done)(&t.l) {
            assert_sound(&t.l, &words);
            let again = run(&t.l, &t.at, &args);
            assert!(again.status.success(), "{}\n{words}", said(&again));
        }
        assert!((t.is_done)(&t.l), "not done: {words}");
        assert_all_settled(&t.l, &words);
        assert_jj_agrees(&t.l, &words);
        let entries = entries_of(&t.l);
        let is_the_undo = |e: &&serde_json::Value| e["head"]["takes_back"] == t.undoes.as_str();
        assert_eq!(entries.iter().filter(is_the_undo).count(), 1, "{words}");
    });
}

#[test]
fn a_verb_typed_beside_an_undo_that_has_written_nothing_waits_or_names_it() {
    a_verb_typed_beside_an_undo_held_at("undo-logged");
}

#[test]
fn a_verb_typed_beside_an_undo_in_a_repos_write_waits_or_names_it() {
    a_verb_typed_beside_an_undo_held_at("store-refs");
}

#[test]
fn a_verb_typed_beside_an_undo_between_two_repos_waits_or_names_it() {
    a_verb_typed_beside_an_undo_held_at("undo-part-made");
}

#[test]
fn a_verb_typed_beside_an_undo_that_is_about_to_end_waits_or_names_it() {
    a_verb_typed_beside_an_undo_held_at("undo-ended");
}
