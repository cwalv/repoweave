use super::engine::Session;
use super::moved_elsewhere_tests::{
    assert_stands_on_b, git, jj_command::jj_workspace, numbered, read, tip, two_checkouts,
    two_checkouts_of, write, Two,
};
use jj_lib::ref_name::WorkspaceName;
use std::path::{Path, PathBuf};

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let onto = to.join(entry.file_name());
        match entry.file_type().unwrap().is_dir() {
            true => copy_dir(&entry.path(), &onto),
            false => drop(std::fs::copy(entry.path(), onto).unwrap()),
        }
    }
}

fn place_jj_records_of_side(at: &Two) -> Option<PathBuf> {
    jj_workspace(&at.home)
        .repo_loader()
        .workspace_store()
        .get_workspace_path(WorkspaceName::new("side"))
        .unwrap()
}

/// Work on in `side`, seen by jj, then put the store back as it was before.
fn restored_under_newer_work(at: &Two) {
    let backup = at.home.with_file_name("backup");
    copy_dir(&at.home, &backup);
    write(&at.side, "k", &numbered("1", "committed since"));
    git(&at.side, &["commit", "-q", "-am", "three"]);
    write(&at.side, "f", &numbered("1", "edited since"));
    drop(Session::open(&at.side).unwrap());
    std::fs::remove_dir_all(&at.home).unwrap();
    std::fs::rename(&backup, &at.home).unwrap();
}

fn assert_opens_whole_after_the_restore(at: &Two) {
    let two = tip(at, "b");
    drop(Session::open(&at.side).unwrap());

    git(&at.home, &["fsck", "--no-dangling"]);
    git(&at.home, &["gc", "-q", "--prune=now"]);
    assert_eq!(read(&at.side, "k"), numbered("1", "committed since"));
    assert_eq!(read(&at.side, "f"), numbered("1", "edited since"));
    drop(Session::open(&at.home).unwrap());
    drop(Session::open(&at.side).unwrap());
    assert_stands_on_b(at, &two, " M f\n M k");
}

#[test]
fn a_checkout_newer_than_its_restored_store_opens_with_its_edits_and_no_object_missing() {
    let at = two_checkouts();
    restored_under_newer_work(&at);
    assert_opens_whole_after_the_restore(&at);
}

#[test]
fn a_store_restored_to_before_jj_knew_the_checkout_opens_it_the_same() {
    let at = two_checkouts_of(|home, _| drop(Session::open(home).unwrap()));
    restored_under_newer_work(&at);
    assert_opens_whole_after_the_restore(&at);
}

#[test]
fn a_checkout_of_a_renamed_primary_opens_once_git_finds_it() {
    for an_older_copy_stands_there in [false, true] {
        let mut at = two_checkouts();
        write(&at.side, "k", &numbered("1", "edited"));
        let old = at.home.clone();
        at.home = old.with_file_name("renamed");
        std::fs::rename(&old, &at.home).unwrap();
        if an_older_copy_stands_there {
            copy_dir(&at.home, &old);
        }
        git(&at.home, &["worktree", "repair", at.side.to_str().unwrap()]);

        drop(Session::open(&at.side).unwrap());

        assert_stands_on_b(&at, &tip(&at, "b"), " M k");
        assert_eq!(read(&at.side, "k"), numbered("1", "edited"));
        assert_eq!(place_jj_records_of_side(&at), Some(at.side.clone()));
    }
}

#[test]
fn a_checkout_git_moved_opens_and_jj_records_where_it_is() {
    for to in ["beside", "deep/er/beside"] {
        let mut at = two_checkouts();
        write(&at.side, "k", &numbered("1", "edited"));
        let moved = at.home.with_file_name(to);
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        let (from, onto) = (at.side.to_str().unwrap(), moved.to_str().unwrap());
        git(&at.home, &["worktree", "move", from, onto]);
        at.side = moved;

        drop(Session::open(&at.side).unwrap());

        assert_stands_on_b(&at, &tip(&at, "b"), " M k");
        assert_eq!(read(&at.side, "k"), numbered("1", "edited"));
        assert_eq!(place_jj_records_of_side(&at), Some(at.side.clone()));
    }
}

#[test]
fn a_checkout_that_fits_its_store_is_not_rewritten_however_the_link_is_spelled() {
    let at = two_checkouts();
    let link = at.side.join(".jj").join("repo");
    let store = at.home.join(".jj").join("repo");
    std::fs::write(&link, store.to_str().unwrap()).unwrap();
    let places = store.join("workspace_store").join("index");
    let written = |file: &Path| std::fs::metadata(file).unwrap().modified().unwrap();
    let before = (written(&link), written(&places));

    drop(Session::open(&at.side).unwrap());
    drop(Session::open(&at.home).unwrap());

    assert_eq!((written(&link), written(&places)), before);
    assert_eq!(
        std::fs::read_to_string(&link).unwrap(),
        store.to_str().unwrap()
    );
}
