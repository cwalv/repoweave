//! An ignored file where a verb is to put a commit's: the verb refuses, names
//! the file and that it is ignored, and goes through once it is moved away.

use crate::common;
use crate::common::cli::describe;
use std::path::{Path, PathBuf};
use std::process::Output;

const APP: &str = "github/acme/app";
const GENERATED: &str = "gen.lock";

struct Weave {
    _w: common::PushWorkspace,
    primary: PathBuf,
    seat: PathBuf,
}

fn rwv(args: &[&str], dir: &Path) -> Output {
    let run = common::rwv().args(args).current_dir(dir).output();
    run.unwrap()
}

fn succeeded(out: Output) {
    assert!(out.status.success(), "{}", describe(&out));
}

fn commit(repo: &Path, path: &str) {
    std::fs::write(repo.join(path), "committed\n").unwrap();
    common::git_in(repo, &["add", "-f", path]);
    common::git_in(repo, &["commit", "-q", "-m", path]);
}

/// A project of one member that ignores [`GENERATED`], and a workweave of it.
fn weave(history: &str) -> Weave {
    let w = common::build_workspace_with("proj", &[(APP, "owned")], Some(history));
    let primary = w.workspace.clone();
    common::set_up_lock_driver_committed(primary.join("projects/proj"));
    let app = primary.join(APP);
    std::fs::write(app.join(".git/info/exclude"), format!("{GENERATED}\n")).unwrap();
    let create = ["workweave", "create", "--project", "proj", "seat"];
    succeeded(rwv(&create, &primary));
    let seat = primary.parent().unwrap().join(".workweaves/proj--seat");
    Weave {
        _w: w,
        primary,
        seat,
    }
}

/// `args` run in `workspace` refuse over the ignored file in `holds`, and
/// `then` goes through once it is moved away.
fn holds_until_moved_away(args: &[&str], then: &[&str], workspace: &Path, holds: &Path) {
    let app = holds.join(APP);
    let file = app.join(GENERATED);
    std::fs::write(&file, "mine\n").unwrap();
    let before = common::git_in(&app, &["rev-parse", "HEAD"]);
    let refused = rwv(args, workspace);
    let said = describe(&refused);
    assert!(!refused.status.success(), "{said}");
    assert!(said.contains(&format!("{GENERATED} (ignored)")), "{said}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine\n", "{said}");
    assert_eq!(common::git_in(&app, &["rev-parse", "HEAD"]), before);
    assert_eq!(common::git_in(&app, &["status", "--porcelain"]), "");
    std::fs::rename(&file, holds.parent().unwrap().join("away")).unwrap();
    succeeded(rwv(then, workspace));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "committed\n");
}

fn a_sync_holds(history: &str) {
    let w = weave(history);
    commit(&w.primary.join(APP), GENERATED);
    succeeded(rwv(&["lock", "--commit"], &w.primary));
    commit(&w.seat.join(APP), "own");
    holds_until_moved_away(&["sync"], &["sync", "--continue"], &w.seat, &w.seat);
}

#[test]
fn a_sync_that_rebases_holds_for_an_ignored_file() {
    a_sync_holds("linear");
}

#[test]
fn a_sync_that_merges_holds_for_an_ignored_file() {
    a_sync_holds("merge");
}

#[test]
fn a_landing_holds_for_an_ignored_file_in_its_target() {
    let w = weave("linear");
    commit(&w.seat.join(APP), GENERATED);
    holds_until_moved_away(&["land"], &["land", "--continue"], &w.seat, &w.primary);
}

#[test]
fn a_switch_holds_for_an_ignored_file() {
    let w = weave("linear");
    succeeded(rwv(&["branch", "create", "feat"], &w.primary));
    commit(&w.primary.join(APP), GENERATED);
    succeeded(rwv(&["lock", "--commit"], &w.primary));
    succeeded(rwv(&["switch", "main"], &w.primary));
    let switch = ["switch", "feat"];
    holds_until_moved_away(&switch, &switch, &w.primary, &w.primary);
}
