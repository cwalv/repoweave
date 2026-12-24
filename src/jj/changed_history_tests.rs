use super::engine::{self, Session};
use super::integrate::merged_tree;
use super::moved_elsewhere_tests::git;
use super::present::index;
use super::JjVcs;
use crate::vcs::{CommitId, DerivedContentPolicy, Vcs as _};
use std::path::{Path, PathBuf};

fn commit(dir: &Path, message: &str, files: &[&str]) {
    for file in files {
        std::fs::write(dir.join(file), format!("{file}\n")).unwrap();
    }
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", message]);
}

/// `main` removes the file `k`, which `base` holds; `other` stands two commits
/// apart from `main`, on `base` or on nothing.
fn origin(root: &Path, other_on_base: bool) -> PathBuf {
    let dir = root.join("origin");
    std::fs::create_dir(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    commit(&dir, "base", &["a", "k"]);
    match other_on_base {
        true => git(&dir, &["switch", "-q", "-c", "other"]),
        false => {
            git(&dir, &["switch", "-q", "--orphan", "other"]);
            commit(&dir, "base again", &["a", "k"]);
            String::new()
        }
    };
    commit(&dir, "O1", &["o1"]);
    commit(&dir, "O2", &["o2"]);
    git(&dir, &["switch", "-q", "main"]);
    git(&dir, &["rm", "-q", "k"]);
    git(&dir, &["commit", "-q", "-m", "M removes k"]);
    dir
}

fn clone(root: &Path, origin: &Path, options: &[&str]) -> PathBuf {
    let url = format!("file://{}", origin.to_str().unwrap());
    let args = [
        &["clone", "-q", "--no-single-branch"],
        options,
        &[&url, "r"],
    ]
    .concat();
    git(root, &args);
    let dir = root.join("r");
    git(&dir, &["branch", "-q", "other", "origin/other"]);
    dir
}

/// The files of `other` merged into `main`, which conflict in none.
fn merged(dir: &Path) -> Vec<String> {
    let session = Session::open(dir).unwrap();
    let tip = |name: &str| CommitId::parse(&git(dir, &["rev-parse", name])).unwrap();
    let derived = DerivedContentPolicy::keep_target_side();
    let made = merged_tree(&session, &tip("main"), &tip("other"), &derived).unwrap();
    assert!(made.stop.is_none(), "{:?}", made.stop);
    let tree = engine::tree_id(&made.tree).expect("the merge has no conflict");
    index::entries_of_tree(&session.git, tree)
        .unwrap()
        .into_keys()
        .collect()
}

#[test]
fn a_merge_in_a_store_unshallowed_since_brings_no_deleted_file_back() {
    let tmp = crate::tempdir().unwrap();
    let dir = clone(tmp.path(), &origin(tmp.path(), true), &["--depth=1"]);
    drop(Session::open(&dir).unwrap());
    git(&dir, &["fetch", "-q", "--unshallow"]);
    assert_eq!(merged(&dir), ["a", "o1", "o2"]);
}

#[test]
fn a_merge_after_a_replace_ref_joined_two_histories_takes_the_base_it_gives() {
    let tmp = crate::tempdir().unwrap();
    let dir = clone(tmp.path(), &origin(tmp.path(), false), &[]);
    assert_eq!(merged(&dir), ["a", "k", "o1", "o2"]);
    git(&dir, &["replace", "--graft", "other~1", "main~1"]);
    assert_eq!(merged(&dir), ["a", "o1", "o2"]);
}

/// Each file of jj's index, and the note beside it, by its content.
fn indexed(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let store = dir.join(".jj/repo");
    let mut found = Vec::new();
    let mut left = vec![store.join("index"), store.join("rwv-history-indexed-with")];
    while let Some(at) = left.pop() {
        match std::fs::read_dir(&at) {
            Ok(entries) => left.extend(entries.map(|entry| entry.unwrap().path())),
            Err(_) => found.push((at.clone(), std::fs::read(&at).unwrap())),
        }
    }
    found.sort();
    found
}

#[test]
fn a_verb_that_only_reads_takes_history_as_it_is_now_and_leaves_jjs_index() {
    let tmp = crate::tempdir().unwrap();
    let dir = clone(tmp.path(), &origin(tmp.path(), false), &[]);
    drop(Session::open(&dir).unwrap());
    git(&dir, &["replace", "--graft", "other~1", "main~1"]);
    let before = indexed(&dir);

    crate::engine::set_access(crate::engine::Access::Reads);
    let id = |name: &str| CommitId::parse(&git(&dir, &["rev-parse", name])).unwrap();
    let (main, other) = (id("main"), id("other"));
    JjVcs.open(&dir).unwrap().view().unwrap();
    let store = JjVcs.open_store(&dir).unwrap();
    let bases = store.history().merge_bases(&main, &other).unwrap();

    assert_eq!(bases, [id("main~1")]);
    assert!(before == indexed(&dir), "a read wrote jj's index");

    crate::engine::set_access(crate::engine::Access::Writes);
    drop(Session::open(&dir).unwrap());
    assert!(before != indexed(&dir), "the next write renews it");
}

#[test]
fn a_store_made_shallow_since_and_collected_opens_and_merges() {
    let tmp = crate::tempdir().unwrap();
    let dir = clone(tmp.path(), &origin(tmp.path(), true), &[]);
    assert_eq!(merged(&dir), ["a", "o1", "o2"]);
    let base = git(&dir, &["rev-parse", "main~1"]);
    git(&dir, &["fetch", "-q", "--depth=1", "origin"]);
    git(
        &dir,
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
    let held = git(&dir, &["cat-file", "--batch-all-objects", "--batch-check"]);
    assert!(!held.contains(&base), "fixture: the base was collected");
    assert_eq!(merged(&dir), ["a", "k", "o1", "o2"]);
}

#[test]
fn an_index_whose_history_did_not_change_is_kept() {
    let tmp = crate::tempdir().unwrap();
    let dir = clone(tmp.path(), &origin(tmp.path(), true), &["--depth=1"]);
    drop(Session::open(&dir).unwrap());
    let links = dir.join(".jj/repo/index/op_links");
    let held = || -> Vec<_> {
        let entries = std::fs::read_dir(&links).unwrap();
        entries.map(|entry| entry.unwrap().file_name()).collect()
    };
    let before = held();
    assert!(
        before.len() > 1,
        "fixture: jj indexed more than one operation"
    );
    drop(Session::open(&dir).unwrap());
    assert_eq!(held(), before);
}
