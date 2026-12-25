//! What `rwv undo` refuses or holds that nothing else asserts: later commits
//! another branch reaches, a directory in the place of a checkout to come
//! back, and what every repo holds before the first one changes.

use super::jj_log_test::{entries_of, primary, project, run, run_ok};
use super::jj_undo_test::{at_primary, refused, said};
use super::jj_write_race_test::{git, ok, write, Landing, APP};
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
