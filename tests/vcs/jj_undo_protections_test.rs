//! What `rwv undo` refuses or holds that nothing else asserts: later commits
//! another branch reaches, a directory in the place of a checkout to come
//! back, what every repo holds before the first one changes, and on Windows a
//! path git would not read, there and in an abort and a sync.

use super::jj_log_test::{entries_of, primary, project, run, run_ok};
use super::jj_undo_test::{at_primary, refused, said};
use super::jj_write_race_test::{git, ok, write, Landing, APP};
use crate::common;
use crate::common::cli::describe;
use crate::common::pause::Paused;
use std::path::{Path, PathBuf};

fn commit(dir: &Path, path: &str, text: &str) {
    write(dir, path, text);
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", path]);
}

/// The primary's own commit, pinned: the landing then has to rebase.
fn pinned(l: &Landing, path: &str) {
    commit(&l.app, path, "theirs\n");
    let out = l
        .rwv(&["lock", "--commit"])
        .current_dir(primary(l))
        .output()
        .unwrap();
    ok(&out);
}

fn last_id(l: &Landing, verb: &str) -> String {
    let all = entries_of(l);
    let entry = all.iter().rev().find(|e| e["verb"] == verb).unwrap();
    entry["head"]["id"].as_str().unwrap().to_owned()
}

/// Every branch of both repos, and what the seat's checkout holds where it
/// stands.
fn stood(l: &Landing) -> Vec<String> {
    let mut all: Vec<String> = [&l.app, &project(l)]
        .iter()
        .map(|dir| git(dir, &["for-each-ref", "refs/heads"]))
        .collect();
    let seat = l.seat.join(APP);
    if seat.join(".git").exists() {
        all.push(git(&seat, &["status", "--porcelain"]));
    }
    all
}

#[test]
fn commits_made_since_that_another_branch_reaches_too_are_not_carried_back() {
    let l = Landing::new();
    pinned(&l, "theirs.txt");
    run_ok(&l, &["sync"]);
    let seat = l.seat.join(APP);
    commit(&seat, "later.txt", "later\n");
    let later = git(&seat, &["rev-parse", "HEAD"]);
    git(&seat, &["branch", "beside"]);
    let before = stood(&l);

    let out = run(&l, &["undo"]);

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("undo-blocked"), "{said}");
    assert!(
        said.contains(&later[..7]) && said.contains("holds it too"),
        "{said}"
    );
    assert_eq!(stood(&l), before, "{said}");

    let way = run(&l, &["undo", "--list"]);
    ok(&way);
    git(&seat, &["branch", "-D", "beside"]);
    ok(&run(&l, &["undo"]));
}

#[test]
fn a_directory_in_the_place_of_a_workweave_to_come_back_is_not_written_into() {
    let l = Landing::new();
    run_ok(&l, &["land", "--retire"]);
    let retired = last_id(&l, "land");
    assert!(!l.seat.exists());
    let taken = l.seat.join(APP);
    write(&taken, "mine.txt", "mine\n");
    let before = stood(&l);

    let out = l
        .rwv(&["undo", &retired])
        .current_dir(primary(&l))
        .output()
        .unwrap();

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("undo-blocked"), "{said}");
    assert!(said.contains("is there again"), "{said}");
    assert!(said.contains("move that directory away"), "{said}");
    assert_eq!(stood(&l), before, "{said}");
    assert_eq!(
        std::fs::read_to_string(taken.join("mine.txt")).unwrap(),
        "mine\n"
    );
    assert!(!taken.join(".git").exists(), "{said}");

    let away = l.seat.with_file_name("moved-away");
    std::fs::rename(&taken, &away).unwrap();
    let again = l
        .rwv(&["undo", &retired])
        .current_dir(primary(&l))
        .output()
        .unwrap();
    ok(&again);
    assert!(taken.join(".git").exists());
    assert_eq!(
        std::fs::read_to_string(away.join("mine.txt")).unwrap(),
        "mine\n"
    );
}

/// What an undo needs of a commit only the entry it takes back holds is held
/// in every repo before the first one changes: it still finishes once that
/// entry's refs are gone and each store is collected.
#[test]
fn what_an_undo_needs_is_held_in_every_repo_before_one_changes() {
    let l = Landing::new();
    let seat = l.seat.join(APP);
    let seat_project = l.seat.join("projects/proj");
    let originals = [
        (&l.app, git(&seat, &["rev-parse", "HEAD"])),
        (&project(&l), git(&seat_project, &["rev-parse", "HEAD"])),
    ];
    pinned(&l, "theirs.txt");
    run_ok(&l, &["land"]);
    let landed = last_id(&l, "land");
    let mut undo = l.rwv(&["undo", &landed]);
    undo.current_dir(primary(&l))
        .env("RWV_TEST_PAUSE_IN", primary(&l));
    let dir = primary(&l).parent().unwrap().join("hold-undo-logged");
    Paused::spawn(undo, "undo-logged", &dir)
        .unwrap_or_else(|e| panic!("{e}"))
        .kill();

    for (store, _) in &originals {
        let refs = git(
            store,
            &["for-each-ref", "--format=%(refname)", "refs/rwv/log"],
        );
        for name in refs.lines().filter(|name| name.contains(&landed)) {
            git(store, &["update-ref", "-d", name]);
        }
        git(
            store,
            &[
                "-c",
                "gc.reflogExpire=now",
                "-c",
                "gc.reflogExpireUnreachable=now",
                "gc",
                "-q",
                "--prune=now",
            ],
        );
    }

    let settled = run(&l, &["lock"]);
    let said = describe(&settled);
    assert!(settled.status.success(), "{said}");
    for (store, original) in &originals {
        git(store, &["cat-file", "-e", original]);
    }
}

#[test]
fn a_removal_of_the_clone_names_the_entry_whose_undo_goes_with_it_and_no_undo_offers_it() {
    let l = Landing::new();
    let at_home = |args: &[&str]| at_primary(&l, args);
    ok(&at_home(&[
        "workweave",
        "delete",
        "seat",
        "--discard-unlanded",
    ]));
    let delete = last_id(&l, "workweave delete");
    ok(&at_home(&["restore-point", "drop", APP, "--all"]));

    let remove = ["member", "remove", APP, "--delete", "--discard-unpublished"];
    let removed = at_home(&remove);

    ok(&removed);
    assert!(!l.app.exists());
    let removed = said(&removed);
    let lines: Vec<_> = removed
        .lines()
        .filter(|line| line.contains("could have brought back"))
        .collect();
    assert_eq!(lines.len(), 1, "{removed}");
    assert!(lines[0].contains("goes with the clone"), "{removed}");
    let named = format!("(log entry {delete})");
    assert!(lines[0].contains(&named), "{removed}");
    assert_eq!(lines[0].matches("log entry").count(), 1, "{removed}");
    let list = said(&at_home(&["undo", "--list"]));
    let of_it = list.split_once(&delete).unwrap().1;
    let state = of_it.lines().nth(2).unwrap();
    assert!(state.contains("cannot be undone"), "{list}");
    let undo = refused(&at_home(&["undo"]), "not-undone");
    assert!(!undo.contains(&format!("rwv undo {delete}")), "{undo}");
}

/// A workweave the log's last entry made, and where a repository in it that its
/// member ignores would stand.
fn made_with_a_place_for_a_clone(l: &Landing, at: &Path) -> PathBuf {
    write(&l.app, ".git/info/exclude", "scratch/\n");
    let create = ["workweave", "create", "--project", "proj", "other"];
    ok(&l.rwv(&create).current_dir(at).output().unwrap());
    let made = l.seat.with_file_name("proj--other");
    let nest = made.join(APP).join("scratch/nest");
    std::fs::create_dir_all(&nest).unwrap();
    git(&nest, &["init", "-q", "-b", "main"]);
    nest
}

/// What an undo would remove with the checkout it takes back, and no entry of
/// the log holds: a repository somebody made there since.
#[test]
fn an_undo_leaves_a_checkout_that_holds_a_repository_nothing_else_has() {
    let l = Landing::new();
    let at = primary(&l);
    let nest = made_with_a_place_for_a_clone(&l, &at);
    commit(&nest, "work.txt", "only here\n");

    let out = l.rwv(&["undo"]).current_dir(&at).output().unwrap();

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(
        said.contains("clone scratch/nest: 1 commit (branch main)"),
        "{said}"
    );
    assert!(nest.join("work.txt").exists(), "{said}");
}

/// The last line `said` gives to type that is an undo.
fn the_undo_printed(said: &str) -> String {
    let spans = said.split('`').skip(1).step_by(2);
    let undo = spans.filter(|span| span.starts_with("rwv ") && span.contains("undo "));
    let undo = undo.last();
    undo.unwrap_or_else(|| panic!("no undo to type in {said}"))
        .to_owned()
}

/// An undo takes no flag that lets such work go, so it names none, and the line
/// it prints is its own, from wherever it was typed.
#[test]
fn the_line_an_undo_prints_over_a_repository_leads_out() {
    let l = Landing::new();
    let at = primary(&l);
    let nest = made_with_a_place_for_a_clone(&l, &at);
    commit(&nest, "work.txt", "only here\n");
    let made = last_id(&l, "workweave create");
    let elsewhere = at.parent().unwrap();

    let ask = ["-C", at.to_str().unwrap(), "undo", "--dry-run", &made];
    let told = describe(&l.rwv(&ask).current_dir(elsewhere).output().unwrap());
    let ask = ["-C", at.to_str().unwrap(), "undo", &made];
    let said = describe(&l.rwv(&ask).current_dir(elsewhere).output().unwrap());

    for said in [&told, &said] {
        assert!(
            said.contains("move the clone out of the checkout"),
            "{said}"
        );
        for of_another_verb in ["--discard-", "land --continue", "rwv abort"] {
            assert!(!said.contains(of_another_verb), "{said}");
        }
    }
    let line = the_undo_printed(&said);
    assert!(line.ends_with(&format!("undo {made}")), "{line}");
    let away = at.with_file_name("moved-out");
    std::fs::rename(&nest, &away).unwrap();
    ok(&common::run_advised(&line, elsewhere));
    assert!(away.join("work.txt").exists());
    assert!(!l.seat.with_file_name("proj--other").exists());
}

/// Planning an undo writes nothing, so a directory that does not list stays
/// closed and is named.
#[cfg(unix)]
#[test]
fn an_undo_opens_no_directory_closed_to_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    let l = Landing::new();
    let at = primary(&l);
    let nest = made_with_a_place_for_a_clone(&l, &at);
    let closed = nest.parent().unwrap();
    let mode = |mode| std::fs::set_permissions(closed, std::fs::Permissions::from_mode(mode));
    mode(0o000).unwrap();
    let made = last_id(&l, "workweave create");

    let undo = l.rwv(&["undo", &made]).current_dir(&at).output().unwrap();

    let stood = std::fs::metadata(closed).unwrap().permissions().mode() & 0o777;
    mode(0o700).unwrap();
    let said = describe(&undo);
    assert_eq!(undo.status.code(), Some(1), "{said}");
    assert_eq!(stood, 0, "{said}");
    assert!(common::says(&said, "other/github"), "{said}");
    assert!(!said.contains("--discard-"), "{said}");
    let line = the_undo_printed(&said);
    ok(&common::run_advised(&line, &at));
    assert!(!l.seat.with_file_name("proj--other").exists());
}

/// Its remote names the commit by a tag alone, which the store does not record
/// of a remote, so the removal goes by what the plan was answered.
#[test]
fn an_undo_goes_over_a_repository_whose_remote_has_it_all() {
    let l = Landing::new();
    let at = primary(&l);
    let nest = made_with_a_place_for_a_clone(&l, &at);
    commit(&nest, "work.txt", "published\n");
    let remote = at.with_file_name("nest-remote.git");
    let remote = remote.to_str().unwrap();
    git(&nest, &["init", "-q", "--bare", remote]);
    git(&nest, &["remote", "add", "origin", remote]);
    git(&nest, &["push", "-q", "origin", "HEAD:refs/tags/rel"]);

    ok(&l.rwv(&["undo"]).current_dir(&at).output().unwrap());

    assert!(!nest.exists());
}

/// Each is on the other alone, in two checkouts the one undo removes.
#[test]
fn an_undo_leaves_two_repositories_that_have_only_each_other() {
    for bare in [false, true] {
        let l = Landing::new();
        let at = primary(&l);
        write(&project(&l), ".git/info/exclude", "scratch/\n");
        let one = made_with_a_place_for_a_clone(&l, &at);
        commit(&one, "work.txt", "only here\n");
        let made = l.seat.with_file_name("proj--other");
        let two = made.join("projects/proj/scratch/two");
        std::fs::create_dir_all(two.parent().unwrap()).unwrap();
        let (from, into) = (one.to_str().unwrap(), two.to_str().unwrap());
        let how: &[&str] = if bare { &["--bare"] } else { &[] };
        let clone = [&["clone", "-q"], how, &[from, into]].concat();
        git(&at, &clone);
        git(&one, &["remote", "add", "origin", into]);
        git(&one, &["fetch", "-q", "origin"]);

        for ask in [&["undo", "--dry-run"][..], &["undo"]] {
            let out = l.rwv(ask).current_dir(&at).output().unwrap();

            let said = describe(&out);
            assert_eq!(out.status.code(), Some(1), "{said}");
            assert!(said.contains("undo-blocked"), "{said}");
            for named in ["clone scratch/nest: ", "clone scratch/two: ", "goes too"] {
                assert!(said.contains(named), "no `{named}` in {said}");
            }
            assert!(one.exists() && two.exists(), "{said}");
        }
    }
}

/// The first checkout is gone, with what git ignores in it, as the second is
/// found to hold a commit made since.
#[test]
fn an_undo_that_stops_halfway_does_not_say_all_is_back() {
    let l = Landing::new();
    let at = primary(&l);
    write(&project(&l), ".git/info/exclude", "scratch/\n");
    let in_app = made_with_a_place_for_a_clone(&l, &at);
    let made = l.seat.with_file_name("proj--other");
    let in_project = made.join("projects/proj/scratch/nest");
    std::fs::create_dir_all(&in_project).unwrap();
    git(&in_project, &["init", "-q", "-b", "main"]);
    let mut undo = l.rwv(&["undo"]);
    undo.current_dir(&at);
    let held = Paused::spawn(undo, "undo-part-made", &at.with_file_name("held")).unwrap();
    let left = match in_app.exists() {
        true => &in_app,
        false => &in_project,
    };
    assert!(left.exists(), "one of the two still stands");
    commit(left, "work.txt", "only here\n");

    let out = held.release();

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(left.join("work.txt").exists(), "{said}");
    assert!(said.contains("That is not back"), "{said}");
    assert!(!said.contains("all is as it was before"), "{said}");
    assert!(said.contains("but what is named above"), "{said}");
}

/// A file git would not read, past its limit with `core.longpaths` off, that
/// `back` is to write into the seat: it is refused by name with nothing moved,
/// and goes through once git reads such paths.
#[cfg(windows)]
fn waits_for_long_paths(l: &Landing, long: &str, back: impl Fn() -> std::process::Output) {
    let file = l.seat.join(APP).join(long);
    assert!(!file.exists(), "fixture check: the file is to come back");
    git(&l.app, &["config", "core.longpaths", "false"]);
    let holds = || {
        let points = git(&l.app, &["for-each-ref", "refs/rwv/backup"]);
        let file = std::fs::read(l.seat.join(APP).join("a.txt")).ok();
        (stood(l), points, file)
    };
    let before = holds();

    let out = back();

    let told = describe(&out);
    assert_eq!(out.status.code(), Some(1), "{told}");
    assert!(told.contains(&format!("write {long}")), "{told}");
    assert!(told.contains("config core.longpaths true"), "{told}");
    assert!(!told.contains("undo-failed"), "begun: {told}");
    assert_eq!(holds(), before, "{told}");
    assert!(!file.exists(), "{told}");

    git(&l.app, &["config", "core.longpaths", "true"]);
    ok(&back());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "long\n");
}

/// A landing whose seat holds a file past git's limit, and the file.
#[cfg(windows)]
fn with_a_long_path() -> (Landing, String) {
    let l = Landing::new();
    let long = format!("{}/long.txt", vec!["d".repeat(60); 4].join("/"));
    git(&l.app, &["config", "core.longpaths", "true"]);
    commit(&l.app, &long, "long\n");
    ok(&at_primary(&l, &["lock", "--commit"]));
    run_ok(&l, &["sync"]);
    assert!(l.seat.join(APP).join(&long).exists());
    (l, long)
}

#[cfg(windows)]
#[test]
fn an_undo_that_writes_a_path_too_long_for_git_moves_nothing_until_it_is_let() {
    let (l, long) = with_a_long_path();
    git(&l.app, &["rm", "-q", &long]);
    pinned(&l, "theirs.txt");
    run_ok(&l, &["sync"]);
    let sync = last_id(&l, "sync");
    waits_for_long_paths(&l, &long, || at_primary(&l, &["undo", &sync]));
}

#[cfg(windows)]
#[test]
fn an_undo_that_makes_a_checkout_with_a_path_too_long_moves_nothing_until_it_is_let() {
    let (l, long) = with_a_long_path();
    run_ok(&l, &["land", "--retire"]);
    let land = last_id(&l, "land");
    waits_for_long_paths(&l, &long, || at_primary(&l, &["undo", &land]));
}

#[cfg(windows)]
#[test]
fn an_abort_that_writes_a_path_too_long_for_git_moves_nothing_until_it_is_let() {
    let (l, long) = with_a_long_path();
    git(&l.app, &["rm", "-q", &long]);
    pinned(&l, "a.txt");
    let stopped = run(&l, &["sync"]);
    assert!(!stopped.status.success(), "{}", describe(&stopped));
    waits_for_long_paths(&l, &long, || run(&l, &["abort"]));
}

/// Such a file that stands already stops no write beside it.
#[cfg(windows)]
#[test]
fn a_path_too_long_that_stands_in_the_seat_stops_no_sync() {
    let (l, long) = with_a_long_path();
    pinned(&l, "theirs.txt");
    git(&l.app, &["config", "core.longpaths", "false"]);

    run_ok(&l, &["sync"]);

    let seat = l.seat.join(APP);
    assert!(seat.join("theirs.txt").exists());
    assert_eq!(std::fs::read_to_string(seat.join(long)).unwrap(), "long\n");
}
