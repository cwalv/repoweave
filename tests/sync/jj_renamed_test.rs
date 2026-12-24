//! A file one side renamed that the other renamed, deleted, or moved the
//! directory of: jj asks nobody, so `rwv` says where each stands.

use crate::common;
use std::path::{Path, PathBuf};

const APP: &str = "github/acme/app";

fn run(dir: &Path, args: &[&str]) -> std::process::Output {
    let out = common::rwv().args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    out
}

fn text(name: &str) -> String {
    (0..20).map(|n| format!("{name} {n}\n")).collect()
}

fn commit(dir: &Path, change: impl Fn(&dyn Fn(&[&str]))) {
    change(&|args| drop(common::git_in(dir, args)));
    common::git_in(dir, &["add", "-A"]);
    common::git_in(dir, &["commit", "-m", "change"]);
}

fn seat_of(w: &common::PushWorkspace) -> PathBuf {
    let create = ["workweave", "create", "--project", "proj", "seat"];
    run(&w.workspace, &create);
    w.workspace.parent().unwrap().join(".workweaves/proj--seat")
}

/// A weave of one member and a seat of it, whose sides did each of the three,
/// and wrote `clash` each its own way.
fn weave_with(clash: bool) -> (common::PushWorkspace, PathBuf) {
    let write_clash = |dir: &Path, text: &str| {
        if clash {
            std::fs::write(dir.join("clash"), text).unwrap();
        }
    };
    let w = common::build_workspace("proj", &[(APP, "owned")]);
    let app = common::under(&w.workspace, APP);
    commit(&app, |_| {
        std::fs::create_dir_all(app.join("d")).unwrap();
        for name in ["util.rs", "old.rs", "d/one.rs", "d/two.rs"] {
            std::fs::write(app.join(name), text(name)).unwrap();
        }
    });
    run(&w.workspace, &["lock", "--commit"]);
    let seat = seat_of(&w);
    let own = common::under(&seat, APP);
    commit(&own, |git| {
        git(&["mv", "util.rs", "a.rs"]);
        git(&["mv", "old.rs", "new.rs"]);
        std::fs::write(own.join("d/three.rs"), text("three")).unwrap();
        write_clash(&own, "seat\n");
    });
    commit(&app, |git| {
        git(&["mv", "util.rs", "b.rs"]);
        git(&["rm", "-q", "old.rs"]);
        git(&["mv", "d", "e"]);
        write_clash(&app, "main\n");
    });
    run(&w.workspace, &["lock", "--commit"]);
    (w, seat)
}

fn weave() -> (common::PushWorkspace, PathBuf) {
    weave_with(false)
}

const LINES: [&str; 3] = [
    "old.rs was deleted in main and renamed to new.rs here; new.rs is there",
    "util.rs was renamed to a.rs here and to b.rs in main; both are there",
    "d/three.rs was added here, and d was moved to e in main; d/three.rs is still in d",
];

fn assert_all_stand(seat: &Path) {
    let app = common::under(seat, APP);
    for name in ["a.rs", "b.rs", "new.rs", "d/three.rs", "e/one.rs"] {
        assert!(app.join(name).exists(), "{name}");
    }
}

#[test]
fn sync_says_where_each_renamed_file_stands() {
    let (_w, seat) = weave();
    let said = common::cli::describe(&run(&seat, &["sync"]));
    for line in LINES {
        assert!(
            said.contains(&format!("{APP}: {line}")),
            "{line}\nin {said}"
        );
    }
    assert_all_stand(&seat);
}

/// What `verb --json` lists for `repo`.
fn renamed_in(out: &std::process::Output, repo: &str) -> Vec<serde_json::Value> {
    let said: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let by_repo = said["renamed"].as_array().unwrap();
    let of = by_repo.iter().find(|of| of["path"] == repo);
    let of = of.unwrap_or_else(|| panic!("nothing of {repo} in {said}"));
    of["renamed"].as_array().unwrap().clone()
}

#[test]
fn sync_and_land_list_each_renamed_file_in_their_json() {
    for verb in [["sync", "--json"], ["land", "--json"]] {
        let (_w, seat) = weave();
        let renamed = renamed_in(&run(&seat, &verb), APP);
        let messages: Vec<_> = renamed.iter().map(|file| &file["message"]).collect();
        assert_eq!(messages, LINES, "{verb:?}");
        let kinds: Vec<_> = renamed.iter().map(|file| &file["kind"]).collect();
        assert_eq!(kinds, ["deleted", "two-ways", "left-behind"]);
        assert_eq!(renamed[0]["to"], "new.rs");
        assert_eq!(renamed[0]["deleted"], "incoming");
        assert_all_stand(&seat);
    }
}

#[test]
fn a_file_of_the_project_repo_is_told_as_a_members() {
    let w = common::build_workspace("proj", &[(APP, "owned")]);
    let project = w.workspace.join("projects/proj");
    commit(&project, |_| {
        std::fs::write(project.join("page.md"), text("page")).unwrap();
    });
    let seat = seat_of(&w);
    let own = seat.join("projects/proj");
    commit(&own, |git| git(&["mv", "page.md", "a.md"]));
    commit(&project, |git| git(&["mv", "page.md", "b.md"]));
    let line = "page.md was renamed to a.md here and to b.md in main; both are there";
    let sync = renamed_in(&run(&seat, &["sync", "--json"]), "(project)");
    assert_eq!(sync[0]["message"], line);
    assert!(own.join("a.md").exists() && own.join("b.md").exists());
}

fn stopped(dir: &Path, args: &[&str]) {
    let out = common::rwv().args(args).current_dir(dir).output().unwrap();
    let said = common::cli::describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(!said.contains("is there"), "told before it is done: {said}");
}

fn assert_told(out: &std::process::Output, line: &str) {
    let said = common::cli::describe(out);
    assert!(said.contains(line), "{line}\nin {said}");
}

#[test]
fn a_sync_that_stopped_tells_them_once_it_is_continued() {
    let (_w, seat) = weave_with(true);
    stopped(&seat, &["sync"]);
    let app = common::under(&seat, APP);
    std::fs::write(app.join("clash"), "both\n").unwrap();
    common::git_in(&app, &["add", "clash"]);
    let out = run(&seat, &["sync", "--continue"]);
    for line in LINES {
        assert_told(&out, line);
    }
    assert_all_stand(&seat);
}

#[cfg(feature = "test-pause")]
#[test]
fn a_landing_killed_at_its_retire_tells_them_when_it_is_continued() {
    let (w, seat) = weave();
    let mut land = common::rwv_std();
    land.args(["land", "--retire"]).current_dir(&seat);
    let pause = w.workspace.with_extension("pause");
    let held = common::pause::Paused::spawn(land, "retire", &pause).unwrap();
    held.kill();
    let out = run(&seat, &["land", "--continue", "--json"]);
    assert_eq!(renamed_in(&out, APP).len(), 3);
}

/// The retire lets go of the op's records before it finds the file.
#[test]
fn a_landing_whose_retire_is_refused_has_told_them() {
    let (_w, seat) = weave();
    std::fs::write(seat.join("notes"), "mine\n").unwrap();
    let land = ["land", "--retire", "--json"];
    let out = common::rwv()
        .args(land)
        .current_dir(&seat)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!(renamed_in(&out, APP).len(), 3);
}

#[test]
fn a_file_a_later_commit_renamed_again_is_not_told() {
    let w = common::build_workspace("proj", &[(APP, "owned")]);
    let app = common::under(&w.workspace, APP);
    commit(&app, |_| std::fs::write(app.join("f"), text("f")).unwrap());
    run(&w.workspace, &["lock", "--commit"]);
    let seat = seat_of(&w);
    let own = common::under(&seat, APP);
    commit(&own, |git| git(&["mv", "f", "a"]));
    commit(&own, |git| git(&["mv", "a", "c"]));
    commit(&app, |git| git(&["mv", "f", "b"]));
    run(&w.workspace, &["lock", "--commit"]);
    let out = run(&seat, &["sync", "--json"]);
    let said: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(said["renamed"], serde_json::json!([]));
    assert!(own.join("b").exists() && own.join("c").exists());
}

/// A file of `dir` renamed to `a` there, and to `b` in the remote at `bare`.
fn renamed_in_the_remote_too(dir: &Path, bare: &Path) {
    commit(dir, |_| std::fs::write(dir.join("f"), text("f")).unwrap());
    common::git_in(dir, &["push", "-q", "origin", "main"]);
    let other = bare.with_extension("other");
    let (from, to) = (bare.to_str().unwrap(), other.to_str().unwrap());
    common::git_in(dir, &["clone", "-q", from, to]);
    common::git_in(&other, &["config", "user.email", "test@test.com"]);
    common::git_in(&other, &["config", "user.name", "Test"]);
    commit(&other, |git| git(&["mv", "f", "b"]));
    common::git_in(&other, &["push", "-q", "origin", "main"]);
    commit(dir, |git| git(&["mv", "f", "a"]));
}

const WITH_UPSTREAM: &str = "f was renamed to a here and to b in the upstream; both are there";

#[test]
fn a_pull_that_merges_the_upstream_tells_them() {
    let w = common::build_workspace("proj", &[(APP, "owned")]);
    let project = w.workspace.join("projects/proj");
    renamed_in_the_remote_too(&project, &w.project_bare);
    let out = run(&w.workspace, &["pull", "--merge-upstream", "--json"]);
    assert_eq!(renamed_in(&out, "(project)")[0]["message"], WITH_UPSTREAM);
}

#[test]
fn an_update_that_merges_the_upstream_tells_them_checked_out_or_not() {
    for checked_out in [true, false] {
        let w = common::build_workspace("proj", &[(APP, "owned")]);
        let app = common::under(&w.workspace, APP);
        renamed_in_the_remote_too(&app, &w.manifest_bares[0].1);
        if !checked_out {
            common::git_in(&app, &["switch", "-q", "--detach"]);
        }
        let update = ["update", "--remote", "--merge-upstream", "--json"];
        let out = run(&w.workspace, &update);
        assert_eq!(renamed_in(&out, APP)[0]["message"], WITH_UPSTREAM);
        assert_told(
            &out,
            &format!("rwv update --remote: {APP}: {WITH_UPSTREAM}"),
        );
    }
}

#[test]
fn a_cherry_pick_tells_them_of_the_commit_copied() {
    let w = common::build_workspace("proj", &[(APP, "owned")]);
    let app = common::under(&w.workspace, APP);
    commit(&app, |_| std::fs::write(app.join("f"), text("f")).unwrap());
    run(&w.workspace, &["lock", "--commit"]);
    let seat = seat_of(&w);
    let own = common::under(&seat, APP);
    commit(&own, |git| git(&["mv", "f", "a"]));
    run(&seat, &["lock", "--commit"]);
    commit(&app, |git| git(&["mv", "f", "b"]));
    let copied = common::git_in(&app, &["rev-parse", "HEAD"]);
    run(&w.workspace, &["lock", "--commit"]);
    let out = run(&seat, &["cherry-pick", "main", "--json"]);
    let message = renamed_in(&out, APP)[0]["message"].clone();
    let message = message.as_str().unwrap();
    let start = "f was renamed to a here and to b in ";
    let at = message
        .strip_prefix(start)
        .unwrap_or_else(|| panic!("{message}"));
    let at = at.strip_suffix("; both are there").unwrap();
    assert!(copied.starts_with(at), "{message}");
}
