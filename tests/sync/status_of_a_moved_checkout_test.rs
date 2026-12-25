//! `rwv status` in a checkout whose branch something outside it moved: it
//! names the move and writes nothing, and the next verb that writes there
//! brings the files along.

use crate::common;
use crate::common::unchanged::{assert_unchanged, everything};
use serde_json::Value;
use std::path::{Path, PathBuf};

const LIB: &str = "github/acme/lib";

struct Moved {
    weave: common::PushWorkspace,
    lib: PathBuf,
    from: String,
    to: String,
}

fn commit(at: &Path, file: &str, content: &str) -> String {
    std::fs::write(at.join(file), content).unwrap();
    common::git_in(at, &["add", file]);
    common::git_in(at, &["commit", "-q", "-m", content.trim()]);
    common::git_in(at, &["rev-parse", "HEAD"])
}

/// `lib` with `main` moved on by a commit, made in a checkout since removed,
/// that changes `notes.txt` and adds `added.txt`; its own files stay behind.
fn moved() -> Moved {
    let weave = common::build_verbatim_workspace("proj", &[(LIB, "owned")], Some("linear"));
    let lib = weave.workspace.join(LIB);
    commit(&lib, "notes.txt", "one\n");
    let from = commit(&lib, "mine.txt", "mine\n");
    let elsewhere = weave.workspace.parent().unwrap().join("elsewhere");
    let at = elsewhere.to_str().unwrap();
    common::git_in(&lib, &["worktree", "add", "-q", "--detach", at, "main"]);
    std::fs::write(elsewhere.join("added.txt"), "added\n").unwrap();
    common::git_in(&elsewhere, &["add", "added.txt"]);
    let to = commit(&elsewhere, "notes.txt", "two\n");
    common::git_in(&elsewhere, &["update-ref", "refs/heads/main", &to]);
    common::git_in(&lib, &["worktree", "remove", at]);
    Moved {
        weave,
        lib,
        from,
        to,
    }
}

fn row<'a>(text: &'a str, of: &str) -> &'a str {
    text.lines()
        .find(|line| line.starts_with(of))
        .unwrap_or_else(|| panic!("no row for {of}:\n{text}"))
}

fn stdout(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn status_names_a_move_made_elsewhere_and_the_next_writing_verb_brings_it() {
    let m = moved();
    let before = everything(&m.weave.workspace);

    let out = common::cli::succeed(&["status"], &m.weave.workspace);
    let said = common::cli::describe(&out);
    assert_unchanged(&before, &m.weave.workspace, &said);
    let moved = format!(
        "its branch moved without its files from {}, where they stand, to {}",
        &m.from[..12],
        &m.to[..12]
    );
    let text = stdout(&out);
    let line = row(&text, "moved ");
    assert!(line.contains(&moved), "{said}");
    assert!(line.contains("doctor --fix"), "{said}");
    assert!(!row(&text, LIB).contains("[edits"), "{said}");

    let out = common::cli::succeed(&["status", "--json"], &m.weave.workspace);
    let said = common::cli::describe(&out);
    assert_unchanged(&before, &m.weave.workspace, &said);
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    let holds = json["holds"].as_array().unwrap();
    assert_eq!(holds.len(), 1, "{said}");
    assert_eq!(holds[0]["state"], "moved", "{said}");
    let says = holds[0]["says"].as_str().unwrap();
    assert!(says.contains(&moved), "{said}");
    assert!(says.contains("doctor --fix`"), "{said}");

    let out = common::cli::succeed(&["lock"], &m.weave.workspace);
    let said = common::cli::describe(&out);
    assert!(said.contains("refreshed drift"), "{said}");
    let notes = std::fs::read_to_string(m.lib.join("notes.txt")).unwrap();
    assert_eq!(notes, "two\n", "{said}");
    assert!(m.lib.join("added.txt").exists(), "{said}");
}

#[test]
fn status_counts_the_operators_edits_apart_from_a_moves_files() {
    let m = moved();
    std::fs::write(m.lib.join("mine.txt"), "edited\n").unwrap();
    std::fs::write(m.lib.join("loose.txt"), "loose\n").unwrap();
    let before = everything(&m.weave.workspace);

    let out = common::cli::succeed(&["status"], &m.weave.workspace);

    let said = common::cli::describe(&out);
    assert_unchanged(&before, &m.weave.workspace, &said);
    let text = stdout(&out);
    assert!(
        row(&text, LIB).ends_with("[edits: 1 changed, 1 untracked]"),
        "{said}"
    );
    row(&text, "moved ");
}

/// Every file of the weave, the checkout's index as what it says of each path:
/// where a file is as young as the index, reading its status writes the same
/// entries again, as `git status` does.
#[cfg(not(feature = "jj-engine"))]
fn standing(m: &Moved) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut all = everything(&m.weave.workspace);
    let says = common::git_in(&m.lib, &["ls-files", "--stage", "-v"]);
    let index = all.insert(m.lib.join(".git/index"), says.into_bytes());
    assert!(index.is_some());
    all
}

/// `rwv lock`'s refresh of the moved checkout, killed at `point`, a step of
/// the git engine's: status says a write was cut short and leaves it, and the
/// lock run again finishes it.
#[cfg(not(feature = "jj-engine"))]
fn killed_at(point: &str) {
    let m = moved();
    let mut cmd = common::rwv_std();
    cmd.args(["lock"]).current_dir(&m.weave.workspace);
    let handshake = m.weave.workspace.parent().unwrap().join("pause");
    common::pause::Paused::spawn(cmd, point, &handshake)
        .unwrap_or_else(|e| panic!("rwv lock reaches {point}: {e}"))
        .kill();
    let before = standing(&m);

    let out = common::cli::succeed(&["status"], &m.weave.workspace);

    let said = common::cli::describe(&out);
    assert!(standing(&m) == before, "{said}");
    let text = stdout(&out);
    assert!(row(&text, "interrupted ").contains("cut short"), "{said}");
    assert!(!row(&text, LIB).contains("[edits"), "{said}");

    let out = common::cli::succeed(&["lock"], &m.weave.workspace);
    let said = common::cli::describe(&out);
    let notes = std::fs::read_to_string(m.lib.join("notes.txt")).unwrap();
    assert_eq!(notes, "two\n", "{said}");
    let text = stdout(&common::cli::succeed(&["status"], &m.weave.workspace));
    assert!(!text.contains("interrupted "), "{text}");
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn status_leaves_a_refresh_killed_before_its_files_to_the_next_writing_verb() {
    killed_at("bringup-marked");
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn status_leaves_a_refresh_killed_after_its_files_to_the_next_writing_verb() {
    killed_at("bringup-files");
}

/// The findings of `rwv doctor` without `--fix` name the same drift.
#[test]
fn doctor_without_fix_leaves_a_moved_checkout_as_it_stands() {
    let m = moved();
    let before = everything(&m.weave.workspace);

    for args in [&["doctor"][..], &["doctor", "--all"], &["doctor", "--json"]] {
        let out = common::cli::run(args, &m.weave.workspace);
        let said = common::cli::describe(&out);
        assert_unchanged(&before, &m.weave.workspace, &said);
        assert!(stdout(&out).contains("working-tree-drift"), "{said}");
    }
}
