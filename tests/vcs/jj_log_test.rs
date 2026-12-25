//! What the log's entry of a verb says, against everything the verb changed:
//! each ref, HEAD, branch record, checkout and state file, read before it and
//! after it.

use super::jj_write_race_test::{git, ok, seat_of, write, Landing, APP};
use crate::common;
use crate::common::pause::Paused;
use repoweave::path_spelling::wire_path;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;

/// Each thing a verb may change, with what stands there.
pub(super) type World = BTreeMap<String, String>;

pub(super) fn primary(l: &Landing) -> PathBuf {
    repoweave::path_spelling::resolve(&l.w.workspace).unwrap()
}

fn read_file(at: &Path) -> Option<String> {
    std::fs::read_to_string(at).ok()
}

pub(super) fn file_at(path: &Path) -> String {
    format!("file {}", wire_path(path))
}

pub(super) fn world(l: &Landing) -> World {
    let primary = primary(l);
    let mut all = World::new();
    for repo in [APP, "projects/proj"] {
        let home = primary.join(repo);
        for line in git(
            &home,
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        )
        .lines()
        {
            let (name, at) = line.split_once(' ').unwrap();
            let own = ["refs/rwv/", "refs/jj/", "refs/heads/rwv-records"];
            if !own.iter().any(|ns| name.starts_with(ns)) {
                all.insert(format!("ref {repo} {name}"), at.to_owned());
            }
        }
        if repo != APP {
            for path in git(&home, &["ls-tree", "--name-only", "rwv-records"]).lines() {
                let text = git(&home, &["show", &format!("rwv-records:{path}")]);
                let branch = path.replace("%2F", "/");
                all.insert(format!("record {repo} {branch}"), text);
            }
        }
        for block in git(&home, &["worktree", "list", "--porcelain"]).split("\n\n") {
            let dir = Path::new(
                block
                    .lines()
                    .next()
                    .unwrap()
                    .strip_prefix("worktree ")
                    .unwrap(),
            );
            if !dir.exists() {
                continue;
            }
            let private = PathBuf::from(git(dir, &["rev-parse", "--absolute-git-dir"]));
            let name = match private.file_name().unwrap().to_str().unwrap() {
                ".git" => "default".to_owned(),
                name => name.to_owned(),
            };
            let branch = git(dir, &["rev-parse", "--symbolic-full-name", "HEAD"]);
            let branch = branch.strip_prefix("refs/heads/").unwrap_or("-").to_owned();
            let at = git(dir, &["rev-parse", "HEAD"]);
            all.insert(format!("checkout {repo} {name}"), format!("{branch} {at}"));
            let state = private.join("rwv-workspace-state");
            all.extend(read_file(&state).map(|text| (file_at(&state), text)));
        }
    }
    let seats = primary.parent().unwrap().join(".workweaves");
    let mut files = vec![
        primary.join("projects/proj/rwv.lock"),
        primary.join("projects/proj/.git/rwv-workweave-index"),
    ];
    for seat in std::fs::read_dir(seats).unwrap().flatten() {
        files.push(seat.path().join(".rwv-workweave"));
        files.push(seat.path().join("projects/proj/rwv.lock"));
    }
    for file in files {
        all.extend(read_file(&file).map(|text| (file_at(&file), text)));
    }
    all
}

type Moves = BTreeMap<String, (Option<String>, Option<String>)>;

fn moved(before: &World, after: &World) -> Moves {
    let things = before.keys().chain(after.keys());
    things
        .map(|thing| {
            let states = (before.get(thing).cloned(), after.get(thing).cloned());
            (thing.clone(), states)
        })
        .filter(|(_, (old, new))| old != new)
        .collect()
}

pub(super) fn entries_of(l: &Landing) -> Vec<Value> {
    let Ok(dir) = std::fs::read_dir(primary(l).join(".rwv/log")) else {
        return Vec::new();
    };
    let mut files: Vec<_> = dir.map(|f| f.unwrap().path()).collect();
    files.retain(|f| f.extension().is_some_and(|e| e == "json"));
    files.sort();
    let read = |f: &PathBuf| serde_json::from_slice(&std::fs::read(f).unwrap()).unwrap();
    files.iter().map(read).collect()
}

pub(super) fn is_not_undone(entry: &Value) -> bool {
    let rounds = entry["rounds"].as_array().unwrap();
    rounds.iter().any(|r| r["ends"]["kind"] == "not-undone")
}

fn text(at: &Value) -> Option<String> {
    at.as_str().map(str::to_owned)
}

/// What `entries` say was moved, one after another, from its first state to its last.
/// A tracked file that a checkout moves with is in the checkout's change.
pub(super) fn said(entries: &[Value]) -> Moves {
    let mut all = Moves::new();
    let rounds = entries.iter().flat_map(|e| e["rounds"].as_array().unwrap());
    for change in rounds.flat_map(|r| r["changes"].as_array().unwrap()) {
        let of = |field: &str| change[field].as_str().unwrap_or_default();
        let on = |at: &Value| {
            let branch = change["branch"].as_str().unwrap_or("-");
            Some(format!("{branch} {}", at.as_str()?))
        };
        let (old, new) = (&change["old"], &change["new"]);
        let (thing, old, new) = match of("kind") {
            "ref" => (
                format!("ref {} {}", of("repo"), of("name")),
                text(old),
                text(new),
            ),
            "checkout" => (
                format!("checkout {} {}", of("repo"), of("checkout")),
                on(old),
                on(new),
            ),
            "branch-record" => (
                format!("record {} {}", of("repo"), of("branch")),
                text(old).map(|text| text.trim_end().to_owned()),
                text(new).map(|text| text.trim_end().to_owned()),
            ),
            "file" => (file_at(Path::new(of("path"))), text(old), text(new)),
            _ => continue,
        };
        match all.get_mut(&thing) {
            Some(states) => {
                assert_eq!(states.1, old, "{thing} goes on from where it was");
                states.1 = new;
            }
            None => {
                all.insert(thing, (old, new));
            }
        }
    }
    all.retain(|_, (old, new)| old != new);
    all
}

fn assert_says(entries: &[Value], before: &World, after: &World, during: &str) {
    let (mut said, mut moved) = (said(entries), moved(before, after));
    // A lock file a commit brought is in the checkout's change.
    let is_lock = |thing: &str| thing.ends_with("/rwv.lock");
    moved.retain(|thing, _| !is_lock(thing) || said.contains_key(thing));
    said.retain(|thing, _| !is_lock(thing) || moved.contains_key(thing));
    assert_eq!(said, moved, "{during}: {entries:#?}");
}

pub(super) fn stands(entry: &Value) -> &str {
    entry["head"]["stands"].as_str().unwrap()
}

pub(super) fn run(l: &Landing, args: &[&str]) -> Output {
    l.rwv(args).output().unwrap()
}

pub(super) fn run_ok(l: &Landing, args: &[&str]) {
    ok(&run(l, args));
}

/// A verb's run, from what stood before it.
pub(super) struct Run {
    pub(super) l: Landing,
    before: World,
    /// The entries its fixture left.
    earlier: usize,
}

impl Run {
    fn new() -> Self {
        Self::of(Landing::new())
    }

    fn of(l: Landing) -> Self {
        Self {
            before: world(&l),
            earlier: entries_of(&l).len(),
            l,
        }
    }

    fn entries(&self) -> Vec<Value> {
        let mut own = entries_of(&self.l).split_off(self.earlier);
        own.retain(|entry| !is_not_undone(entry));
        own
    }

    fn assert_said(&self, during: &str) -> Vec<Value> {
        let entries = self.entries();
        assert_says(&entries, &self.before, &world(&self.l), during);
        entries
    }

    /// `rwv <args>`, held at `step` of its write to the checkout at `dir`.
    pub(super) fn held(&self, args: &[&str], dir: &Path, step: &str) -> Paused {
        let beside = self.l.w.workspace.parent().unwrap();
        let mut verb = self.l.rwv(args);
        verb.env("RWV_TEST_PAUSE_IN", dir);
        let at = beside.join(format!("{}-in-{step}", args[0]));
        Paused::spawn(verb, step, &at).unwrap_or_else(|e| panic!("{e}"))
    }

    fn held_in(&self, dir: &Path, step: &str) -> Paused {
        self.held(&["land"], dir, step)
    }
}

pub(super) fn project(l: &Landing) -> PathBuf {
    l.w.workspace.join("projects/proj")
}

/// The primary's own change to a file the landing changes too, in its lock.
pub(super) fn conflicting() -> Run {
    let l = Landing::new();
    write(&l.app, "a.txt", "theirs\n");
    git(&l.app, &["commit", "-qam", "theirs"]);
    let mut pin = l.rwv(&["lock", "--commit"]);
    ok(&pin.current_dir(&l.w.workspace).output().unwrap());
    Run::of(l)
}

#[test]
fn a_landing_leaves_one_ended_entry_of_all_it_changed() {
    for args in [&["land"][..], &["land", "--retire"]] {
        let run = Run::new();
        run_ok(&run.l, args);
        let entries = run.assert_said(&format!("{args:?}"));
        assert_eq!(entries.len(), 1, "{args:?}");
        assert_eq!(stands(&entries[0]), "ended");
        assert_eq!(entries[0]["verb"], "land");
    }
}

#[test]
fn a_lock_leaves_an_entry_of_what_it_wrote() {
    for args in [&["lock"][..], &["lock", "--commit"]] {
        let run = Run::new();
        run_ok(&run.l, args);
        let entries = run.assert_said(&format!("{args:?}"));
        assert_eq!(entries.len(), 1, "{args:?}");
        assert_eq!(stands(&entries[0]), "ended");
        assert!(!said(&entries).is_empty(), "{args:?}");
    }
}

#[test]
fn a_verb_that_only_reads_or_is_refused_leaves_no_entry() {
    let unwritten = Run::new();
    let l = &unwritten.l;
    run_ok(l, &["status"]);
    write(&l.seat.join(APP), "a.txt", "an edit\n");
    for args in [&["lock"][..], &["land", "--continue"], &["abort"]] {
        let out = run(l, args);
        let said = common::cli::describe(&out);
        assert!(!out.status.success(), "{args:?} {said}");
    }
    assert!(unwritten.entries().is_empty(), "{:#?}", unwritten.entries());
}

#[test]
fn a_stopped_landing_reads_stopped_and_goes_on_in_its_entry() {
    let stopped = conflicting();
    let l = &stopped.l;
    let out = run(l, &["land"]);
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    let at_stop = stopped.assert_said("at the stop");
    assert_eq!(at_stop.len(), 1);
    assert_eq!(stands(&at_stop[0]), "stopped");
    let waits = &at_stop[0]["rounds"][0]["ends"]["waits_on"];
    let waits = wire_path(Path::new(waits[0].as_str().unwrap()));
    assert!(waits.ends_with(APP), "{waits}");

    let seat = l.seat.join(APP);
    write(&seat, "a.txt", "both\n");
    git(&seat, &["add", "a.txt"]);
    run_ok(l, &["land", "--continue"]);
    let all = stopped.assert_said("once it went on");
    assert_eq!(all.len(), 1);
    assert_eq!(stands(&all[0]), "ended");
    assert_eq!(all[0]["rounds"].as_array().unwrap().len(), 2);
}

#[test]
fn an_abort_leaves_an_entry_that_takes_back_the_landing_s() {
    let stopped = conflicting();
    assert!(!run(&stopped.l, &["land"]).status.success());
    run_ok(&stopped.l, &["abort"]);
    let all = stopped.assert_said("after the abort");
    assert_eq!(all.len(), 2);
    assert_eq!(all[1]["verb"], "abort");
    assert_eq!(all[1]["head"]["takes_back"], all[0]["head"]["id"]);
    assert_eq!(stands(&all[1]), "ended");
}

#[test]
fn a_landing_killed_between_two_repos_reads_open_until_it_goes_on_or_is_aborted() {
    for end in [&["land", "--continue"][..], &["abort"]] {
        let run = Run::new();
        run.held_in(&project(&run.l), "store-planned").kill();
        let left = run.assert_said("after the kill");
        assert_eq!(left.len(), 1);
        assert_eq!(stands(&left[0]), "open");
        assert!(said(&left).keys().any(|thing| thing.contains(APP)));
        run_ok(&run.l, &["status"]);
        assert_eq!(stands(&run.entries()[0]), "open", "after a status");

        run_ok(&run.l, end);
        let all = run.assert_said(&format!("{end:?}"));
        assert_eq!(all.last().map(stands), Some("ended"), "{end:?}");
        assert_eq!(all[0]["head"]["id"], left[0]["head"]["id"]);
        match end[0] {
            "land" => assert_eq!(all.len(), 1, "it goes on in its entry"),
            _ => assert_eq!(all[1]["head"]["takes_back"], all[0]["head"]["id"]),
        }
    }
}

/// Every thing of `entries` stands where one of them put it, or where it stood
/// before all of them.
fn assert_known(entries: &[Value], before: &World, now: &World, during: &str) {
    for (thing, states) in said(entries) {
        let at = now.get(&thing).cloned();
        let known = [before.get(&thing).cloned(), states.0, states.1];
        assert!(known.contains(&at), "{during}: {thing} at {at:?}");
    }
    for thing in moved(before, now).into_keys() {
        let lock = thing.ends_with("/rwv.lock");
        assert!(
            lock || said(entries).contains_key(&thing),
            "{during}: {thing}"
        );
    }
}

#[test]
fn a_landing_killed_in_a_write_has_that_write_in_its_open_entry() {
    let steps = ["store-noted", "store-index", "store-marked", "store-head"];
    for step in steps {
        let run = Run::new();
        run.held_in(&run.l.app, step).kill();
        let left = run.entries();
        assert_eq!(stands(&left[0]), "open", "{step}");
        assert_known(&left, &run.before, &world(&run.l), step);
        let _ = std::fs::remove_file(run.l.app.join(".git/index.lock"));
        run_ok(&run.l, &["land", "--continue"]);
        run.assert_said(step);
    }
}

#[cfg(unix)]
#[test]
fn a_write_put_back_in_the_same_run_is_said_to_be() {
    let run = Run::new();
    let refused = run.held_in(&run.l.app, "store-index");
    let head = run.l.app.join(".git/refs/heads");
    super::jj_write_race_test::set_mode(&head, 0o555);
    let out = refused.release();
    super::jj_write_race_test::set_mode(&head, 0o755);
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    let left = run.assert_said("after the write that failed");
    let main = |c: &&Value| c["name"] == "refs/heads/main" && c["repo"] == APP;
    let changes = left[0]["rounds"][0]["changes"].as_array().unwrap();
    assert_eq!(changes.iter().filter(main).count(), 2, "{changes:#?}");
    assert_eq!(stands(&left[0]), "stopped");
}

#[test]
fn a_killed_lock_is_settled_by_where_its_changes_stand() {
    for (step, ended) in [("store-noted", false), ("store-marked", true)] {
        let run = Run::new();
        let seat = run.l.seat.join("projects/proj");
        run.held(&["lock", "--commit"], &seat, step).kill();
        assert_eq!(stands(&run.entries()[0]), "open", "{step}");
        let _ = std::fs::remove_file(PathBuf::from(format!(
            "{}/index.lock",
            git(&seat, &["rev-parse", "--absolute-git-dir"])
        )));

        run_ok(&run.l, &["lock", "--commit"]);
        let all = run.assert_said(step);
        let verbs: Vec<_> = all
            .iter()
            .map(|e| (e["verb"].as_str(), stands(e)))
            .collect();
        if ended {
            assert_eq!(verbs, [(Some("lock"), "ended")], "{step}");
            continue;
        }
        assert_eq!(all[1]["head"]["takes_back"], all[0]["head"]["id"], "{step}");
        let after = [(Some("abort"), "ended"), (Some("lock"), "ended")];
        assert_eq!(verbs[1..], after, "{step}");
    }
}

#[test]
fn every_repo_s_operation_names_the_entry_and_the_verb() {
    use pollster::FutureExt as _;
    let run = Run::new();
    run_ok(&run.l, &["land"]);
    let id = run.entries()[0]["head"]["id"].as_str().unwrap().to_owned();
    let ws = common::jj_command::jj_workspace(&run.l.app);
    let op = ws.load_at_head().block_on().unwrap().operation().clone();
    let by = op.metadata().attributes.get("rwv").cloned();
    assert_eq!(by, Some(format!("{id} rwv land")));
}

#[test]
fn doctor_offers_no_ref_a_log_entry_holds() {
    let run = Run::new();
    run_ok(&run.l, &["land"]);
    let refs = || git(&run.l.app, &["for-each-ref", "refs/rwv/log"]);
    let held = refs();
    assert!(!held.is_empty());
    let mut doctor = run.l.rwv(&["doctor", "--fix", "--drop-unrecognized-refs"]);
    let out = doctor.current_dir(&run.l.w.workspace).output().unwrap();
    let said = common::cli::describe(&out);
    assert!(!said.contains("refs/rwv/log"), "{said}");
    assert_eq!(refs(), held, "{said}");
}

#[test]
fn an_abort_cut_short_is_the_one_to_finish() {
    let run = Run::new();
    run.held_in(&project(&run.l), "store-planned").kill();
    run.held(&["abort"], &run.l.app, "store-noted").kill();
    let left = run.entries();
    assert_eq!(left.len(), 2);
    assert_eq!(left[1]["head"]["takes_back"], left[0]["head"]["id"]);
    assert!(left.iter().all(|e| stands(e) == "open"), "{left:#?}");
    let _ = std::fs::remove_file(run.l.app.join(".git/index.lock"));

    let out = self::run(&run.l, &["land", "--continue"]);
    let said = common::cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("rwv abort"), "{said}");
    run_ok(&run.l, &["abort"]);
    let all = run.assert_said("once the abort was finished");
    assert_eq!(all.len(), 2);
    assert_eq!(stands(&all[1]), "ended");
}

#[test]
fn a_kill_once_the_round_has_ended_leaves_an_ended_entry() {
    let run = Run::new();
    run.held_in(&run.l.app, "log-round-ended").kill();
    let all = run.assert_said("after the kill");
    assert_eq!(stands(&all[0]), "ended");
    run_ok(&run.l, &["lock", "--commit"]);
}

/// What `entry` says of the working copies it took away or put back.
fn working_copies(entry: &Value) -> Vec<(Option<String>, Option<String>)> {
    let rounds = entry["rounds"].as_array().unwrap().iter();
    let changes = rounds.flat_map(|r| r["changes"].as_array().unwrap());
    let of = changes.filter(|c| c["kind"] == "working-copy" && c["repo"] == APP);
    of.map(|c| (text(&c["old"]), text(&c["new"]))).collect()
}

/// A landing stopped in the seat's member, with some of it resolved there.
fn part_resolved() -> Run {
    let stopped = conflicting();
    assert!(!run(&stopped.l, &["land"]).status.success());
    let seat = stopped.l.seat.join(APP);
    write(&seat, "a.txt", "resolving\n");
    write(&seat, "loose.txt", "loose\n");
    stopped
}

#[test]
fn an_abort_names_what_it_took_away_at_a_stop_and_holds_it() {
    let stopped = part_resolved();
    run_ok(&stopped.l, &["abort"]);
    let all = stopped.assert_said("after the abort");
    let [(Some(kept), None)] = &working_copies(&all[1])[..] else {
        panic!("{all:#?}");
    };
    let app = &stopped.l.app;
    for point in git(
        app,
        &["for-each-ref", "--format=%(refname)", "refs/rwv/backup"],
    )
    .lines()
    {
        git(app, &["update-ref", "-d", point]);
    }
    let id = all[1]["head"]["id"].as_str().unwrap();
    git(
        app,
        &[
            "merge-base",
            "--is-ancestor",
            kept,
            &format!("refs/rwv/log/{id}"),
        ],
    );
    let held = |path: &str| git(app, &["show", &format!("{kept}:{path}")]);
    assert_eq!(held("a.txt"), "resolving");
    assert_eq!(held("loose.txt"), "loose");
}

#[test]
fn a_working_copy_a_killed_abort_left_there_is_not_said_to_be_gone() {
    let stopped = part_resolved();
    let seat = stopped.l.seat.join(APP);
    stopped.held(&["abort"], &seat, "store-noted").kill();
    let left = stopped.entries();
    assert_eq!(working_copies(&left[1]).len(), 1, "{left:#?}");
    let private = PathBuf::from(git(&seat, &["rev-parse", "--absolute-git-dir"]));
    let _ = std::fs::remove_file(private.join("index.lock"));

    run_ok(&stopped.l, &["abort"]);
    let all = stopped.assert_said("once the abort was finished");
    let said = working_copies(&all[1]);
    let [first, back, second] = &said[..] else {
        panic!("{said:?}");
    };
    assert_eq!((&back.0, &back.1), (&first.1, &first.0), "{said:?}");
    assert!(second.0.is_some() && second.1.is_none(), "{said:?}");
}

#[test]
fn a_landing_stopped_in_its_retire_keeps_only_its_own_workspace() {
    let stopped = Run::new();
    let l = &stopped.l;
    let other = seat_of(&l.w, "other");
    write(&other.join(APP), "other.txt", "other\n");
    git(&other.join(APP), &["add", "."]);
    git(&other.join(APP), &["commit", "-qm", "other"]);
    let mine = l.seat.join("mine.txt");
    std::fs::write(&mine, "nothing declares it\n").unwrap();
    let landings = || {
        let mut own = stopped.entries();
        own.retain(|entry| entry["verb"] == "land");
        own
    };
    let out = run(l, &["land", "--retire"]);
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    let left = landings();
    assert_eq!(left.len(), 1);
    assert_eq!(stands(&left[0]), "stopped");
    let seat = repoweave::path_spelling::resolve(&l.seat).unwrap();
    assert_eq!(
        left[0]["head"]["workspaces"],
        serde_json::json!([seat.to_str().unwrap()])
    );

    let mut land = l.rwv(&["land"]);
    ok(&land.current_dir(&other).output().unwrap());
    assert_eq!(stands(&landings()[1]), "ended");

    std::fs::remove_file(&mine).unwrap();
    run_ok(l, &["land", "--continue"]);
    let all = landings();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0]["head"]["id"], left[0]["head"]["id"]);
    assert_eq!(stands(&all[0]), "ended");
    assert!(!l.seat.exists());
}
