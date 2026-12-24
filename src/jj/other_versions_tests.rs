use super::engine::Session;
use super::moved_elsewhere_tests::jj_command::{
    jj_workspace, write_as_a_jj_before_0_45, written_by_another_jj,
};
use super::moved_elsewhere_tests::{git, tip, two_checkouts, write, Two};
use super::present::head::RefMove;
use super::write_tests::meanwhile;
use super::{jj_vcs, other_versions};
use crate::engine::{set_access, Access};
use crate::vcs::CommitId;
use jj_lib::object_id::ObjectId as _;
use jj_lib::op_store::View;
use jj_lib::ref_name::WorkspaceName;
use jj_lib::repo::{ReadonlyRepo, Repo as _};
use pollster::FutureExt as _;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[path = "../../tests/common/unchanged.rs"]
pub(super) mod unchanged;

fn as_jj_reads(at: &Two) -> Arc<ReadonlyRepo> {
    jj_workspace(&at.home).load_at_head().block_on().unwrap()
}

pub(super) fn last_view(at: &Two) -> View {
    as_jj_reads(at).view().store_view().clone()
}

fn everything(at: &Two) -> BTreeMap<PathBuf, Vec<u8>> {
    unchanged::everything(at.home.parent().unwrap())
}

/// What a write in `dir` says as it refuses, by either way to open it, once a
/// verb that only reads has read it and named the same field. None of them
/// writes anything.
fn refused(at: &Two, dir: &Path) -> String {
    let before = everything(at);
    let session = match Session::open(dir) {
        Ok(_) => panic!("a session opened"),
        Err(e) => format!("{e:#}"),
    };
    let writes = format!("{:#}", jj_vcs().open(dir).unwrap_err());
    assert_eq!(writes, session);

    set_access(Access::Reads);
    let checkout = jj_vcs().open(dir).unwrap();
    let view = checkout.view().unwrap();
    assert!(checkout.at_rest().unwrap().is_none());
    set_access(Access::Writes);
    let stands = view.on.commit().map(|c| c.as_str().to_owned());
    assert_eq!(stands, Some(git(dir, &["rev-parse", "HEAD"])));
    let named = view.store_waits.expect("the store is named");
    let (_, unknown) = session.split_once("a newer jj wrote to it: ").unwrap();
    let (unknown, _) = unknown.split_once(". ").unwrap();
    assert!(named.contains(unknown), "{named}\n{session}");
    assert!(named.contains("refuses, until rwv has"), "{named}");
    for said in [&named, &session] {
        assert!(
            !said.contains("remove") && !said.contains("delete"),
            "{said}"
        );
    }

    unchanged::assert_unchanged(&before, at.home.parent().unwrap(), &session);
    session
}

const FIELD_14: &[u8] = &[14 << 3 | 2, 1, b'x'];

#[test]
fn a_view_with_a_field_of_a_newer_jj_is_refused_and_nothing_is_written() {
    let at = two_checkouts();
    let by = written_by_another_jj(&at.home, &last_view(&at), FIELD_14, &[]).hex();
    write(&at.side, "k", "edited\n");
    let unused = git(&at.home, &["commit-tree", "-m", "x", "main^{tree}"]);
    let replaced = format!("refs/replace/{unused}");
    git(&at.home, &["update-ref", &replaced, "main"]);

    for dir in [&at.home, &at.side] {
        let said = refused(&at, dir);
        assert!(said.contains(&at.home.display().to_string()), "{said}");
        assert!(said.contains(&by[..12]), "{said}");
        assert!(said.contains("view field 14"), "{said}");
        assert!(said.contains("jj 0.48.0"), "{said}");
    }
}

#[test]
fn a_field_of_a_newer_jj_inside_a_message_of_the_view_is_refused() {
    let at = two_checkouts();
    let bookmark = [5 << 3 | 2, 6, 1 << 3 | 2, 1, b'z', 4 << 3 | 2, 1, b'x'];
    written_by_another_jj(&at.home, &last_view(&at), &bookmark, &[]);
    let said = refused(&at, &at.side);
    assert!(said.contains("view field 5.4"), "{said}");
}

#[test]
fn a_checkout_on_no_branch_reads_beside_a_ref_target_jj_lib_cannot_decode() {
    let at = two_checkouts();
    git(&at.side, &["checkout", "-q", "--detach"]);
    drop(Session::open(&at.side).unwrap());
    written_by_another_jj(&at.home, &last_view(&at), UNKNOWN_TARGET, &[]);
    let said = refused(&at, &at.side);
    assert!(said.contains("view field 5.2.4"), "{said}");
}

#[test]
fn what_a_store_a_newer_jj_wrote_to_lists_is_not_told_before_its_removal() {
    let at = two_checkouts();
    written_by_another_jj(&at.home, &last_view(&at), UNKNOWN_TARGET, &[]);
    let before = everything(&at);
    let store = jj_vcs().open_store(&at.home).unwrap();

    let told = crate::vcs::held_by_no_remote(&store, &store.view().unwrap());

    let said = told.unwrap_err().to_string();
    assert!(said.contains("view field 5.2.4"), "{said}");
    unchanged::assert_unchanged(&before, at.home.parent().unwrap(), &said);
}

/// The bookmark `z` on a target of a kind that jj-lib panics on.
pub(super) const UNKNOWN_TARGET: &[u8] = &[
    5 << 3 | 2,
    8,
    1 << 3 | 2,
    1,
    b'z',
    2 << 3 | 2,
    3,
    4 << 3 | 2,
    1,
    b'x',
];

/// A newer jj wrote the unknown target, then took it off again and dropped
/// the ref of a commit it goes on listing.
#[test]
fn a_commit_stays_listed_where_who_let_it_go_lies_behind_what_our_jj_does_not_know() {
    let at = two_checkouts();
    let made = git(
        &at.home,
        &["commit-tree", "-p", "main", "-m", "on topic", "main^{tree}"],
    );
    git(&at.home, &["branch", "topic", &made]);
    drop(Session::open(&at.home).unwrap());
    let mut view = last_view(&at);
    written_by_another_jj(&at.home, &view, UNKNOWN_TARGET, &[]);
    view.git_refs
        .retain(|name, _| name.as_str() != "refs/heads/topic");
    view.local_bookmarks
        .retain(|name, _| name.as_str() != "topic");
    written_by_another_jj(&at.home, &view, &[], &[]);
    git(&at.home, &["branch", "-q", "-D", "topic"]);

    let store = jj_vcs().open_store(&at.home).unwrap();
    let held = crate::vcs::held_by_no_remote(&store, &store.view().unwrap()).unwrap();

    let held: Vec<String> = held.iter().map(ToString::to_string).collect();
    let listed = |line: &String| line.starts_with(&format!("commit {}", &made[..12]));
    assert!(held.iter().any(listed), "{held:?}");
}

#[test]
fn an_operation_with_a_field_of_a_newer_jj_is_refused() {
    let at = two_checkouts();
    written_by_another_jj(&at.home, &last_view(&at), &[], &[6 << 3, 1]);
    let said = refused(&at, &at.side);
    assert!(said.contains("operation field 6"), "{said}");
}

#[test]
fn a_newer_jjs_operation_beside_ours_is_refused_and_the_two_are_not_joined() {
    let at = two_checkouts();
    let before = as_jj_reads(&at);
    let by = written_by_another_jj(&at.home, &last_view(&at), FIELD_14, &[]);
    let mut tx = before.start_transaction();
    let heads = before.op_heads_store();
    tx.repo_mut().set_local_bookmark_target(
        "other".as_ref(),
        before.view().git_head(WorkspaceName::DEFAULT).clone(),
    );
    let ours = tx.commit("beside it").block_on().unwrap();

    refused(&at, &at.side);

    let mut left = heads.get_op_heads().block_on().unwrap();
    let mut both = vec![by, ours.op_id().clone()];
    left.sort();
    both.sort();
    assert_eq!(left, both);
}

#[test]
fn a_newer_jj_that_wrote_since_the_opening_began_is_refused_as_its_operation_is_loaded() {
    for beside_ours in [false, true] {
        let at = two_checkouts();
        let ws = jj_workspace(&at.home);
        let before = as_jj_reads(&at);
        other_versions::refuse_a_newer(&at.home).unwrap();
        written_by_another_jj(&at.home, &last_view(&at), FIELD_14, &[]);
        if beside_ours {
            let mut tx = before.start_transaction();
            let head = before.view().git_head(WorkspaceName::DEFAULT).clone();
            tx.repo_mut()
                .set_local_bookmark_target("other".as_ref(), head);
            tx.commit("beside it").block_on().unwrap();
        }
        let written = everything(&at);

        let refused = other_versions::load_at_head(ws.repo_loader(), None, &at.home);

        let said = refused.unwrap_err().to_string();
        assert!(said.contains("view field 14"), "{said}");
        unchanged::assert_unchanged(&written, at.home.parent().unwrap(), &said);
    }
}

#[test]
fn a_newer_jj_that_wrote_while_a_write_was_under_way_is_refused_and_the_write_put_back() {
    let at = two_checkouts();
    drop(Session::open(&at.side).unwrap());
    let main = tip(&at, "main");
    let stands = || {
        let refs = git(&at.side, &["for-each-ref", "refs/heads"]);
        (
            refs,
            git(&at.side, &["log", "-g", "--all", "--format=%gD %gs"]),
        )
    };
    let before = stands();
    let mut session = Session::open(&at.side).unwrap();
    let (home, view) = (at.home.clone(), last_view(&at));
    meanwhile("store-refs", move || {
        written_by_another_jj(&home, &view, FIELD_14, &[]);
        Ok(())
    });

    let made = RefMove {
        name: "refs/heads/made".to_owned(),
        from: None,
        to: Some(CommitId::parse(&main).unwrap()),
    };
    let refused = session.move_refs("made", &[made], &[]);

    let said = format!("{:#}", refused.unwrap_err());
    assert!(said.contains("view field 14"), "{said}");
    assert_eq!(stands(), before);
}

fn head_of<'a>(repo: &'a ReadonlyRepo, name: &str) -> Option<&'a jj_lib::backend::CommitId> {
    repo.view().git_head(WorkspaceName::new(name)).as_normal()
}

#[test]
fn the_heads_a_jj_before_0_45_dropped_are_put_back_whichever_checkout_opens() {
    let at = two_checkouts();
    write(&at.side, "k", "edited\n");
    drop(Session::open(&at.side).unwrap());
    let before = as_jj_reads(&at);
    write_as_a_jj_before_0_45(&at.home);
    assert!(head_of(&as_jj_reads(&at), "side").is_none());

    drop(Session::open(&at.home).unwrap());

    let after = as_jj_reads(&at);
    assert_eq!(head_of(&after, "side").unwrap().hex(), tip(&at, "HEAD"));
    let side = WorkspaceName::new("side");
    assert_eq!(
        after.view().get_wc_commit_id(side),
        before.view().get_wc_commit_id(side)
    );
    let operation = after.op_id().clone();
    drop(Session::open(&at.home).unwrap());
    assert_eq!(*as_jj_reads(&at).op_id(), operation, "it wrote again");
}

#[test]
fn a_dropped_head_is_put_back_where_a_newer_jj_wrote_after_the_old_one() {
    let at = two_checkouts();
    write_as_a_jj_before_0_45(&at.home);
    let repo = as_jj_reads(&at);
    let mut tx = repo.start_transaction();
    tx.repo_mut().set_local_bookmark_target(
        "new".as_ref(),
        repo.view().git_head(WorkspaceName::DEFAULT).clone(),
    );
    tx.commit("by a jj of ours").block_on().unwrap();

    drop(Session::open(&at.home).unwrap());

    let head = head_of(&as_jj_reads(&at), "side").map(|id| id.hex());
    assert_eq!(head, Some(tip(&at, "HEAD")));
}

#[test]
fn a_checkout_git_moved_since_an_old_jj_wrote_is_left_for_its_own_opening() {
    let at = two_checkouts();
    write_as_a_jj_before_0_45(&at.home);
    git(&at.side, &["commit", "-q", "--allow-empty", "-m", "three"]);

    drop(Session::open(&at.home).unwrap());
    assert!(head_of(&as_jj_reads(&at), "side").is_none());

    drop(Session::open(&at.side).unwrap());
    let repo = as_jj_reads(&at);
    let stands = repo.view().get_wc_commit_id(WorkspaceName::new("side"));
    let stands = repo.store().get_commit(stands.unwrap()).unwrap();
    assert_eq!(stands.parent_ids()[0].hex(), tip(&at, "HEAD"));
    assert_eq!(head_of(&repo, "side").unwrap().hex(), tip(&at, "HEAD"));
}

#[test]
fn a_verb_that_only_reads_names_the_checkouts_whose_heads_are_dropped_and_writes_nothing() {
    let at = two_checkouts();
    let store_waits = |dir: &Path| {
        set_access(Access::Reads);
        let checkout = jj_vcs().open(dir).unwrap();
        let said = checkout.view().unwrap().store_waits;
        assert_eq!(checkout.at_rest().unwrap().is_none(), said.is_some());
        set_access(Access::Writes);
        said
    };
    assert_eq!(store_waits(&at.home), None);
    write_as_a_jj_before_0_45(&at.home);
    let before = everything(&at);

    for dir in [&at.home, &at.side] {
        let said = store_waits(dir).unwrap();
        assert!(said.contains(&at.side.display().to_string()), "{said}");
        assert!(said.contains("older than 0.45"), "{said}");
        unchanged::assert_unchanged(&before, at.home.parent().unwrap(), &said);
    }

    drop(Session::open(&at.home).unwrap());
    assert_eq!(store_waits(&at.side), None);
}
