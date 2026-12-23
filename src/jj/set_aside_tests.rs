use super::engine::Session;
use super::jj_vcs;
use super::moved_elsewhere_tests::jj_command::{
    commit_at, jj, jj_workspace, written_by_another_jj,
};
use super::moved_elsewhere_tests::{git, two_checkouts, Two};
use super::other_versions_tests::{unchanged, UNKNOWN_TARGET};
use crate::engine::{set_access, Access};
use jj_lib::object_id::ObjectId as _;
use jj_lib::op_store::View;
use jj_lib::repo::Repo as _;
use pollster::FutureExt as _;
use std::path::Path;

fn last_view(home: &Path) -> View {
    let repo = jj_workspace(home).load_at_head().block_on().unwrap();
    repo.view().store_view().clone()
}

fn is_of_a_lost_commit(view: &mut View) {
    let lost = jj_lib::backend::CommitId::from_bytes(&[9; 20]);
    view.head_ids.insert(lost);
}

/// What opening each checkout says, to read and to write alike. The reads
/// write nothing.
fn said(at: &Two) -> String {
    let root = at.home.parent().unwrap();
    let mut found = Vec::new();
    for dir in [&at.home, &at.side] {
        let before = unchanged::everything(root);
        set_access(Access::Reads);
        let read = jj_vcs().open(dir).unwrap_err().to_string();
        set_access(Access::Writes);
        unchanged::assert_unchanged(&before, root, &read);
        found.push(read);
    }
    for dir in [&at.home, &at.side] {
        match Session::open(dir) {
            Ok(_) => panic!("a session opened"),
            Err(e) => found.push(e.to_string()),
        }
    }
    let first = found[0].clone();
    assert!(found.iter().all(|other| *other == first), "{found:#?}");
    first
}

#[test]
fn what_only_jj_listed_when_the_copy_was_made_is_named_with_the_branch_that_keeps_it() {
    let at = two_checkouts();
    let before = last_view(&at.home);
    let (main, b) = (
        git(&at.home, &["rev-parse", "main"]),
        git(&at.home, &["rev-parse", "b"]),
    );
    let mut made = Vec::new();
    jj(&at.home, |repo| {
        let (main, b) = (commit_at(repo, &main), commit_at(repo, &b));
        let both = vec![main.id().clone(), b.id().clone()];
        for (parents, description) in [(both[..1].to_vec(), "a plan"), (both, "")] {
            let commit = repo
                .new_commit(parents, main.tree())
                .set_description(description)
                .write()
                .block_on()
                .unwrap();
            made.push(commit.id().hex());
        }
    });
    let mut since = before;
    is_of_a_lost_commit(&mut since);
    written_by_another_jj(&at.home, &since, &[], &[]);
    for link in std::fs::read_dir(at.home.join(".jj/repo/index/op_links")).unwrap() {
        std::fs::remove_file(link.unwrap().path()).unwrap();
    }

    let said = said(&at);

    assert!(said.contains(&"09".repeat(6)), "{said}");
    for (id, subject) in made.iter().zip(["a plan", "no description"]) {
        let id = &id[..12];
        let named = said.lines().find(|line| line.trim().starts_with(id));
        assert!(named.is_some_and(|line| line.contains(subject)), "{said}");
        let home = at.home.display();
        let keep = format!("\n    git -C {home} branch kept-{id} {id}\n");
        assert!(said.contains(&keep), "{said}");
    }
    assert_eq!(said.matches(" branch kept-").count(), 2, "{said}");
}

#[test]
fn a_store_whose_commits_all_stand_on_branches_names_none() {
    let at = two_checkouts();
    let mut since = last_view(&at.home);
    is_of_a_lost_commit(&mut since);
    written_by_another_jj(&at.home, &since, &[], &[]);
    let said = said(&at);
    assert!(
        said.contains("holds no commit that only jj lists"),
        "{said}"
    );
    assert!(!said.contains(" branch "), "{said}");
}

#[test]
fn a_list_behind_what_our_jj_does_not_know_is_said_to_be_unread() {
    let at = two_checkouts();
    let mut view = last_view(&at.home);
    written_by_another_jj(&at.home, &view, UNKNOWN_TARGET, &[]);
    is_of_a_lost_commit(&mut view);
    written_by_another_jj(&at.home, &view, &[], &[]);
    let said = said(&at);
    assert!(said.contains("could not be read"), "{said}");
    assert!(said.contains("for-each-ref"), "{said}");
    assert!(said.contains("\n  mv "), "{said}");
}
