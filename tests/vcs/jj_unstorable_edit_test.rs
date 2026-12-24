//! A member with an edited file that git itself cannot store.

use crate::common;
use crate::common::jj_command::rebase;
use std::path::{Path, PathBuf};

const APP: &str = "github/acme/app";
const WIDE: &[u8] = b"\xff\xfeo\0n\0e\0\n\0";
const UNMARKED: &[u8] = b"m\0i\0n\0e\0\n\0";

fn commit(repo: &Path, name: &str, bytes: &[u8]) {
    std::fs::write(repo.join(name), bytes).unwrap();
    common::git_in(repo, &["add", name]);
    common::git_in(repo, &["commit", "-q", "-m", name]);
}

fn seat() -> (common::PushWorkspace, PathBuf, PathBuf, PathBuf) {
    let weave = common::build_workspace("proj", &[(APP, "owned")]);
    let home = weave.workspace.join(APP);
    let attributes = b"*.wide working-tree-encoding=UTF-16\n";
    commit(&home, ".gitattributes", attributes);
    commit(&home, "f.wide", WIDE);
    commit(&home, "plain.txt", b"one\n");
    common::cli::succeed(&["lock", "--commit"], &weave.workspace);
    common::cli::succeed(
        &["workweave", "create", "--project", "proj", "seat"],
        &weave.workspace,
    );
    let root = weave.workspace.parent().unwrap();
    let seat = root.join(".workweaves/proj--seat");
    let app = seat.join(APP);
    (weave, seat, home, app)
}

fn head(repo: &Path) -> String {
    common::git_in(repo, &["symbolic-ref", "--short", "HEAD"])
}

fn revision(repo: &Path) -> String {
    common::git_in(repo, &["rev-parse", "HEAD"])
}

fn fails(verb: &[&str], at: &Path) -> String {
    let out = common::cli::run(verb, at);
    let told = common::cli::describe(&out);
    assert_eq!(out.status.code(), Some(1), "{told}");
    told
}

fn edited(app: &Path) -> bool {
    std::fs::read(app.join("f.wide")).unwrap() == UNMARKED
        && common::git_in(app, &["status", "--porcelain", "f.wide"]).ends_with("M f.wide")
}

/// Rebase the seat's commit with `jj`, then edit `f.wide` there.
fn moved_beside_the_edit(home: &Path, app: &Path) {
    commit(app, "two.txt", b"two\n");
    commit(home, "ahead.txt", b"ahead\n");
    std::fs::write(app.join("f.wide"), UNMARKED).unwrap();
    rebase(home, &revision(app), &revision(home));
}

#[test]
fn a_branch_made_where_the_checkout_stands_reads_none_of_its_files() {
    let (weave, seat, home, app) = seat();
    for (at, repo) in [(&weave.workspace, &home), (&seat, &app)] {
        let stood = revision(repo);
        let on = head(repo);
        std::fs::write(repo.join("f.wide"), UNMARKED).unwrap();
        let new = format!("next-{}", if repo == &home { "home" } else { "seat" });
        common::cli::succeed(&["branch", "create", &new], at);
        assert!(edited(repo), "{new}");
        assert_eq!(revision(repo), stood);
        common::cli::succeed(&["switch", &on], at);
        assert_eq!((head(repo), revision(repo)), (on, stood));
        assert!(edited(repo), "{new}");
    }
}

#[test]
fn a_branch_whose_member_goes_elsewhere_is_refused_before_it_is_made() {
    let (weave, _seat, home, _app) = seat();
    let ws = &weave.workspace;
    let project = ws.join("projects/proj");
    let earlier = revision(&project);
    commit(&home, "three.txt", b"three\n");
    common::cli::succeed(&["lock", "--commit"], ws);
    std::fs::write(home.join("f.wide"), UNMARKED).unwrap();
    let stood = [head(&project), head(&home), revision(&home)];
    let create = ["branch", "create", "next", "--at", &earlier];

    let told = fails(&create, ws);

    for part in ["Error: github/acme/app", "store f.wide as git does"] {
        assert!(told.contains(part), "{part}:\n{told}");
    }
    assert_eq!(common::git_in(&project, &["branch", "--list", "next"]), "");
    assert_eq!([head(&project), head(&home), revision(&home)], stood);
    assert!(edited(&home));

    std::fs::write(home.join("f.wide"), WIDE).unwrap();
    common::cli::succeed(&create, ws);
    assert_eq!(head(&home), "next");
    assert!(!home.join("three.txt").exists());
}

#[test]
fn a_verb_that_cannot_take_in_a_jj_move_names_the_file_and_each_way_on_works() {
    for mend in ["its bytes", "its attribute"] {
        let (_weave, seat, home, app) = seat();
        moved_beside_the_edit(&home, &app);
        let told = fails(&["lock", "--dirty"], &seat);
        for part in [
            "f.wide",
            "working-tree-encoding=UTF-16",
            "git cannot store it either",
            "correct the attribute",
            "run the command again",
        ] {
            assert!(told.contains(part), "{part}:\n{told}");
        }
        assert!(edited(&app));
        let kept = match mend {
            "its bytes" => WIDE,
            _ => {
                std::fs::write(app.join(".gitattributes"), "").unwrap();
                UNMARKED
            }
        };
        std::fs::write(app.join("f.wide"), kept).unwrap();
        common::cli::succeed(&["lock", "--dirty"], &seat);
        assert_eq!(std::fs::read(app.join("f.wide")).unwrap(), kept, "{mend}");
        assert!(app.join("ahead.txt").exists(), "{mend}");
    }
}

#[test]
fn doctor_says_a_member_that_did_not_open_is_there_and_why_it_did_not() {
    let (_weave, seat, home, app) = seat();
    moved_beside_the_edit(&home, &app);
    let told = fails(&["doctor", "--fix"], &seat);
    for untrue in ["not cloned on disk", "unknown revision"] {
        assert!(!told.contains(untrue), "{untrue}:\n{told}");
    }
    let named = told
        .lines()
        .any(|line| line.contains("[error: head-unreadable]") && line.contains("f.wide"));
    assert!(named, "{told}");
    assert!(edited(&app));
}
