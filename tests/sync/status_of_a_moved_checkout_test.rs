//! `rwv status` in a checkout whose branch something outside it moved: it
//! names the move and writes nothing, and the next verb that writes there
//! brings the files along.

use crate::common;
use serde_json::Value;
use std::collections::BTreeMap;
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
    let weave = common::build_workspace("proj", &[(LIB, "owned")]);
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

/// Every file under `dir`, the store's among them, by its content.
fn everything(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(at) = dirs.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => dirs.push(path),
                false => {
                    let content = std::fs::read(&path).unwrap();
                    found.insert(path, content);
                }
            }
        }
    }
    found
}

fn assert_unchanged(before: &BTreeMap<PathBuf, Vec<u8>>, dir: &Path, said: &str) {
    let after = everything(dir);
    let changed: Vec<&PathBuf> = before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .collect();
    assert!(changed.is_empty(), "written: {changed:?}\n{said}");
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
        "its branch moved from {} to {} outside this checkout",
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
    assert!(holds[0]["says"].as_str().unwrap().contains(&moved));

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

/// `rwv lock`'s refresh of the moved checkout, killed at `point`: status says
/// a write was cut short and leaves it, and the lock run again finishes it.
fn killed_at(point: &str) {
    let m = moved();
    let mut cmd = common::rwv_std();
    cmd.args(["lock"]).current_dir(&m.weave.workspace);
    let handshake = m.weave.workspace.parent().unwrap().join("pause");
    common::pause::Paused::spawn(cmd, point, &handshake)
        .unwrap_or_else(|e| panic!("rwv lock reaches {point}: {e}"))
        .kill();
    let before = everything(&m.weave.workspace);

    let out = common::cli::succeed(&["status"], &m.weave.workspace);

    let said = common::cli::describe(&out);
    assert_unchanged(&before, &m.weave.workspace, &said);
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

#[test]
fn status_leaves_a_refresh_killed_before_its_files_to_the_next_writing_verb() {
    killed_at("bringup-marked");
}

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
