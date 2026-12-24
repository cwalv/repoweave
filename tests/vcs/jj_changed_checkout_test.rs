//! A `jj squash` run in one checkout, into the commit jj has of another's
//! files: the next verb that writes brings it into the files there, or names
//! the version it leaves out, and the edit is still there when it is done.

use super::jj_moved_checkout_test::{seat, Moved, APP};
use crate::common;
use crate::common::cli::{describe, run, succeed};
use crate::common::jj_command::{jj, jj_with_edits, jj_workspace};
use crate::common::unchanged::{assert_unchanged, everything};
use jj_lib::backend::{CopyId, FileId, TreeValue};
use jj_lib::merge::Merge;
use jj_lib::merged_tree_builder::MergedTreeBuilder;
use jj_lib::object_id::ObjectId as _;
use jj_lib::repo::Repo as _;
use jj_lib::repo_path::RepoPathBuf;
use pollster::FutureExt as _;
use std::path::Path;

/// `jj squash` of `text` in `file`, run in the checkout `home`, into the commit
/// of the files of the checkout `seat`.
fn squash_from_home(home: &Path, seat: &Path, file: &str, text: &str) {
    let blob = home.join(".jj").join("squashed");
    std::fs::write(&blob, text).unwrap();
    let blob = common::git_in(home, &["hash-object", "-w", blob.to_str().unwrap()]);
    let name = jj_workspace(seat).workspace_name().to_owned();
    jj(home, |repo| {
        let files = repo.view().get_wc_commit_id(&name);
        let files = repo.store().get_commit(files.unwrap()).unwrap();
        let mut tree = MergedTreeBuilder::new(files.tree());
        let path = RepoPathBuf::from_internal_string(file).unwrap();
        let file = TreeValue::File {
            id: FileId::try_from_hex(&blob).unwrap(),
            executable: false,
            copy_id: CopyId::placeholder(),
        };
        tree.set_or_remove_merge(path, Merge::normal(file)).unwrap();
        let tree = tree.write_tree().block_on().unwrap();
        let files = repo.rewrite_commit(&files).block_on().set_tree(tree);
        files.write().block_on().unwrap();
    });
}

#[test]
fn a_sync_and_a_land_bring_the_edit_in_and_keep_it() {
    for verb in ["sync", "land"] {
        let m = seat();
        jj_with_edits(&m.app, |_| {});
        let home = m.weave.workspace.join(APP);
        squash_from_home(&home, &m.app, "two.txt", "from home\n");
        let out = run(&[verb], &m.seat);
        let said = format!("{verb}: {}", describe(&out));
        assert!(out.status.success(), "{said}");
        assert!(
            said.contains("two.txt changed from another checkout"),
            "{said}"
        );
        assert!(m.app.join("ahead.txt").exists(), "{said}");
        let two = std::fs::read_to_string(m.app.join("two.txt")).unwrap();
        assert_eq!(two, "from home\n", "{said}");
        let status = common::git_in(&m.app, &["status", "--porcelain"]);
        assert_eq!(status, "M two.txt", "{said}");
    }
}

#[test]
fn a_land_keeps_an_edit_from_elsewhere_in_the_checkout_it_lands_into() {
    for (file, is_in_the_way) in [("ahead.txt", false), ("two.txt", true)] {
        let m = seat();
        succeed(&["sync"], &m.seat);
        let home = m.weave.workspace.join(APP);
        jj_with_edits(&home, |_| {});
        squash_from_home(&m.app, &home, file, "from the seat\n");
        let out = run(&["land"], &m.seat);
        let said = format!("{file}: {}", describe(&out));
        assert_eq!(out.status.success(), !is_in_the_way, "{said}");
        let refuses = format!("edits stand on paths it would write: {file}");
        assert_eq!(said.contains(&refuses), is_in_the_way, "{said}");
        let held = std::fs::read_to_string(home.join(file)).unwrap();
        assert_eq!(held, "from the seat\n", "{said}");
    }
}

const PROJECT: &str = "projects/proj";

/// `rwv lock --commit` in a seat whose project repo has `here` in `notes.txt`,
/// and "from home" there from the primary's checkout: what it said, and what
/// the file holds then.
fn a_commit_beside(m: &Moved, here: &str) -> (String, String) {
    let (home, project) = (m.weave.workspace.join(PROJECT), m.seat.join(PROJECT));
    let notes = project.join("notes.txt");
    std::fs::write(&notes, "seen\n").unwrap();
    jj_with_edits(&project, |_| {});
    std::fs::write(&notes, here).unwrap();
    squash_from_home(&home, &project, "notes.txt", "from home\n");
    let said = describe(&succeed(&["lock", "--commit"], &m.seat));
    let committed = ["show", "--name-only", "--format=", "HEAD"];
    let committed = common::git_in(&project, &committed);
    assert_eq!(committed, "rwv.lock", "{said}");
    (said, std::fs::read_to_string(&notes).unwrap())
}

#[test]
fn a_commit_rwv_makes_brings_the_edit_in_and_leaves_it_uncommitted() {
    let (said, notes) = a_commit_beside(&seat(), "seen\n");
    assert!(
        said.contains("notes.txt changed from another checkout"),
        "{said}"
    );
    assert_eq!(notes, "from home\n");
}

#[test]
fn a_version_left_out_is_named_with_the_command_that_shows_it() {
    let m = seat();
    let (said, notes) = a_commit_beside(&m, "edited since\n");
    assert!(
        said.contains("what another checkout made of notes.txt does not go with"),
        "{said}"
    );
    assert_eq!(notes, "edited since\n");
    let command = said.split('`').find(|word| word.starts_with("git show"));
    let command = command.unwrap_or_else(|| panic!("{said}"));
    let words: Vec<&str> = command.split(' ').collect();
    let shown = common::git_in(m.seat.join(PROJECT), &words[1..]);
    assert!(shown.contains("+from home"), "{command:?}: {shown}");
}

#[test]
fn a_verb_that_only_reads_writes_nothing_there() {
    let m = seat();
    jj_with_edits(&m.app, |_| {});
    let home = m.weave.workspace.join(APP);
    squash_from_home(&home, &m.app, "two.txt", "from home\n");
    let root = m.weave.workspace.parent().unwrap();
    let before = everything(root);
    for verb in [&["status"][..], &["doctor"], &["log"]] {
        let said = format!("{verb:?}: {}", describe(&run(verb, &m.seat)));
        assert_unchanged(&before, root, &said);
        assert!(!said.contains("another checkout"), "{said}");
    }
}

#[test]
fn two_versions_of_the_files_hold_nothing_up_and_are_named_once() {
    let m = seat();
    let (said, _) = a_commit_beside(&m, "edited since\n");
    let project = m.seat.join(PROJECT);
    let command = said.split('`').find(|word| word.starts_with("git show"));
    let theirs = command.unwrap().split(' ').nth(2).unwrap();
    let theirs = common::git_in(&project, &["rev-parse", theirs]);
    let runs = |verbs: &[&[&str]]| {
        for verb in verbs {
            let said = describe(&succeed(verb, &m.seat));
            assert!(!said.contains("another checkout"), "{verb:?}: {said}");
            let home = jj_workspace(&m.weave.workspace.join(PROJECT));
            let repo = home.load_at_head().block_on().unwrap();
            let heads: Vec<_> = repo.view().heads().iter().map(|id| id.hex()).collect();
            assert!(heads.contains(&theirs), "{verb:?}: {heads:?}");
        }
    };
    let commit = |dir: &Path| {
        common::git_in(dir, &["add", "-A"]);
        common::git_in(dir, &["commit", "-q", "--allow-empty", "-m", "more"]);
    };

    commit(&m.app);
    runs(&[&["status"], &["lock", "--commit"], &["sync"]]);
    let notes = std::fs::read_to_string(project.join("notes.txt")).unwrap();
    assert_eq!(notes, "edited since\n");
    commit(&project);
    runs(&[&["status"], &["sync"], &["land"], &["status"]]);
}
