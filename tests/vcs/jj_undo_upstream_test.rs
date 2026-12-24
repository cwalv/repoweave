//! A landing whose target's upstream was ahead takes the upstream's commits
//! into the target too. What `rwv undo` does with those, and what it says of a
//! landing that others have or have built on.

use super::jj_log_test::{primary, project, run, run_ok};
use super::jj_undo_test::{
    all, assert_same, at_primary, commit, id, in_seat, last, pushed, refused, said, there_and_back,
};
use super::jj_write_race_test::{git, ok, seat_of, Landing, APP};
use crate::common;
use std::path::Path;

const LIB: &str = "github/acme/lib";

fn main_of(dir: &Path) -> String {
    git(dir, &["rev-parse", "main"])
}

fn has(dir: &Path, path: &str) -> bool {
    let files = git(dir, &["ls-tree", "-r", "--name-only", "main"]);
    files.lines().any(|line| line == path)
}

fn logged(dir: &Path, commit: &str) -> bool {
    git(dir, &["log", "--format=%H", "main"]).contains(commit)
}

/// A commit of somebody else's on `main` of the member's remote, fetched.
fn theirs(l: &Landing, path: &str) -> String {
    let bare = l.w.manifest_bares[0].1.clone();
    let clone = primary(l)
        .parent()
        .unwrap()
        .join("clone-of-github_acme_app");
    let made = match clone.exists() {
        true => {
            let made = commit(&clone, path, "theirs\n");
            git(&clone, &["push", "-q", "origin", "HEAD:main"]);
            made
        }
        false => pushed(l, &bare, path, |_| "theirs\n".into()),
    };
    ok(&at_primary(l, &["fetch"]));
    made
}

/// How the landing comes to hold the upstream's commits.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Taken {
    Rebased,
    Merged,
    SyncedFirst,
    BothWays,
}

const EVERY_WAY: [Taken; 4] = [
    Taken::Rebased,
    Taken::Merged,
    Taken::SyncedFirst,
    Taken::BothWays,
];

/// A seat whose landing will take in what `theirs` gives.
fn upstream_ahead(taken: Taken) -> (Landing, Vec<String>) {
    let l = Landing::new();
    if taken == Taken::Merged {
        let text = std::fs::read_to_string(project(&l).join("rwv.toml")).unwrap();
        let merges = text.replace("history = \"linear\"", "history = \"merge\"");
        assert_ne!(text, merges);
        commit(&project(&l), "rwv.toml", &merges);
    }
    ok(&at_primary(&l, &["push"]));
    let mut made = vec![theirs(&l, "theirs.txt")];
    if matches!(taken, Taken::SyncedFirst | Taken::BothWays) {
        run_ok(&l, &["sync"]);
    }
    if taken == Taken::BothWays {
        made.push(theirs(&l, "theirs-too.txt"));
    }
    (l, made)
}

#[test]
fn a_landing_that_took_the_upstream_in_is_undone_and_done_again() {
    for taken in EVERY_WAY {
        let (l, made) = upstream_ahead(taken);
        let was = main_of(&l.app);
        there_and_back(&l, &["land"]);
        assert!(
            made.iter().all(|commit| logged(&l.app, commit)),
            "{taken:?}"
        );

        let out = run(&l, &["undo"]);
        ok(&out);
        assert_eq!(main_of(&l.app), was, "{taken:?}");
        let text = said(&out);
        let count = match made.len() {
            1 => "1 commit".to_owned(),
            n => format!("{n} commits"),
        };
        let behind = format!("main of {APP} is behind origin/main again, as before: {count} had");
        assert!(text.contains(&behind), "{taken:?}: {text}");
        assert_eq!(text.matches("is behind").count(), 1, "{taken:?}: {text}");
    }
}

#[test]
fn an_undo_of_a_landing_without_the_upstream_says_nothing_of_it() {
    let l = Landing::new();
    ok(&at_primary(&l, &["push"]));
    run_ok(&l, &["land"]);
    let out = run(&l, &["undo"]);
    ok(&out);
    assert!(!said(&out).contains("is behind"), "{}", said(&out));
}

/// `app` has a commit to land and `lib` has none, and `lib` alone is behind its
/// upstream or `app` alone is.
#[test]
fn with_two_members_the_one_whose_upstream_was_ahead_is_named() {
    for ahead in [0, 1] {
        let w = common::build_workspace("proj", &[(APP, "owned"), (LIB, "owned")]);
        let ws = w.workspace.clone();
        let rwv = |dir: &Path, args: &[&str]| {
            let mut cmd = common::rwv_std();
            cmd.args(args).current_dir(dir).output().unwrap()
        };
        ok(&rwv(&ws, &["push"]));
        let seat = seat_of(&w, "seat");
        for repo in [APP, LIB] {
            commit(&seat.join(repo), "landed.txt", "landed\n");
        }
        let (repo, bare) = &w.manifest_bares[ahead];
        let clone = ws.parent().unwrap().join("somebody");
        let (from, to) = (bare.to_str().unwrap(), clone.to_str().unwrap());
        git(&ws, &["clone", "-q", from, to]);
        let theirs = commit(&clone, "theirs.txt", "theirs\n");
        git(&clone, &["push", "-q", "origin", "HEAD:main"]);
        ok(&rwv(&ws, &["fetch"]));
        let stood = || [APP, LIB, "projects/proj"].map(|repo| main_of(&ws.join(repo)));
        let was = stood();

        ok(&rwv(&seat, &["land"]));
        assert!(logged(&ws.join(repo), &theirs), "{repo}");
        let out = rwv(&seat, &["undo"]);
        ok(&out);
        assert_eq!(stood(), was, "{repo}");
        let text = said(&out);
        assert!(
            text.contains(&format!("main of {repo} is behind")),
            "{text}"
        );
        assert_eq!(text.matches("is behind").count(), 1, "{text}");
    }
}

#[test]
fn a_target_apart_from_its_upstream_is_not_landed_into() {
    for merged in [false, true] {
        let l = Landing::new();
        ok(&at_primary(&l, &["push"]));
        theirs(&l, "theirs.txt");
        commit(&l.app, "ours.txt", "main's own\n");
        if merged {
            let seat = l.seat.join(APP);
            for from in ["main", "origin/main"] {
                git(&seat, &["merge", "-q", "--no-edit", from]);
            }
        }
        let before = all(&l);
        let text = refused(&run(&l, &["land"]), "push-branch diverged");
        assert!(
            text.contains(&format!("{APP}: push-branch diverged")),
            "{text}"
        );
        assert_same(&all(&l), &before, "after the refusal");
    }

    let l = Landing::new();
    ok(&at_primary(&l, &["push"]));
    let bare = l.w.project_bare.clone();
    pushed(&l, &bare, "theirs.txt", |_| "theirs\n".into());
    ok(&at_primary(&l, &["fetch"]));
    commit(&project(&l), "ours.txt", "main's own\n");
    let before = all(&l);
    let text = refused(&run(&l, &["land"]), "push-branch diverged");
    assert!(
        text.contains("projects/proj: push-branch diverged"),
        "{text}"
    );
    assert_same(&all(&l), &before, "after the refusal");
}

#[test]
fn a_commit_on_top_of_a_landing_is_named_and_none_of_it() {
    let (l, theirs) = upstream_ahead(Taken::Rebased);
    run_ok(&l, &["land"]);
    let landed = main_of(&l.app);
    let later = commit(&l.app, "later.txt", "later\n");
    let before = all(&l);
    let text = refused(&run(&l, &["undo"]), "undo-blocked");
    assert_same(&all(&l), &before, "after the refusal");
    let built_on = format!("{APP}: main has 1 commit made since on top of it: ");
    let line = text.lines().find(|line| line.contains(&built_on));
    let line = line.unwrap_or_else(|| panic!("{text}"));
    assert!(
        line.contains(&format!("{} later.txt", &later[..12])),
        "{line}"
    );
    let its = format!("  {APP}: {} the landing", &landed[..12]);
    assert!(text.contains(&its), "{text}");
    assert!(!text.contains(&theirs[0][..12]), "{text}");
}

/// The lines of the refusal that give the landing's commits, by repo.
fn listed(text: &str) -> Vec<(String, String)> {
    let lines = text.lines();
    let mut lines = lines.skip_while(|line| !line.starts_with("The landing's commits"));
    lines.next().unwrap_or_else(|| panic!("{text}"));
    let of = |line: &str| {
        let (repo, commit) = line.trim().split_once(": ").unwrap();
        let (commit, _) = commit.split_once(' ').unwrap();
        (repo.to_owned(), commit.to_owned())
    };
    let lines = lines.take_while(|line| line.starts_with("  "));
    lines.map(of).collect()
}

/// Do what the refusal of an undo says, and land it.
fn taken_out_as_said(l: &Landing, text: &str) {
    let create = text.lines().find(|l| l.contains(" workweave create "));
    let create = create.unwrap_or_else(|| panic!("{text}")).trim();
    let out = common::run_advised(create, primary(l));
    assert!(out.status.success(), "{create}: {}", said(&out));
    let seats = primary(l).parent().unwrap().join(".workweaves");
    let name = create.split(' ').find(|word| word.starts_with("undo-"));
    let seat = seats.join(format!("proj--{}", name.unwrap()));
    for (repo, commit) in listed(text) {
        let dir = seat.join(&repo);
        let mut revert = common::git();
        revert
            .args(["revert", "--no-edit", &commit])
            .current_dir(&dir);
        if revert.output().unwrap().status.success() {
            continue;
        }
        let left = git(&dir, &["diff", "--name-only", "--diff-filter=U"]);
        assert_eq!(left, "rwv.lock", "{repo} {commit}");
        git(&dir, &["checkout", "-q", "--ours", "rwv.lock"]);
        git(&dir, &["add", "rwv.lock"]);
        let rest = ["-c", "core.editor=true", "revert"];
        let nothing_left = git(&dir, &["status", "--porcelain", "-uno"]).is_empty();
        let end = if nothing_left { "--skip" } else { "--continue" };
        git(&dir, &[&rest[..], &[end]].concat());
    }
    ok(&in_seat(l, &seat, &["land"]));
}

/// The landing changes a file of the project repo beside the lock, and the
/// target's upstream was ahead of it. It is refused as published, or for a
/// commit on top; a later commit in the project repo moves a pin.
#[test]
fn a_landing_taken_out_as_the_refusal_says_leaves_what_others_made() {
    let cases = [
        (Taken::Rebased, true, true),
        (Taken::Rebased, false, true),
        (Taken::Rebased, true, false),
        (Taken::Merged, true, true),
        (Taken::Merged, true, false),
    ];
    for case @ (taken, published, later) in cases {
        let (l, theirs) = upstream_ahead(taken);
        commit(&l.seat.join("projects/proj"), "notes.txt", "landed\n");
        run_ok(&l, &["land"]);
        let landed = id(&last(&l));
        assert!(has(&l.app, "new.txt") && has(&project(&l), "notes.txt"));
        if published {
            ok(&at_primary(&l, &["push"]));
        }
        if later {
            commit(&l.app, "later.txt", "later\n");
            ok(&at_primary(&l, &["lock", "--commit"]));
        }

        let text = refused(&at_primary(&l, &["undo", &landed]), "undo-blocked");
        assert!(!text.contains("rwv revert"), "{case:?}: {text}");
        assert!(!text.contains(&theirs[0][..12]), "{case:?}: {text}");
        let mut repos: Vec<_> = listed(&text).into_iter().map(|(repo, _)| repo).collect();
        repos.dedup();
        assert_eq!(repos, [APP, "projects/proj"], "{case:?}: {text}");

        taken_out_as_said(&l, &text);
        let out = !has(&l.app, "new.txt") && !has(&project(&l), "notes.txt");
        assert!(out, "{case:?}: the landing is out");
        assert!(
            has(&l.app, "theirs.txt") && logged(&l.app, &theirs[0]),
            "{case:?}"
        );
        assert_eq!(has(&l.app, "later.txt"), later, "{case:?}");
        let lock = std::fs::read_to_string(project(&l).join("rwv.lock")).unwrap();
        assert!(lock.contains(&main_of(&l.app)), "{case:?}: {lock}");
        ok(&at_primary(&l, &["push"]));
        let origin = git(&l.app, &["rev-parse", "origin/main"]);
        assert_eq!(origin, main_of(&l.app), "{case:?}");
    }
}

/// A member with nothing to land that its landing brought up to its upstream.
#[test]
fn a_member_that_only_took_the_upstream_in_has_no_commit_of_the_landing() {
    let l = Landing::new();
    ok(&at_primary(&l, &["push"]));
    git(&l.seat.join(APP), &["reset", "-q", "--hard", "main"]);
    let theirs = theirs(&l, "theirs.txt");
    run_ok(&l, &["sync"]);
    commit(&l.seat.join("projects/proj"), "notes.txt", "landed\n");
    run_ok(&l, &["land"]);
    assert!(logged(&l.app, &theirs));
    ok(&at_primary(&l, &["push"]));
    let text = refused(&run(&l, &["undo"]), "undo-blocked");
    let repos = listed(&text);
    assert!(
        repos.iter().all(|(repo, _)| repo == "projects/proj"),
        "{text}"
    );
    assert!(!repos.is_empty() && !text.contains(&theirs[..12]), "{text}");
}

/// A branch checked out nowhere that lands into the landing's own is carried
/// along when that one is rebased: another branch the landing moved. One with
/// work of its own is carried only where it holds all of the landing's.
#[test]
fn a_dependent_a_landing_carried_is_not_its_target() {
    for own_work in [false, true] {
        let l = Landing::new();
        ok(&at_primary(&l, &["push"]));
        run_ok(&l, &["lock", "--commit"]);
        let on = git(&l.seat.join(APP), &["branch", "--show-current"]);
        run_ok(&l, &["branch", "create", "a-dependent", "--target", &on]);
        if own_work {
            commit(&l.seat.join(APP), "dependent.txt", "its own\n");
            run_ok(&l, &["lock", "--commit"]);
        }
        run_ok(&l, &["switch", &on]);
        let mut lands = vec!["the landing"];
        if !own_work {
            commit(&l.seat.join(APP), "more.txt", "landed too\n");
            lands.insert(0, "more.txt");
        }
        let theirs = theirs(&l, "theirs.txt");
        let out = run(&l, &["land"]);
        ok(&out);
        assert!(
            said(&out).contains("carried 'a-dependent' along"),
            "{}",
            said(&out)
        );
        ok(&at_primary(&l, &["push"]));

        let text = refused(&run(&l, &["undo"]), "undo-blocked");
        assert!(text.contains("--target main"), "{text}");
        assert!(!text.contains(&theirs[..12]), "{text}");
        let its = listed(&text);
        let its = its.iter().filter(|(repo, _)| repo == APP);
        let subject =
            |(_, commit): &(String, String)| git(&l.app, &["log", "-1", "--format=%s", commit]);
        assert_eq!(its.map(subject).collect::<Vec<_>>(), lands, "{text}");
        taken_out_as_said(&l, &text);
        assert!(!has(&l.app, "new.txt") && !has(&l.app, "more.txt"));
        assert!(has(&l.app, "theirs.txt"));
    }
}
