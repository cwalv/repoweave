//! A sync that carries a branch's own commits past a base its target no longer
//! holds names and keeps the commits below that base the target has lost.

use crate::common::{self, cli, git_in, under};
use std::path::{Path, PathBuf};

const APP: &str = "github/acme/app";
const PROJ: &str = "projects/proj";

fn commit(repo: &Path, subject: &str, file: &str, text: &str) {
    std::fs::write(repo.join(file), text).unwrap();
    git_in(repo, &["add", file]);
    git_in(repo, &["commit", "-q", "-m", subject]);
}

fn lock(root: &Path) {
    cli::succeed(&["lock", "--commit"], root);
}

/// `lock` for a member whose history was rewritten under its pin.
fn pin(root: &Path) {
    let tip = git_in(root.join(APP), &["rev-parse", "HEAD"]);
    cli::succeed(&["member", "pin", APP, &tip, "--commit"], root);
}

fn said(root: &Path, args: &[&str]) -> String {
    cli::describe(&cli::succeed(args, root))
}

fn log(repo: PathBuf) -> Vec<String> {
    let log = git_in(repo, &["log", "--format=%s"]);
    log.lines().map(str::to_owned).collect()
}

fn plain_points(repo: PathBuf) -> usize {
    let refs = git_in(
        repo,
        &["for-each-ref", "--format=%(refname)", "refs/rwv/backup"],
    );
    refs.lines().filter(|r| !r.contains("/rebased-")).count()
}

/// A primary and a workweave of it, each repo of the primary at its first commits.
struct Weave {
    _w: common::PushWorkspace,
    primary: PathBuf,
    seat: PathBuf,
}

impl Weave {
    fn new() -> Self {
        let w = common::build_workspace("proj", &[(APP, "owned")]);
        let primary = w.workspace.clone();
        commit(
            &primary.join(APP),
            "declare",
            ".gitattributes",
            "gen merge=rwv-ours\n",
        );
        lock(&primary);
        let seat = Self::seat_of(&primary, &primary, "seat");
        Self {
            _w: w,
            primary,
            seat,
        }
    }

    fn seat_of(primary: &Path, parent: &Path, name: &str) -> PathBuf {
        cli::succeed(&["workweave", "create", "--project", "proj", name], parent);
        under(
            primary.parent().unwrap(),
            &format!(".workweaves/proj--{name}"),
        )
    }

    /// `K1` and `K2` in the member and `note` in the project land; `deed` then
    /// changes the primary, main goes on, and the workweave goes on with `K3`.
    fn landed_then(deed: impl Fn(&Path, [&str; 2])) -> Self {
        let at = Self::new();
        let tip = |repo| git_in(at.primary.join(repo), &["rev-parse", "HEAD"]);
        let (app, proj) = (tip(APP), tip(PROJ));
        for name in ["K1", "K2"] {
            commit(&at.seat.join(APP), name, name, name);
        }
        commit(&at.seat.join(PROJ), "note", "note", "note\n");
        lock(&at.seat);
        said(&at.seat, &["land"]);
        deed(&at.primary, [&app, &proj]);
        commit(&at.primary.join(APP), "M", "M", "M");
        pin(&at.primary);
        commit(&at.seat.join(APP), "K3", "K3", "K3");
        lock(&at.seat);
        at
    }
}

#[test]
fn a_landing_taken_back_on_main_is_named_and_kept_by_the_sync_that_leaves_it_out() {
    let at = Weave::landed_then(|primary, [app, proj]| {
        git_in(primary.join(APP), &["reset", "-q", "--hard", app]);
        git_in(primary.join(PROJ), &["reset", "-q", "--hard", proj]);
    });
    let out = said(&at.seat, &["sync"]);
    assert_eq!(log(at.seat.join(APP))[..2], ["K3", "M"], "{out}");
    let named: Vec<&str> = out
        .lines()
        .filter(|l| l.contains("the rebase left out"))
        .collect();
    let [app, proj] = named[..] else {
        panic!("not one line for each repo:\n{out}");
    };
    let of = |line: &str, names: &[&str]| names.iter().all(|n| line.contains(&format!("{n:?}")));
    assert!(of(app, &["K1", "K2"]) && !app.contains("\"K3\""), "{out}");
    assert!(of(proj, &["note"]) && !proj.contains("lock:"), "{out}");

    said(&at.seat, &["land", "--retire"]);
    for (repo, line) in [(APP, app), (PROJ, proj)] {
        assert_eq!(plain_points(at.primary.join(repo)), 1, "{repo}: {out}");
        let (_, command) = line.split_once("brings it back: git ").unwrap();
        let command = command.replace("proj--seat", "none");
        let ids: Vec<&str> = command
            .split_whitespace()
            .filter(|word| word.len() == 40)
            .collect();
        git_in(
            at.primary.join(repo),
            &[&["cherry-pick"], &ids[..]].concat(),
        );
    }
    assert_eq!(log(at.primary.join(APP))[..4], ["K2", "K1", "K3", "M"]);
    assert!(at.primary.join(PROJ).join("note").exists());
}

#[test]
fn a_commit_the_target_holds_anew_is_not_named() {
    let at = Weave::landed_then(|primary, _| {
        std::fs::write(primary.join(APP).join("K2"), "amended").unwrap();
        git_in(
            primary.join(APP),
            &["commit", "-q", "-a", "--amend", "--no-edit"],
        );
    });
    let out = said(&at.seat, &["sync"]);
    assert_eq!(
        log(at.seat.join(APP))[..4],
        ["K3", "M", "K2", "K1"],
        "{out}"
    );
    assert!(!out.contains("left out"), "{out}");
    assert_eq!(plain_points(at.primary.join(APP)), 0, "{out}");
}

#[test]
fn commits_made_one_on_main_are_named_as_perhaps_there() {
    let at = Weave::landed_then(|primary, [app, _]| {
        git_in(primary.join(APP), &["reset", "-q", "--soft", app]);
        git_in(primary.join(APP), &["commit", "-q", "-m", "both"]);
    });
    let out = said(&at.seat, &["sync"]);
    let named = out
        .lines()
        .find(|l| l.contains("left out"))
        .unwrap_or_default();
    assert!(named.contains("though one made of several may"), "{out}");
}

/// One of two that a script made alike in one second answers for itself alone.
#[test]
fn a_commit_the_target_holds_answers_for_no_other_of_its_name_and_second() {
    let at = Weave::new();
    let (app, main) = (at.seat.join(APP), at.primary.join(APP));
    let base = git_in(&main, &["rev-parse", "HEAD"]);
    let date = "2026-01-02T03:04:05Z";
    for file in ["W1", "W2"] {
        std::fs::write(app.join(file), file).unwrap();
        git_in(&app, &["add", file]);
        git_in(&app, &["commit", "-q", "-m", "wip", "--date", date]);
    }
    lock(&at.seat);
    let ids = git_in(&app, &["rev-parse", "HEAD~1", "HEAD"]);
    let (lost, held) = ids.split_once('\n').unwrap();
    said(&at.seat, &["land"]);
    git_in(&main, &["reset", "-q", "--hard", &base]);
    git_in(&main, &["cherry-pick", held]);
    pin(&at.primary);
    commit(&app, "K3", "K3", "K3");
    lock(&at.seat);
    let out = said(&at.seat, &["sync"]);
    let lines: Vec<&str> = out.lines().filter(|l| l.contains("left out")).collect();
    let [line] = lines[..] else {
        panic!("not one line:\n{out}");
    };
    assert!(line.contains(lost) && !line.contains(held), "{out}");
}

/// Its parent drops, as it is rebased by its own sync or landing, a commit of
/// derived content and what its locks changed.
#[test]
fn a_seat_in_a_seat_says_nothing_of_what_its_parent_dropped_in_an_ordinary_rebase() {
    for verb in ["sync", "land"] {
        let at = Weave::new();
        let (parent, app) = (&at.seat, at.seat.join(APP));
        commit(&app, "P1", "P1", "P1");
        lock(parent);
        commit(&app, "generated", "gen", "ours");
        lock(parent);
        commit(&app, "P2", "P2", "P2");
        lock(parent);
        let child = Weave::seat_of(&at.primary, parent, "child");
        commit(&child.join(APP), "C1", "C1", "C1");
        lock(&child);
        commit(&at.primary.join(APP), "main generated", "gen", "main");
        lock(&at.primary);

        said(parent, &[verb]);
        let out = said(&child, &["sync"]);
        assert_eq!(
            log(child.join(APP))[..4],
            ["C1", "P2", "P1", "main generated"],
            "{verb}: {out}"
        );
        assert!(out.contains("carrying its 1 own"), "{verb}: {out}");
        assert!(!out.contains("left out"), "{verb}: {out}");
        for repo in [APP, PROJ] {
            assert_eq!(plain_points(at.primary.join(repo)), 0, "{verb}: {out}");
        }
    }
}
