use super::engine::Session;
use super::moved_elsewhere_tests::{
    assert_stands_on_b, git,
    jj_command::{commit_at, jj, jj_workspace},
    numbered, read, tip, two_checkouts, two_checkouts_of, write, Two,
};
use jj_lib::object_id::ObjectId as _;
use jj_lib::ref_name::WorkspaceName;
use jj_lib::repo::Repo as _;
use pollster::FutureExt as _;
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

/// `jj abandon` of the snapshotted edits from the home checkout, and what it
/// left behind collected: jj's record of the files then names a tree no longer
/// there, though its operation is.
#[test]
fn a_checkout_whose_recorded_tree_was_collected_is_not_snapshotted_onto_it() {
    let at = two_checkouts();
    write(&at.side, "k", &numbered("1", "edited"));
    drop(Session::open(&at.side).unwrap());
    let side = WorkspaceName::new("side");
    let mut edits = String::new();
    jj(&at.home, |repo| {
        edits = repo.view().get_wc_commit_id(side).unwrap().hex();
        let two = commit_at(repo, &tip(&at, "b"));
        repo.record_abandoned_commit(&commit_at(repo, &edits));
        repo.check_out(side.to_owned(), &two).block_on().unwrap();
    });
    let tree = git(&at.home, &["rev-parse", &format!("{edits}^{{tree}}")]);
    let kept = format!("refs/jj/keep/{edits}");
    git(&at.home, &["update-ref", "-d", &kept]);
    git(&at.home, &["gc", "-q", "--prune=now"]);
    let objects = git(
        &at.home,
        &["cat-file", "--batch-all-objects", "--batch-check"],
    );
    assert!(!objects.contains(&tree), "fixture: the tree was collected");

    drop(Session::open(&at.side).unwrap());

    git(&at.home, &["fsck", "--no-dangling"]);
    assert_stands_on_b(&at, &tip(&at, "b"), " M k");
    assert_eq!(read(&at.side, "k"), numbered("1", "edited"));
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
    let spelled = crate::spelled::native(&store);
    std::fs::write(&link, &spelled).unwrap();
    let places = store.join("workspace_store").join("index");
    let written = |file: &Path| std::fs::metadata(file).unwrap().modified().unwrap();
    let before = (written(&link), written(&places));

    drop(Session::open(&at.side).unwrap());
    drop(Session::open(&at.home).unwrap());

    assert_eq!((written(&link), written(&places)), before);
    assert_eq!(std::fs::read_to_string(&link).unwrap(), spelled);
}

/// The store put back from a backup without its `.jj`, whose operations then
/// name commits git no longer holds.
#[test]
fn a_store_restored_under_a_newer_jj_opens_once_jjs_is_moved_where_it_says() {
    let at = two_checkouts();
    let backup = at.home.with_file_name("backup");
    copy_dir(&at.home.join(".git"), &backup);
    write(&at.side, "k", &numbered("1", "committed since"));
    git(&at.side, &["commit", "-q", "-am", "three"]);
    drop(Session::open(&at.side).unwrap());
    std::fs::remove_dir_all(at.home.join(".git")).unwrap();
    std::fs::rename(&backup, at.home.join(".git")).unwrap();
    let (jjs, aside) = (at.home.join(".jj"), at.home.join(".jj-set-aside-1"));

    for dir in [&at.side, &at.home] {
        let said = match Session::open(dir) {
            Ok(_) => panic!("{} opened", dir.display()),
            Err(e) => format!("{e:#}"),
        };
        let moved = format!("mv {} {}\n", jjs.display(), aside.display());
        assert!(crate::spelled::says(&said, &moved), "{said}");
    }

    std::fs::rename(&jjs, &aside).unwrap();
    drop(Session::open(&at.home).unwrap());
    drop(Session::open(&at.side).unwrap());
    git(&at.home, &["fsck", "--no-dangling"]);
    assert_stands_on_b(&at, &tip(&at, "b"), " M k");
    assert_eq!(read(&at.side, "k"), numbered("1", "committed since"));
}
