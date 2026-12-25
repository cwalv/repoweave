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
    let w = common::build_verbatim_workspace("proj", &[(APP, "owned")], Some(history));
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

#[test]
fn a_landing_holds_for_an_ignored_file_in_its_source() {
    for history in ["linear", "merge"] {
        let w = weave(history);
        let (home, app) = (w.primary.join(APP), w.seat.join(APP));
        commit(&home, GENERATED);
        succeeded(rwv(&["lock", "--commit"], &w.primary));
        commit(&app, "own");
        std::fs::write(app.join(GENERATED), "mine\n").unwrap();
        let stands = || {
            let project = |root: &PathBuf| root.join("projects/proj");
            [
                home.clone(),
                project(&w.primary),
                app.clone(),
                project(&w.seat),
            ]
            .map(|dir| {
                let head = common::git_in(&dir, &["rev-parse", "HEAD"]);
                let on = common::git_in(&dir, &["symbolic-ref", "HEAD"]);
                (on, head, common::git_in(&dir, &["status", "--porcelain"]))
            })
        };
        let before = stands();
        let said = describe(&rwv(&["land"], &w.seat));
        let ways_on = ["rwv land --continue", "rwv abort"];
        for part in [&*format!("{GENERATED} (ignored)")].iter().chain(&ways_on) {
            assert!(said.contains(part), "{part}: {said}");
        }
        // The source's project repo may be composed by then; the abort takes it back.
        assert_eq!(stands()[..3], before[..3], "{said}");
        succeeded(rwv(&["abort"], &w.seat));
        assert_eq!(stands(), before);
        let file = std::fs::read_to_string(app.join(GENERATED));
        assert_eq!(file.unwrap(), "mine\n");
        holds_until_moved_away(&["land"], &["land", "--continue"], &w.seat, &w.seat);
    }
}

fn commit_shared(repo: &Path, text: &str) {
    std::fs::write(repo.join("shared"), text).unwrap();
    common::git_in(repo, &["add", "shared"]);
    common::git_in(repo, &["commit", "-q", "-m", text]);
}

#[test]
fn a_sync_to_stop_on_a_conflict_holds_first_and_its_abort_leaves_the_ignored_file() {
    for history in ["linear", "merge"] {
        let w = weave(history);
        let app = w.seat.join(APP);
        commit(&w.primary.join(APP), GENERATED);
        commit_shared(&w.primary.join(APP), "primary");
        succeeded(rwv(&["lock", "--commit"], &w.primary));
        commit_shared(&app, "seat");
        std::fs::write(app.join(GENERATED), "mine\n").unwrap();
        let said = describe(&rwv(&["sync"], &w.seat));
        assert!(said.contains(&format!("{GENERATED} (ignored)")), "{said}");
        assert!(!said.contains("conflict"), "{said}");
        assert_eq!(common::git_in(&app, &["status", "--porcelain"]), "");
        succeeded(rwv(&["abort"], &w.seat));
        let file = std::fs::read_to_string(app.join(GENERATED));
        assert_eq!(file.unwrap(), "mine\n");
    }
}

/// What an abort does with a file written at [`GENERATED`] while a sync is
/// stopped: the file as it leaves it, and whether a restore point it names
/// holds what was written.
fn aborted_over(history: &str, tracked_before: bool) -> (Option<String>, bool, String) {
    let w = weave(history);
    let (home, app) = (w.primary.join(APP), w.seat.join(APP));
    let file = app.join(GENERATED);
    commit(&home, GENERATED);
    if tracked_before {
        succeeded(rwv(&["lock", "--commit"], &w.primary));
        succeeded(rwv(&["sync"], &w.seat));
        common::git_in(&home, &["rm", "-q", GENERATED]);
        common::git_in(&home, &["commit", "-q", "-m", "gone"]);
    }
    commit_shared(&home, "primary");
    succeeded(rwv(&["lock", "--commit"], &w.primary));
    commit_shared(&app, "seat");
    let said = describe(&rwv(&["sync"], &w.seat));
    assert!(said.contains("conflict"), "{said}");
    assert_eq!(file.exists(), !tracked_before);
    std::fs::write(&file, "mine\n").unwrap();
    let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let written = std::fs::File::options().write(true).open(&file).unwrap();
    written.set_modified(hour_ago).unwrap();
    let aborted = rwv(&["abort"], &w.seat);
    let said = describe(&aborted);
    assert!(aborted.status.success(), "{said}");
    let slot = "proj--seat/aborted-working-copy";
    let tree = format!("refs/rwv/backup/{slot}");
    let kept = common::git_in(&app, &["ls-tree", "--name-only", &tree]);
    let holds = kept.lines().any(|path| path == GENERATED)
        && common::git_in(&app, &["show", &format!("{tree}:{GENERATED}")]) == "mine"
        && said.contains(slot);
    let status = common::git_in(&app, &["status", "--porcelain"]);
    (std::fs::read_to_string(&file).ok(), holds, status)
}

#[test]
fn an_abort_keeps_what_was_written_over_a_file_the_stopped_sync_took_in() {
    for history in ["linear", "merge"] {
        let done = aborted_over(history, false);
        assert_eq!(done, (None, true, String::new()), "{history}");
    }
}

#[test]
fn an_abort_keeps_an_ignored_file_where_it_puts_a_tracked_one_back() {
    for history in ["linear", "merge"] {
        let committed = Some("committed\n".to_owned());
        let done = aborted_over(history, true);
        assert_eq!(done, (committed, true, String::new()), "{history}");
    }
}
