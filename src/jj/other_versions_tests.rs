use super::engine::Session;
use super::moved_elsewhere_tests::jj_command::{
    jj_workspace, write_as_a_jj_before_0_45, written_by_another_jj,
};
use super::moved_elsewhere_tests::{git, tip, two_checkouts, write, Two};
use super::{jj_vcs, other_versions};
use crate::engine::{set_access, Access};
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

fn last_view(at: &Two) -> View {
    as_jj_reads(at).view().store_view().clone()
}

fn everything(at: &Two) -> BTreeMap<PathBuf, Vec<u8>> {
    unchanged::everything(at.home.parent().unwrap())
}

/// What each way to open `dir` says as it refuses, with nothing written.
fn refused(at: &Two, dir: &Path) -> String {
    let before = everything(at);
    let session = match Session::open(dir) {
        Ok(_) => panic!("a session opened"),
        Err(e) => format!("{e:#}"),
    };
    let writes = format!("{:#}", jj_vcs().open(dir).unwrap_err());
    set_access(Access::Reads);
    let reads = format!("{:#}", jj_vcs().open(dir).unwrap_err());
    set_access(Access::Writes);
    unchanged::assert_unchanged(&before, at.home.parent().unwrap(), &session);
    assert_eq!(writes, session);
    assert_eq!(reads, session);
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
        assert!(!said.contains("remove"), "{said}");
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
    let puts_back = |dir: &Path| {
        set_access(Access::Reads);
        let checkout = jj_vcs().open(dir).unwrap();
        let said = checkout.view().unwrap().puts_back;
        assert_eq!(checkout.at_rest().unwrap().is_none(), said.is_some());
        set_access(Access::Writes);
        said
    };
    assert_eq!(puts_back(&at.home), None);
    write_as_a_jj_before_0_45(&at.home);
    let before = everything(&at);

    for dir in [&at.home, &at.side] {
        let said = puts_back(dir).unwrap();
        assert!(said.contains(&at.side.display().to_string()), "{said}");
        assert!(said.contains("older than 0.45"), "{said}");
        unchanged::assert_unchanged(&before, at.home.parent().unwrap(), &said);
    }

    drop(Session::open(&at.home).unwrap());
    assert_eq!(puts_back(&at.side), None);
}
