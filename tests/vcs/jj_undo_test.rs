//! `rwv undo` against everything the verb it takes back changed, and all it
//! must leave alone.

use super::jj_log_test::{
    conflicting, entries_of, primary, project, run, run_ok, stands, world, World,
};
use super::jj_write_race_test::{git, ok, seat_of, write, Landing, APP};
use crate::common::cli::describe;
use crate::common::jj_command::{jj_with_edits, jj_workspace, written_by_another_jj};
use crate::common::pause::Paused;
use crate::common::unchanged::{assert_unchanged, everything};
use jj_lib::backend::CommitId;
use jj_lib::object_id::ObjectId as _;
use jj_lib::repo::{ReadonlyRepo, Repo as _};
use jj_lib::workspace::Workspace;
use pollster::FutureExt as _;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Arc;

const BACKUPS: &str = "refs/rwv/backup/";

/// The checkouts of the primary and of every seat there is.
fn checkouts(l: &Landing) -> Vec<PathBuf> {
    let seats = primary(l).parent().unwrap().join(".workweaves");
    let mut roots = vec![primary(l)];
    roots.extend(std::fs::read_dir(seats).unwrap().map(|s| s.unwrap().path()));
    let repos = |root: &PathBuf| [APP, "projects/proj"].map(|repo| root.join(repo));
    let mut all: Vec<_> = roots.iter().flat_map(repos).collect();
    all.retain(|dir| dir.join(".git").exists());
    all.sort();
    all
}

fn files_below(dir: &Path, all: &mut World) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let at = entry.unwrap().path();
        let name = at.file_name().unwrap().to_str().unwrap();
        if [".git", ".jj"].contains(&name) {
            continue;
        }
        if at.is_dir() {
            files_below(&at, all);
        } else {
            let text = String::from_utf8_lossy(&std::fs::read(&at).unwrap()).into_owned();
            all.insert(format!("content {}", at.display()), text);
        }
    }
}

/// Every ref, HEAD, record, workspace state, index entry and file.
pub(super) fn all(l: &Landing) -> World {
    let mut all = world(l);
    for dir in checkouts(l) {
        let index = git(&dir, &["ls-files", "--stage"]);
        all.insert(format!("index {}", dir.display()), index);
        let status = git(&dir, &["status", "--porcelain"]);
        all.insert(format!("status {}", dir.display()), status);
        files_below(&dir, &mut all);
    }
    all
}

pub(super) fn assert_same(is: &World, was: &World, when: &str) {
    let differs: Vec<_> = was
        .keys()
        .chain(is.keys())
        .filter(|thing| was.get(*thing) != is.get(*thing))
        .map(|thing| {
            format!(
                "{thing}\n  was {:?}\n  is  {:?}",
                was.get(thing),
                is.get(thing)
            )
        })
        .collect();
    assert!(differs.is_empty(), "{when}:\n{}", differs.join("\n"));
}

pub(super) fn id(entry: &Value) -> String {
    entry["head"]["id"].as_str().unwrap().to_owned()
}

pub(super) fn last(l: &Landing) -> Value {
    entries_of(l).pop().unwrap()
}

/// `rwv <args>` in the primary.
pub(super) fn at_primary(l: &Landing, args: &[&str]) -> Output {
    let mut cmd = l.rwv(args);
    cmd.current_dir(primary(l)).output().unwrap()
}

pub(super) fn commit(dir: &Path, path: &str, text: &str) -> String {
    write(dir, path, text);
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", path]);
    git(dir, &["rev-parse", "HEAD"])
}

pub(super) fn said(out: &Output) -> String {
    describe(out)
}

/// `rwv <args>`, refused with `token`, and all it said.
#[track_caller]
pub(super) fn refused(out: &Output, token: &str) -> String {
    let said = said(out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains(token), "{said}");
    said
}

fn jj_repo(dir: &Path) -> (Workspace, Arc<ReadonlyRepo>) {
    let ws = jj_workspace(dir);
    let repo = ws.repo_loader().load_at_head(None).block_on().unwrap();
    (ws, repo)
}

/// What a `jj` command run next in each checkout finds is what git has: it moves
/// no branch and no HEAD, and names each branch and what the files are of as git
/// does.
pub(super) fn assert_jj_agrees(l: &Landing, when: &str) {
    let refs = |dir: &Path| git(dir, &["for-each-ref", "refs/heads"]);
    for dir in checkouts(l) {
        let stood = (refs(&dir), git(&dir, &["rev-parse", "HEAD"]));
        jj_with_edits(&dir, |_| {});
        let now = (refs(&dir), git(&dir, &["rev-parse", "HEAD"]));
        assert_eq!(now, stood, "{}, {when}", dir.display());
        let when = format!("{}, {when}", dir.display());
        let (ws, repo) = jj_repo(&dir);
        let on = repo.view().get_wc_commit_id(ws.workspace_name()).unwrap();
        let files = repo.store().get_commit(on).unwrap();
        let head = git(&dir, &["rev-parse", "HEAD"]);
        assert_eq!(files.parent_ids()[0].hex(), head, "{when}");
        let bookmarks: World = repo
            .view()
            .local_bookmarks()
            .map(|(name, at)| {
                let at = at.as_normal().expect("no conflict").hex();
                (name.as_str().to_owned(), at)
            })
            .collect();
        let format = "--format=%(refname:lstrip=2) %(objectname)";
        let branches: World = git(&dir, &["for-each-ref", format, "refs/heads"])
            .lines()
            .map(|line| line.split_once(' ').unwrap())
            .map(|(name, at)| (name.to_owned(), at.to_owned()))
            .collect();
        assert_eq!(bookmarks, branches, "{when}");
    }
}

/// Whether `jj log` shows `commit` in the repo of the checkout at `dir`.
fn jj_shows(dir: &Path, commit: &str) -> bool {
    let (_, repo) = jj_repo(dir);
    let commit = CommitId::try_from_hex(commit).unwrap();
    let heads: Vec<_> = repo.view().heads().iter().cloned().collect();
    let mut heads = heads.iter();
    heads.any(|head| repo.index().is_ancestor(&commit, head).block_on().unwrap())
}

/// Undo what `args` did in the workspace `at`, and undo that.
fn there_and_back_in(l: &Landing, at: &Path, args: &[&str]) {
    let before = all(l);
    ok(&in_seat(l, at, args));
    let after = all(l);
    assert!(before != after, "{args:?} did nothing");
    let done = id(&last(l));
    let undo = |entry: &str| match at.exists() {
        true => in_seat(l, at, &["undo", entry]),
        false => at_primary(l, &["undo", entry]),
    };

    let out = undo(&done);
    ok(&out);
    assert_same(
        &all(l),
        &before,
        &format!("{args:?} undone: {}", said(&out)),
    );
    assert_jj_agrees(l, "undone");
    let by = last(l);
    assert_eq!(by["head"]["takes_back"], done.as_str());
    assert_eq!((stands(&by), by["verb"].as_str()), ("ended", Some("undo")));

    let out = undo(&id(&by));
    ok(&out);
    assert_same(
        &all(l),
        &after,
        &format!("{args:?} done again: {}", said(&out)),
    );
    assert_jj_agrees(l, "done again");
}

pub(super) fn there_and_back(l: &Landing, args: &[&str]) {
    there_and_back_in(l, &l.seat, args);
}

#[test]
fn a_lock_a_landing_and_a_retire_are_undone_and_done_again() {
    for args in [
        &["lock"][..],
        &["lock", "--commit"],
        &["land"],
        &["land", "--retire"],
    ] {
        there_and_back(&Landing::new(), args);
    }
}

/// The primary's own commit, pinned.
fn pinned(l: &Landing, path: &str, text: &str) {
    commit(&l.app, path, text);
    ok(&at_primary(l, &["lock", "--commit"]));
}

#[test]
fn a_sync_is_undone_and_done_again() {
    let l = Landing::new();
    pinned(&l, "theirs.txt", "theirs\n");
    there_and_back(&l, &["sync"]);
}

#[test]
fn a_landing_after_a_conflict_is_undone_whole_and_done_again() {
    for retire in [false, true] {
        let l = conflicting().l;
        let before = all(&l);
        let args: &[&str] = if retire {
            &["land", "--retire"]
        } else {
            &["land"]
        };
        assert!(!run(&l, args).status.success());
        let seat = l.seat.join(APP);
        write(&seat, "a.txt", "both\n");
        git(&seat, &["add", "a.txt"]);
        run_ok(&l, &["land", "--continue"]);
        let after = all(&l);
        let landed = id(&last(&l));

        let out = at_primary(&l, &["undo", &landed]);
        ok(&out);
        assert_same(&all(&l), &before, &format!("undone: {}", said(&out)));
        assert_jj_agrees(&l, "undone");
        ok(&at_primary(&l, &["undo", &id(&last(&l))]));
        assert_same(&all(&l), &after, "done again");
        assert_jj_agrees(&l, "done again");
    }
}

#[test]
fn a_sync_after_a_conflict_is_undone_whole_and_done_again() {
    let l = conflicting().l;
    let before = all(&l);
    assert!(!run(&l, &["sync"]).status.success());
    let seat = l.seat.join(APP);
    write(&seat, "a.txt", "both\n");
    git(&seat, &["add", "a.txt"]);
    run_ok(&l, &["sync", "--continue"]);
    let after = all(&l);
    assert!(before != after, "the sync did nothing");
    let synced = id(&last(&l));

    let out = run(&l, &["undo", &synced]);
    ok(&out);
    assert_same(&all(&l), &before, &format!("undone: {}", said(&out)));
    assert_jj_agrees(&l, "undone");
    run_ok(&l, &["undo", &id(&last(&l))]);
    assert_same(&all(&l), &after, "done again");
    assert_jj_agrees(&l, "done again");
}

/// The commit that stops adds files of its own, one of them edited since, and
/// the commit after it one that is staged by hand at the stop.
#[test]
fn an_abort_of_a_stopped_rebase_leaves_each_file_the_commits_add() {
    for args in [&["sync"][..], &["land"]] {
        let l = conflicting().l;
        let seat = l.seat.join(APP);
        write(&seat, "a.txt", "ours too\n");
        write(&seat, "added.txt", "added\n");
        write(&seat, "in/added.txt", "added below\n");
        git(&seat, &["add", "-A"]);
        git(&seat, &["commit", "-q", "--amend", "--no-edit"]);
        commit(&seat, "later.txt", "later\n");
        let before = all(&l);
        assert!(!run(&l, args).status.success(), "{args:?}");
        assert!(seat.join("in/added.txt").exists(), "{args:?} brought none");
        write(&seat, "added.txt", "edited at the stop\n");
        write(&seat, "later.txt", "staged at the stop\n");
        git(&seat, &["add", "later.txt"]);
        run_ok(&l, &["abort"]);
        assert_same(&all(&l), &before, &format!("{args:?}, aborted"));
        assert_jj_agrees(&l, "aborted");
        for (path, kept) in [("added.txt", "edited"), ("later.txt", "staged")] {
            let points = git(&seat, &["for-each-ref", "--format=%(refname)", BACKUPS]);
            let holds = |point: &str| {
                let shown = git(&seat, &["ls-tree", "--name-only", point, path]);
                !shown.is_empty()
                    && git(&seat, &["show", &format!("{point}:{path}")]).contains(kept)
            };
            assert!(points.lines().any(holds), "{path}, {args:?}: {points}");
        }
    }
}

/// A second seat, `name`, with a commit of its own.
pub(super) fn another(l: &Landing, name: &str) -> PathBuf {
    let seat = seat_of(&l.w, name);
    commit(&seat.join(APP), &format!("{name}.txt"), "its own\n");
    seat
}

pub(super) fn in_seat(l: &Landing, seat: &Path, args: &[&str]) -> Output {
    let mut cmd = l.rwv(args);
    cmd.current_dir(seat).output().unwrap()
}

#[test]
fn a_cherry_pick_is_undone_and_done_again() {
    let l = Landing::new();
    run_ok(&l, &["lock", "--commit"]);
    let other = seat_of(&l.w, "other");
    there_and_back_in(&l, &other, &["cherry-pick", "proj--seat"]);
}

/// A clone of `bare` beside the weave with one commit more, of `path`, pushed.
pub(super) fn pushed(
    l: &Landing,
    bare: &Path,
    path: &str,
    edit: impl Fn(&str) -> String,
) -> String {
    let name = bare.file_stem().unwrap().to_str().unwrap();
    let clone = primary(l)
        .parent()
        .unwrap()
        .join(format!("clone-of-{name}"));
    git(
        clone.parent().unwrap(),
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    let was = std::fs::read_to_string(clone.join(path)).unwrap_or_default();
    let made = commit(&clone, path, &edit(&was));
    git(&clone, &["push", "-q", "origin", "HEAD:main"]);
    made
}

#[test]
fn a_pull_and_an_update_are_undone_and_done_again() {
    let l = Landing::new();
    let (bare, project_bare) = (l.w.manifest_bares[0].1.clone(), l.w.project_bare.clone());
    let had = git(&l.app, &["rev-parse", "main"]);
    git(&l.app, &["push", "-q", "origin", "main"]);
    git(&project(&l), &["push", "-q", "origin", "main"]);
    let theirs = pushed(&l, &bare, "theirs.txt", |_| "theirs\n".to_owned());
    pushed(&l, &project_bare, "rwv.lock", |lock| {
        lock.replace(&had, &theirs)
    });
    ok(&at_primary(&l, &["fetch"]));
    there_and_back_in(&l, &primary(&l), &["pull"]);

    let l = Landing::new();
    git(&l.app, &["push", "-q", "origin", "main"]);
    ok(&at_primary(&l, &["update", "--remote"]));
    pushed(&l, &l.w.manifest_bares[0].1, "theirs.txt", |_| {
        "theirs\n".to_owned()
    });
    ok(&at_primary(&l, &["fetch"]));
    there_and_back_in(&l, &primary(&l), &["update", "--remote"]);
}

#[test]
fn what_an_undone_landing_and_rebase_leave_is_out_of_jj_s_log() {
    let l = Landing::new();
    let landed = git(&l.seat.join(APP), &["rev-parse", "HEAD"]);
    pinned(&l, "theirs.txt", "theirs\n");
    run_ok(&l, &["land"]);
    let copy = git(&l.app, &["rev-parse", "main"]);
    assert_ne!(copy, landed, "the landing rebased it");
    assert!(jj_shows(&l.app, &copy));
    ok(&run(&l, &["undo"]));
    assert_eq!(git(&l.seat.join(APP), &["rev-parse", "HEAD"]), landed);
    assert!(jj_shows(&l.app, &landed));
    assert!(!jj_shows(&l.app, &copy), "the copy is gone from jj's log");
    ok(&run(&l, &["undo", &id(&last(&l))]));
    assert!(jj_shows(&l.app, &copy));
    assert!(!jj_shows(&l.app, &landed));
}

#[test]
fn a_sync_after_an_undone_one_starts_where_that_did() {
    let l = Landing::new();
    pinned(&l, "theirs.txt", "theirs\n");
    run_ok(&l, &["sync"]);
    let synced = |l: &Landing| {
        let mut state = all(l);
        state.retain(|thing, _| thing.starts_with("file") || thing.starts_with("content"));
        (
            state,
            git(&l.seat.join(APP), &["log", "--format=%T %s", "HEAD"]),
        )
    };
    let first = synced(&l);
    ok(&run(&l, &["undo"]));
    run_ok(&l, &["sync"]);
    let again = synced(&l);
    assert_eq!(again.1, first.1);
    let took_in = |state: &World| {
        let state = state
            .iter()
            .filter(|(thing, _)| thing.contains("workspace-state"));
        state
            .map(|(_, text)| text.contains("took_in"))
            .collect::<Vec<_>>()
    };
    assert_eq!(took_in(&again.0), took_in(&first.0));
}

#[test]
fn the_dry_run_says_what_the_undo_does_and_changes_nothing() {
    for args in [&["land"][..], &["land", "--retire"]] {
        let l = Landing::new();
        run_ok(&l, args);
        let landed = id(&last(&l));
        let (stood, entries) = (all(&l), entries_of(&l).len());
        let would = at_primary(&l, &["undo", &landed, "--dry-run"]);
        ok(&would);
        assert_same(&all(&l), &stood, "after the dry run");
        assert_eq!(entries_of(&l).len(), entries);
        let done = at_primary(&l, &["undo", &landed]);
        ok(&done);
        let but_last = |out: &Output| {
            let text = String::from_utf8(out.stdout.clone()).unwrap();
            let (text, _) = text.trim_end().rsplit_once('\n').unwrap();
            text.to_owned()
        };
        assert_eq!(but_last(&would), but_last(&done));
        assert!(but_last(&done).contains("main"), "{}", but_last(&done));
    }
}

#[test]
fn one_obstacle_in_one_repo_and_no_repo_has_moved() {
    let l = Landing::new();
    run_ok(&l, &["land"]);
    let later = commit(&l.app, "later.txt", "later\n");
    write(&project(&l), "rwv.toml", "edited = 1\n");
    git(&project(&l), &["checkout", "--", "rwv.toml"]);
    let (stood, entries) = (all(&l), entries_of(&l).len());
    let text = refused(&run(&l, &["undo"]), "undo-blocked");
    assert!(text.contains(APP) && text.contains(&later[..7]), "{text}");
    assert!(text.contains(&id(&last(&l))), "{text}");
    assert_same(&all(&l), &stood, "after the refusal");
    assert_eq!(entries_of(&l).len(), entries, "it is not in the log");
}

#[test]
fn every_repo_s_obstacle_is_named_at_once() {
    let l = Landing::new();
    run_ok(&l, &["land"]);
    commit(&l.app, "later.txt", "later\n");
    commit(&project(&l), "notes.txt", "later\n");
    let text = refused(&run(&l, &["undo"]), "undo-blocked");
    for repo in [APP, "projects/proj"] {
        assert!(text.contains(&format!("- {repo}: ")), "{text}");
    }
}

#[test]
fn an_edit_made_since_is_never_overwritten() {
    for staged in [false, true] {
        let l = Landing::new();
        run_ok(&l, &["land"]);
        write(&l.app, "a.txt", "an edit\n");
        if staged {
            git(&l.app, &["add", "a.txt"]);
        }
        let stood = all(&l);
        let text = refused(&run(&l, &["undo"]), "undo-blocked");
        assert!(text.contains("a.txt"), "{text}");
        assert_same(&all(&l), &stood, "after the refusal");
    }
    let l = Landing::new();
    run_ok(&l, &["land"]);
    write(&l.app, "mine.txt", "an edit\n");
    ok(&run(&l, &["undo"]));
    let mine = std::fs::read_to_string(l.app.join("mine.txt")).unwrap();
    assert_eq!(mine, "an edit\n", "an edit elsewhere goes along");
    assert_eq!(git(&l.app, &["status", "--porcelain"]), "M mine.txt");

    let l = Landing::new();
    run_ok(&l, &["lock"]);
    let pins = l.seat.join("projects/proj/rwv.lock");
    let mine = std::fs::read_to_string(&pins).unwrap() + "\n";
    // raw lock bytes: an edit by hand, which the builder cannot spell.
    std::fs::write(&pins, &mine).unwrap();
    let text = refused(&run(&l, &["undo"]), "undo-blocked");
    assert!(text.contains("rwv.lock"), "{text}");
    assert_eq!(std::fs::read_to_string(&pins).unwrap(), mine);
}

#[test]
fn a_branch_made_in_between_is_not_run_over() {
    let l = Landing::new();
    let seat = l.seat.join("projects/proj");
    let feature = git(&seat, &["branch", "--show-current"]);
    run_ok(&l, &["land"]);
    let landed = id(&last(&l));
    run_ok(&l, &["branch", "create", "other"]);
    let other = git(&seat, &["branch", "--show-current"]);
    assert_ne!(other, feature);
    let stood = all(&l);
    let undo = ["undo", &landed];
    let text = refused(&run(&l, &undo), "undo-blocked");
    let (_, since) = text.split_once("may be of one of these").expect(&text);
    assert!(since.contains("`rwv branch create other`"), "{text}");
    let takes_it_back = format!("`rwv undo {}`", id(&last(&l)));
    assert!(since.contains(&takes_it_back), "{text}");
    let bare = run(&l, &["undo", "--dry-run"]);
    ok(&bare);
    assert!(!said(&bare).contains("taken off"), "{}", said(&bare));
    assert!(
        text.contains("put it back on the branch it was on"),
        "{text}"
    );
    assert_same(&all(&l), &stood, "after the refusal");

    git(&seat, &["checkout", "-q", &feature]);
    let out = run(&l, &undo);
    ok(&out);
    let name = format!("refs/heads/{other}");
    let at = |state: &World| state[&format!("ref projects/proj {name}")].clone();
    assert_eq!(at(&all(&l)), at(&stood), "{}", said(&out));
    let records = |state: &World| {
        let mut own = state.clone();
        own.retain(|thing, _| thing.starts_with("record") && thing.contains(&other));
        own
    };
    assert!(!records(&stood).is_empty(), "{stood:?}");
    assert_same(&records(&all(&l)), &records(&stood), "undone");
}

#[test]
fn a_commit_made_since_in_the_seat_goes_along() {
    let l = Landing::new();
    pinned(&l, "theirs.txt", "theirs\n");
    run_ok(&l, &["sync"]);
    let seat = l.seat.join(APP);
    commit(&seat, "later.txt", "later\n");
    ok(&run(&l, &["undo"]));
    assert!(seat.join("later.txt").exists());
    assert!(!seat.join("theirs.txt").exists());
    let subjects = git(&seat, &["log", "-2", "--format=%s"]);
    assert_eq!(subjects, "later.txt\nthe landing");
    ok(&run(&l, &["undo", &id(&last(&l))]));
    assert!(seat.join("later.txt").exists() && seat.join("theirs.txt").exists());
}

#[test]
fn already_undone_is_an_answer_and_no_success() {
    let l = Landing::new();
    run_ok(&l, &["land"]);
    let landed = id(&last(&l));
    ok(&run(&l, &["undo"]));
    let (stood, entries) = (all(&l), entries_of(&l).len());
    let text = refused(&run(&l, &["undo", &landed]), "already-undone");
    assert!(text.contains(&id(&last(&l))), "{text}");
    refused(&run(&l, &["undo"]), "nothing-to-undo");
    refused(&run(&l, &["undo", "no-such"]), "no-such-log-entry");
    assert_same(&all(&l), &stood, "after the refusals");
    assert_eq!(entries_of(&l).len(), entries);
}

#[test]
fn what_was_put_back_by_hand_is_not_reported_as_undone() {
    let l = Landing::new();
    run_ok(&l, &["lock"]);
    let project = l.seat.join("projects/proj");
    git(&project, &["checkout", "-q", "--", "rwv.lock"]);
    let entries = entries_of(&l).len();
    refused(&run(&l, &["undo"]), "already-undone");
    assert_eq!(entries_of(&l).len(), entries);
}

/// A commit another checkout makes on the branch `dir` is on, whose files here
/// stay behind.
fn move_under(l: &Landing, dir: &Path) {
    let branch = git(dir, &["symbolic-ref", "HEAD"]);
    let elsewhere = l.w.workspace.parent().unwrap().join("elsewhere");
    let to = elsewhere.to_str().unwrap();
    git(dir, &["worktree", "add", "-q", "--detach", to]);
    let moved = commit(&elsewhere, "witness.txt", "w\n");
    git(&elsewhere, &["update-ref", &branch, &moved]);
    git(dir, &["worktree", "remove", to]);
}

#[test]
fn an_undo_under_which_a_branch_was_moved_keeps_the_move() {
    for (verb, in_the_seat, undoes) in [("sync", true, true), ("land", false, false)] {
        let l = Landing::new();
        if verb == "sync" {
            pinned(&l, "theirs.txt", "theirs\n");
        }
        run_ok(&l, &[verb]);
        let dir = match in_the_seat {
            true => l.seat.join(APP),
            false => l.app.clone(),
        };
        move_under(&l, &dir);
        let before = all(&l);
        assert!(!dir.join("witness.txt").exists());

        let out = run(&l, &["undo"]);

        let said = format!("{verb}: {}", describe(&out));
        assert_eq!(out.status.success(), undoes, "{said}");
        let held = git(&dir, &["ls-tree", "--name-only", "HEAD", "witness.txt"]);
        assert_eq!(held, "witness.txt", "{said}");
        match undoes {
            true => {
                assert_eq!(git(&dir, &["status", "--porcelain"]), "", "{said}");
                assert!(dir.join("witness.txt").exists(), "{said}");
                assert_jj_agrees(&l, "undone");
            }
            false => assert_same(&all(&l), &before, &said),
        }
    }
}

#[test]
fn an_undo_in_a_store_a_newer_jj_wrote_to_is_refused_and_nothing_moves() {
    for retire in [false, true] {
        let l = Landing::new();
        let args: &[&str] = match retire {
            true => &["land", "--retire"],
            false => &["land"],
        };
        run_ok(&l, args);
        let landed = id(&last(&l));
        let repo = jj_workspace(&l.app).load_at_head().block_on().unwrap();
        let field_14 = [14 << 3 | 2, 1, b'x'];
        written_by_another_jj(&l.app, repo.view().store_view(), &field_14, &[]);
        let (stood, store) = (all(&l), everything(&l.app));
        let entries = entries_of(&l).len();

        let out = at_primary(&l, &["undo", &landed]);

        let said = describe(&out);
        assert!(!out.status.success(), "{said}");
        assert!(said.contains("view field 14"), "{said}");
        assert_same(&all(&l), &stood, "after the refusal");
        assert_unchanged(&store, &l.app, &said);
        assert_eq!(entries_of(&l).len(), entries, "{said}");
    }
}

#[test]
fn a_landing_a_remote_has_is_not_undone() {
    let l = Landing::new();
    run_ok(&l, &["land"]);
    let landed = git(&l.app, &["rev-parse", "main"]);
    git(&l.app, &["push", "-q", "origin", "main"]);
    git(&l.app, &["fetch", "-q", "origin"]);
    let stood = all(&l);
    let text = refused(&run(&l, &["undo"]), "undo-blocked");
    assert!(text.contains("origin/main"), "{text}");
    assert!(text.contains(&landed[..7]), "{text}");
    assert_same(&all(&l), &stood, "after the refusal");
}

#[test]
fn a_landing_a_remote_has_is_not_undone_where_all_was_committed_in_one_second() {
    let l = Landing::new();
    let seat = l.seat.join(APP);
    let second = git(&seat, &["log", "-1", "--format=%ct +0000", "main"]);
    let dated = |args: &[&str]| {
        let mut git = crate::common::git();
        git.args(args).current_dir(&seat);
        git.env("GIT_COMMITTER_DATE", &second);
        ok(&git.output().unwrap());
    };
    dated(&["commit", "-q", "--amend", "--no-edit"]);
    for path in ["one.txt", "two.txt", "three.txt"] {
        write(&seat, path, "landed\n");
        dated(&["add", path]);
        dated(&["commit", "-qm", path]);
    }
    run_ok(&l, &["land"]);
    let seconds = git(&l.app, &["log", "-5", "--format=%ct +0000", "main"]);
    assert_eq!(seconds.lines().collect::<Vec<_>>(), [second.as_str(); 5]);
    git(&l.app, &["push", "-q", "origin", "main"]);
    let stood = all(&l);
    let text = refused(&run(&l, &["undo"]), "undo-blocked");
    assert!(text.contains("origin/main"), "{text}");
    assert_same(&all(&l), &stood, "after the refusal");
}

#[test]
fn a_seat_that_synced_what_is_undone_is_named_and_its_landing_brings_it_back() {
    let l = Landing::new();
    let other = another(&l, "other");
    run_ok(&l, &["land"]);
    let landed = id(&last(&l));
    let gone = git(&l.app, &["rev-parse", "main"]);
    ok(&in_seat(&l, &other, &["sync"]));
    let held = git(&other.join(APP), &["rev-parse", "HEAD"]);
    let out = run(&l, &["undo", &landed]);
    ok(&out);
    let undone = id(&last(&l));
    let text = said(&out);
    let holds = |seat: &Path| crate::common::says(&text, &format!("{} holds", seat.display()));
    assert!(holds(&other) && !holds(&l.seat), "{text}");
    assert_eq!(git(&other.join(APP), &["rev-parse", "HEAD"]), held);

    let text = refused(&in_seat(&l, &other, &["land"]), "off lineage");
    assert!(text.contains("rwv sync"), "{text}");
    ok(&in_seat(&l, &other, &["sync"]));
    let out = in_seat(&l, &other, &["land"]);
    ok(&out);
    assert!(said(&out).contains(&undone), "{}", said(&out));
    let main = git(&l.app, &["log", "--format=%H", "main"]);
    assert!(main.contains(&gone), "{main}");
}

#[test]
fn a_branch_no_checkout_is_on_that_holds_what_is_undone_is_named() {
    let l = Landing::new();
    run_ok(&l, &["land"]);
    let landed = id(&last(&l));
    git(&l.app, &["branch", "keeps", "main"]);
    let out = run(&l, &["undo", &landed]);
    ok(&out);
    let text = said(&out);
    assert!(
        text.contains(&format!("branch keeps of {APP} holds 1 commit")),
        "{text}"
    );
    assert!(!text.contains("branch main"), "{text}");
}

#[test]
fn a_landing_that_brings_back_what_was_undone_names_the_entry_that_took_it_out() {
    let l = Landing::new();
    let other = seat_of(&l.w, "other");
    run_ok(&l, &["land"]);
    for repo in [APP, "projects/proj"] {
        git(&other.join(repo), &["merge", "-q", "--ff-only", "main"]);
    }
    let gone = git(&l.app, &["rev-parse", "main"]);
    commit(&other.join(APP), "other.txt", "its own\n");
    let out = run(&l, &["undo"]);
    ok(&out);
    assert!(
        crate::common::says(&said(&out), &format!("{} holds", other.display())),
        "{}",
        said(&out)
    );
    let undone = id(&last(&l));
    let out = in_seat(&l, &other, &["land"]);
    ok(&out);
    assert!(said(&out).contains(&undone), "{}", said(&out));
    assert!(git(&l.app, &["log", "--format=%H", "main"]).contains(&gone));
}

#[test]
fn a_verb_not_finished_is_not_undone_and_neither_is_an_abort() {
    let l = conflicting().l;
    assert!(!run(&l, &["land"]).status.success());
    let stopped = id(&last(&l));
    let stood = all(&l);
    refused(&run(&l, &["undo"]), "rwv abort");
    let text = refused(&at_primary(&l, &["undo", &stopped]), "");
    assert!(text.contains("abort"), "{text}");
    assert_same(&all(&l), &stood, "after the refusals");

    write(&l.seat.join(APP), "a.txt", "half\n");
    run_ok(&l, &["abort"]);
    let abort = id(&last(&l));
    let text = refused(&run(&l, &["undo", &abort]), "undo-of-an-abort");
    let restore = text
        .lines()
        .find(|line| line.contains("restore-point restore"));
    let restore = restore.unwrap_or_else(|| panic!("{text}")).trim();
    let words = restore
        .split(' ')
        .skip_while(|word| *word != "restore-point");
    run_ok(&l, &words.collect::<Vec<_>>());
    let file = std::fs::read_to_string(l.seat.join(APP).join("a.txt")).unwrap();
    assert_eq!(file, "half\n");
}

/// `rwv undo <entry>` in the primary, held at `step`, of a write in `dir`
/// where it is one.
fn held(l: &Landing, entry: &str, dir: &Path, step: &str) -> Paused {
    let mut undo = l.rwv(&["undo", entry]);
    undo.current_dir(primary(l)).env("RWV_TEST_PAUSE_IN", dir);
    let at = primary(l).parent().unwrap().join(format!("hold-{step}"));
    Paused::spawn(undo, step, &at).unwrap_or_else(|e| panic!("{step}: {e}"))
}

#[test]
fn a_failure_after_the_first_repo_is_written_puts_all_back() {
    for args in [&["land"][..], &["land", "--retire"]] {
        let l = Landing::new();
        run_ok(&l, args);
        let (stood, landed) = (all(&l), id(&last(&l)));
        let held = held(
            &l,
            &landed,
            &primary(&l).join("projects/proj"),
            "undo-written",
        );
        assert!(all(&l) != stood, "the first repo is written");
        let lock = l.app.join(".git/index.lock");
        write(&l.app.join(".git"), "index.lock", "");
        let out = held.release();
        std::fs::remove_file(lock).unwrap();
        refused(&out, "undo-failed");
        assert_same(&all(&l), &stood, &said(&out));
        assert_jj_agrees(&l, "after the failure");
        ok(&at_primary(&l, &["undo", &landed]));
    }
}

#[test]
fn a_repo_git_is_writing_in_is_named_before_any_moves() {
    let l = Landing::new();
    run_ok(&l, &["land"]);
    write(&l.app.join(".git"), "index.lock", "");
    let entries = entries_of(&l).len();
    let out = run(&l, &["undo"]);
    std::fs::remove_file(l.app.join(".git/index.lock")).unwrap();
    assert!(!out.status.success(), "{}", said(&out));
    assert_eq!(entries_of(&l).len(), entries, "no repo was written");
    ok(&run(&l, &["undo"]));
}

const STEPS: [&str; 13] = [
    "undo-planned",
    "undo-logged",
    "store-planned",
    "store-noted",
    "store-files",
    "store-index",
    "store-marked",
    "store-refs",
    "store-head",
    "store-published",
    "undo-written",
    "undo-part-made",
    "undo-ended",
];

#[test]
fn an_undo_killed_at_any_step_is_whole_after_it_is_run_again() {
    for repo in [APP, "projects/proj"] {
        for step in STEPS {
            let l = Landing::new();
            let before = all(&l);
            run_ok(&l, &["land", "--retire"]);
            let landed = id(&last(&l));
            let dir = match step {
                "undo-planned" | "undo-logged" => primary(&l),
                _ => primary(&l).join(repo),
            };
            held(&l, &landed, &dir, step).kill();
            let when = format!("killed at {step} in {repo}");
            let out = at_primary(&l, &["undo", &landed]);
            match step {
                "undo-ended" => drop(refused(&out, "already-undone")),
                _ => ok(&out),
            }
            assert_same(&all(&l), &before, &format!("{when}: {}", said(&out)));
            assert_jj_agrees(&l, &when);
            assert_eq!(stands(&last(&l)), "ended", "{when}");
            refused(&at_primary(&l, &["undo", &landed]), "already-undone");
        }
    }
}

#[test]
fn an_undo_killed_and_run_again_by_itself_undoes_no_second_verb() {
    let l = Landing::new();
    run_ok(&l, &["lock", "--commit"]);
    let locked = id(&last(&l));
    run_ok(&l, &["land"]);
    held(&l, &id(&last(&l)), &l.app, "store-refs").kill();
    let out = run(&l, &["undo"]);
    ok(&out);
    assert!(said(&out).contains("finished now"), "{}", said(&out));
    let undone = last(&l)["head"]["takes_back"].clone();
    assert_ne!(undone, locked.as_str());
}

#[test]
fn what_became_of_a_killed_undo_is_said_once_by_whichever_verb_writes_next() {
    for step in ["undo-logged", "store-files", "store-refs", "undo-written"] {
        for next in [&["undo"][..], &["lock", "--commit"]] {
            let l = Landing::new();
            run_ok(&l, &["land"]);
            let landed = id(&last(&l));
            let dir = match step {
                "undo-planned" | "undo-logged" => primary(&l),
                _ => l.app.clone(),
            };
            held(&l, &landed, &dir, step).kill();
            let undo = id(&last(&l));
            let out = run(&l, next);
            ok(&out);
            let text = said(&out);
            assert_eq!(text.matches("cut short").count(), 1, "{step}: {text}");
            let line = text
                .lines()
                .find(|line| line.contains("cut short"))
                .unwrap();
            assert!(line.contains(&undo) && line.contains(&landed), "{line}");
            assert!(line.ends_with("it is finished now"), "{step}: {line}");
        }
    }
}

#[test]
fn an_undo_that_cannot_be_finished_after_a_kill_is_put_back() {
    let l = Landing::new();
    run_ok(&l, &["land"]);
    let (stood, landed) = (all(&l), id(&last(&l)));
    held(&l, &landed, &l.app, "store-planned").kill();
    write(&l.app, "a.txt", "an edit\n");
    let out = run(&l, &["undo", &landed]);
    ok(&out);
    write(&l.app, "a.txt", "landed\n");
    assert_same(&all(&l), &stood, &said(&out));
    assert!(said(&out).contains("taken back"), "{}", said(&out));
}

#[test]
fn two_undos_at_once_leave_each_landing_whole_or_undone() {
    let l = Landing::new();
    let other = another(&l, "other");
    let before = all(&l);
    run_ok(&l, &["land"]);
    let first = id(&last(&l));
    ok(&in_seat(&l, &other, &["sync"]));
    ok(&in_seat(&l, &other, &["land"]));
    let second = id(&last(&l));
    let mut said_by_undos = Vec::new();
    for round in 0..4 {
        let spawn = |entry: &str| {
            let mut undo = l.rwv(&["undo", entry]);
            undo.current_dir(primary(&l));
            undo.stdout(std::process::Stdio::piped());
            undo.stderr(std::process::Stdio::piped());
            undo.spawn().unwrap()
        };
        let both = [&second, &first, &second].map(|entry| spawn(entry));
        for undo in both {
            let out = undo.wait_with_output().unwrap();
            said_by_undos.push(format!("round {round}: {}", said(&out)));
        }
        assert_jj_agrees(&l, "after both");
        for dir in checkouts(&l) {
            assert_eq!(
                git(&dir, &["status", "--porcelain"]),
                "",
                "{}, said by the undos:\n{}",
                dir.display(),
                said_by_undos.join("\n")
            );
        }
    }
    let end = all(&l);
    let main = |state: &World, repo: &str| state[&format!("ref {repo} refs/heads/main")].clone();
    for repo in [APP, "projects/proj"] {
        assert_eq!(
            main(&end, repo),
            main(&before, repo),
            "{repo}, said by the undos:\n{}",
            said_by_undos.join("\n")
        );
    }
}

#[test]
fn a_seat_made_since_keeps_its_name_and_its_place_in_the_index() {
    let l = Landing::new();
    run_ok(&l, &["land", "--retire"]);
    let landed = id(&last(&l));
    let other = another(&l, "other");
    let theirs = git(&other.join(APP), &["rev-parse", "HEAD"]);
    ok(&at_primary(&l, &["undo", &landed]));
    assert_jj_agrees(&l, "undone");
    assert_eq!(git(&other.join(APP), &["rev-parse", "HEAD"]), theirs);
    let listed = said(&at_primary(&l, &["workweave", "list"]));
    assert!(
        listed.contains("other") && listed.contains("seat"),
        "{listed}"
    );
    run_ok(&l, &["status"]);
    ok(&at_primary(&l, &["undo", &id(&last(&l))]));
    assert!(!l.seat.join(APP).exists());
    let listed = said(&at_primary(&l, &["workweave", "list"]));
    assert!(
        listed.contains("other") && !listed.contains("--seat"),
        "{listed}"
    );
}

#[test]
fn a_seat_brought_back_with_work_in_it_is_not_removed_again() {
    let l = Landing::new();
    run_ok(&l, &["land", "--retire"]);
    ok(&at_primary(&l, &["undo", &id(&last(&l))]));
    let undone = id(&last(&l));
    write(&l.seat.join(APP), "untracked.txt", "mine\n");
    let stood = all(&l);
    let text = refused(&at_primary(&l, &["undo", &undone]), "undo-blocked");
    assert!(text.contains("untracked.txt"), "{text}");
    assert_same(&all(&l), &stood, "after the refusal");
}

#[test]
fn a_landing_under_another_is_undone_only_after_it() {
    let l = Landing::new();
    let other = another(&l, "other");
    run_ok(&l, &["land"]);
    let first = id(&last(&l));
    ok(&in_seat(&l, &other, &["sync"]));
    ok(&in_seat(&l, &other, &["land"]));
    let stood = all(&l);
    refused(&run(&l, &["undo", &first]), "undo-blocked");
    assert_same(&all(&l), &stood, "after the refusal");
    ok(&in_seat(&l, &other, &["undo"]));
    ok(&run(&l, &["undo", &first]));
}

/// Every ref of both repos, those rwv and jj keep included, and whether a `.jj`
/// stands in each.
fn kept(l: &Landing) -> World {
    let mut all = all(l);
    for repo in [APP, "projects/proj"] {
        let home = primary(l).join(repo);
        let refs = git(
            &home,
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        );
        all.insert(format!("refs {repo}"), refs);
        all.insert(format!(".jj {repo}"), home.join(".jj").exists().to_string());
    }
    all
}

/// The repo `repo` forgets every log entry, and with `jj` has no `.jj` and no
/// ref of jj's either.
fn left(l: &Landing, repo: &str, jj: bool) {
    let home = primary(l).join(repo);
    let held = git(
        &home,
        &["for-each-ref", "--format=%(refname)", "refs/rwv/log/"],
    );
    assert!(!held.is_empty(), "{repo} keeps no part of any entry");
    for name in held.lines() {
        git(&home, &["update-ref", "-d", name]);
    }
    if jj {
        let held = git(&home, &["for-each-ref", "--format=%(refname)", "refs/jj/"]);
        for name in held.lines() {
            git(&home, &["update-ref", "-d", name]);
        }
        std::fs::remove_dir_all(home.join(".jj")).unwrap();
    }
}

#[test]
fn an_entry_of_a_repo_that_has_left_is_refused_and_the_repo_named() {
    for jj in [false, true] {
        let l = Landing::new();
        run_ok(&l, &["land"]);
        left(&l, APP, jj);
        let stood = kept(&l);
        let entries = entries_of(&l).len();
        for args in [&["undo"][..], &["undo", "--dry-run"]] {
            let out = run(&l, args);
            let text = said(&out);
            assert!(!out.status.success(), "{args:?}, jj {jj}: {text}");
            assert!(text.contains("undo-blocked"), "{args:?}, jj {jj}: {text}");
            assert!(text.contains(APP), "{args:?}, jj {jj}: {text}");
            assert!(text.contains("rwv undo <id>"), "{args:?}, jj {jj}: {text}");
            assert_same(&kept(&l), &stood, &format!("{args:?}, jj {jj}: {text}"));
            assert_eq!(entries_of(&l).len(), entries, "it is not in the log");
        }
        let out = run(&l, &["undo", &id(&last(&l))]);
        assert!(!out.status.success());
        let named = said(&out);
        assert!(named.contains(APP), "jj {jj}: {named}");
        assert!(!named.contains("rwv undo <id>"), "jj {jj}: {named}");
        assert_same(&kept(&l), &stood, &format!("by its id, jj {jj}: {named}"));
    }
}

/// How long a second undo is given, beside a held one, before it is taken to
/// wait for what the held one holds. A store's lock is waited for without end,
/// and said to be waited for after two seconds.
const WAITS_AFTER: std::time::Duration = std::time::Duration::from_secs(3);

/// `rwv undo <entry>` in the primary beside the held `paused`: what it said,
/// whether it waited on the held one, and what the held one said once let go.
fn undo_beside(l: &Landing, entry: &str, paused: Paused) -> (Output, bool, Output) {
    let mut undo = l.rwv(&["undo", entry]);
    undo.current_dir(primary(l))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = undo.spawn().unwrap();
    let end = std::time::Instant::now() + WAITS_AFTER;
    while child.try_wait().unwrap().is_none() && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let waited = child.try_wait().unwrap().is_none();
    let late = paused.release();
    let beside = child.wait_with_output().unwrap();
    (beside, waited, late)
}

/// Which of the two landings an undo is of.
#[derive(Clone, Copy, Debug)]
enum Landed {
    First,
    Second,
}

/// The steps that differ in kind: before the entry, with it open and nothing
/// written, inside a store's write, between two parts, and after the parts and
/// before the entry is closed. The others of a store's write (store-planned,
/// -noted, -files, -index, -marked, -head, -published, and undo-written) hold
/// the same lock as store-refs.
const KINDS: [&str; 5] = [
    "undo-planned",
    "undo-logged",
    "store-refs",
    "undo-part-made",
    "undo-ended",
];

fn an_undo_held_leaves_what_the_next_undos_do_whole(
    second_undone_before: bool,
    held_of: Landed,
    beside: Landed,
) {
    use Landed::{First, Second};
    let mut wrong = Vec::new();
    for step in KINDS {
        let l = Landing::new();
        let other = another(&l, "other");
        let before = all(&l);
        run_ok(&l, &["land"]);
        let first = id(&last(&l));
        ok(&in_seat(&l, &other, &["sync"]));
        ok(&in_seat(&l, &other, &["land"]));
        let second = id(&last(&l));
        let entry_of = |of: Landed| match of {
            First => first.clone(),
            Second => second.clone(),
        };
        let mut said_by_undos = Vec::new();
        if second_undone_before {
            let out = at_primary(&l, &["undo", &second]);
            said_by_undos.push(format!("undo of the second, before: {}", said(&out)));
        }
        let dir = match step {
            "undo-planned" | "undo-logged" => primary(&l),
            _ => primary(&l).join(APP),
        };
        let when = format!(
            "{}held of {held_of:?} at {step}, beside {beside:?}",
            if second_undone_before {
                "second undone before; "
            } else {
                ""
            }
        );
        let paused = held(&l, &entry_of(held_of), &dir, step);
        let (out, waited, late) = undo_beside(&l, &entry_of(beside), paused);
        said_by_undos.push(format!(
            "the undo beside (waited: {waited}): {}",
            said(&out)
        ));
        said_by_undos.push(format!("the held undo, let go: {}", said(&late)));
        for of in [Second, First] {
            let again = at_primary(&l, &["undo", &entry_of(of)]);
            said_by_undos.push(format!("undo of {of:?} again: {}", said(&again)));
        }
        let words = said_by_undos.join("\n");
        let end = all(&l);
        let mut bad = Vec::new();
        for repo in [APP, "projects/proj"] {
            let main = |state: &World| state[&format!("ref {repo} refs/heads/main")].clone();
            if main(&end) != main(&before) {
                bad.push(format!("main of {repo}"));
            }
        }
        if entries_of(&l).iter().any(|e| stands(e) != "ended") {
            bad.push("an entry not ended".to_owned());
        }
        if words.contains("keeps nothing") {
            bad.push("a repo found gone".to_owned());
        }
        if !bad.is_empty() {
            wrong.push(format!("{when}: {bad:?}\n{words}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

#[test]
fn an_undo_of_the_second_held_leaves_an_undo_of_the_first_beside_it_whole() {
    an_undo_held_leaves_what_the_next_undos_do_whole(false, Landed::Second, Landed::First);
}

#[test]
fn an_undo_of_the_second_held_leaves_another_of_the_second_beside_it_whole() {
    an_undo_held_leaves_what_the_next_undos_do_whole(false, Landed::Second, Landed::Second);
}

#[test]
fn an_undo_of_the_first_held_leaves_another_of_the_first_beside_it_whole() {
    an_undo_held_leaves_what_the_next_undos_do_whole(true, Landed::First, Landed::First);
}

#[test]
fn an_undo_of_the_first_held_leaves_an_undo_of_the_second_beside_it_whole() {
    an_undo_held_leaves_what_the_next_undos_do_whole(true, Landed::First, Landed::Second);
}

#[test]
fn an_undo_planned_before_another_of_the_same_entry_ended_changes_nothing() {
    let mut wrong = Vec::new();
    for (second_undone_before, held_of) in [(false, "second"), (true, "first")] {
        let l = Landing::new();
        let other = another(&l, "other");
        run_ok(&l, &["land"]);
        let first = id(&last(&l));
        ok(&in_seat(&l, &other, &["sync"]));
        ok(&in_seat(&l, &other, &["land"]));
        let second = id(&last(&l));
        let mut said_by_undos = Vec::new();
        if second_undone_before {
            let out = at_primary(&l, &["undo", &second]);
            said_by_undos.push(format!("undo of the second, before: {}", said(&out)));
        }
        let entry = if held_of == "second" { &second } else { &first };
        let paused = held(&l, entry, &primary(&l), "undo-planned");
        let whole = at_primary(&l, &["undo", entry]);
        said_by_undos.push(format!("the undo that ran whole: {}", said(&whole)));
        let after_whole = all(&l);
        let late = paused.release();
        said_by_undos.push(format!("the undo held after its plan: {}", said(&late)));
        let words = said_by_undos.join("\n");
        let differs: Vec<_> = after_whole
            .keys()
            .chain(all(&l).keys())
            .filter(|thing| after_whole.get(*thing) != all(&l).get(*thing))
            .cloned()
            .collect();
        let ended = entries_of(&l).iter().all(|e| stands(e) == "ended");
        if !whole.status.success() || late.status.success() || !differs.is_empty() || !ended {
            wrong.push(format!(
                "{held_of}: differs from the state the first undo left: {differs:?}; all ended: \
                 {ended}\n{words}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

#[test]
fn a_file_changed_after_an_undo_planned_to_put_it_back_keeps_what_was_written() {
    let l = Landing::new();
    ok(&in_seat(&l, &l.seat, &["lock"]));
    let locked = id(&last(&l));
    let the_lock = l.seat.join("projects/proj/rwv.lock");
    let paused = held(&l, &locked, &primary(&l), "undo-planned");
    // raw lock bytes: a lock edited by hand, which the builder does not write
    std::fs::write(&the_lock, "written meanwhile\n").unwrap();
    let late = paused.release();
    let words = said(&late);
    assert_eq!(
        std::fs::read_to_string(&the_lock).unwrap(),
        "written meanwhile\n",
        "{words}"
    );
    for entry in entries_of(&l) {
        assert_eq!(stands(&entry), "ended", "{words}");
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test acting as the process that drives the pause"
)]
#[test]
fn an_undo_killed_after_the_entry_it_takes_back_was_taken_back_is_withdrawn() {
    for landing_instead in [false, true] {
        let l = Landing::new();
        let other = another(&l, "other");
        run_ok(&l, &["land"]);
        ok(&in_seat(&l, &other, &["sync"]));
        ok(&in_seat(&l, &other, &["land"]));
        let second = id(&last(&l));
        let killed_at = primary(&l).parent().unwrap().join("hold-logged-undo");
        std::fs::create_dir(&killed_at).unwrap();
        let driver = std::fs::File::create(killed_at.join("driver")).unwrap();
        driver.lock().unwrap();
        let mut undo = l.rwv(&["undo", &second]);
        undo.current_dir(primary(&l))
            .env("RWV_TEST_PAUSE_IN", primary(&l))
            .env(
                crate::common::pause::ARMING_VARIABLE,
                crate::common::pause::arming("undo-logged", &killed_at),
            );
        let planned = primary(&l).parent().unwrap().join("hold-planned-undo");
        let mut paused =
            Paused::spawn(undo, "undo-planned", &planned).unwrap_or_else(|e| panic!("{e}"));
        let between = match landing_instead {
            false => at_primary(&l, &["undo", &second]),
            true => in_seat(&l, &another(&l, "third"), &["land"]),
        };
        let between_said = said(&between);
        let (by, after_between) = (id(&last(&l)), all(&l));
        paused.release_until_held_in(&killed_at);
        paused.kill();
        let next = match landing_instead {
            false => at_primary(&l, &["undo", &by]),
            true => at_primary(&l, &["lock"]),
        };
        let abort = at_primary(&l, &["abort"]);
        let lock = at_primary(&l, &["lock"]);
        let words = format!(
            "{between_said}\nthe next verb: {}\nabort: {}\nlock: {}",
            said(&next),
            said(&abort),
            said(&lock)
        );
        let log = entries_of(&l);
        let open: Vec<_> = log.iter().filter(|e| stands(e) != "ended").collect();
        assert!(
            open.is_empty(),
            "landing {landing_instead}: {open:?}\n{words}"
        );
        let main = |state: &World| state[&format!("ref {APP} refs/heads/main")].clone();
        match landing_instead {
            false => {
                ok(&next);
                assert_ne!(main(&all(&l)), main(&after_between), "{words}");
            }
            true => assert_eq!(main(&all(&l)), main(&after_between), "{words}"),
        }
    }
}

#[test]
fn an_undo_killed_after_its_first_repo_is_ended_before_the_landing_that_comes_next() {
    let l = Landing::new();
    run_ok(&l, &["land"]);
    let landed = id(&last(&l));
    let other = another(&l, "other");
    let at = |dir: &Path| git(dir, &["rev-parse", "main"]);
    let stood = (at(&l.app), at(&project(&l)));
    let mut cmd = l.rwv(&["undo", &landed]);
    cmd.current_dir(primary(&l));
    let dir = primary(&l).parent().unwrap().join("hold-first-repo");
    Paused::spawn(cmd, "undo-part-made", &dir)
        .unwrap_or_else(|e| panic!("{e}"))
        .kill();
    let now = (at(&l.app), at(&project(&l)));
    assert!(
        (now.0 != stood.0) != (now.1 != stood.1),
        "one of the two repos was to be undone: {stood:?} {now:?}"
    );
    let synced = in_seat(&l, &other, &["sync"]);
    ok(&synced);
    assert!(
        said(&synced).contains("it is finished now"),
        "{}",
        said(&synced)
    );
    ok(&in_seat(&l, &other, &["land"]));
    let main = git(&l.app, &["log", "--format=%s", "main"]);
    assert!(main.contains("other.txt"), "{main}");
    for entry in entries_of(&l) {
        assert_eq!(stands(&entry), "ended", "{entry}");
    }
    assert_jj_agrees(&l, "after the landing");
}

#[test]
fn what_another_verb_wrote_into_the_workspace_state_after_an_undo_planned_stays() {
    let l = Landing::new();
    pinned(&l, "theirs.txt", "theirs\n");
    ok(&in_seat(&l, &l.seat, &["sync"]));
    let synced = id(&last(&l));
    let state_of_sync = |l: &Landing| {
        let state = all(l);
        state
            .into_iter()
            .find(|(thing, text)| thing.contains("workspace-state") && text.contains("took_in"))
            .map(|(thing, _)| PathBuf::from(thing.strip_prefix("file ").unwrap()))
            .expect("the sync recorded what it took in")
    };
    let file = state_of_sync(&l);
    let paused = held(&l, &synced, &primary(&l), "undo-planned");
    let mut state: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    state["written_by_another_verb"] = Value::from(1);
    std::fs::write(&file, serde_json::to_vec_pretty(&state).unwrap()).unwrap();
    let late = paused.release();
    let words = said(&late);
    let now: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(now["written_by_another_verb"], 1, "{words}");
}

#[test]
fn an_undo_killed_inside_its_first_repo_s_write_leaves_the_log_and_the_repos_agreeing() {
    let mut disagree = Vec::new();
    for step in [
        "store-noted",
        "store-files",
        "store-marked",
        "store-refs",
        "store-head",
    ]
    .into_iter()
    .flat_map(|step| [(step, false), (step, true)])
    {
        let (step, undoing) = step;
        let l = Landing::new();
        run_ok(&l, &["land"]);
        let landed = id(&last(&l));
        let proj = project(&l);
        let stood = git(&proj, &["rev-parse", "main"]);
        held(&l, &landed, &proj, step).kill();
        commit(&l.app, "by-hand.txt", "by hand\n");
        let next = match undoing {
            false => at_primary(&l, &["lock"]),
            true => at_primary(&l, &["undo", &landed]),
        };
        let told = said(&next).matches("an rwv undo (log entry").count();
        if told > 1 {
            disagree.push(format!(
                "killed at {step}, then undoing {undoing}: the cut-short undo is told of {told} times\n{}",
                said(&next)
            ));
        }
        let undone = git(&proj, &["rev-parse", "main"]) != stood;
        let log = entries_of(&l);
        let in_log = log.iter().any(|e| {
            let taken_back = |by: &Value| by["head"]["takes_back"] == e["head"]["id"];
            e["verb"] == "undo" && !log.iter().any(taken_back)
        });
        if undone != in_log {
            disagree.push(format!(
                "killed at {step}, then undoing {undoing}: the first repo is undone: {undone}, the log has an undo that stands: {in_log}\n{}",
                said(&next)
            ));
        }
    }
    assert!(disagree.is_empty(), "{}", disagree.join("\n\n"));
}

/// What an undo of a landing killed at a point, a commit by hand on main of
/// the repo it writes second, and the next writing verb came to.
struct Killed {
    l: Landing,
    said: String,
    /// Main of the repo the undo writes first: before the landing, after the
    /// kill, and at the end.
    first: [String; 3],
}

fn killed_then_a_commit_by_hand(point: &str) -> Killed {
    let l = Landing::new();
    let (proj, app) = (project(&l), l.app.clone());
    let at = |dir: &Path| git(dir, &["rev-parse", "main"]);
    let before = at(&proj);
    run_ok(&l, &["land"]);
    let landed = id(&last(&l));
    let mut cmd = l.rwv(&["undo", &landed]);
    cmd.current_dir(primary(&l));
    let dir = primary(&l).parent().unwrap().join("hold-killed-undo");
    Paused::spawn(cmd, point, &dir)
        .unwrap_or_else(|e| panic!("{e}"))
        .kill();
    let killed = at(&proj);
    commit(&app, "by-hand.txt", "by hand\n");
    let next = at_primary(&l, &["lock"]);
    let said = said(&next);
    assert!(next.status.success(), "{point}: {said}");
    let first = [before, killed, at(&proj)];
    Killed { l, said, first }
}

/// Every entry of the log has ended or is taken back by one that has; the
/// verbs of those taken back, which never ended themselves.
pub(super) fn assert_all_settled(l: &Landing, said: &str) -> Vec<String> {
    let log = entries_of(l);
    let mut taken_back = Vec::new();
    for entry in &log {
        let by_an_ended =
            |by: &Value| by["head"]["takes_back"] == entry["head"]["id"] && stands(by) == "ended";
        match (stands(entry) == "ended", log.iter().any(by_an_ended)) {
            (true, _) => {}
            (false, true) => taken_back.push(entry["verb"].as_str().unwrap().to_owned()),
            (false, false) => panic!("{entry}\n{said}"),
        }
    }
    taken_back
}

fn assert_all_ended_and_the_commit_by_hand_stands(k: &Killed) {
    let listed = git(&k.l.app, &["ls-tree", "--name-only", "main"]);
    assert!(
        listed.lines().any(|n| n == "by-hand.txt"),
        "{listed}\n{}",
        k.said
    );
    ok(&at_primary(&k.l, &["lock"]));
}

#[test]
fn an_undo_killed_after_its_first_repo_and_a_commit_by_hand_in_the_second_is_settled() {
    let k = killed_then_a_commit_by_hand("undo-part-made");
    let said = &k.said;
    assert_eq!(
        k.first[1], k.first[0],
        "the kill left the first repo undone: {said}"
    );
    assert_ne!(k.first[2], k.first[0], "and settling took it back: {said}");
    assert_eq!(said.matches("was moved since").count(), 1, "{said}");
    assert!(
        said.contains("github/acme/app: main was moved since, to "),
        "{said}"
    );
    assert!(said.contains("and stays there"), "{said}");
    assert!(!said.contains("refs/heads"), "{said}");
    assert_eq!(assert_all_settled(&k.l, said), ["undo"], "{said}");
    assert_all_ended_and_the_commit_by_hand_stands(&k);
}

#[test]
fn an_undo_killed_after_both_repos_and_a_commit_by_hand_in_one_is_settled() {
    let k = killed_then_a_commit_by_hand("undo-ended");
    assert_eq!(
        assert_all_settled(&k.l, &k.said),
        Vec::<String>::new(),
        "{}",
        k.said
    );
    assert_all_ended_and_the_commit_by_hand_stands(&k);
}

#[test]
fn an_undo_killed_after_its_first_repo_leaves_a_checkout_that_moved_and_its_branch() {
    let l = Landing::new();
    let proj = project(&l);
    let before = git(&proj, &["rev-parse", "main"]);
    run_ok(&l, &["land"]);
    let landed = id(&last(&l));
    let mut cmd = l.rwv(&["undo", &landed]);
    cmd.current_dir(primary(&l));
    let dir = primary(&l).parent().unwrap().join("hold-killed-undo");
    Paused::spawn(cmd, "undo-part-made", &dir)
        .unwrap_or_else(|e| panic!("{e}"))
        .kill();
    git(&proj, &["checkout", "-q", "--detach"]);
    let next = at_primary(&l, &["lock"]);
    let said = said(&next);
    assert!(
        !next.status.success() && said.contains("alignment project detached"),
        "the verb's own refusal, after settling: {said}"
    );
    assert!(said.contains("main stays where its checkout is"), "{said}");
    assert_eq!(
        git(&proj, &["rev-parse", "main"]),
        before,
        "the branch stays with its checkout: {said}"
    );
    assert_eq!(git(&proj, &["rev-parse", "HEAD"]), before, "{said}");
    assert!(
        git(&proj, &["status", "--porcelain"]).is_empty(),
        "no edits show: {said}"
    );
    assert_eq!(assert_all_settled(&l, &said), ["undo"], "{said}");
    ok(&at_primary(&l, &["switch", "main"]));
    ok(&at_primary(&l, &["lock"]));
}

#[test]
fn an_undo_killed_after_its_first_repo_leaves_a_checkout_on_another_branch_and_the_record_migrates()
{
    let l = Landing::new();
    let proj = project(&l);
    let before = git(&proj, &["rev-parse", "main"]);
    run_ok(&l, &["land"]);
    let landed = id(&last(&l));
    let mut cmd = l.rwv(&["undo", &landed]);
    cmd.current_dir(primary(&l));
    let dir = primary(&l).parent().unwrap().join("hold-killed-undo");
    Paused::spawn(cmd, "undo-part-made", &dir)
        .unwrap_or_else(|e| panic!("{e}"))
        .kill();
    git(&proj, &["checkout", "-q", "-b", "elsewhere", &before]);
    let first = at_primary(&l, &["lock"]);
    let said = said(&first);
    assert!(
        !first.status.success() && said.contains("unmigrated"),
        "{said}"
    );
    assert_eq!(assert_all_settled(&l, &said), ["undo"], "{said}");
    ok(&at_primary(&l, &["doctor", "--migrate"]));
    ok(&at_primary(&l, &["lock"]));
}

#[test]
fn a_landing_killed_after_its_first_repo_and_a_commit_by_hand_in_the_second_is_aborted_around_it() {
    let l = Landing::new();
    let (proj, app) = (project(&l), l.app.clone());
    let at = |dir: &Path| git(dir, &["rev-parse", "main"]);
    let before = [at(&proj), at(&app)];
    l.held_at("store-published").kill();
    let after_kill = [at(&proj), at(&app)];
    let written = [after_kill[0] != before[0], after_kill[1] != before[1]];
    let (second, name) = match written {
        [true, false] => (&app, "github/acme/app"),
        [false, true] => (&proj, "projects/proj"),
        other => panic!("one repo was to be written: {other:?}"),
    };
    commit(second, "by-hand.txt", "by hand\n");
    let aborted = l.rwv(&["abort"]).output().unwrap();
    let said = said(&aborted);
    assert!(aborted.status.success(), "{said}");
    let first_back = match written {
        [true, false] => at(&proj) == before[0],
        _ => at(&app) == before[1],
    };
    assert!(
        first_back,
        "the repo the landing wrote is taken back: {said}"
    );
    let listed = git(second, &["ls-tree", "--name-only", "main"]);
    assert!(
        listed.lines().any(|n| n == "by-hand.txt"),
        "{listed}\n{said}"
    );
    assert!(
        said.contains("where something other than this landing moved it"),
        "{said} ({name})"
    );
    assert_all_settled(&l, &said);
}

/// The store writes the file with git's line ends, and the undo then puts back
/// the bytes that stood there.
#[test]
fn a_file_put_back_with_other_line_ends_is_no_edit_to_git() {
    let l = Landing::new();
    let proj = l.seat.join("projects/proj");
    git(&proj, &["config", "core.autocrlf", "true"]);
    run_ok(&l, &["lock", "--commit"]);
    let locked = std::fs::read(proj.join("rwv.lock")).unwrap();
    commit(&l.seat.join(APP), "more", "more\n");
    run_ok(&l, &["lock", "--commit"]);
    run_ok(&l, &["undo"]);
    assert_eq!(std::fs::read(proj.join("rwv.lock")).unwrap(), locked);
    assert_eq!(git(&proj, &["status", "--porcelain"]), "");
}
